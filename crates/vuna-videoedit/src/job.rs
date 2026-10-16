//! An export running on a thread of its own, owned by whoever started it.
//!
//! Dropping an [`ExportJob`] stops its export: the cancel flag is set, ffmpeg is killed by the
//! worker within moments, and the worker removes the files it made. The drop waits for that a
//! little ([`STOP_WAIT`]); a worker that is still busy after that leaves its temporary files on
//! the ledger, and the next start removes them (see [`crate::leftovers`]).

use crate::backend::{
    Backend, CancelFlag, ExportError, ExportOptions, ExportRequest, ExportResult,
};
use crate::leftovers::{TempLedger, lock};
use std::io;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How long dropping a running job waits for its worker to stop.
pub const STOP_WAIT: Duration = Duration::from_secs(3);
/// The longest the worker stays quiet about progress.
const WAKE_EVERY: Duration = Duration::from_millis(200);

#[derive(Default)]
struct Shared {
    fraction: f64,
    result: Option<Result<ExportResult, ExportError>>,
}

/// One export on a worker thread.
pub struct ExportJob {
    cancel: CancelFlag,
    shared: Arc<Mutex<Shared>>,
    /// Disconnected when the worker has returned (its sender is gone).
    exited: mpsc::Receiver<()>,
    ledger: TempLedger,
    /// The worker is known to have returned.
    over: bool,
}

