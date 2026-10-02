//! vuna's photo editing, kept apart from the viewer (D-110).
//!
//! Pure Rust and synchronous: no GUI, no mpv, no threads of its own. It depends on `vuna-image`
//! only. The viewer never imports this crate; the app reaches it through `edit_host.rs`.
//!
//! | Need | Item |
//! |---|---|
//! | An edit as data | [`EditOp`], [`Rect`], [`AspectLock`] |
//! | History with undo and redo | [`EditStack`], [`EditSession`] |
//! | Pixels for the screen | [`render`] |
//! | Pixels for a file | [`export`], [`save_copy`], [`save_copy_to`] |
//! | The pure functions | [`transform`] |
//! | Safe file writing | [`write_new_file_atomic`], [`write_edited_copy`] |
//!
//! Not here yet. Brightness, contrast, saturation and temperature (E3). Replacing the original
//! through the OS trash (E2, [`replace_original`] is a stub). Video editing (E4).
//!
//! # Lossless JPEG (a later task)
//!
//! Everything here decodes to pixels and re-encodes. JPEG can also be rotated by 90 degrees,
//! flipped and cropped without any loss when the work is done on the DCT blocks (what `jpegtran`
//! does): rotation and flips are exact for any size when the edge blocks are handled (or the
//! size is a multiple of the 8 or 16 pixel MCU), and a crop is exact only when its top left
//! corner sits on an MCU boundary. A turn alone can also be saved as an EXIF Orientation change
//! with no pixel work, at the price of apps that ignore EXIF. None of that is implemented, and
//! whether a pure Rust, licence compatible DCT-domain library exists is still to be found out.

mod atomic;
mod error;
pub mod exif;
mod ops;
mod pixels;
mod render;
mod save;
mod stack;
pub mod transform;

pub use atomic::{
    create_temp_file, edited_file_name, publish_new_file, write_edited_copy, write_new_file_atomic,
};
pub use error::{Error, Result};
pub use ops::{AspectLock, EditOp, Rect, output_size};
pub use pixels::RgbaImage;
pub use render::{export, render};
pub use save::{
    MetadataPolicy, OutputFormat, SaveOptions, encode, read_source_exif, replace_original,
    save_copy, save_copy_to,
};
pub use stack::{EditSession, EditStack};
pub use transform::apply_ops;

#[cfg(test)]
mod send_tests {
    fn assert_send<T: Send>() {}

    #[test]
    fn public_types_are_send() {
        assert_send::<super::RgbaImage>();
        assert_send::<super::EditOp>();
        assert_send::<super::EditStack>();
        assert_send::<super::EditSession>();
        assert_send::<super::SaveOptions>();
        assert_send::<super::Error>();
    }
}
