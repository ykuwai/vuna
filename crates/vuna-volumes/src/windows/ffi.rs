//! Small safe wrappers over the Win32 calls this crate needs. Every `unsafe` block is one call with
//! a SAFETY note; the rest of the Windows code stays free of `unsafe`.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW, GetDriveTypeW,
    GetLogicalDrives, GetVolumeInformationW, GetVolumeNameForVolumeMountPointW, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{
    IOCTL_STORAGE_GET_DEVICE_NUMBER, IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery,
    STORAGE_DEVICE_DESCRIPTOR, STORAGE_DEVICE_NUMBER, STORAGE_PROPERTY_QUERY,
    StorageDeviceProperty,
};

use crate::windows_rules::{to_wide, wide_to_string};

/// An open handle, closed on drop.
pub(crate) struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle was returned by CreateFileW and is closed exactly once, here.
        unsafe { CloseHandle(self.0) };
    }
}

/// Opens `path` with no access rights at all (enough to ask the device questions, not to read its
/// data, and allowed for a standard user). `None` when it cannot be opened.
pub(crate) fn open_query(path: &str) -> Option<Handle> {
    let wide = to_wide(path);
    // SAFETY: `wide` is a NUL-terminated UTF-16 string that outlives the call; the other
    // arguments are plain values or null, as CreateFileW allows.
    let h = unsafe {
        CreateFileW(
            wide.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    (h != INVALID_HANDLE_VALUE).then_some(Handle(h))
}

/// `\\.\X:` for a drive letter.
pub(crate) fn volume_device_path(letter: char) -> String {
    format!("\\\\.\\{letter}:")
}

/// `X:\` for a drive letter.
pub(crate) fn root_path(letter: char) -> String {
    format!("{letter}:\\")
}

/// The bitmask of drive letters that exist.
pub(crate) fn logical_drives() -> u32 {
    // SAFETY: GetLogicalDrives takes no arguments and has no preconditions.
    unsafe { GetLogicalDrives() }
}

/// `GetDriveTypeW` for `X:\`.
pub(crate) fn drive_type(letter: char) -> u32 {
    let root = to_wide(&root_path(letter));
    // SAFETY: `root` is a NUL-terminated UTF-16 string that outlives the call.
    unsafe { GetDriveTypeW(root.as_ptr()) }
}

/// The `STORAGE_BUS_TYPE` of the device behind a volume handle, through
/// `IOCTL_STORAGE_QUERY_PROPERTY`, which needs no access rights on the handle.
pub(crate) fn bus_type(handle: &Handle) -> Option<u32> {
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    // A u64 buffer keeps the descriptor aligned.
    let mut out = [0u64; 128];
    let mut returned = 0u32;
    // SAFETY: the input pointer and length describe `query`; the output pointer and length
    // describe `out`; `returned` is a valid out parameter; no OVERLAPPED is used.
    let ok = unsafe {
        DeviceIoControl(
            handle.0,
            IOCTL_STORAGE_QUERY_PROPERTY,
            (&raw const query).cast::<c_void>(),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            out.as_mut_ptr().cast::<c_void>(),
            size_of::<[u64; 128]>() as u32,
            &mut returned,
            null_mut(),
        )
    };
    if ok == 0 || (returned as usize) < size_of::<STORAGE_DEVICE_DESCRIPTOR>() {
        return None;
    }
    // SAFETY: the driver wrote at least a STORAGE_DEVICE_DESCRIPTOR into the 8-byte aligned buffer.
    let desc = unsafe { &*out.as_ptr().cast::<STORAGE_DEVICE_DESCRIPTOR>() };
    u32::try_from(desc.BusType).ok()
}

/// `(DeviceType, DeviceNumber)` of the device behind a handle.
pub(crate) fn device_number(handle: &Handle) -> Option<(u32, u32)> {
    // SAFETY: an all-zero STORAGE_DEVICE_NUMBER is a valid value; the driver fills it.
    let mut num: STORAGE_DEVICE_NUMBER = unsafe { zeroed() };
    let mut returned = 0u32;
    // SAFETY: no input buffer; the output pointer and length describe `num`; `returned` is a
    // valid out parameter; no OVERLAPPED is used.
    let ok = unsafe {
        DeviceIoControl(
            handle.0,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            null(),
            0,
            (&raw mut num).cast::<c_void>(),
            size_of::<STORAGE_DEVICE_NUMBER>() as u32,
            &mut returned,
            null_mut(),
        )
    };
    (ok != 0).then_some((num.DeviceType, num.DeviceNumber))
}

/// What `GetVolumeInformationW` says.
pub(crate) struct VolumeInformation {
    pub label: String,
    pub fs: String,
    pub flags: u32,
}

/// `None` when the volume cannot be read (no medium, locked, failing).
pub(crate) fn volume_information(letter: char) -> Option<VolumeInformation> {
    let root = to_wide(&root_path(letter));
    let mut label = [0u16; 261];
    let mut fs = [0u16; 261];
    let mut flags = 0u32;
    // SAFETY: `root` is NUL-terminated; the buffers and their lengths (in u16) match; the
    // serial number and maximum component length are optional and passed as null; `flags` is a
    // valid out parameter.
    let ok = unsafe {
        GetVolumeInformationW(
            root.as_ptr(),
            label.as_mut_ptr(),
            label.len() as u32,
            null_mut(),
            null_mut(),
            &mut flags,
            fs.as_mut_ptr(),
            fs.len() as u32,
        )
    };
    (ok != 0).then(|| VolumeInformation {
        label: wide_to_string(&label),
        fs: wide_to_string(&fs),
        flags,
    })
}

/// The total size of the volume in bytes.
pub(crate) fn total_bytes(letter: char) -> Option<u64> {
    let root = to_wide(&root_path(letter));
    let mut total = 0u64;
    // SAFETY: `root` is NUL-terminated; only the total-bytes out parameter is requested and it is
    // valid, the others are null as the API allows.
    let ok = unsafe { GetDiskFreeSpaceExW(root.as_ptr(), null_mut(), &mut total, null_mut()) };
    (ok != 0).then_some(total)
}

/// `\\?\Volume{GUID}\` for `X:\`.
pub(crate) fn volume_name(letter: char) -> Option<String> {
    let root = to_wide(&root_path(letter));
    let mut buf = [0u16; 64];
    // SAFETY: `root` is NUL-terminated; `buf` and its length in u16 match.
    let ok = unsafe {
        GetVolumeNameForVolumeMountPointW(root.as_ptr(), buf.as_mut_ptr(), buf.len() as u32)
    };
    (ok != 0).then(|| wide_to_string(&buf))
}

/// Keeps the "There is no disk in the drive" system dialog from appearing on this thread when a
/// card reader with no card is probed.
pub(crate) fn fail_critical_errors_quietly() {
    use windows_sys::Win32::System::Diagnostics::Debug::{
        SEM_FAILCRITICALERRORS, SetThreadErrorMode,
    };
    let mut old = 0u32;
    // SAFETY: `old` is a valid out parameter; the mode is a documented flag.
    unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, &mut old) };
}
