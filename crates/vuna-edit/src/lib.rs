//! vuna's photo editing, kept apart from the viewer (D-110).
//!
//! Pure Rust and synchronous: no GUI, no mpv, no threads of its own. It depends on `vuna-image`
//! only. The viewer never imports this crate; the app reaches it through `edit_host.rs`.
//!
//! | Need | Item |
//! |---|---|
//! | An edit as data | [`EditOp`], [`Rect`], [`AspectLock`], [`Adjustments`] |
//! | The edit folded into one state | [`Recipe`] (see [`geometry`]) |
//! | History with undo and redo | [`EditStack`], [`EditSession`] |
//! | The crop frame's arithmetic | [`geometry::drag_frame`], [`geometry::preset_frame`] |
//! | Pixels for the screen | [`render_preview`] on a working copy |
//! | Pixels for a file | [`render`], [`export`], [`save_copy`], [`replace_original`] |
//! | Another size | [`resize`] |
//! | Safe file writing | [`write_new_file_atomic`], [`write_copy`], [`publish_new_file`] |
//!
//! The pipeline. A picture is decoded upright (its EXIF orientation applied) and in sRGB. The
//! geometry (quarter turns, flips, straightening, crop) samples it once through one affine map,
//! then the adjustments run on the result ([`adjust`] documents every formula). The screen shows
//! the same steps run on a working copy at screen size; saving runs them on the full picture.
//!
//! Not here. Video editing (`vuna-videoedit`). PNG and WebP copies carry no EXIF.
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

pub mod adjust;
mod atomic;
mod error;
pub mod exif;
pub mod geometry;
mod ops;
mod pixels;
mod render;
pub mod resize;
mod save;
mod stack;
pub mod transform;

pub use adjust::{Adjustments, Levels, Slider};
pub use atomic::{
    EDITED, RESIZED, copy_file_name, create_temp_file, edited_file_name, publish_copy,
    publish_new_file, replace_file_atomic, write_copy, write_edited_copy, write_new_file_atomic,
};
pub use error::{Error, Result};
pub use geometry::{Handle, Orient, Recipe, RectF};
pub use ops::{AspectLock, EditOp, Rect, output_size};
pub use pixels::RgbaImage;
pub use render::{
    PreviewArea, PreviewPlan, export, preview_band, preview_plan, render, render_preview,
};
pub use save::{
    DEFAULT_QUALITY, MetadataPolicy, OutputFormat, SaveOptions, can_replace, encode, encode_for,
    read_source_exif, replace_original, save_copy, save_copy_named, save_copy_to,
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
        assert_send::<super::Recipe>();
    }
}
