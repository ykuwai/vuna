//! Pure logic behind the monitor: diffing two snapshots, making identities unique, the debounce
//! rule and the idle back-off. Nothing here reads a clock or touches the OS.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::{VolumeEvent, VolumeId, VolumeInfo};

/// 64 bit FNV-1a. Used instead of `DefaultHasher` because its output is specified and never
/// changes with the Rust version, and identities are stored on disk by the app.
pub(crate) struct Fnv1a(u64);

impl Fnv1a {
    pub(crate) fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 ^= u64::from(*b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    pub(crate) fn finish(&self) -> u64 {
        self.0
    }
}

/// Sorts a snapshot by mount path and makes every identity unique.
///
/// Two volumes can legitimately share an identity, for example a cloned stick with the same FAT
/// serial number. The first one by mount path keeps the identity; the others get `#2`, `#3` and so
/// on, so the result is deterministic and no volume silently disappears. Sources call this on
/// their result and the monitor calls it again as a guard; it is idempotent.
pub fn normalize(mut volumes: Vec<VolumeInfo>) -> Vec<VolumeInfo> {
    volumes.sort_by(|a, b| a.mount_path.cmp(&b.mount_path));
    let mut seen: HashMap<String, usize> = HashMap::new();
    for v in &mut volumes {
        let count = seen.entry(v.id.as_str().to_owned()).or_insert(0);
        *count += 1;
        if *count > 1 {
            v.id = VolumeId::new(format!("{}#{}", v.id.as_str(), count));
        }
    }
    volumes
}

/// The events that turn `prev` into `cur`. Removals come first, then additions and changes in the
/// order of `cur`. Both lists must have unique identities (see [`normalize`]).
pub fn diff(prev: &[VolumeInfo], cur: &[VolumeInfo]) -> Vec<VolumeEvent> {
    let old: HashMap<&VolumeId, &VolumeInfo> = prev.iter().map(|v| (&v.id, v)).collect();
    let new: HashMap<&VolumeId, &VolumeInfo> = cur.iter().map(|v| (&v.id, v)).collect();
    let mut events = Vec::new();
    for v in prev {
        if !new.contains_key(&v.id) {
            events.push(VolumeEvent::Removed(v.id.clone()));
        }
    }
    for v in cur {
        match old.get(&v.id) {
            None => events.push(VolumeEvent::Added(v.clone())),
            Some(o) if *o != v => events.push(VolumeEvent::Changed(v.clone())),
            Some(_) => {}
        }
    }
    events
}

/// The trailing-edge debounce with a hard cap: an update is due once nothing changed for `quiet`,
/// or once `max` has passed since the first change of the burst, whichever comes first. The cap
/// keeps a flapping device from starving the UI.
#[derive(Debug)]
pub(crate) struct Debouncer {
    quiet: Duration,
    max: Duration,
    first: Option<Instant>,
    last: Option<Instant>,
}

impl Debouncer {
    pub(crate) fn new(quiet: Duration, max: Duration) -> Self {
        Self {
            quiet,
            max,
            first: None,
            last: None,
        }
    }

    /// Records that the snapshot changed at `now`.
    pub(crate) fn note_change(&mut self, now: Instant) {
        self.first.get_or_insert(now);
        self.last = Some(now);
    }

    /// Whether a burst is in progress.
    pub(crate) fn pending(&self) -> bool {
        self.first.is_some()
    }

    /// When the update becomes due, or `None` when nothing is pending.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        let (first, last) = (self.first?, self.last?);
        Some((last + self.quiet).min(first + self.max))
    }

    /// Whether the update is due at `now`.
    pub(crate) fn due(&self, now: Instant) -> bool {
        self.deadline().is_some_and(|d| now >= d)
    }

    /// Ends the burst.
    pub(crate) fn reset(&mut self) {
        self.first = None;
        self.last = None;
    }
}

