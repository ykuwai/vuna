//! The system clipboard for images. On X11 and Wayland the program that copied stays the
//! clipboard's owner and serves the data to whoever pastes, so the `Clipboard` is kept for the
//! life of the app instead of being dropped after each copy (which would empty the clipboard).

use std::borrow::Cow;
use std::sync::Mutex;

static HOLDER: Mutex<Option<arboard::Clipboard>> = Mutex::new(None);

/// Puts an RGBA8 picture (`width * height * 4` bytes) on the clipboard. Safe to call from any
/// thread.
pub fn set_image(width: u32, height: u32, rgba: Vec<u8>) -> Result<(), String> {
    let mut holder = HOLDER.lock().unwrap_or_else(|e| e.into_inner());
    if holder.is_none() {
        *holder = Some(arboard::Clipboard::new().map_err(|e| e.to_string())?);
    }
    let clipboard = holder.as_mut().expect("just filled");
    clipboard
        .set_image(arboard::ImageData {
            width: width as usize,
            height: height as usize,
            bytes: Cow::Owned(rgba),
        })
        .map_err(|e| e.to_string())
}
