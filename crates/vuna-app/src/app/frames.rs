//! Helpers for the frames a `Thumbnailer` hands out (seek bar, hover mini window, tab card).

use slint::{Rgba8Pixel, SharedPixelBuffer};
use vuna_player::Thumbnail;

/// The pixels of `thumb` in a buffer that can go to the UI thread (where `Image::from_rgba8`
/// makes the image), and its width over height.
pub(crate) fn pixels(thumb: &Thumbnail) -> (SharedPixelBuffer<Rgba8Pixel>, f32) {
    let buffer =
        SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&thumb.rgba, thumb.width, thumb.height);
    let aspect = thumb.width as f32 / thumb.height.max(1) as f32;
    (buffer, aspect)
}

/// Drops `value` on a thread of its own. Dropping a thumbnailer joins its thread, which may be
/// in the middle of a seek: that must not happen on the UI thread.
pub(crate) fn drop_off_thread<T: Send + 'static>(name: &str, value: T) {
    let spawned = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || drop(value));
    if let Err(e) = spawned {
        tracing::warn!("{name}: {e}");
    }
}
