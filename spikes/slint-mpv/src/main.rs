// Spike: libmpv render API (OpenGL) as an underlay below a Slint (femtovg) UI.
use libmpv2::render::{OpenGLInitParams, RenderContext, RenderParam, RenderParamApiType};
use libmpv2::Mpv;
use std::cell::RefCell;
use std::ffi::{c_void, CStr, CString};
use std::rc::Rc;
use std::time::{Duration, Instant};

slint::slint! {
    export component Player inherits Window {
        title: "vuna spike";
        preferred-width: 1280px;
        preferred-height: 720px;
        background: black;
        in property <float> progress;       // 0..1
        in property <string> time-text;
        in property <bool> paused;
        in property <[float]> chapters;     // chapter starts 0..1
        in-out property <bool> controls-visible: true;
        callback seek(float);
        callback toggle-pause();
        callback key(string, bool);
        callback activity();

        fs := FocusScope {
            key-pressed(e) => { root.key(e.text, e.modifiers.shift); accept }
            TouchArea {
                mouse-cursor: controls-visible ? default : none;
                moved => { root.activity(); }
                clicked => { root.toggle-pause(); }
            }
        }

        // bottom scrim
        Rectangle {
            y: parent.height - self.height;
            height: 160px;
            opacity: controls-visible ? 1 : 0;
            animate opacity { duration: 200ms; easing: ease-out; }
            background: @linear-gradient(0deg, #000000c0 0%, #00000000 100%);
        }

        controls := Rectangle {
            x: 16px;
            width: parent.width - 32px;
            y: parent.height - 64px;
            height: 56px;
            opacity: controls-visible ? 1 : 0;
            animate opacity { duration: 200ms; easing: ease-out; }

            bar := TouchArea {
                y: 0;
                height: 16px;
                moved => { root.activity(); }
                clicked => { root.seek(self.mouse-x / self.width); }
                property <length> thick: self.has-hover ? 5px : 3px;
                animate thick { duration: 120ms; easing: ease-out; }
                Rectangle {
                    y: (parent.height - parent.thick) / 2;
                    height: parent.thick;
                    border-radius: parent.thick / 2;
                    background: #ffffff40;
                }
                Rectangle {
                    x: 0;
                    y: (parent.height - parent.thick) / 2;
                    width: parent.width * root.progress;
                    height: parent.thick;
                    border-radius: parent.thick / 2;
                    background: #7c9cff;
                }
                for c in root.chapters: Rectangle {
                    x: parent.width * c - 1px;
                    y: (parent.height - parent.thick) / 2;
                    width: 2px;
                    height: parent.thick;
                    background: #000000;
                    visible: c > 0;
                }
                Rectangle {
                    property <length> d: bar.has-hover ? 13px : 0px;
                    animate d { duration: 120ms; easing: ease-out; }
                    x: parent.width * root.progress - self.d / 2;
                    y: (parent.height - self.d) / 2;
                    width: self.d; height: self.d;
                    border-radius: self.d / 2;
                    background: #7c9cff;
                }
                if bar.has-hover: Rectangle {
                    x: clamp(bar.mouse-x - 40px, 0, bar.width - 80px);
                    y: -34px;
                    width: 80px; height: 26px;
                    border-radius: 6px;
                    background: #202020e0;
                    Text { text: "hover"; color: white; font-size: 12px; }
                }
            }
            HorizontalLayout {
                y: 20px;
                height: 36px;
                spacing: 12px;
                Text { text: root.paused ? "▶" : "❚❚"; color: white; font-size: 18px; vertical-alignment: center; }
                Text { text: root.time-text; color: #ffffffe0; font-size: 14px; vertical-alignment: center; }
                Rectangle {}
            }
        }
        init => { fs.focus(); }
    }
}

// Carries Slint's borrowed get_proc_address through libmpv2's 'static context type.
// Only used during mpv_render_context_create, which is where mpv resolves GL functions.
#[derive(Clone, Copy)]
struct ProcCtx(*const (dyn Fn(&CStr) -> *const c_void + 'static));

fn get_proc_address(ctx: &ProcCtx, name: &str) -> *mut c_void {
    let name = CString::new(name).unwrap();
    unsafe { (*ctx.0)(&name) as *mut c_void }
}

fn fmt_time(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

fn main() {
    let path = std::env::args().nth(1).expect("usage: spike <file>");
    let mpv = Rc::new(
        Mpv::with_initializer(|init| {
            init.set_property("vo", "libmpv")?;
            init.set_property("profile", "gpu-hq")?;
            init.set_property("hwdec", "auto-safe")?;
            init.set_property("keep-open", "yes")?;
            init.set_property("sub-auto", "fuzzy")?;
            if let Ok(p) = std::env::var("SPIKE_MPV_LOG") {
                init.set_property("log-file", p.as_str())?;
            }
            Ok(())
        })
        .unwrap(),
    );

    let ui = Player::new().unwrap();
    let render_ctx: Rc<RefCell<Option<RenderContext<'static>>>> = Rc::new(RefCell::new(None));

    // Frame timing stats
    let frames = Rc::new(RefCell::new((0u32, Instant::now())));

    {
        let mpv = mpv.clone();
        let render_ctx = render_ctx.clone();
        let weak = ui.as_weak();
        let frames = frames.clone();
        let path = path.clone();
        ui.window()
            .set_rendering_notifier(move |state, api| match state {
                slint::RenderingState::RenderingSetup => {
                    let slint::GraphicsAPI::NativeOpenGL { get_proc_address: gpa } = api else {
                        panic!("not OpenGL")
                    };
                    let raw: *const (dyn Fn(&CStr) -> *const c_void + '_) = *gpa;
                    let ctx = ProcCtx(unsafe { std::mem::transmute(raw) });
                    // SAFETY: the RenderContext borrows mpv; mpv outlives it (dropped in teardown).
                    let mpv_static: &'static Mpv = unsafe { &*(Rc::as_ptr(&mpv)) };
                    let mut rc = mpv_static
                        .create_render_context(vec![
                            RenderParam::ApiType(RenderParamApiType::OpenGl),
                            RenderParam::InitParams(OpenGLInitParams { get_proc_address, ctx }),
                        ])
                        .expect("render ctx");
                    let weak = weak.clone();
                    rc.set_update_callback(move || {
                        let weak = weak.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ui) = weak.upgrade() {
                                ui.window().request_redraw();
                            }
                        });
                    });
                    *render_ctx.borrow_mut() = Some(rc);
                    // The vo can only initialize once the render context exists.
                    mpv.command("loadfile", &[&path]).unwrap();
                }
                slint::RenderingState::BeforeRendering => {
                    if let (Some(rc), Some(ui)) = (render_ctx.borrow().as_ref(), weak.upgrade()) {
                        let size = ui.window().size();
                        rc.render::<ProcCtx>(0, size.width as i32, size.height as i32, true)
                            .unwrap();
                        let mut f = frames.borrow_mut();
                        f.0 += 1;
                        if f.1.elapsed() >= Duration::from_secs(5) {
                            eprintln!("[spike] {:.1} fps", f.0 as f64 / f.1.elapsed().as_secs_f64());
                            *f = (0, Instant::now());
                        }
                    }
                }
                slint::RenderingState::RenderingTeardown => {
                    render_ctx.borrow_mut().take();
                }
                _ => {}
            })
            .unwrap();
    }


    // Controls auto-hide
    let last_activity = Rc::new(RefCell::new(Instant::now()));
    {
        let la = last_activity.clone();
        let weak = ui.as_weak();
        ui.on_activity(move || {
            *la.borrow_mut() = Instant::now();
            weak.unwrap().set_controls_visible(true);
        });
    }
    {
        let mpv = mpv.clone();
        ui.on_toggle_pause(move || {
            let _ = mpv.command("cycle", &["pause"]);
        });
    }
    {
        let mpv = mpv.clone();
        ui.on_seek(move |f| {
            let _ = mpv.command("seek", &[&format!("{}", f * 100.0), "absolute-percent"]);
        });
    }
    {
        let mpv = mpv.clone();
        let weak = ui.as_weak();
        let la = last_activity.clone();
        ui.on_key(move |k, _shift| {
            *la.borrow_mut() = Instant::now();
            let ui = weak.unwrap();
            ui.set_controls_visible(true);
            let cmd: &[&str] = match k.as_str() {
                "k" | " " => &["cycle", "pause"],
                "j" => &["seek", "-10"],
                "l" => &["seek", "10"],
                "\u{f702}" => &["seek", "-5"],
                "\u{f703}" => &["seek", "5"],
                "m" => &["cycle", "mute"],
                "c" => &["cycle", "sub-visibility"],
                "a" => &["cycle", "audio"],
                "," => &["frame-back-step"],
                "." => &["frame-step"],
                "f" => {
                    let fs = !ui.window().is_fullscreen();
                    ui.window().set_fullscreen(fs);
                    return;
                }
                "\u{1b}" => {
                    ui.window().set_fullscreen(false);
                    return;
                }
                d if d.len() == 1 && d.chars().all(|c| c.is_ascii_digit()) => {
                    let p = d.parse::<u32>().unwrap() * 10;
                    let _ = mpv.command("seek", &[&p.to_string(), "absolute-percent"]);
                    return;
                }
                _ => return,
            };
            let _ = mpv.command(cmd[0], &cmd[1..]);
        });
    }

    // Poll playback state for the UI
    let poll = slint::Timer::default();
    {
        let mpv = mpv.clone();
        let weak = ui.as_weak();
        let la = last_activity.clone();
        let mut chapters_set = false;
        poll.start(slint::TimerMode::Repeated, Duration::from_millis(100), move || {
            let ui = weak.unwrap();
            let pos: f64 = mpv.get_property("time-pos").unwrap_or(0.0);
            let dur: f64 = mpv.get_property("duration").unwrap_or(0.0);
            let paused: bool = mpv.get_property("pause").unwrap_or(false);
            if dur > 0.0 {
                ui.set_progress((pos / dur) as f32);
                if !chapters_set {
                    let n: i64 = mpv.get_property("chapter-list/count").unwrap_or(0);
                    let starts: Vec<f32> = (0..n)
                        .filter_map(|i| mpv.get_property::<f64>(&format!("chapter-list/{i}/time")).ok())
                        .map(|t| (t / dur) as f32)
                        .collect();
                    ui.set_chapters(slint::ModelRc::new(slint::VecModel::from(starts)));
                    chapters_set = true;
                }
            }
            ui.set_time_text(format!("{} / {}", fmt_time(pos), fmt_time(dur)).into());
            ui.set_paused(paused);
            if !paused && la.borrow().elapsed() > Duration::from_millis(2500) {
                ui.set_controls_visible(false);
            }
        });
    }

    ui.run().unwrap();
    drop(poll);
    render_ctx.borrow_mut().take();
}