impl ExportJob {
    /// Starts `request` with `backend` on a new thread. `wake` is called from that thread when
    /// there is news (progress, at most every 200 ms, and the end); it is dropped when the
    /// thread ends, so it can also hold what must live as long as the export.
    pub fn start(
        backend: Arc<dyn Backend>,
        request: ExportRequest,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<ExportJob> {
        ExportJob::start_with(backend, request, ExportOptions::default(), wake)
    }

    /// [`ExportJob::start`] with export options (leaving the location tags out, ...).
    pub fn start_with(
        backend: Arc<dyn Backend>,
        request: ExportRequest,
        options: ExportOptions,
        wake: impl Fn() + Send + 'static,
    ) -> io::Result<ExportJob> {
        let cancel = CancelFlag::new();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (tx, exited) = mpsc::channel::<()>();
        let ledger = request.temps.clone();
        let (flag, out) = (cancel.clone(), shared.clone());
        thread::Builder::new()
            .name("vuna-edit-export".into())
            .spawn(move || {
                let mut last = Instant::now() - WAKE_EVERY;
                let result = backend.export_with(
                    &request,
                    &options,
                    &mut |p| {
                        lock(&out).fraction = p.fraction;
                        if last.elapsed() >= WAKE_EVERY {
                            last = Instant::now();
                            wake();
                        }
                    },
                    &flag,
                );
                match &result {
                    Err(ExportError::Cancelled) => tracing::info!("video export stopped"),
                    Err(err) => tracing::warn!("video export failed: {err}"),
                    Ok(_) => {}
                }
                lock(&out).result = Some(result);
                wake();
                drop(tx);
            })?;
        Ok(ExportJob {
            cancel,
            shared,
            exited,
            ledger,
            over: false,
        })
    }

    /// Of the whole export, 0 to 1.
    pub fn fraction(&self) -> f64 {
        lock(&self.shared).fraction
    }

    /// How the export ended, once it has (handed out once).
    pub fn take_result(&mut self) -> Option<Result<ExportResult, ExportError>> {
        lock(&self.shared).result.take()
    }

    /// Asks the export to stop; it ends with [`ExportError::Cancelled`] unless it was done.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// The temporary files the export has now.
    pub fn temp_files(&self) -> Vec<std::path::PathBuf> {
        self.ledger.live()
    }

    /// Stops the export if it still runs and waits up to `max` for the worker to return. True
    /// when it has.
    pub fn stop(&mut self, max: Duration) -> bool {
        if self.over {
            return true;
        }
        self.cancel.cancel();
        self.over = match self.exited.recv_timeout(max) {
            Ok(()) | Err(RecvTimeoutError::Disconnected) => true,
            Err(RecvTimeoutError::Timeout) => false,
        };
        if self.over {
            // Normally nothing: the worker removes what it made before it returns.
            self.ledger.remove_live();
        }
        self.over
    }
}

impl Drop for ExportJob {
    fn drop(&mut self) {
        if !self.stop(STOP_WAIT) {
            tracing::warn!(
                "an export did not stop in time; its temporary files are removed at the next start"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Progress;
    use crate::index::MediaIndex;
    use crate::plan::{ExportPlan, Precision};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// A backend that makes one temporary file, then waits for cancel (or `finish`).
    struct Slow {
        dir: PathBuf,
        finish: Arc<AtomicBool>,
        ignore_cancel_for: Duration,
    }

    impl Backend for Slow {
        fn name(&self) -> &str {
            "slow"
        }
        fn probe(&self, _: &Path, _: &CancelFlag) -> Result<MediaIndex, ExportError> {
            Err(ExportError::ToolMissing)
        }
        fn supports(&self, _: Precision, _: &MediaIndex) -> Result<(), String> {
            Ok(())
        }
        fn export(
            &self,
            request: &ExportRequest,
            progress: &mut dyn FnMut(Progress),
            cancel: &CancelFlag,
        ) -> Result<ExportResult, ExportError> {
            let tmp = self.dir.join(format!(
                ".clip edit.mp4.vuna-tmp-{}-{}",
                std::process::id(),
                self.dir.as_os_str().len()
            ));
            std::fs::write(&tmp, b"x").unwrap();
            request.temps.record(&tmp);
            progress(Progress {
                stage: crate::backend::Stage::Copy,
                fraction: 0.5,
            });
            let started = Instant::now();
            loop {
                if self.finish.load(Ordering::Relaxed) {
                    let dest = self.dir.join("clip edit.mp4");
                    std::fs::rename(&tmp, &dest).unwrap();
                    request.temps.forget(&tmp);
                    return Ok(ExportResult {
                        path: dest,
                        bytes: 1,
                        elapsed: started.elapsed(),
                        report: Default::default(),
                    });
                }
                if cancel.is_cancelled() && started.elapsed() >= self.ignore_cancel_for {
                    let _ = std::fs::remove_file(&tmp);
                    request.temps.forget(&tmp);
                    return Err(ExportError::Cancelled);
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn request(dir: &Path, ledger: TempLedger) -> ExportRequest {
        ExportRequest {
            source: dir.join("clip.mp4"),
            index: Arc::new(MediaIndex::default()),
            plan: ExportPlan {
                precision: Precision::Fast,
                kept: Vec::new(),
                streams: Vec::new(),
                video_pieces: Vec::new(),
                audio_streams: Vec::new(),
                chapters: Vec::new(),
                duration: 1.0,
                estimated_bytes: 1,
                seek_to: None,
                warnings: Vec::new(),
                identity: false,
                audio_mix: None,
                masks: Vec::new(),
                overlays: Vec::new(),
            },
            dest_dir: None,
            temps: ledger,
        }
    }

    fn wait_for(what: impl Fn() -> bool) {
        let start = Instant::now();
        while !what() {
            assert!(start.elapsed() < Duration::from_secs(5), "timed out");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn slow(dir: &Path, ignore_cancel_for: Duration) -> (Arc<dyn Backend>, Arc<AtomicBool>) {
        let finish = Arc::new(AtomicBool::new(false));
        let backend = Arc::new(Slow {
            dir: dir.to_path_buf(),
            finish: finish.clone(),
            ignore_cancel_for,
        });
        (backend, finish)
    }

    #[test]
    fn dropping_a_running_job_stops_it_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let ledger_file = dir.path().join("state").join("ledger.json");
        let (backend, _) = slow(dir.path(), Duration::ZERO);
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let job = ExportJob::start(
            backend,
            request(dir.path(), TempLedger::new(ledger_file.clone())),
            move || {
                w.fetch_add(1, Ordering::Relaxed);
            },
        )
        .unwrap();
        wait_for(|| !job.temp_files().is_empty());
        let tmp = job.temp_files()[0].clone();
        assert!(tmp.exists());
        assert!(ledger_file.exists());
        drop(job);
        assert!(!tmp.exists());
        assert!(!ledger_file.exists());
        assert!(wakes.load(Ordering::Relaxed) >= 1);
    }

    #[test]
    fn a_finished_job_hands_its_result_once() {
        let dir = tempfile::tempdir().unwrap();
        let (backend, finish) = slow(dir.path(), Duration::ZERO);
        let mut job =
            ExportJob::start(backend, request(dir.path(), TempLedger::default()), || {}).unwrap();
        wait_for(|| job.fraction() > 0.0);
        assert!(job.take_result().is_none());
        finish.store(true, Ordering::Relaxed);
        wait_for(|| lock(&job.shared).result.is_some());
        let result = job.take_result().unwrap().unwrap();
        assert!(result.path.exists());
        assert!(job.take_result().is_none());
        // Dropping a finished job keeps its file.
        drop(job);
        assert!(result.path.exists());
    }

    #[test]
    fn cancel_ends_as_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let (backend, _) = slow(dir.path(), Duration::ZERO);
        let mut job =
            ExportJob::start(backend, request(dir.path(), TempLedger::default()), || {}).unwrap();
        wait_for(|| job.fraction() > 0.0);
        job.cancel();
        wait_for(|| lock(&job.shared).result.is_some());
        assert!(matches!(
            job.take_result(),
            Some(Err(ExportError::Cancelled))
        ));
        assert!(job.temp_files().is_empty());
    }

    #[test]
    fn a_worker_that_does_not_stop_in_time_leaves_its_file_on_the_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let ledger_file = dir.path().join("ledger.json");
        let (backend, _) = slow(dir.path(), Duration::from_millis(600));
        let mut job = ExportJob::start(
            backend,
            request(dir.path(), TempLedger::new(ledger_file.clone())),
            || {},
        )
        .unwrap();
        wait_for(|| !job.temp_files().is_empty());
        let tmp = job.temp_files()[0].clone();
        assert!(!job.stop(Duration::from_millis(50)));
        assert!(tmp.exists());
        assert!(ledger_file.exists());
        // It stops a little later after all.
        assert!(job.stop(Duration::from_secs(5)));
        assert!(!tmp.exists());
        assert!(!ledger_file.exists());
    }
}
