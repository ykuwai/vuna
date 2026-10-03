//! One full-resolution frame of the playing video, taken with mpv's `screenshot-raw` command.
//!
//! The picture is the video as decoded (source size, not the window's), with subtitles on it
//! when they are showing and asked for (mpv's default), and without the OSD or any of vuna's own UI. It is
//! turned the way the video is shown, so a phone video whose rotation is only a flag in the file
//! comes out upright.

use crate::Error;
use crate::orientation::Orientation;
use libmpv2::Mpv;
use libmpv2_sys as sys;
use std::ffi::{CStr, c_char};

/// A frame as tightly packed RGBA8 (alpha is always 255).
#[derive(Debug, Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Asks mpv for the frame now on screen, with the subtitles on it or without. Blocks until mpv
/// has it, so call it off the UI thread.
pub(crate) fn grab(mpv: &Mpv, subtitles: bool) -> Result<Frame, Error> {
    // No format argument: mpv before 0.39 does not take one. The result says which it used.
    let flag = if subtitles { "subtitles" } else { "video" };
    let mut args =
        crate::ffi::StrNodeList::array(&["screenshot-raw", flag]).map_err(Error::Other)?;
    // SAFETY: an all-zero mpv_node is the documented empty node (format MPV_FORMAT_NONE).
    let mut result: sys::mpv_node = unsafe { std::mem::zeroed() };
    // SAFETY: valid handle; `args` and everything it points to live until the call returns, and
    // mpv does not keep or free them. `result` is freed below.
    let err = unsafe { sys::mpv_command_node(mpv.ctx.as_ptr(), args.as_mut_ptr(), &mut result) };
    if err < 0 {
        return Err(Error::Other(format!(
            "screenshot-raw: {} ({err})",
            sys::mpv_error_str(err)
        )));
    }
    let frame = parse(&result);
    // SAFETY: `result` was filled by mpv_command_node and is freed exactly once.
    unsafe { sys::mpv_free_node_contents(&mut result) };
    frame.map(|f| {
        let int = |name| mpv.get_property::<i64>(name).unwrap_or(0);
        straighten(
            f,
            int("video-out-params/rotate"),
            (int("video-params/w"), int("video-params/h")),
        )
    })
}

/// Turns a grabbed frame the way the picture on screen is turned (D-103).
///
/// With `vo=libmpv` (the window) mpv leaves a file's rotation to the renderer, so its screenshot
/// is the picture as decoded, and `video-out-params/rotate` is the angle (clockwise) still to be
/// applied. When mpv turned the frames itself (a VO without rotation support) that property is 0
/// and nothing is done. `decoded` is the size of the decoded picture: if a quarter turn is
/// pending but the frame is already the other way round, a newer mpv has turned the screenshot
/// and it is left alone.
fn straighten(frame: Frame, pending: i64, decoded: (i64, i64)) -> Frame {
    let orientation = Orientation {
        rotate: (pending.rem_euclid(360) / 90 * 90) as u16,
        flip_x: false,
    };
    let size = (i64::from(frame.width), i64::from(frame.height));
    let already_turned =
        orientation.swaps_axes() && decoded.0 != decoded.1 && size == (decoded.1, decoded.0);
    if orientation.is_identity() || already_turned {
        return frame;
    }
    let (rgba, width, height) = orientation.apply(&frame.rgba, frame.width, frame.height);
    Frame {
        width,
        height,
        rgba,
    }
}

