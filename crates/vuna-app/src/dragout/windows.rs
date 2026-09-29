//! Windows drag source: OLE, through the shell's own data object.
//!
//! The data object is built the way Explorer builds one for files in a folder
//! (`SHCreateDataObject`), so it carries CF_HDROP, the shell IDList array and the file name
//! formats, and browsers, chat apps and Explorer all take it. `SHDoDragDrop` runs the drag with
//! the shell's default drop source (button up drops, Escape cancels) and shows the shell's drag
//! image. Only `DROPEFFECT_COPY` is offered: a move would make Explorer delete the original,
//! and vuna never deletes or moves the user's files.
//!
//! The call is modal. It returns after the drop or the cancel, and Windows eats the button
//! release meanwhile, so the caller tells Slint the button went up once it returns. While it
//! runs, winit buffers the events it is handed and replays them afterwards, and the window
//! (including the video) doesn't repaint. That is fine for the length of a drag.
//!
//! Hand-written instead of the `drag` crate, whose open issues include a `DoDragDrop` that never
//! returns (#94) and a crash on paths over 260 characters (#76).
//!
//! Only compile-checked (`cargo check --target x86_64-pc-windows-gnu`), never run on Windows
//! yet; see D-046.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

use slint::winit_030::winit;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::Ole::{DROPEFFECT_COPY, OleInitialize, OleUninitialize};
use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
use windows_sys::Win32::UI::Shell::{
    ILClone, ILFindLastID, ILFree, ILRemoveLastID, SHCreateDataObject, SHDoDragDrop,
    SHParseDisplayName,
};
use windows_sys::core::GUID;
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::{CursorSink, Outcome};

type Error = Box<dyn std::error::Error + Send + Sync>;

/// `IID_IDataObject`, {0000010e-0000-0000-C000-000000000046}.
const IID_IDATAOBJECT: GUID = GUID {
    data1: 0x0000_010e,
    data2: 0,
    data3: 0,
    data4: [0xc0, 0, 0, 0, 0, 0, 0, 0x46],
};

/// `RPC_E_CHANGED_MODE`: the thread already runs COM in another apartment mode.
const RPC_E_CHANGED_MODE: i32 = 0x8001_0106_u32 as i32;

pub fn start(
    window: &winit::window::Window,
    paths: &[PathBuf],
    _thumbnail: Option<&Path>,
    _cursor: &CursorSink,
) -> Result<Outcome, Error> {
    let RawWindowHandle::Win32(handle) = window.window_handle()?.as_raw() else {
        return Ok(Outcome::Unsupported);
    };
    let hwnd = handle.hwnd.get() as HWND;
    // The shell data object wants items that share one parent folder: take those that share
    // the first one's.
    let parent = paths[0].parent().map(Path::to_path_buf);
    let items: Vec<&PathBuf> = paths
        .iter()
        .filter(|p| p.parent().map(Path::to_path_buf) == parent)
        .collect();

    // SAFETY: plain shell and OLE calls. Every pointer passed is either null where the API
    // allows it or one that the previous call produced, and everything created here is
    // released before returning.
    unsafe {
        // winit initializes OLE (single-threaded apartment) for file drops already; this makes
        // sure, and is balanced below.
        let init = OleInitialize(null());
        if init < 0 && init != RPC_E_CHANGED_MODE {
            return Err(format!("OleInitialize failed: {init:#x}").into());
        }
        let result = drag(hwnd, &items);
        if init >= 0 {
            OleUninitialize();
        }
        result?;
    }
    Ok(Outcome::Handed)
}

/// Runs the drag of `items` (which share a parent folder) and returns when it is over.
///
/// # Safety
/// `hwnd` must be a window of this thread; OLE must be initialized on it.
unsafe fn drag(hwnd: HWND, items: &[&PathBuf]) -> Result<(), Error> {
    let mut full: Vec<*mut ITEMIDLIST> = Vec::new();
    let mut parent: *mut ITEMIDLIST = null_mut();
    let mut object: *mut c_void = null_mut();
    let result = (|| -> Result<(), Error> {
        for path in items {
            let wide = wide_path(path);
            let mut pidl: *mut ITEMIDLIST = null_mut();
            // SAFETY: `wide` is NUL terminated and outlives the call; `pidl` is a valid out
            // pointer.
            let hr =
                unsafe { SHParseDisplayName(wide.as_ptr(), null_mut(), &mut pidl, 0, null_mut()) };
            if hr < 0 || pidl.is_null() {
                return Err(format!("SHParseDisplayName {}: {hr:#x}", path.display()).into());
            }
            full.push(pidl);
        }
        // SAFETY: `full` holds valid absolute item ID lists made above.
        unsafe {
            parent = ILClone(full[0]);
            if parent.is_null() || ILRemoveLastID(parent) == 0 {
                return Err("no parent folder".into());
            }
            let children: Vec<*const ITEMIDLIST> =
                full.iter().map(|&p| ILFindLastID(p).cast_const()).collect();
            let hr = SHCreateDataObject(
                parent,
                children.len() as u32,
                children.as_ptr(),
                null_mut(),
                &IID_IDATAOBJECT,
                &mut object,
            );
            if hr < 0 || object.is_null() {
                return Err(format!("SHCreateDataObject: {hr:#x}").into());
            }
            let mut effect = 0;
            // A null drop source makes the shell use its default one.
            let hr = SHDoDragDrop(hwnd, object, null_mut(), DROPEFFECT_COPY, &mut effect);
            if hr < 0 {
                return Err(format!("SHDoDragDrop: {hr:#x}").into());
            }
        }
        Ok(())
    })();
    // SAFETY: each of these was produced by the calls above and is released once.
    unsafe {
        if !object.is_null() {
            release(object);
        }
        if !parent.is_null() {
            ILFree(parent);
        }
        for pidl in full {
            ILFree(pidl);
        }
    }
    result
}

/// `IUnknown::Release` on a COM object we hold one reference to.
///
/// # Safety
/// `object` must point to a live COM object.
unsafe fn release(object: *mut c_void) {
    // SAFETY: the first word of a COM object is a pointer to its vtable, whose third entry
    // (after `QueryInterface` and `AddRef`) is `Release`.
    unsafe {
        let vtable = *(object as *const *const usize);
        let release: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(*vtable.add(2));
        release(object);
    }
}

/// The path as NUL terminated UTF-16, with the `\\?\` prefix when it is too long for the
/// ordinary Win32 limit.
fn wide_path(path: &Path) -> Vec<u16> {
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    let plain_drive = wide.get(1) == Some(&(b':' as u16));
    if wide.len() >= 248 && plain_drive {
        let mut long: Vec<u16> = r"\\?\".encode_utf16().collect();
        long.append(&mut wide);
        wide = long;
    }
    wide.push(0);
    wide
}

/// The drag is modal, so there is nothing to feed.
pub fn running() -> bool {
    false
}

pub fn window_event(_event: &winit::event::WindowEvent) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_drive_paths_get_the_prefix() {
        let long = format!(r"C:\{}\a.mp4", "x".repeat(260));
        let wide = wide_path(Path::new(&long));
        assert!(String::from_utf16_lossy(&wide).starts_with(r"\\?\C:\"));
        assert_eq!(wide.last(), Some(&0));
        let short = wide_path(Path::new(r"C:\a.mp4"));
        assert!(String::from_utf16_lossy(&short).starts_with("C:"));
    }
}
