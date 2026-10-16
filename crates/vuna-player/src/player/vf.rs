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

use super::hwhold::{self, SharedHold};
use libmpv2::Mpv;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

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

#[derive(Default)]
struct Queue {
    want: Option<String>,
    stop: bool,
}

type Shared = Arc<(Mutex<Queue>, Condvar)>;

pub(super) struct VfWorker {
    queue: Shared,
    status: Arc<Mutex<VideoFilterStatus>>,
    worker: Option<JoinHandle<()>>,
}

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl VfWorker {
    pub(super) fn start(mpv: Arc<Mpv>, hold: SharedHold) -> Option<VfWorker> {
        let queue: Shared = Arc::default();
        let status: Arc<Mutex<VideoFilterStatus>> = Arc::default();
        let (q, s) = (queue.clone(), status.clone());
        let worker = std::thread::Builder::new()
            .name("mpv-vf".into())
            .spawn(move || run(&mpv, &q, &s, &hold))
            .map_err(|e| tracing::warn!("video filter thread not started: {e}"))
            .ok()?;
        Some(VfWorker {
            queue,
            status,
            worker: Some(worker),
        })
    }

    pub(super) fn set(&self, filters: &str) {
        {
            let mut st = locked(&self.status);
            st.wanted = filters.to_owned();
            st.pending = true;
        }
        let (lock, cv) = &*self.queue;
        locked(lock).want = Some(filters.to_owned());
        cv.notify_all();
    }

    pub(super) fn status(&self) -> VideoFilterStatus {
        locked(&self.status).clone()
    }
}

impl Drop for VfWorker {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.queue;
            locked(lock).stop = true;
            cv.notify_all();
        }
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

/// Sets `vf` to `filters` now (waits for mpv), holding copy-back decoding while a filter is set.
/// `holding` says whether this caller holds it already and is updated.
pub(super) fn apply(
    mpv: &Mpv,
    hold: &SharedHold,
    holding: &mut bool,
    filters: &str,
) -> Result<(), String> {
    if filters.is_empty() {
        let r = mpv.set_property("vf", "").map_err(|e| e.to_string());
        if *holding {
            hwhold::release(mpv, hold);
            *holding = false;
        }
        return r;
    }
    if !*holding {
        hwhold::hold(mpv, hold);
        *holding = true;
    }
    match mpv.set_property("vf", filters) {
        Ok(()) => Ok(()),
        Err(e) => {
            // Nothing stale stays on the picture.
            let _ = mpv.set_property("vf", "");
            hwhold::release(mpv, hold);
            *holding = false;
            Err(e.to_string())
        }
    }
}

fn run(mpv: &Mpv, queue: &Shared, status: &Mutex<VideoFilterStatus>, hold: &SharedHold) {
    let mut holding = false;
    loop {
        let want = {
            let (lock, cv) = &**queue;
            let mut q = locked(lock);
            while q.want.is_none() && !q.stop {
                q = cv
                    .wait(q)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            if q.stop {
                break;
            }
            q.want.take()
        };
        let Some(filters) = want else { continue };
        let result = apply(mpv, hold, &mut holding, &filters);
        let mut st = locked(status);
        let newer = st.wanted != filters;
        match result {
            Ok(()) => {
                st.applied = filters;
                if !newer {
                    st.error = None;
                }
            }
            Err(e) => {
                tracing::warn!("video filter not set ({e}): {filters}");
                st.applied.clear();
                if !newer {
                    st.error = Some(e);
                }
            }
        }
        if !newer {
            st.pending = false;
        }
    }
    if holding {
        hwhold::release(mpv, hold);
    }
}
