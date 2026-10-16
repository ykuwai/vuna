//! A picture made of the main video and more video tracks (mpv's `lavfi-complex`), for the video
//! editor's preview of videos placed over the picture.
//!
//! The editor hands over the extra tracks (files or `edl://` timelines lined up with the main
//! video) and a graph that names the main video `[main]`, track `k` `[ext<k>]` and its output
//! `[vo]`. Here, on a thread of its own (it waits for mpv), the tracks are added
//! (`video-add ... auto`, never selected by themselves), their ids read back from `track-list`,
//! the labels replaced by mpv's (`[vid<id>]`) and the graph set. Tracks that a newer graph no
//! longer needs are removed after it is set; a graph equal to the one set changes nothing.
//!
//! mpv's sound is untouched: the graph has no `[ao]`, so the audio track (or the editor's
//! external sound) plays as before. While a graph is set, hardware decoding is the copy-back
//! kind (`auto-copy`), whose frames every filter takes; it is put back when the graph goes.
//! Clearing removes the tracks and selects the main video again (mpv leaves no video selected
//! when the graph goes).
//!
//! `lavfi-complex` is a global option that outlives the file: loading another file clears it
//! (see `Player::load`).

use libmpv2::Mpv;
use serde::Deserialize;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How long an added track may take to appear.
const TRACK_WAIT: Duration = Duration::from_secs(8);

/// A graph over the main video and extra video tracks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Composite {
    /// Added as video tracks; the graph calls track `k` `[ext<k>]`.
    pub tracks: Vec<String>,
    /// The main video is `[main]`, the output `[vo]`.
    pub graph: String,
}

#[derive(Clone, Debug)]
enum Want {
    Set(Option<Composite>),
    /// A new file is loading: what was added belongs to the old one.
    Forget,
}

#[derive(Default)]
struct Queue {
    want: Option<Want>,
    stop: bool,
    /// Bumped on every request, so a slow step can give up for a newer one.
    generation: u64,
}

type Shared = Arc<(Mutex<Queue>, Condvar)>;

/// The thread that applies composites, started with the first one.
pub(super) struct Compositor {
    queue: Shared,
    worker: Option<JoinHandle<()>>,
}

impl Compositor {
    pub(super) fn start(mpv: Arc<Mpv>) -> Option<Compositor> {
        let queue: Shared = Arc::default();
        let q = queue.clone();
        let worker = std::thread::Builder::new()
            .name("mpv-composite".into())
            .spawn(move || run(&mpv, &q))
            .map_err(|e| tracing::warn!("composite thread not started: {e}"))
            .ok()?;
        Some(Compositor {
            queue,
            worker: Some(worker),
        })
    }

    fn ask(&self, want: Want) {
        let (lock, cv) = &*self.queue;
        let mut q = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        q.want = Some(want);
        q.generation += 1;
        cv.notify_all();
    }

    pub(super) fn set(&self, c: Option<Composite>) {
        self.ask(Want::Set(c));
    }

    pub(super) fn forget(&self) {
        self.ask(Want::Forget);
    }
}

impl Drop for Compositor {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.queue;
            let mut q = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            q.stop = true;
            cv.notify_all();
        }
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

/// What is set on the player now.
#[derive(Default)]
struct Applied {
    /// The tracks added, by what they were added from.
    tracks: Vec<(String, i64)>,
    /// The main video track (selected before the first graph).
    main: Option<i64>,
    graph: String,
    /// Hardware decoding as it was before the first graph.
    hwdec: Option<String>,
}

#[derive(Deserialize)]
struct RawTrack {
    id: i64,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    external: bool,
    #[serde(default)]
    selected: bool,
    #[serde(default)]
    albumart: bool,
    #[serde(rename = "external-filename")]
    external_filename: Option<String>,
}

