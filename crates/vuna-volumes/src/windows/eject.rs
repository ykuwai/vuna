//! Ejecting the way "Safely Remove Hardware" does: find the disk behind the drive letter, climb to
//! the nearest removable device node and ask Plug and Play to eject it. This needs no
//! administrator rights, unlike locking and dismounting the volume by hand.

use std::ptr::null;

use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_DevNode_Status,
    CM_Get_Device_Interface_List_SizeW, CM_Get_Device_Interface_ListW,
    CM_Get_Device_Interface_PropertyW, CM_Get_Parent, CM_LOCATE_DEVNODE_NORMAL, CM_Locate_DevNodeW,
    CM_Request_Device_EjectW, CR_SUCCESS, DN_REMOVABLE,
};
use windows_sys::Win32::Devices::Properties::DEVPKEY_Device_InstanceId;
use windows_sys::Win32::System::Ioctl::GUID_DEVINTERFACE_DISK;

use super::ffi;
use crate::EjectError;
use crate::windows_rules::{eject_result, wide_to_string};

/// Ejects the disk behind drive `letter`.
pub(crate) fn eject_drive(letter: char) -> Result<(), EjectError> {
    let handle = ffi::open_query(&ffi::volume_device_path(letter)).ok_or(EjectError::Gone)?;
    let wanted = ffi::device_number(&handle)
        .ok_or_else(|| EjectError::Other("cannot identify the disk".into()))?;
    drop(handle);

    let instance_id = find_disk_instance_id(wanted)?;
    let mut devinst = locate(&instance_id)?;
    devinst = removable_ancestor(devinst)?;

    let mut veto_type = 0;
    let mut name = [0u16; 260];
    // SAFETY: `veto_type` and `name` are valid out buffers of the stated length (in u16); with a
    // name buffer the PnP manager reports the veto to us instead of showing its own dialog.
    let cr = unsafe {
        CM_Request_Device_EjectW(
            devinst,
            &mut veto_type,
            name.as_mut_ptr(),
            name.len() as u32,
            0,
        )
    };
    eject_result(cr, veto_type as u32, &wide_to_string(&name))
}

/// The instance id of the disk whose `(DeviceType, DeviceNumber)` is `wanted`.
fn find_disk_instance_id(wanted: (u32, u32)) -> Result<String, EjectError> {
    let mut len = 0u32;
    // SAFETY: `len` is a valid out parameter and the GUID is a valid constant.
    let cr = unsafe {
        CM_Get_Device_Interface_List_SizeW(
            &mut len,
            &GUID_DEVINTERFACE_DISK,
            null(),
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        )
    };
    if cr != CR_SUCCESS || len == 0 {
        return Err(EjectError::Other("cannot list the disks".into()));
    }
    let mut buf = vec![0u16; len as usize];
    // SAFETY: `buf` holds `len` u16 as the size call asked for.
    let cr = unsafe {
        CM_Get_Device_Interface_ListW(
            &GUID_DEVINTERFACE_DISK,
            null(),
            buf.as_mut_ptr(),
            len,
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT,
        )
    };
    if cr != CR_SUCCESS {
        return Err(EjectError::Other("cannot list the disks".into()));
    }
    // A multi-string: paths separated by NUL, ended by an empty one.
    for path in buf.split(|c| *c == 0).filter(|p| !p.is_empty()) {
        let path = wide_to_string(path);
        let Some(h) = ffi::open_query(&path) else {
            continue;
        };
        if ffi::device_number(&h) == Some(wanted) {
            return interface_instance_id(&path);
        }
    }
    Err(EjectError::Gone)
}

/// `DEVPKEY_Device_InstanceId` of a device interface path.
fn interface_instance_id(path: &str) -> Result<String, EjectError> {
    let wide = crate::windows_rules::to_wide(path);
    let mut prop_type = 0u32;
    let mut buf = [0u16; 512];
    let mut size = std::mem::size_of_val(&buf) as u32;
    // SAFETY: `wide` is NUL-terminated; the property key is a valid constant; `buf` and `size`
    // describe the same buffer in bytes; `prop_type` is a valid out parameter.
    let cr = unsafe {
        CM_Get_Device_Interface_PropertyW(
            wide.as_ptr(),
            &DEVPKEY_Device_InstanceId,
            &mut prop_type,
            buf.as_mut_ptr().cast(),
            &mut size,
            0,
        )
    };
    if cr != CR_SUCCESS {
        return Err(EjectError::Other("cannot read the disk's device id".into()));
    }
    Ok(wide_to_string(&buf))
}

fn locate(instance_id: &str) -> Result<u32, EjectError> {
    let wide = crate::windows_rules::to_wide(instance_id);
    let mut devinst = 0u32;
    // SAFETY: `devinst` is a valid out parameter and `wide` is NUL-terminated.
    let cr = unsafe { CM_Locate_DevNodeW(&mut devinst, wide.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) };
    if cr == CR_SUCCESS {
        Ok(devinst)
    } else {
        Err(EjectError::Gone)
    }
}

/// Climbs from `devinst` to the first device node that Windows marks as removable.
fn removable_ancestor(mut devinst: u32) -> Result<u32, EjectError> {
    for _ in 0..16 {
        let (mut status, mut problem) = (0u32, 0u32);
        // SAFETY: both out parameters are valid.
        let cr = unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, devinst, 0) };
        if cr != CR_SUCCESS {
            return Err(EjectError::Gone);
        }
        if status & DN_REMOVABLE != 0 {
            return Ok(devinst);
        }
        let mut parent = 0u32;
        // SAFETY: `parent` is a valid out parameter.
        if unsafe { CM_Get_Parent(&mut parent, devinst, 0) } != CR_SUCCESS {
            break;
        }
        devinst = parent;
    }
    Err(EjectError::Unsupported(
        "the drive is not on a removable device".into(),
    ))
}