/// The idle back-off for the slow fallback poll. The interval doubles after every fallback
/// snapshot that found nothing new, up to `cap`, and starts over at `base` on any change.
pub(crate) fn backoff(base: Duration, stable_polls: u32, cap: Duration) -> Duration {
    let factor = 1u32.checked_shl(stable_polls.min(16)).unwrap_or(u32::MAX);
    base.saturating_mul(factor).min(cap).max(base.min(cap))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DeviceKind;
    use std::path::PathBuf;

    pub(crate) fn vol(id: &str, mount: &str) -> VolumeInfo {
        VolumeInfo {
            id: VolumeId::new(id),
            label: id.to_owned(),
            capacity: Some(1000),
            mount_path: PathBuf::from(mount),
            fs: None,
            kind: DeviceKind::Usb,
            ejectable: true,
            read_only: false,
        }
    }

    #[test]
    fn fnv_matches_reference_values() {
        // Published FNV-1a 64 test vectors.
        let mut h = Fnv1a::new();
        assert_eq!(h.finish(), 0xcbf2_9ce4_8422_2325);
        h.write(b"a");
        assert_eq!(h.finish(), 0xaf63_dc4c_8601_ec8c);
        let mut h = Fnv1a::new();
        h.write(b"foobar");
        assert_eq!(h.finish(), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn hash_identity_is_stable_and_sensitive() {
        let a = VolumeId::from_hash("/dev/sdb1", "USB", Some(64));
        assert_eq!(a, VolumeId::from_hash("/dev/sdb1", "USB", Some(64)));
        assert_ne!(a, VolumeId::from_hash("/dev/sdb1", "USB", Some(65)));
        assert_ne!(a, VolumeId::from_hash("/dev/sdb1", "USB2", Some(64)));
        assert!(a.as_str().starts_with("hash:"));
    }

    #[test]
    fn uuid_and_guid_are_case_folded() {
        assert_eq!(
            VolumeId::from_uuid("ab12-cd34"),
            VolumeId::from_uuid("AB12-CD34")
        );
        assert_eq!(VolumeId::from_guid("{ABC}"), VolumeId::from_guid("{abc}"));
    }

    #[test]
    fn diff_reports_added_changed_removed() {
        let a = vol("a", "/m/a");
        let b = vol("b", "/m/b");
        let mut b2 = b.clone();
        b2.label = "renamed".into();
        let c = vol("c", "/m/c");
        let events = diff(&[a.clone(), b.clone()], &[b2.clone(), c.clone()]);
        assert_eq!(
            events,
            vec![
                VolumeEvent::Removed(a.id.clone()),
                VolumeEvent::Changed(b2),
                VolumeEvent::Added(c),
            ]
        );
        assert!(diff(std::slice::from_ref(&a), std::slice::from_ref(&a)).is_empty());
        assert!(diff(&[], &[]).is_empty());
    }

    #[test]
    fn normalize_keeps_clones_apart_deterministically() {
        let out = normalize(vec![
            vol("x", "/m/z"),
            vol("x", "/m/a"),
            vol("y", "/m/b"),
            vol("x", "/m/m"),
        ]);
        let ids: Vec<_> = out
            .iter()
            .map(|v| (v.mount_path.to_str().unwrap(), v.id.as_str()))
            .collect();
        assert_eq!(
            ids,
            vec![
                ("/m/a", "x"),
                ("/m/b", "y"),
                ("/m/m", "x#2"),
                ("/m/z", "x#3")
            ]
        );
        // Idempotent.
        assert_eq!(normalize(out.clone()), out);
    }

    #[test]
    fn debouncer_waits_for_quiet_and_respects_the_cap() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut d = Debouncer::new(ms(300), ms(1000));
        assert!(!d.pending() && d.deadline().is_none() && !d.due(t0));
        d.note_change(t0);
        assert_eq!(d.deadline(), Some(t0 + ms(300)));
        assert!(!d.due(t0 + ms(299)));
        // More changes push the quiet deadline out.
        d.note_change(t0 + ms(200));
        d.note_change(t0 + ms(400));
        assert_eq!(d.deadline(), Some(t0 + ms(700)));
        // A steady flap hits the cap measured from the first change.
        d.note_change(t0 + ms(600));
        d.note_change(t0 + ms(800));
        d.note_change(t0 + ms(950));
        assert_eq!(d.deadline(), Some(t0 + ms(1000)));
        assert!(d.due(t0 + ms(1000)));
        d.reset();
        assert!(!d.pending());
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let s = Duration::from_secs;
        assert_eq!(backoff(s(5), 0, s(60)), s(5));
        assert_eq!(backoff(s(5), 1, s(60)), s(10));
        assert_eq!(backoff(s(5), 3, s(60)), s(40));
        assert_eq!(backoff(s(5), 4, s(60)), s(60));
        assert_eq!(backoff(s(5), 100, s(60)), s(60));
        assert_eq!(backoff(s(30), 1, s(60)), s(60));
        // A base above the cap is never lowered below the cap by mistake.
        assert_eq!(backoff(s(90), 0, s(60)), s(60));
    }
}