fn tracks(mpv: &Mpv) -> Vec<RawTrack> {
    mpv.get_property::<String>("track-list")
        .ok()
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

/// The video track the graph is drawn over: the selected one of the file itself, else its first.
fn main_track(mpv: &Mpv) -> Option<i64> {
    let list = tracks(mpv);
    let own = |t: &&RawTrack| t.kind == "video" && !t.external && !t.albumart;
    list.iter()
        .filter(own)
        .find(|t| t.selected)
        .or_else(|| list.iter().find(own))
        .map(|t| t.id)
}

/// The graph with mpv's track labels.
pub(super) fn labelled(graph: &str, main: i64, ids: &[i64]) -> String {
    let mut g = graph.replace("[main]", &format!("[vid{main}]"));
    for (k, id) in ids.iter().enumerate() {
        g = g.replace(&format!("[ext{k}]"), &format!("[vid{id}]"));
    }
    g
}

fn run(mpv: &Mpv, queue: &Shared) {
    let mut applied = Applied::default();
    loop {
        let (want, generation) = {
            let (lock, cv) = &**queue;
            let mut q = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while q.want.is_none() && !q.stop {
                q = cv
                    .wait(q)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            if q.stop {
                break;
            }
            (q.want.take(), q.generation)
        };
        let newer = || {
            let (lock, _) = &**queue;
            let q = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            q.stop || q.generation != generation
        };
        match want {
            Some(Want::Set(Some(c))) => apply(mpv, &mut applied, &c, &newer),
            Some(Want::Set(None)) => clear(mpv, &mut applied),
            Some(Want::Forget) => {
                // The tracks went with the old file; only the global settings come back.
                let _ = mpv.set_property("lavfi-complex", "");
                if let Some(h) = applied.hwdec.take() {
                    let _ = mpv.set_property("hwdec", h.as_str());
                }
                applied = Applied::default();
            }
            None => {}
        }
    }
}

fn apply(mpv: &Mpv, applied: &mut Applied, c: &Composite, newer: &dyn Fn() -> bool) {
    // The main video: known once the file is loaded.
    let deadline = Instant::now() + TRACK_WAIT;
    let main = loop {
        if let Some(m) = applied.main.or_else(|| main_track(mpv)) {
            break m;
        }
        if newer() || Instant::now() > deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    applied.main = Some(main);
    if applied.hwdec.is_none() {
        let now = mpv
            .get_property::<String>("hwdec")
            .unwrap_or_else(|_| "no".into());
        if now != "no" {
            let _ = mpv.set_property("hwdec", "auto-copy");
        }
        applied.hwdec = Some(now);
    }
    // The tracks the graph needs: those added already, and new ones.
    let mut ids: Vec<i64> = Vec::with_capacity(c.tracks.len());
    for url in &c.tracks {
        if let Some((_, id)) = applied.tracks.iter().find(|(u, _)| u == url) {
            ids.push(*id);
            continue;
        }
        let before: Vec<i64> = tracks(mpv).iter().map(|t| t.id).collect();
        if let Err(e) = mpv.command("video-add", &[url.as_str(), "auto"]) {
            tracing::warn!("video-add {url}: {e}");
            return;
        }
        let deadline = Instant::now() + TRACK_WAIT;
        let id = loop {
            let list = tracks(mpv);
            let found = list
                .iter()
                .filter(|t| t.kind == "video" && t.external)
                .find(|t| t.external_filename.as_deref() == Some(url.as_str()))
                .or_else(|| {
                    list.iter()
                        .find(|t| t.kind == "video" && t.external && !before.contains(&t.id))
                })
                .map(|t| t.id);
            if let Some(id) = found {
                break id;
            }
            // Not given up for a newer request: an added track must be known to be removed.
            if Instant::now() > deadline {
                tracing::warn!("the track {url} did not appear");
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        applied.tracks.push((url.clone(), id));
        ids.push(id);
    }
    let graph = labelled(&c.graph, main, &ids);
    if graph != applied.graph {
        match mpv.set_property("lavfi-complex", graph.as_str()) {
            Ok(()) => applied.graph = graph,
            Err(e) => {
                tracing::warn!("lavfi-complex not set ({e}): {graph}");
                let _ = mpv.set_property("lavfi-complex", "");
                applied.graph.clear();
            }
        }
    }
    // Tracks no graph uses any more.
    let stale: Vec<i64> = applied
        .tracks
        .iter()
        .filter(|(u, _)| !c.tracks.contains(u))
        .map(|(_, id)| *id)
        .collect();
    for id in stale {
        let _ = mpv.command("video-remove", &[&id.to_string()]);
    }
    applied.tracks.retain(|(u, _)| c.tracks.contains(u));
}

fn clear(mpv: &Mpv, applied: &mut Applied) {
    if applied.graph.is_empty() && applied.tracks.is_empty() && applied.hwdec.is_none() {
        return;
    }
    let _ = mpv.set_property("lavfi-complex", "");
    for (_, id) in applied.tracks.drain(..) {
        let _ = mpv.command("video-remove", &[&id.to_string()]);
    }
    let vid = applied
        .main
        .take()
        .map_or_else(|| "auto".to_string(), |m| m.to_string());
    let _ = mpv.set_property("vid", vid.as_str());
    if let Some(h) = applied.hwdec.take() {
        let _ = mpv.set_property("hwdec", h.as_str());
    }
    applied.graph.clear();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_become_mpvs_track_names() {
        let g = "[ext1]scale=2:2[b];[ext0]null[a];[main][a]overlay[m];[m][b]overlay[vo];[ext10]nullsink";
        let ids: Vec<i64> = (2..13).collect();
        assert_eq!(
            labelled(g, 1, &ids),
            "[vid3]scale=2:2[b];[vid2]null[a];[vid1][a]overlay[m];[m][b]overlay[vo];[vid12]nullsink"
        );
    }
}
