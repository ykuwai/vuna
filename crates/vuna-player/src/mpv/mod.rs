//! vuna's own small binding to libmpv: a handle with the property, option, command and event
//! calls the player uses, on top of [`sys`], the C declarations from mpv's headers.

pub mod sys;

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fmt;
use std::ptr::{self, NonNull};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// A string held a NUL byte, or mpv returned no handle.
    Null,
    /// mpv sent text that is not UTF-8.
    InvalidUtf8,
    /// The libmpv found at run time has another major client API version.
    VersionMismatch { loaded: u64 },
    /// An mpv error code (`mpv_error`, always negative).
    Raw(c_int),
}

impl Error {
    /// `MPV_ERROR_PROPERTY_NOT_FOUND`: this libmpv has no such option or property (e.g. `osc`
    /// in a build without Lua).
    pub const PROPERTY_NOT_FOUND: c_int = -8;

    /// Whether the option or property does not exist in this libmpv.
    pub fn is_not_found(&self) -> bool {
        matches!(self, Error::Raw(Self::PROPERTY_NOT_FOUND))
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Null => f.write_str("a string held a NUL byte, or no handle"),
            Error::InvalidUtf8 => f.write_str("text that is not UTF-8"),
            Error::VersionMismatch { loaded } => write!(
                f,
                "libmpv client API {}.{} is not {}.x",
                loaded >> 16,
                loaded & 0xffff,
                sys::CLIENT_API_MAJOR
            ),
            Error::Raw(code) => write!(f, "error {code} ({})", error_str(*code)),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::ffi::NulError> for Error {
    fn from(_: std::ffi::NulError) -> Self {
        Error::Null
    }
}

/// mpv's description of an error code.
pub fn error_str(code: c_int) -> String {
    // SAFETY: mpv_error_string returns a static string for any code.
    let text = unsafe { sys::mpv_error_string(code) };
    if text.is_null() {
        return "unknown error".to_owned();
    }
    // SAFETY: non-null, NUL-terminated, static.
    unsafe { CStr::from_ptr(text) }
        .to_string_lossy()
        .into_owned()
}

/// `Ok` for a return value of 0 or more, as mpv reports success.
fn check(code: c_int) -> Result<()> {
    if code < 0 {
        Err(Error::Raw(code))
    } else {
        Ok(())
    }
}

/// The data formats vuna exchanges with mpv.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    String,
    Flag,
    Int64,
    Double,
}

impl Format {
    fn raw(self) -> sys::mpv_format {
        match self {
            Format::String => sys::MPV_FORMAT_STRING,
            Format::Flag => sys::MPV_FORMAT_FLAG,
            Format::Int64 => sys::MPV_FORMAT_INT64,
            Format::Double => sys::MPV_FORMAT_DOUBLE,
        }
    }
}

mod private {
    pub trait Sealed {}
}

/// A value that can be handed to mpv as an option or property.
pub trait SetData: private::Sealed {
    #[doc(hidden)]
    fn with_raw<R>(self, f: impl FnOnce(sys::mpv_format, *mut c_void) -> Result<R>) -> Result<R>;
}

/// A value that can be read from an mpv property.
pub trait GetData: private::Sealed + Sized {
    #[doc(hidden)]
    fn read(f: impl FnOnce(sys::mpv_format, *mut c_void) -> c_int) -> Result<Self>;
}

impl private::Sealed for f64 {}
impl private::Sealed for i64 {}
impl private::Sealed for bool {}
impl private::Sealed for String {}
impl private::Sealed for &str {}

impl SetData for f64 {
    fn with_raw<R>(
        mut self,
        f: impl FnOnce(sys::mpv_format, *mut c_void) -> Result<R>,
    ) -> Result<R> {
        f(sys::MPV_FORMAT_DOUBLE, (&raw mut self).cast())
    }
}

impl SetData for i64 {
    fn with_raw<R>(
        mut self,
        f: impl FnOnce(sys::mpv_format, *mut c_void) -> Result<R>,
    ) -> Result<R> {
        f(sys::MPV_FORMAT_INT64, (&raw mut self).cast())
    }
}

impl SetData for bool {
    fn with_raw<R>(self, f: impl FnOnce(sys::mpv_format, *mut c_void) -> Result<R>) -> Result<R> {
        // MPV_FORMAT_FLAG is a C int.
        let mut flag = c_int::from(self);
        f(sys::MPV_FORMAT_FLAG, (&raw mut flag).cast())
    }
}

impl SetData for &str {
    fn with_raw<R>(self, f: impl FnOnce(sys::mpv_format, *mut c_void) -> Result<R>) -> Result<R> {
        let text = CString::new(self)?;
        // MPV_FORMAT_STRING takes a `char **`; mpv copies the string.
        let mut ptr: *const c_char = text.as_ptr();
        f(sys::MPV_FORMAT_STRING, (&raw mut ptr).cast())
    }
}

impl SetData for String {
    fn with_raw<R>(self, f: impl FnOnce(sys::mpv_format, *mut c_void) -> Result<R>) -> Result<R> {
        self.as_str().with_raw(f)
    }
}

impl GetData for f64 {
    fn read(f: impl FnOnce(sys::mpv_format, *mut c_void) -> c_int) -> Result<Self> {
        let mut value = 0.0f64;
        check(f(sys::MPV_FORMAT_DOUBLE, (&raw mut value).cast()))?;
        Ok(value)
    }
}

impl GetData for i64 {
    fn read(f: impl FnOnce(sys::mpv_format, *mut c_void) -> c_int) -> Result<Self> {
        let mut value = 0i64;
        check(f(sys::MPV_FORMAT_INT64, (&raw mut value).cast()))?;
        Ok(value)
    }
}

impl GetData for bool {
    fn read(f: impl FnOnce(sys::mpv_format, *mut c_void) -> c_int) -> Result<Self> {
        let mut flag: c_int = 0;
        check(f(sys::MPV_FORMAT_FLAG, (&raw mut flag).cast()))?;
        Ok(flag != 0)
    }
}

impl GetData for String {
    fn read(f: impl FnOnce(sys::mpv_format, *mut c_void) -> c_int) -> Result<Self> {
        let mut ptr: *mut c_char = ptr::null_mut();
        check(f(sys::MPV_FORMAT_STRING, (&raw mut ptr).cast()))?;
        if ptr.is_null() {
            return Err(Error::Null);
        }
        // SAFETY: on success mpv stored a NUL-terminated string that we own and free below.
        let text = unsafe { CStr::from_ptr(ptr) }.to_str().map(str::to_owned);
        // SAFETY: allocated by mpv for us, freed once.
        unsafe { sys::mpv_free(ptr.cast()) };
        text.map_err(|_| Error::InvalidUtf8)
    }
}

/// Sets options on a core before `mpv_initialize`, in [`Mpv::with_initializer`].
pub struct MpvInitializer<'a> {
    ctx: *mut sys::mpv_handle,
    /// Keeps the initializer inside the closure it is lent to.
    _core: std::marker::PhantomData<&'a ()>,
}

