//! Spike: drag a file out of a winit window into other apps (X11 only for now).
//!
//! `cargo run -- <file>...` opens a window. Press the left button in it, move past the drag
//! threshold and the file(s) are dragged with XDND; drop onto a file manager folder or a
//! browser drop zone. Escape cancels. The window title shows the drag state, which the
//! scripted test reads with `xdotool getwindowname`.

mod xdnd;

use std::path::PathBuf;

use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{CursorIcon, Window, WindowId};

use xdnd::{Feedback, XdndSource};

/// Same idea as a toolkit's drag threshold: a click that wobbles a little is still a click.
const DRAG_THRESHOLD: f64 = 8.0;

struct App {
    paths: Vec<PathBuf>,
    proxy: EventLoopProxy<Feedback>,
    window: Option<Window>,
    source: Option<XdndSource>,
    cursor: PhysicalPosition<f64>,
    pressed_at: Option<PhysicalPosition<f64>>,
    dragging: bool,
}

impl App {
    fn title(&self, state: &str) {
        if let Some(w) = &self.window {
            w.set_title(&format!("drag-out spike: {state}"));
        }
        eprintln!("state: {state}");
    }
}

impl ApplicationHandler<Feedback> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let window = event_loop
            .create_window(
                Window::default_attributes()
                    .with_title("drag-out spike: idle")
                    .with_inner_size(LogicalSize::new(320.0, 240.0)),
            )
            .expect("window");
        let own = match window.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Xlib(h)) => h.window as u32,
            Ok(RawWindowHandle::Xcb(h)) => h.window.get(),
            other => panic!("this spike needs X11, got {other:?}"),
        };
        let proxy = self.proxy.clone();
        self.source = Some(
            XdndSource::new(vec![own], move |f| {
                let _ = proxy.send_event(f);
            })
            .expect("xdnd source"),
        );
        self.window = Some(window);
    }

    fn user_event(&mut self, _: &ActiveEventLoop, feedback: Feedback) {
        let Some(w) = &self.window else { return };
        match feedback {
            Feedback::Status { target, accepted } => {
                // During winit's implicit grab our window's cursor is shown everywhere, so this
                // is the "can drop here?" feedback.
                w.set_cursor(if accepted {
                    CursorIcon::Copy
                } else {
                    CursorIcon::NoDrop
                });
                let target = target.map_or("none".into(), |t| format!("{t:#x}"));
                self.title(&format!("dragging target={target} accepted={accepted}"));
            }
            Feedback::Finished { transferred } => {
                w.set_cursor(CursorIcon::Default);
                self.title(&format!("finished transferred={transferred}"));
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(source) = &self.source else { return };
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => match state {
                ElementState::Pressed => self.pressed_at = Some(self.cursor),
                ElementState::Released => {
                    self.pressed_at = None;
                    if std::mem::take(&mut self.dragging)
                        && let Err(e) = source.drop()
                    {
                        eprintln!("drop: {e}");
                    }
                }
            },
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = position;
                if self.dragging {
                    // winit keeps sending these outside the window (implicit grab); positions
                    // are window-relative, so ask the server for root coordinates.
                    let r = source.pointer().and_then(|(x, y)| source.motion(x, y));
                    if let Err(e) = r {
                        eprintln!("motion: {e}");
                    }
                } else if let Some(p) = self.pressed_at {
                    let (dx, dy) = (position.x - p.x, position.y - p.y);
                    if dx.hypot(dy) >= DRAG_THRESHOLD {
                        self.dragging = true;
                        self.title("dragging");
                        if let Err(e) = source.start(&self.paths) {
                            eprintln!("start: {e}");
                            self.dragging = false;
                        }
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if self.dragging && event.logical_key == Key::Named(NamedKey::Escape) =>
            {
                self.dragging = false;
                let _ = source.cancel();
            }
            _ => {}
        }
    }
}

fn main() {
    let paths: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .map(|a| std::fs::canonicalize(&a).unwrap_or_else(|e| panic!("{a:?}: {e}")))
        .collect();
    if paths.is_empty() {
        eprintln!("usage: vuna-spike-drag-out <file>...");
        std::process::exit(2);
    }
    let event_loop = EventLoop::<Feedback>::with_user_event()
        .build()
        .expect("event loop");
    let mut app = App {
        paths,
        proxy: event_loop.create_proxy(),
        window: None,
        source: None,
        cursor: PhysicalPosition::default(),
        pressed_at: None,
        dragging: false,
    };
    event_loop.run_app(&mut app).expect("run");
}
