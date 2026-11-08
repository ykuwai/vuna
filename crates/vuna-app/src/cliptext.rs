//! Whether the clipboard holds text, for the Paste of a text field's right-click menu: a menu
//! entry cannot ask when it opens, so a thread of its own looks at the clipboard now and then
//! (reading it can wait on the program that owns it) and `sync` hands what it found to the
//! window.

use crate::app::App;
use crate::{ClipState, clipboard};
use slint::ComponentHandle;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How often the clipboard is looked at.
const EVERY: Duration = Duration::from_secs(1);

static HAS_TEXT: AtomicBool = AtomicBool::new(true);
static STARTED: Once = Once::new();

/// Starts the watcher on the first call, and shows what it last found in `app`'s window.
pub fn sync(app: &App) {
    STARTED.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("vuna-cliptext".into())
            .spawn(|| {
                loop {
                    HAS_TEXT.store(clipboard::has_text(), Ordering::Relaxed);
                    std::thread::sleep(EVERY);
                }
            });
    });
    let has = HAS_TEXT.load(Ordering::Relaxed);
    let ui = app.ui();
    let state = ui.global::<ClipState>();
    if state.get_has_text() != has {
        state.set_has_text(has);
    }
}
