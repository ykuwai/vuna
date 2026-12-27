//! The window, and what its buttons do.

use std::cell::Cell;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{CloseRequestResponse, ComponentHandle, Weak};

use crate::state::{self, Plan, VERSION};
use crate::system::{self, Payload};
use crate::words::{Words, words};

slint::slint! { export { SetupWindow } from "../ui/setup.slint"; }

/// What the window shows. It decides what the buttons do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    /// This version or a newer one is here: open it, or install all the same.
    Here,
    /// vuna is open: close it and go on, or leave it.
    Running,
    /// Installing: no buttons, and the window stays.
    Busy,
    Done,
    Failed,
}

struct Setup {
    window: SetupWindow,
    words: &'static Words,
    root: PathBuf,
    log: PathBuf,
    page: Cell<Page>,
    /// Whether this brings an older vuna up to date.
    update: Cell<bool>,
}

/// Shows the window until it closes. Returns the exit code: 0 unless the installation failed.
pub fn run() -> Result<i32, slint::PlatformError> {
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .select()?;
    let window = SetupWindow::new()?;
    let words = words(sys_locale::get_locales());
    window.set_font(words.font.into());
    window.set_dark(system::dark());
    window.set_version(format!("vuna {VERSION}").into());
    let setup = Rc::new(Setup {
        window,
        words,
        root: system::root().unwrap_or_default(),
        log: std::env::temp_dir().join("vuna-setup.log"),
        page: Cell::new(Page::Busy),
        update: Cell::new(false),
    });

    let of = Rc::downgrade(&setup);
    setup.window.on_main_clicked(move || {
        if let Some(setup) = of.upgrade() {
            setup.main_button();
        }
    });
    let of = Rc::downgrade(&setup);
    setup.window.on_other_clicked(move || {
        if let Some(setup) = of.upgrade() {
            setup.other_button();
        }
    });
    let of = Rc::downgrade(&setup);
    setup.window.window().on_close_requested(move || {
        // Half an installation helps nobody, and it is over in a few seconds.
        if of
            .upgrade()
            .is_some_and(|setup| setup.page.get() != Page::Busy)
        {
            // Not HideWindow: Slint then hides the window, but the program stays.
            let of = of.clone();
            slint::Timer::single_shot(Duration::ZERO, move || {
                if let Some(setup) = of.upgrade() {
                    setup.quit();
                }
            });
        }
        CloseRequestResponse::KeepWindowShown
    });

    if let Some((x, y)) = system::centered(480.0, 340.0) {
        setup
            .window
            .window()
            .set_position(slint::PhysicalPosition::new(x, y));
    }
    setup.first();
    setup.window.run()?;
    Ok(i32::from(setup.page.get() == Page::Failed))
}

impl Setup {
    /// The first page: what is here already decides.
    fn first(self: &Rc<Self>) {
        let w = self.words;
        let installed = system::installed_version(&self.root);
        let plan = state::plan(system::occupied(&self.root), installed.as_deref());
        self.update.set(plan == Plan::Update);
        match plan {
            Plan::Install | Plan::Update => self.go_on(),
            Plan::Same => self.show(Page::Here, w.same, w.same_detail, w.open, w.again),
            Plan::Newer(version) => {
                self.show(
                    Page::Here,
                    &w.newer.replace("{}", &version),
                    w.newer_detail,
                    w.open,
                    w.go_back,
                );
            }
        }
    }

    fn show(&self, page: Page, heading: &str, detail: &str, main: &str, other: &str) {
        self.page.set(page);
        self.window.set_heading(heading.into());
        self.window.set_detail(detail.into());
        self.window.set_main_label(main.into());
        self.window.set_other_label(other.into());
        self.window.set_busy(page == Page::Busy);
        if page != Page::Busy {
            self.window.invoke_focus_main();
        }
    }

    fn main_button(self: &Rc<Self>) {
        match self.page.get() {
            Page::Here | Page::Done => match system::open_vuna(&self.root) {
                Ok(()) => self.quit(),
                Err(e) => self.failed(&e.to_string()),
            },
            Page::Running => self.install(),
            Page::Failed => self.go_on(),
            Page::Busy => {}
        }
    }

