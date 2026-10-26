//! The video filters (`vf`) the video editor's masks set, applied on a thread of their own.
//!
//! Setting `vf` waits for mpv to build the filter graph, so it is not done on the caller's
//! thread; the latest request wins. While a filter is set, hardware decoding is of the copy-back
//! kind (`hwhold.rs`): with frames on the GPU FFmpeg's filters refuse to run and mpv keeps
//! showing the previous filter (or none), which made the masks' preview stay at whatever it
//! drew first.
//!
//! A filter mpv refuses is not left standing: `vf` is cleared (the preview shows the picture
//! without masks rather than masks that no longer match the edit) and the error is kept for
//! [`VideoFilterStatus`].

use super::hwhold::Holder;
use super::latest::Latest;
use crate::lock;
use std::sync::{Arc, Mutex};

/// How the last requested video filter went.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VideoFilterStatus {
    /// The filters last asked for (empty: none).
    pub wanted: String,
    /// The filters mpv has now (empty: none).
    pub applied: String,
    /// Why mpv refused `wanted`, when it did.
    pub error: Option<String>,
    /// `wanted` has not been handed to mpv yet.
    pub pending: bool,
}

impl VideoFilterStatus {
    /// What was asked for is what mpv draws.
    pub fn ok(&self) -> bool {
        !self.pending && self.error.is_none() && self.wanted == self.applied
    }
}

/// How long a filter set during a stream of them is left on before the next one (see
/// `VfWorker::start`).
pub(super) const SHOW_FOR: std::time::Duration = std::time::Duration::from_millis(80);

pub(super) struct VfWorker {
    latest: Latest<String>,
    status: Arc<Mutex<VideoFilterStatus>>,
}

impl VfWorker {
    pub(super) fn start(mut holder: Holder) -> Option<VfWorker> {
        let status: Arc<Mutex<VideoFilterStatus>> = Arc::default();
        let s = status.clone();
        let latest = Latest::start(
            "mpv-vf",
            move |filters: String, newer: &dyn Fn() -> bool| {
                let result = apply(&mut holder, &filters);
                // A drag sends a new filter every few tens of milliseconds. mpv draws a new filter
                // on a paused picture by decoding the frame again, which the next filter, set at
                // once, would interrupt: the picture would only change when the drag ends. With a
                // newer filter waiting, this one is given a moment to be drawn first (the newest
                // still wins, about ten times a second).
                if result.is_ok() && newer() {
                    std::thread::sleep(SHOW_FOR);
                }
                let mut st = lock(&s);
                let newer = st.wanted != filters;
                match result {
                    Ok(()) => st.applied = filters,
                    Err(ref e) => {
                        tracing::warn!("video filter not set ({e}): {filters}");
                        st.applied.clear();
                    }
                }
                if !newer {
                    st.error = result.err();
                    st.pending = false;
                }
            },
        )?;
        Some(VfWorker { latest, status })
    }

    pub(super) fn set(&self, filters: &str) {
        {
            let mut st = lock(&self.status);
            st.wanted = filters.to_owned();
            st.pending = true;
        }
        self.latest.send(filters.to_owned());
    }

    pub(super) fn status(&self) -> VideoFilterStatus {
        lock(&self.status).clone()
    }
}

/// Sets `vf` to `filters` now (waits for mpv), holding copy-back decoding while a filter is set.
/// A filter mpv refuses leaves none: nothing stale stays on the picture.
pub(super) fn apply(holder: &mut Holder, filters: &str) -> Result<(), String> {
    if !filters.is_empty() {
        holder.set(true);
    }
    let result = holder
        .mpv()
        .set_property("vf", filters)
        .map_err(|e| e.to_string());
    if result.is_err() && !filters.is_empty() {
        let _ = holder.mpv().set_property("vf", "");
    }
    if filters.is_empty() || result.is_err() {
        holder.set(false);
    }
    result
}