impl MpvInitializer<'_> {
    /// Before initialization, a property of the same name as an option sets the option.
    pub fn set_property<T: SetData>(&self, name: &str, data: T) -> Result<()> {
        let name = CString::new(name)?;
        data.with_raw(|format, ptr| {
            // SAFETY: valid, not yet initialized handle; `ptr` points at data of `format`.
            check(unsafe { sys::mpv_set_property(self.ctx, name.as_ptr(), format, ptr) })
        })
    }

    pub fn set_option<T: SetData>(&self, name: &str, data: T) -> Result<()> {
        let name = CString::new(name)?;
        data.with_raw(|format, ptr| {
            // SAFETY: valid, not yet initialized handle; `ptr` points at data of `format`.
            check(unsafe { sys::mpv_set_option(self.ctx, name.as_ptr(), format, ptr) })
        })
    }
}

/// A client handle on an mpv core. Dropping it detaches the client; the core shuts down once
/// its last handle is gone.
pub struct Mpv {
    ctx: NonNull<sys::mpv_handle>,
}

// SAFETY: mpv's client API is thread-safe: any call may be made on a handle from any thread
// (client.h, "Thread safety"); `mpv_wait_event` is only ever used by one thread per handle.
unsafe impl Send for Mpv {}
// SAFETY: as above.
unsafe impl Sync for Mpv {}

