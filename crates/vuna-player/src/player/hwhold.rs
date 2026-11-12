//! Hardware decoding of the copy-back kind while a video filter or a composite needs it.
//!
//! Frames from a hardware decoder that is not of the copy-back kind (`videotoolbox`, `d3d11va`,
//! `vaapi` ...) live on the GPU, and most of FFmpeg's filters (`crop`, `drawbox`, `geq`,
//! `overlay`, `alphamerge` ...) refuse them: the video editor's masks (`vf`) and its composite
//! (`lavfi-complex`) would then not be drawn at all. While either is set, `hwdec` is switched to
//! `auto-copy`, whose frames every filter takes, and put back when the last of them goes. Both
//! share one hold so that neither puts back the other's setting.

use crate::lock;
use crate::mpv::Mpv;
use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
pub(super) struct HwdecHold {
    /// `hwdec` as it was before the first holder, when it was changed.
    saved: Option<String>,
    holders: u32,
}

pub(super) type SharedHold = Arc<Mutex<HwdecHold>>;

/// One holder's part: on or off, let go when dropped.
pub(super) struct Holder {
    mpv: Arc<Mpv>,
    hold: SharedHold,
    on: bool,
}

impl Holder {
    pub(super) fn new(mpv: Arc<Mpv>, hold: SharedHold) -> Holder {
        Holder {
            mpv,
            hold,
            on: false,
        }
    }

    pub(super) fn mpv(&self) -> &Mpv {
        &self.mpv
    }

    /// Holds copy-back decoding (`true`) or lets go of it.
    pub(super) fn set(&mut self, on: bool) {
        match (self.on, on) {
            (false, true) => hold(&self.mpv, &self.hold),
            (true, false) => release(&self.mpv, &self.hold),
            _ => {}
        }
        self.on = on;
    }
}

impl Drop for Holder {
    fn drop(&mut self) {
        self.set(false);
    }
}

/// Whether frames decoded with `hwdec` set to this reach the filters in memory: software
/// decoding, or a copy-back mode.
pub(super) fn filters_take(hwdec: &str) -> bool {
    hwdec == "no" || hwdec.is_empty() || hwdec.ends_with("-copy") || hwdec.contains("-copy-")
}

/// One more holder: the first switches hardware decoding to `auto-copy` (when it is on and not
/// of that kind already).
fn hold(mpv: &Mpv, h: &SharedHold) {
    let mut g = lock(h);
    if g.holders == 0 {
        let now = mpv
            .get_property::<String>("hwdec")
            .unwrap_or_else(|_| "no".into());
        if !filters_take(&now) {
            match mpv.set_property("hwdec", "auto-copy") {
                Ok(()) => g.saved = Some(now),
                Err(e) => tracing::warn!("hwdec not switched to auto-copy: {e}"),
            }
        }
    }
    g.holders += 1;
}

/// One holder fewer: the last puts hardware decoding back as it was.
fn release(mpv: &Mpv, h: &SharedHold) {
    let mut g = lock(h);
    g.holders = g.holders.saturating_sub(1);
    if g.holders == 0
        && let Some(was) = g.saved.take()
    {
        let _ = mpv.set_property("hwdec", was.as_str());
    }
}

#[cfg(test)]
mod tests {
    use super::filters_take;

    #[test]
    fn copy_back_modes_are_told_apart() {
        for ok in [
            "no",
            "auto-copy",
            "videotoolbox-copy",
            "auto-copy-safe",
            "d3d11va-copy",
        ] {
            assert!(filters_take(ok), "{ok}");
        }
        for gpu in [
            "auto-safe",
            "auto",
            "videotoolbox",
            "d3d11va",
            "vaapi",
            "yes",
        ] {
            assert!(!filters_take(gpu), "{gpu}");
        }
    }
}
