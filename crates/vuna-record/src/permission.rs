//! The microphone permission. Only macOS asks: an app needs `NSMicrophoneUsageDescription` in
//! its Info.plist (added by `cargo xtask dist`) and the user's consent, given once in a system
//! prompt. A refused permission is reported as an error before the stream opens; macOS may
//! also simply deliver silence, which [`crate::LevelMeter::input_seems_silent`] catches.
//!
//! Windows has a privacy switch for desktop apps too; it shows up as an access error from
//! WASAPI when the stream opens. Linux has no such permission outside sandboxes.

/// The state of the microphone permission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicPermission {
    Granted,
    /// The user said no; only System Settings can change it.
    Denied,
    /// Blocked by a policy (parental controls, MDM).
    Restricted,
    /// Never asked: the first recording (or [`request_microphone_access`]) brings the prompt.
    NotDetermined,
    /// This system has no such permission, or it could not be read.
    NotApplicable,
}

impl MicPermission {
    pub fn is_refused(self) -> bool {
        matches!(self, MicPermission::Denied | MicPermission::Restricted)
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::MicPermission;
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use std::sync::Mutex;

    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {
        /// `AVMediaType AVMediaTypeAudio`, an `NSString *`.
        static AVMediaTypeAudio: &'static AnyObject;
    }

    fn capture_device() -> Option<&'static AnyClass> {
        AnyClass::get(c"AVCaptureDevice")
    }

    pub fn microphone_permission() -> MicPermission {
        let Some(class) = capture_device() else {
            return MicPermission::NotApplicable;
        };
        // SAFETY: AVFoundation is linked, so the constant exists; the class method takes an
        // AVMediaType and returns an AVAuthorizationStatus (NSInteger).
        let status: isize = unsafe {
            let media: &AnyObject = AVMediaTypeAudio;
            msg_send![class, authorizationStatusForMediaType: media]
        };
        match status {
            0 => MicPermission::NotDetermined,
            1 => MicPermission::Restricted,
            2 => MicPermission::Denied,
            3 => MicPermission::Granted,
            _ => MicPermission::NotApplicable,
        }
    }

    pub fn request_microphone_access(done: Box<dyn FnOnce(bool) + Send>) {
        let Some(class) = capture_device() else {
            done(true);
            return;
        };
        let done = Mutex::new(Some(done));
        let block = RcBlock::new(move |granted: Bool| {
            if let Some(f) = done.lock().ok().and_then(|mut d| d.take()) {
                f(granted.as_bool());
            }
        });
        // SAFETY: as above; the completion handler is a block taking a BOOL, which AVFoundation
        // copies and calls once on a queue of its own.
        unsafe {
            let media: &AnyObject = AVMediaTypeAudio;
            let _: () =
                msg_send![class, requestAccessForMediaType: media, completionHandler: &*block];
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::MicPermission;

    pub fn microphone_permission() -> MicPermission {
        MicPermission::NotApplicable
    }

    pub fn request_microphone_access(done: Box<dyn FnOnce(bool) + Send>) {
        done(true);
    }
}

/// The microphone permission now. Cheap; does not prompt.
pub fn microphone_permission() -> MicPermission {
    imp::microphone_permission()
}

/// Asks for the permission when it was never asked (shows the system prompt) and calls `done`
/// with the answer, on some other thread. When it was already answered, `done` gets that answer
/// without a prompt. Where there is no permission, `done(true)` at once.
pub fn request_microphone_access(done: impl FnOnce(bool) + Send + 'static) {
    imp::request_microphone_access(Box::new(done));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the permission through AVFoundation for real (no prompt; read-only), which checks
    /// the message's types at run time on macOS. `cargo test -p vuna-record -- --ignored`.
    #[test]
    #[ignore = "reads the system's privacy settings"]
    fn the_permission_can_be_read() {
        let p = microphone_permission();
        println!("{p:?}");
        if cfg!(target_os = "macos") {
            assert_ne!(p, MicPermission::NotApplicable);
        }
    }
}