impl Drop for Mpv {
    fn drop(&mut self) {
        // SAFETY: the handle is valid and dropped once.
        unsafe { sys::mpv_destroy(self.ctx.as_ptr()) };
    }
}

impl Mpv {
    /// The raw handle, for calls into [`sys`]; it stays valid while `self` lives.
    pub fn ctx(&self) -> *mut sys::mpv_handle {
        self.ctx.as_ptr()
    }

    /// A new core with mpv's default options.
    #[cfg(test)]
    pub fn new() -> Result<Mpv> {
        Self::with_initializer(|_| Ok(()))
    }

    /// A new core: `init` sets options, then the core starts.
    pub fn with_initializer(
        init: impl for<'a> FnOnce(MpvInitializer<'a>) -> Result<()>,
    ) -> Result<Mpv> {
        // SAFETY: no arguments, may be called any time.
        let loaded = unsafe { sys::mpv_client_api_version() };
        if loaded >> 16 != sys::CLIENT_API_MAJOR {
            // `c_ulong` is 32 bits on Windows.
            #[allow(clippy::useless_conversion)]
            return Err(Error::VersionMismatch {
                loaded: u64::from(loaded),
            });
        }
        // SAFETY: creates a new, uninitialized core.
        let ctx = NonNull::new(unsafe { sys::mpv_create() }).ok_or(Error::Null)?;
        let started = init(MpvInitializer {
            ctx: ctx.as_ptr(),
            _core: std::marker::PhantomData,
        })
        // SAFETY: valid, uninitialized handle.
        .and_then(|()| check(unsafe { sys::mpv_initialize(ctx.as_ptr()) }));
        if let Err(e) = started {
            // SAFETY: the only handle on this core; it is not used again.
            unsafe { sys::mpv_terminate_destroy(ctx.as_ptr()) };
            return Err(e);
        }
        Ok(Mpv { ctx })
    }

    /// Another handle on the same core, with its own event queue. mpv makes `name` unique among
    /// the core's clients; `None` lets it choose one.
    pub fn create_client(&self, name: Option<&str>) -> Result<Mpv> {
        let name = name.map(CString::new).transpose()?;
        let name_ptr = name.as_ref().map_or(ptr::null(), |n| n.as_ptr());
        // SAFETY: valid handle; `name` outlives the call (mpv copies it).
        let raw = unsafe { sys::mpv_create_client(self.ctx.as_ptr(), name_ptr) };
        Ok(Mpv {
            ctx: NonNull::new(raw).ok_or(Error::Null)?,
        })
    }

    /// Runs a command and waits for it: `name` with string arguments.
    pub fn command(&self, name: &str, args: &[&str]) -> Result<()> {
        let mut owned = Vec::with_capacity(args.len() + 1);
        owned.push(CString::new(name)?);
        for arg in args {
            owned.push(CString::new(*arg)?);
        }
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|s| s.as_ptr()).collect();
        ptrs.push(ptr::null());
        // SAFETY: valid handle; a NULL-terminated array of strings that outlive the call.
        check(unsafe { sys::mpv_command(self.ctx.as_ptr(), ptrs.as_mut_ptr()) })
    }

    pub fn set_property<T: SetData>(&self, name: &str, data: T) -> Result<()> {
        let name = CString::new(name)?;
        data.with_raw(|format, ptr| {
            // SAFETY: valid handle; `ptr` points at data of `format` (mpv copies it).
            check(unsafe { sys::mpv_set_property(self.ctx.as_ptr(), name.as_ptr(), format, ptr) })
        })
    }

    pub fn get_property<T: GetData>(&self, name: &str) -> Result<T> {
        let name = CString::new(name)?;
        T::read(|format, ptr| {
            // SAFETY: valid handle; `ptr` points at room for a value of `format`.
            unsafe { sys::mpv_get_property(self.ctx.as_ptr(), name.as_ptr(), format, ptr) }
        })
    }

    /// Asks for `PropertyChange` events about `name` on this handle, tagged with `id`.
    pub fn observe_property(&self, name: &str, format: Format, id: u64) -> Result<()> {
        let name = CString::new(name)?;
        // SAFETY: valid handle; mpv copies the name.
        check(unsafe {
            sys::mpv_observe_property(self.ctx.as_ptr(), id, name.as_ptr(), format.raw())
        })
    }

    /// The next event on this handle, waiting up to `timeout` seconds (0 does not wait,
    /// negative waits for ever). `None` when there was none in time, or for an event vuna
    /// does not read (a property that became unavailable). An event that reports a failure
    /// (an error code, or a file that ended with an error) comes as `Err`.
    ///
    /// The borrowed strings point into mpv's event buffer, valid until the next wait on this
    /// handle; the borrow of `self` keeps the event from outliving it. Only one thread may wait
    /// on a handle (mpv's rule); other calls on it from other threads are fine.
    pub fn wait_event(&self, timeout: f64) -> Option<Result<Event<'_>>> {
        // SAFETY: valid handle; mpv returns a pointer to an event it owns, never NULL.
        let event = unsafe { &*sys::mpv_wait_event(self.ctx.as_ptr(), timeout) };
        if event.event_id == sys::MPV_EVENT_NONE {
            return None;
        }
        if event.error < 0 {
            return Some(Err(Error::Raw(event.error)));
        }
        // SAFETY: `event.data` is the structure its id says, valid until the next wait.
        unsafe { Event::from_raw(event) }
    }
}

