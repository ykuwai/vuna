//! One full-resolution frame of the playing video, taken with mpv's `screenshot-raw` command.
//!
//! The picture is the video as decoded (source size, not the window's), with subtitles on it
//! when they are showing (mpv's default), and without the OSD or any of vuna's own UI.

use crate::Error;
use libmpv2::Mpv;
use libmpv2_sys as sys;
use std::ffi::{CStr, CString, c_char, c_int};

/// A frame as tightly packed RGBA8 (alpha is always 255).
#[derive(Debug, Clone)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Asks mpv for the frame now on screen. Blocks until mpv has it, so call it off the UI thread.
pub(crate) fn grab(mpv: &Mpv) -> Result<Frame, Error> {
    // No format argument: mpv before 0.39 does not take one. The result says which it used.
    let strings = ["screenshot-raw", "subtitles"];
    let owned: Vec<CString> = strings.iter().map(|s| CString::new(*s).unwrap()).collect();
    let mut items: Vec<sys::mpv_node> = owned
        .iter()
        .map(|s| sys::mpv_node {
            u: sys::mpv_node__bindgen_ty_1 {
                string: s.as_ptr().cast_mut(),
            },
            format: sys::mpv_format_MPV_FORMAT_STRING,
        })
        .collect();
    let mut list = sys::mpv_node_list {
        num: items.len() as c_int,
        values: items.as_mut_ptr(),
        keys: std::ptr::null_mut(),
    };
    let mut args = sys::mpv_node {
        u: sys::mpv_node__bindgen_ty_1 { list: &mut list },
        format: sys::mpv_format_MPV_FORMAT_NODE_ARRAY,
    };
    // SAFETY: an all-zero mpv_node is the documented empty node (format MPV_FORMAT_NONE).
    let mut result: sys::mpv_node = unsafe { std::mem::zeroed() };
    // SAFETY: valid handle; every pointer in `args` lives until the call returns, and mpv does
    // not keep or free it. `result` is freed below.
    let err = unsafe { sys::mpv_command_node(mpv.ctx.as_ptr(), &mut args, &mut result) };
    if err < 0 {
        // SAFETY: mpv_error_string returns a static string for any error code.
        let text = unsafe { CStr::from_ptr(sys::mpv_error_string(err)) };
        return Err(Error::Other(format!(
            "screenshot-raw: {} ({err})",
            text.to_string_lossy()
        )));
    }
    let frame = parse(&result);
    // SAFETY: `result` was filled by mpv_command_node and is freed exactly once.
    unsafe { sys::mpv_free_node_contents(&mut result) };
    frame
}

fn parse(node: &sys::mpv_node) -> Result<Frame, Error> {
    let bad = |what: &str| Error::Other(format!("screenshot-raw: {what}"));
    if node.format != sys::mpv_format_MPV_FORMAT_NODE_MAP {
        return Err(bad("no result"));
    }
    // SAFETY: the format says the node holds a list; its keys and values are `num` long.
    let list = unsafe { &*node.u.list };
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
                // SAFETY: the format says the node holds a NUL-terminated string.
                format = unsafe { CStr::from_ptr(value.u.string) }
                    .to_string_lossy()
                    .into_owned();
            }
            b"data" if value.format == sys::mpv_format_MPV_FORMAT_BYTE_ARRAY => {
                // SAFETY: the format says the node holds a byte array of `size` bytes.
                let ba = unsafe { &*value.u.ba };
                if !ba.data.is_null() {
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
