//! Small helpers for building the C structures libmpv's node API expects.

use libmpv2_sys as sys;
use std::ffi::{CString, c_char, c_int};

/// A node holding a list of strings, either an array (for `mpv_command_node`) or a map from
/// names to strings (named command arguments). Owns everything the node points to, so the
/// pointer from [`StrNodeList::as_mut_ptr`] is valid for as long as this value lives.
pub(crate) struct StrNodeList {
    // Never read directly: `node` points into them, and they only have to stay alive and in
    // place. Heap buffers do not move when `Self` does.
    _keys: Vec<CString>,
    _values: Vec<CString>,
    _key_ptrs: Vec<*mut c_char>,
    _value_nodes: Vec<sys::mpv_node>,
    _list: Box<sys::mpv_node_list>,
    node: sys::mpv_node,
}

impl StrNodeList {
    /// `["a", "b", ...]`.
    pub(crate) fn array(items: &[&str]) -> Result<Self, String> {
        Self::build(&[], items, sys::mpv_format_MPV_FORMAT_NODE_ARRAY)
    }

    /// `{"key": "value", ...}`.
    pub(crate) fn map(items: &[(&str, &str)]) -> Result<Self, String> {
        let keys: Vec<&str> = items.iter().map(|(k, _)| *k).collect();
        let values: Vec<&str> = items.iter().map(|(_, v)| *v).collect();
        Self::build(&keys, &values, sys::mpv_format_MPV_FORMAT_NODE_MAP)
    }

    /// `keys` is empty for an array, else as long as `values`.
    fn build(keys: &[&str], values: &[&str], format: sys::mpv_format) -> Result<Self, String> {
        let cstrings = |items: &[&str]| -> Result<Vec<CString>, String> {
            items
                .iter()
                .map(|s| CString::new(*s).map_err(|_| format!("NUL in {s:?}")))
                .collect()
        };
        let keys = cstrings(keys)?;
        let values = cstrings(values)?;
        // mpv only reads through these pointers, despite their `*mut` type.
        let mut key_ptrs: Vec<*mut c_char> = keys.iter().map(|k| k.as_ptr().cast_mut()).collect();
        let mut value_nodes: Vec<sys::mpv_node> = values
            .iter()
            .map(|v| sys::mpv_node {
                u: sys::mpv_node__bindgen_ty_1 {
                    string: v.as_ptr().cast_mut(),
                },
                format: sys::mpv_format_MPV_FORMAT_STRING,
            })
            .collect();
        let mut list = Box::new(sys::mpv_node_list {
            num: values.len() as c_int,
            values: value_nodes.as_mut_ptr(),
            keys: if key_ptrs.is_empty() {
                std::ptr::null_mut()
            } else {
                key_ptrs.as_mut_ptr()
            },
        });
        let node = sys::mpv_node {
            u: sys::mpv_node__bindgen_ty_1 { list: &mut *list },
            format,
        };
        Ok(Self {
            _keys: keys,
            _values: values,
            _key_ptrs: key_ptrs,
            _value_nodes: value_nodes,
            _list: list,
            node,
        })
    }

    /// For `mpv_command_node` and `mpv_command_node_async`, which only read the node.
    pub(crate) fn as_mut_ptr(&mut self) -> *mut sys::mpv_node {
        &mut self.node
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    /// Runs `node` as a command on a bare mpv core and returns the string it answers with.
    fn run(mut node: StrNodeList) -> String {
        let mpv = libmpv2::Mpv::new().expect("create mpv");
        // SAFETY: an all-zero mpv_node is the documented empty node.
        let mut result: sys::mpv_node = unsafe { std::mem::zeroed() };
        // SAFETY: valid handle and node; `result` is freed below.
        let err =
            unsafe { sys::mpv_command_node(mpv.ctx.as_ptr(), node.as_mut_ptr(), &mut result) };
        assert!(err >= 0, "{}", sys::mpv_error_str(err));
        assert_eq!(result.format, sys::mpv_format_MPV_FORMAT_STRING);
        // SAFETY: the format says the node holds a NUL-terminated string.
        let text = unsafe { CStr::from_ptr(result.u.string) }
            .to_string_lossy()
            .into_owned();
        // SAFETY: filled by mpv_command_node, freed once.
        unsafe { sys::mpv_free_node_contents(&mut result) };
        text
    }

    #[test]
    fn array_node_is_a_positional_command() {
        let node = StrNodeList::array(&["expand-text", "a${volume-max}b"]).unwrap();
        assert_eq!(run(node), "a130b");
    }

    #[test]
    fn map_node_is_a_named_command() {
        let node = StrNodeList::map(&[("name", "expand-text"), ("text", "x${volume-max}y")]);
        assert_eq!(run(node.unwrap()), "x130y");
    }

    #[test]
    fn interior_nul_is_an_error() {
        assert!(StrNodeList::array(&["a\0b"]).is_err());
        assert!(StrNodeList::map(&[("k\0", "v")]).is_err());
    }
}