fn parse(node: &sys::mpv_node) -> Result<Frame, Error> {
    let bad = |what: &str| Error::Other(format!("screenshot-raw: {what}"));
    if node.format != sys::mpv_format_MPV_FORMAT_NODE_MAP {
        return Err(bad("no result"));
    }
    // SAFETY: the format says the node holds a list.
    let list = unsafe { node.u.list };
    // SAFETY: a non-null list node points to a valid `mpv_node_list` of `num` values and keys.
    let Some(list) = (unsafe { list.as_ref() }) else {
        return Err(bad("no result"));
    };
    if list.keys.is_null() || list.values.is_null() {
        return Err(bad("no result"));
    }
    let (mut w, mut h, mut stride) = (0i64, 0i64, 0i64);
    let mut format = String::new();
    let mut data: Option<&[u8]> = None;
    for i in 0..list.num.max(0) as usize {
        // SAFETY: index below `num`; a map has a key string for each value.
        let (key, value) = unsafe {
            (
                CStr::from_ptr(*list.keys.add(i) as *const c_char),
                &*list.values.add(i),
            )
        };
        let int = |v: &sys::mpv_node| {
            if v.format == sys::mpv_format_MPV_FORMAT_INT64 {
                // SAFETY: the format says the node holds an int64.
                Some(unsafe { v.u.int64 })
            } else {
                None
            }
        };
        match key.to_bytes() {
            b"w" => w = int(value).unwrap_or(0),
            b"h" => h = int(value).unwrap_or(0),
            b"stride" => stride = int(value).unwrap_or(0),
            b"format" if value.format == sys::mpv_format_MPV_FORMAT_STRING => {
                // SAFETY: the format says the node holds a string.
                let string = unsafe { value.u.string };
                if !string.is_null() {
                    // SAFETY: non-null, and mpv's strings are NUL-terminated.
                    format = unsafe { CStr::from_ptr(string) }
                        .to_string_lossy()
                        .into_owned();
                }
            }
            b"data" if value.format == sys::mpv_format_MPV_FORMAT_BYTE_ARRAY => {
                // SAFETY: the format says the node holds a byte array.
                let ba = unsafe { value.u.ba };
                // SAFETY: a non-null byte array node points to a valid `mpv_byte_array`.
                if let Some(ba) = unsafe { ba.as_ref() }
                    && !ba.data.is_null()
                {
                    // SAFETY: as above; the bytes stay valid until the node is freed.
                    data =
                        Some(unsafe { std::slice::from_raw_parts(ba.data as *const u8, ba.size) });
                }
            }
            _ => {}
        }
    }
    let data = data.ok_or_else(|| bad("no pixel data"))?;
    let (w, h, stride) = (w.max(0) as usize, h.max(0) as usize, stride.max(0) as usize);
    if w == 0 || h == 0 || stride < w * 4 || data.len() < stride * (h - 1) + w * 4 {
        return Err(bad("unexpected picture size"));
    }
    let mut rgba = Vec::with_capacity(w * h * 4);
    for row in 0..h {
        rgba.extend_from_slice(&data[row * stride..row * stride + w * 4]);
    }
    // mpv's default is bgr0; newer versions may say bgra or rgba (or rgb0). Alpha is dropped.
    let swap = match format.as_str() {
        "bgr0" | "bgra" => true,
        "rgb0" | "rgba" => false,
        other => return Err(bad(&format!("unsupported pixel format {other}"))),
    };
    for px in rgba.as_chunks_mut::<4>().0 {
        if swap {
            px.swap(0, 2);
        }
        px[3] = 255;
    }
    Ok(Frame {
        width: w as u32,
        height: h as u32,
        rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: u32, h: u32) -> Frame {
        Frame {
            width: w,
            height: h,
            rgba: (0..w * h).flat_map(|i| [i as u8, 0, 0, 255]).collect(),
        }
    }

    #[test]
    fn an_unrotated_video_is_left_alone() {
        let f = straighten(frame(4, 2), 0, (4, 2));
        assert_eq!((f.width, f.height), (4, 2));
        assert_eq!(f.rgba, frame(4, 2).rgba);
    }

    #[test]
    fn a_pending_quarter_turn_is_applied() {
        let f = straighten(frame(4, 2), 270, (4, 2));
        assert_eq!((f.width, f.height), (2, 4));
        assert_eq!(f.rgba[0], 3, "the top right pixel ends at the top left");
        let f = straighten(frame(4, 2), 90, (4, 2));
        assert_eq!((f.width, f.height), (2, 4));
        assert_eq!(f.rgba[0], 4, "the bottom left pixel ends at the top left");
    }

    #[test]
    fn a_pending_half_turn_is_applied() {
        let f = straighten(frame(4, 2), 180, (4, 2));
        assert_eq!((f.width, f.height), (4, 2));
        assert_eq!(f.rgba[0], 7);
    }

    #[test]
    fn a_frame_mpv_already_turned_is_left_alone() {
        let f = straighten(frame(2, 4), 90, (4, 2));
        assert_eq!((f.width, f.height), (2, 4));
        assert_eq!(f.rgba, frame(2, 4).rgba);
    }
}
