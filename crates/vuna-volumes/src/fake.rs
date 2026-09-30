//! A scriptable [`VolumeSource`] for tests, here and in the app.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::diff::normalize;
use crate::source::{Latch, lock};
use crate::{EjectError, VolumeId, VolumeInfo, VolumeSource, Waker};

struct State {
    volumes: Vec<VolumeInfo>,
    eject_results: HashMap<VolumeId, Result<(), EjectError>>,
    default_eject: Option<Result<(), EjectError>>,
    eject_delay: Duration,
    ejected: Vec<VolumeId>,
    snapshots: usize,
    poll_interval: Duration,
    remove_on_eject: bool,
}

/// A [`VolumeSource`] driven by the test.
///
/// It is a handle: clone it, give one clone to a [`Monitor`](crate::Monitor) and keep the other to
/// script volumes and eject results while the monitor runs. Changing the volumes does not wake the
/// monitor by itself, exactly like a real OS whose change notification has not arrived; call
/// [`wake`](Self::wake) (or [`Monitor::rescan`](crate::Monitor::rescan)) for that.
#[derive(Clone)]
pub struct FakeSource {
    state: Arc<Mutex<State>>,
    latch: Arc<Latch>,
}

impl Default for FakeSource {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeSource {
    /// A source with no volumes. Ejecting a volume that is not listed fails with
    /// [`EjectError::Gone`]; a listed volume ejects successfully and disappears.
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                volumes: Vec::new(),
                eject_results: HashMap::new(),
                default_eject: None,
                eject_delay: Duration::ZERO,
                ejected: Vec::new(),
                snapshots: 0,
                poll_interval: Duration::from_secs(30),
                remove_on_eject: true,
            })),
            latch: Arc::new(Latch::default()),
        }
    }

    /// A source that starts with these volumes.
    pub fn with_volumes(volumes: Vec<VolumeInfo>) -> Self {
        let s = Self::new();
        s.set_volumes(volumes);
        s
    }

    /// Replaces the list of volumes.
    pub fn set_volumes(&self, volumes: Vec<VolumeInfo>) {
        lock(&self.state).volumes = volumes;
    }

    /// Adds a volume, or replaces the one with the same identity.
    pub fn add(&self, volume: VolumeInfo) {
        let mut st = lock(&self.state);
        st.volumes.retain(|v| v.id != volume.id);
        st.volumes.push(volume);
    }

    /// Removes a volume, as if it was unplugged.
    pub fn remove(&self, id: &VolumeId) {
        lock(&self.state).volumes.retain(|v| &v.id != id);
    }

    /// Makes the next [`wait`](VolumeSource::wait) return (or the current one, if it is blocked).
    pub fn wake(&self) {
        self.latch.set();
    }

    /// The result of ejecting this volume from now on.
    pub fn set_eject_result(&self, id: &VolumeId, result: Result<(), EjectError>) {
        lock(&self.state).eject_results.insert(id.clone(), result);
    }

    /// The result of ejecting any volume without its own scripted result.
    pub fn set_default_eject_result(&self, result: Result<(), EjectError>) {
        lock(&self.state).default_eject = Some(result);
    }

    /// How long an eject blocks before it returns, to test slow ejects and the timeout.
    pub fn set_eject_delay(&self, delay: Duration) {
        lock(&self.state).eject_delay = delay;
    }

    /// Whether a successful eject removes the volume from the list (the default) and wakes the
    /// monitor.
    pub fn set_remove_on_eject(&self, remove: bool) {
        lock(&self.state).remove_on_eject = remove;
    }

    /// The safety-net interval this source reports.
    pub fn set_poll_interval(&self, interval: Duration) {
        lock(&self.state).poll_interval = interval;
    }

    /// The identities passed to `eject`, in order.
    pub fn ejected(&self) -> Vec<VolumeId> {
        lock(&self.state).ejected.clone()
    }

    /// How many snapshots were taken.
    pub fn snapshot_count(&self) -> usize {
        lock(&self.state).snapshots
    }
}

impl VolumeSource for FakeSource {
    fn snapshot(&mut self) -> Vec<VolumeInfo> {
        let mut st = lock(&self.state);
        st.snapshots += 1;
        normalize(st.volumes.clone())
    }

    fn wait(&mut self, timeout: Duration) {
        self.latch.wait(timeout);
    }

    fn eject(&self, id: &VolumeId) -> Result<(), EjectError> {
        let delay = lock(&self.state).eject_delay;
        if !delay.is_zero() {
            std::thread::sleep(delay);
        }
        let mut st = lock(&self.state);
        st.ejected.push(id.clone());
        let listed = st.volumes.iter().any(|v| &v.id == id);
        let result = match st.eject_results.get(id).or(st.default_eject.as_ref()) {
            Some(r) => r.clone(),
            None if listed => Ok(()),
            None => Err(EjectError::Gone),
        };
        if result.is_ok() && st.remove_on_eject {
            st.volumes.retain(|v| &v.id != id);
            drop(st);
            self.latch.set();
        }
        result
    }

    fn waker(&self) -> Waker {
        let latch = Arc::clone(&self.latch);
        Waker::new(move || latch.set())
    }

    fn poll_interval(&self) -> Duration {
        lock(&self.state).poll_interval
    }
}