    fn other_button(self: &Rc<Self>) {
        match self.page.get() {
            Page::Here => self.go_on(),
            Page::Running => self.quit(),
            Page::Failed => system::show_file(&self.log),
            Page::Busy | Page::Done => {}
        }
    }

    fn quit(&self) {
        let _ = self.window.hide();
        let _ = slint::quit_event_loop();
    }

    /// Installs, after a question when vuna is open.
    fn go_on(self: &Rc<Self>) {
        let w = self.words;
        if system::running_in(&self.root).is_empty() {
            self.install();
        } else {
            self.show(
                Page::Running,
                w.running,
                w.running_detail,
                w.close_and_go_on,
                w.cancel,
            );
        }
    }

    fn install(self: &Rc<Self>) {
        let w = self.words;
        self.window.set_progress(0.0);
        self.show(
            Page::Busy,
            if self.update.get() {
                w.updating
            } else {
                w.installing
            },
            w.wait,
            "",
            "",
        );
        let (root, log, window) = (self.root.clone(), self.log.clone(), self.window.as_weak());
        let setup = Rc::downgrade(self);
        let (tell, told) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tell.send(work(&root, &log, &window).map_err(|e| e.to_string()));
        });
        // The answer is looked for here, on the thread of the window, where `self` lives.
        let timer = Rc::new(slint::Timer::default());
        let keep = timer.clone();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(80),
            move || {
                let result = match told.try_recv() {
                    Ok(result) => result,
                    Err(std::sync::mpsc::TryRecvError::Empty) => return,
                    Err(e) => Err(e.to_string()),
                };
                keep.stop();
                if let Some(setup) = setup.upgrade() {
                    match result {
                        Ok(()) => setup.done(),
                        Err(e) => setup.failed(&e),
                    }
                }
            },
        );
    }

    fn done(&self) {
        let w = self.words;
        if self.update.get() {
            self.show(Page::Done, w.updated, w.kept, w.open, "");
        } else {
            self.show(Page::Done, w.installed, w.find_it, w.open, "");
        }
    }

    fn failed(&self, error: &str) {
        let w = self.words;
        let detail = format!("{}\n{error}", w.failed_detail);
        self.show(Page::Failed, w.failed, &detail, w.retry, w.show_log);
    }
}

/// Runs Velopack's Setup and moves the bar along its log.
fn work(root: &Path, log: &Path, window: &Weak<SetupWindow>) -> io::Result<()> {
    let bar = |progress: f32| {
        let _ = window.upgrade_in_event_loop(move |w| w.set_progress(progress));
    };
    let _ = std::fs::remove_file(log);
    bar(0.02);
    system::close(root);
    let payload = Payload::unpack()?;
    let mut setup = payload.start(["--silent".as_ref(), "--log".as_ref(), log.as_os_str()])?;
    let started = Instant::now();
    let mut at = 0.02;
    let status = loop {
        if let Some(status) = setup.try_wait()? {
            break status;
        }
        let (from, to) = state::progress(&read(log));
        // Between two steps the bar creeps toward the next, ever slower.
        at = f32::max(at, from);
        at += (to - at).max(0.0) * 0.06;
        bar(at);
        std::thread::sleep(Duration::from_millis(100));
        if started.elapsed() > Duration::from_secs(600) {
            let _ = setup.kill();
            return Err(io::Error::other("Setup did not end in ten minutes"));
        }
    };
    system::refresh_icons();
    // Its word alone is not enough: without a window it also says that all is well when it
    // stopped for a missing part.
    if !status.success() || system::installed_version(root).as_deref() != Some(VERSION) {
        let error = state::last_error(&read(log)).unwrap_or_else(|| status.to_string());
        return Err(io::Error::other(error));
    }
    bar(1.0);
    // Long enough to see the bar arrive.
    std::thread::sleep(Duration::from_millis(450));
    Ok(())
}

fn read(log: &Path) -> String {
    std::fs::read(log)
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}
