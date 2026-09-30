//! The hidden top-level window that receives `WM_DEVICECHANGE`.
//!
//! A message-only window would not get the broadcasts, so this is an ordinary top-level window that
//! is never shown. It also registers for volume interface notifications. The window procedure does
//! nothing but set a latch; the worker re-reads the drive list itself.

use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread::JoinHandle;

use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Ioctl::GUID_DEVINTERFACE_VOLUME;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CreateWindowExW, DBT_DEVTYP_DEVICEINTERFACE, DEV_BROADCAST_DEVICEINTERFACE_W,
    DEVICE_NOTIFY_WINDOW_HANDLE, DefWindowProcW, DispatchMessageW, GWLP_USERDATA, GetMessageW,
    GetWindowLongPtrW, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    RegisterDeviceNotificationW, SetWindowLongPtrW, TranslateMessage, UnregisterClassW,
    UnregisterDeviceNotification, WM_CLOSE, WM_DESTROY, WM_DEVICECHANGE, WM_NCCREATE, WNDCLASSW,
};

use crate::source::Latch;
use crate::windows_rules::{is_relevant_device_event, to_wide};

const ERROR_CLASS_ALREADY_EXISTS: u32 = 1410;

/// Owns the window thread. Dropping it closes the window and joins the thread.
pub(crate) struct Notifier {
    hwnd: usize,
    thread: Option<JoinHandle<()>>,
}

impl Notifier {
    /// Starts the window thread. `None` when the window cannot be created (the source then relies
    /// on its safety-net poll).
    pub(crate) fn start(latch: Arc<Latch>) -> Option<Self> {
        let (tx, rx) = mpsc::channel::<Option<usize>>();
        let thread = std::thread::Builder::new()
            .name("vuna-volumes-notify".into())
            .spawn(move || window_thread(&latch, &tx))
            .map_err(|e| tracing::warn!("cannot start the device notification thread: {e}"))
            .ok()?;
        match rx.recv() {
            Ok(Some(hwnd)) => Some(Self {
                hwnd,
                thread: Some(thread),
            }),
            _ => {
                let _ = thread.join();
                None
            }
        }
    }
}

impl Drop for Notifier {
    fn drop(&mut self) {
        // SAFETY: posting WM_CLOSE to a window of ours is allowed from any thread; if the window
        // is already gone the call just fails.
        unsafe { PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn window_thread(latch: &Arc<Latch>, ready: &mpsc::Sender<Option<usize>>) {
    let class_name = to_wide("VunaVolumesNotify");
    // SAFETY: a null module name asks for the handle of the running executable.
    let instance = unsafe { GetModuleHandleW(null()) };
    // SAFETY: an all-zero WNDCLASSW is a valid value; the fields we need are set below.
    let mut class: WNDCLASSW = unsafe { zeroed() };
    class.lpfnWndProc = Some(wnd_proc);
    class.hInstance = instance;
    class.lpszClassName = class_name.as_ptr();
    // SAFETY: `class` is fully initialised and `class_name` outlives the window class.
    if unsafe { RegisterClassW(&class) } == 0 {
        // SAFETY: reads the calling thread's last error.
        if unsafe { GetLastError() } != ERROR_CLASS_ALREADY_EXISTS {
            let _ = ready.send(None);
            return;
        }
    }

    let context = Arc::as_ptr(latch).cast::<c_void>();
    let title = to_wide("vuna volumes");
    // SAFETY: the class was registered above; `context` points at the latch, which the caller's
    // Arc keeps alive until this thread ends; the window is a top-level window and is never shown.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            title.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            context,
        )
    };
    if hwnd.is_null() {
        let _ = ready.send(None);
        // SAFETY: unregisters the class registered above; no window uses it.
        unsafe { UnregisterClassW(class_name.as_ptr(), instance) };
        return;
    }

    // Volume arrival is broadcast to top-level windows without registration; registering for the
    // volume interface class covers the cases where it is not.
    // SAFETY: an all-zero DEV_BROADCAST_DEVICEINTERFACE_W is valid; the used fields are set.
    let mut filter: DEV_BROADCAST_DEVICEINTERFACE_W = unsafe { zeroed() };
    filter.dbcc_size = size_of::<DEV_BROADCAST_DEVICEINTERFACE_W>() as u32;
    filter.dbcc_devicetype = DBT_DEVTYP_DEVICEINTERFACE;
    filter.dbcc_classguid = GUID_DEVINTERFACE_VOLUME;
    // SAFETY: `hwnd` is our window and `filter` is a valid device interface filter.
    let registration = unsafe {
        RegisterDeviceNotificationW(
            hwnd,
            (&raw const filter).cast::<c_void>(),
            DEVICE_NOTIFY_WINDOW_HANDLE,
        )
    };

    let _ = ready.send(Some(hwnd as usize));

    // SAFETY: an all-zero MSG is a valid value; GetMessageW fills it.
    let mut msg: MSG = unsafe { zeroed() };
    // SAFETY: standard message loop on the thread that created the window; `msg` is valid.
    while unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) } > 0 {
        // SAFETY: `msg` was filled by GetMessageW.
        unsafe {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    if !registration.is_null() {
        // SAFETY: the handle came from RegisterDeviceNotificationW and is released once.
        unsafe { UnregisterDeviceNotification(registration) };
    }
    // SAFETY: the window is destroyed (the loop ended on WM_QUIT), so the class can go.
    unsafe { UnregisterClassW(class_name.as_ptr(), instance) };
}

/// # Safety
/// Called by the system with a valid window handle and message parameters.
unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            // SAFETY: for WM_NCCREATE, lparam points at the CREATESTRUCTW of the window.
            let create = unsafe { &*(lparam as *const CREATESTRUCTW) };
            // SAFETY: stores the latch pointer passed to CreateWindowExW in the window's user data.
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize) };
        }
        WM_DEVICECHANGE => {
            if is_relevant_device_event(wparam) {
                // SAFETY: the user data is the latch pointer stored at WM_NCCREATE (or null before).
                let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const Latch;
                // SAFETY: the pointer is either null or the latch the notifier's owner keeps alive
                // until the thread has ended.
                if let Some(latch) = unsafe { ptr.as_ref() } {
                    latch.set();
                }
            }
            // TRUE: the message was handled.
            return 1;
        }
        WM_DESTROY => {
            // SAFETY: ends the message loop of this thread.
            unsafe { PostQuitMessage(0) };
            return 0;
        }
        _ => {}
    }
    // SAFETY: forwards the unchanged parameters of this call to the default procedure.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