/// A property's value in an event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PropertyData<'a> {
    Str(&'a str),
    OsdStr(&'a str),
    Flag(bool),
    Int64(i64),
    Double(f64),
}

impl<'a> PropertyData<'a> {
    /// `None` for a format vuna does not ask for.
    ///
    /// # Safety
    /// `data` must point at a value of `format`, valid for `'a`.
    unsafe fn from_raw(format: sys::mpv_format, data: *mut c_void) -> Option<Result<Self>> {
        if data.is_null() {
            return None;
        }
        // SAFETY: the caller guarantees `data` holds a value of `format`.
        unsafe {
            Some(match format {
                sys::MPV_FORMAT_FLAG => Ok(PropertyData::Flag(*data.cast::<c_int>() != 0)),
                sys::MPV_FORMAT_INT64 => Ok(PropertyData::Int64(*data.cast::<i64>())),
                sys::MPV_FORMAT_DOUBLE => Ok(PropertyData::Double(*data.cast::<f64>())),
                sys::MPV_FORMAT_STRING => {
                    cstr(*data.cast::<*const c_char>()).map(PropertyData::Str)
                }
                sys::MPV_FORMAT_OSD_STRING => {
                    cstr(*data.cast::<*const c_char>()).map(PropertyData::OsdStr)
                }
                _ => return None,
            })
        }
    }
}

/// # Safety
/// `ptr` must be NULL or a NUL-terminated string valid for `'a`.
unsafe fn cstr<'a>(ptr: *const c_char) -> Result<&'a str> {
    if ptr.is_null() {
        return Err(Error::Null);
    }
    // SAFETY: per the caller.
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .map_err(|_| Error::InvalidUtf8)
}

/// Why a file stopped (`mpv_end_file_reason`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndFileReason {
    Eof,
    Stop,
    Quit,
    Error,
    Redirect,
    Other(c_int),
}

impl EndFileReason {
    fn from_raw(reason: sys::mpv_end_file_reason) -> Self {
        match reason {
            sys::MPV_END_FILE_REASON_EOF => EndFileReason::Eof,
            sys::MPV_END_FILE_REASON_STOP => EndFileReason::Stop,
            sys::MPV_END_FILE_REASON_QUIT => EndFileReason::Quit,
            sys::MPV_END_FILE_REASON_ERROR => EndFileReason::Error,
            sys::MPV_END_FILE_REASON_REDIRECT => EndFileReason::Redirect,
            other => EndFileReason::Other(other),
        }
    }
}

