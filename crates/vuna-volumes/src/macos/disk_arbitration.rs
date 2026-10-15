//! DiskArbitration as a wake-up: callbacks for a disk that appeared, disappeared or changed its
//! description (a volume gets its mount path after the disk appears, so the last one matters).
//!
//! The callbacks run on a private dispatch queue, not on winit's main run loop, and do nothing but
//! set a latch; the worker takes the snapshot itself. The framework is declared by hand (a handful
//! of C functions) so no new crate is needed. If the session cannot be created the source relies on
//! its safety-net poll.

use std::ffi::{c_char, c_void};
use std::ptr::null_mut;
use std::sync::Arc;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_foundation::{NSDictionary, NSString, NSURL};

use crate::source::Latch;

type DiskCallback = unsafe extern "C" fn(disk: *const c_void, context: *mut c_void);
type DescriptionCallback =
    unsafe extern "C" fn(disk: *const c_void, keys: *const c_void, context: *mut c_void);

#[link(name = "DiskArbitration", kind = "framework")]
unsafe extern "C" {
    fn DASessionCreate(allocator: *const c_void) -> *mut c_void;
    fn DASessionSetDispatchQueue(session: *mut c_void, queue: *mut c_void);
    fn DARegisterDiskAppearedCallback(
        session: *mut c_void,
        match_: *const c_void,
        callback: DiskCallback,
        context: *mut c_void,
    );
    fn DARegisterDiskDisappearedCallback(
        session: *mut c_void,
        match_: *const c_void,
        callback: DiskCallback,
        context: *mut c_void,
    );
    fn DARegisterDiskDescriptionChangedCallback(
        session: *mut c_void,
        match_: *const c_void,
        watch: *const c_void,
        callback: DescriptionCallback,
        context: *mut c_void,
    );
    fn DADiskCreateFromVolumePath(
        allocator: *const c_void,
        session: *mut c_void,
        path: *const c_void,
    ) -> *const c_void;
    fn DADiskCopyDescription(disk: *const c_void) -> *const c_void;
    fn DAUnregisterCallback(session: *mut c_void, callback: *const c_void, context: *mut c_void);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

// libdispatch is part of libSystem, which every process links.
unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> *mut c_void;
    fn dispatch_release(object: *mut c_void);
    fn dispatch_sync_f(
        queue: *mut c_void,
        context: *mut c_void,
        work: unsafe extern "C" fn(*mut c_void),
    );
}

unsafe extern "C" fn on_disk_event(_disk: *const c_void, context: *mut c_void) {
    // SAFETY: `context` is the pointer of the Arc<Latch> that `Watcher` keeps alive until after
    // the callbacks are unregistered and the queue is drained.
    let latch = unsafe { &*(context as *const Latch) };
    latch.set();
}

unsafe extern "C" fn on_description_changed(
    _disk: *const c_void,
    _keys: *const c_void,
    context: *mut c_void,
) {
    // SAFETY: as in `on_disk_event`.
    let latch = unsafe { &*(context as *const Latch) };
    latch.set();
}

unsafe extern "C" fn noop(_context: *mut c_void) {}

/// A DiskArbitration session whose callbacks set a latch. Dropping it stops the callbacks.
pub(crate) struct Watcher {
    session: *mut c_void,
    queue: *mut c_void,
    context: *const Latch,
}

// SAFETY: the raw pointers are opaque CoreFoundation and libdispatch objects that are only used
// from `start` and `drop`, and both are thread safe to release from any thread.
unsafe impl Send for Watcher {}

impl Watcher {
    /// Registers for disk events. `None` when the session or the queue cannot be created.
    pub(crate) fn start(latch: Arc<Latch>) -> Option<Self> {
        let context = Arc::into_raw(latch);
        let label = c"com.vuna.volumes.diskarbitration";
        // SAFETY: `label` is a NUL-terminated string; a null attribute means a serial queue.
        let queue = unsafe { dispatch_queue_create(label.as_ptr(), std::ptr::null()) };
        // SAFETY: a null allocator selects the default one.
        let session = unsafe { DASessionCreate(std::ptr::null()) };
        if queue.is_null() || session.is_null() {
            // SAFETY: releases only what was created above, and takes the latch back.
            unsafe {
                if !session.is_null() {
                    CFRelease(session);
                }
                if !queue.is_null() {
                    dispatch_release(queue);
                }
                drop(Arc::from_raw(context));
            }
            return None;
        }
        let ctx = context.cast_mut().cast::<c_void>();
        // SAFETY: the session and queue are valid; the callbacks match the documented
        // signatures; a null match dictionary matches every disk and a null watch list watches
        // every key; `ctx` stays valid until `drop` has unregistered the callbacks.
        unsafe {
            DARegisterDiskAppearedCallback(session, std::ptr::null(), on_disk_event, ctx);
            DARegisterDiskDisappearedCallback(session, std::ptr::null(), on_disk_event, ctx);
            DARegisterDiskDescriptionChangedCallback(
                session,
                std::ptr::null(),
                std::ptr::null(),
                on_description_changed,
                ctx,
            );
            DASessionSetDispatchQueue(session, queue);
        }
        Some(Self {
            session,
            queue,
            context,
        })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        let ctx = self.context.cast_mut().cast::<c_void>();
        // SAFETY: unregisters exactly the callbacks registered in `start`, detaches the session
        // from the queue, waits for callbacks already running on the queue to return, and only
        // then releases the objects and the latch reference.
        unsafe {
            // The appeared and disappeared registrations share one callback and context.
            DAUnregisterCallback(self.session, on_disk_event as *const c_void, ctx);
            DAUnregisterCallback(self.session, on_disk_event as *const c_void, ctx);
            DAUnregisterCallback(self.session, on_description_changed as *const c_void, ctx);
            DASessionSetDispatchQueue(self.session, null_mut());
            dispatch_sync_f(self.queue, null_mut(), noop);
            CFRelease(self.session);
            dispatch_release(self.queue);
            drop(Arc::from_raw(self.context));
        }
    }
}

/// The DiskArbitration description (`DADiskCopyDescription`) of the disk that backs the volume
/// mounted at `path`. `None` when the session or disk cannot be created. Reads metadata only.
pub(crate) fn description(path: &str) -> Option<Retained<NSDictionary<NSString, AnyObject>>> {
    // SAFETY: a null allocator selects the default one.
    let session = unsafe { DASessionCreate(std::ptr::null()) };
    if session.is_null() {
        return None;
    }
    // SAFETY: a plain Foundation constructor given a valid string.
    let url = unsafe { NSURL::fileURLWithPath(&NSString::from_str(path)) };
    // SAFETY: `NSURL` is toll-free bridged to `CFURLRef` and `url` outlives the call; both
    // `Create` and `Copy` return +1 objects, released below or owned by the returned `Retained`.
    let dict = unsafe {
        let disk = DADiskCreateFromVolumePath(
            std::ptr::null(),
            session,
            Retained::as_ptr(&url).cast::<c_void>(),
        );
        let dict = if disk.is_null() {
            std::ptr::null()
        } else {
            let d = DADiskCopyDescription(disk);
            CFRelease(disk);
            d
        };
        CFRelease(session);
        dict
    };
    // SAFETY: `CFDictionaryRef` is toll-free bridged to `NSDictionary`, and the +1 reference from
    // the Copy function is handed to the `Retained`.
    unsafe { Retained::from_raw(dict.cast_mut().cast::<NSDictionary<NSString, AnyObject>>()) }
}