/// An event from [`Mpv::wait_event`].
#[derive(Clone, Debug, PartialEq)]
pub enum Event<'a> {
    Shutdown,
    GetPropertyReply {
        name: &'a str,
        result: PropertyData<'a>,
        reply_userdata: u64,
    },
    SetPropertyReply(u64),
    CommandReply(u64),
    StartFile,
    EndFile(EndFileReason),
    FileLoaded,
    VideoReconfig,
    AudioReconfig,
    Seek,
    PlaybackRestart,
    PropertyChange {
        name: &'a str,
        change: PropertyData<'a>,
        reply_userdata: u64,
    },
    QueueOverflow,
    /// Any other event id (log and client messages, hooks, idle and deprecated ones).
    Other(sys::mpv_event_id),
}

impl<'a> Event<'a> {
    /// `None` for an event that carries nothing vuna can read (see [`Mpv::wait_event`]).
    ///
    /// # Safety
    /// `event.data` must be what mpv documents for `event.event_id`, valid for `'a`.
    unsafe fn from_raw(event: &'a sys::mpv_event) -> Option<Result<Self>> {
        let property = || -> Option<Result<(&'a str, PropertyData<'a>)>> {
            if event.data.is_null() {
                return None;
            }
            // SAFETY: property events carry an mpv_event_property.
            let p = unsafe { &*event.data.cast::<sys::mpv_event_property>() };
            // A property that is unavailable (e.g. after the file ended) has no value.
            if p.format == sys::MPV_FORMAT_NONE {
                return None;
            }
            // SAFETY: mpv's strings and value, valid until the next wait.
            let name = match unsafe { cstr(p.name) } {
                Ok(name) => name,
                Err(e) => return Some(Err(e)),
            };
            // SAFETY: `p.data` holds a value of `p.format`.
            let value = unsafe { PropertyData::from_raw(p.format, p.data) }?;
            Some(value.map(|value| (name, value)))
        };
        Some(Ok(match event.event_id {
            sys::MPV_EVENT_SHUTDOWN => Event::Shutdown,
            sys::MPV_EVENT_GET_PROPERTY_REPLY => {
                let (name, result) = match property()? {
                    Ok(v) => v,
                    Err(e) => return Some(Err(e)),
                };
                Event::GetPropertyReply {
                    name,
                    result,
                    reply_userdata: event.reply_userdata,
                }
            }
            sys::MPV_EVENT_PROPERTY_CHANGE => {
                let (name, change) = match property()? {
                    Ok(v) => v,
                    Err(e) => return Some(Err(e)),
                };
                Event::PropertyChange {
                    name,
                    change,
                    reply_userdata: event.reply_userdata,
                }
            }
            sys::MPV_EVENT_SET_PROPERTY_REPLY => Event::SetPropertyReply(event.reply_userdata),
            sys::MPV_EVENT_COMMAND_REPLY => Event::CommandReply(event.reply_userdata),
            sys::MPV_EVENT_START_FILE => Event::StartFile,
            sys::MPV_EVENT_END_FILE => {
                if event.data.is_null() {
                    return Some(Ok(Event::EndFile(EndFileReason::Other(-1))));
                }
                // SAFETY: END_FILE carries an mpv_event_end_file.
                let end = unsafe { &*event.data.cast::<sys::mpv_event_end_file>() };
                // A file that could not be played ends with an error code.
                if end.error < 0 {
                    return Some(Err(Error::Raw(end.error)));
                }
                Event::EndFile(EndFileReason::from_raw(end.reason))
            }
            sys::MPV_EVENT_FILE_LOADED => Event::FileLoaded,
            sys::MPV_EVENT_VIDEO_RECONFIG => Event::VideoReconfig,
            sys::MPV_EVENT_AUDIO_RECONFIG => Event::AudioReconfig,
            sys::MPV_EVENT_SEEK => Event::Seek,
            sys::MPV_EVENT_PLAYBACK_RESTART => Event::PlaybackRestart,
            sys::MPV_EVENT_QUEUE_OVERFLOW => Event::QueueOverflow,
            other => Event::Other(other),
        }))
    }
}

#[cfg(test)]
mod tests;
