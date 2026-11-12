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
//! kind (`auto-copy`), whose frames every filter takes; it is put back when the graph goes (and
//! no video filter needs it either, `hwhold.rs`).
//! Clearing removes the tracks and selects the main video again (mpv leaves no video selected
//! when the graph goes).
//!
//! `lavfi-complex` is a global option that outlives the file: loading another file clears it
//! (see `Player::load`).

use super::hwhold::Holder;
use super::latest::Latest;
use crate::mpv::Mpv;
use serde::Deserialize;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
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

/// The thread that applies composites, started with the first one.
pub(super) struct Compositor {
    latest: Latest<Want>,
    /// A [`Want::Forget`] not done yet. Kept apart from the latest-wins slot, so a composite
    /// set right after a load (which takes the forget's place there) is applied after the
    /// forget, never with the old file's track ids.
    forget: Arc<AtomicBool>,
}

impl Compositor {
    /// `settled` says whether the last file asked for has loaded (or failed): until then the
    /// track list may still be the old file's.
    pub(super) fn start(
        mut holder: Holder,
        settled: Box<dyn Fn() -> bool + Send>,
    ) -> Option<Compositor> {
        let mut applied = Applied::default();
        let forget = Arc::new(AtomicBool::new(false));
        let pending = forget.clone();
        let latest = Latest::start("mpv-composite", move |want, newer| {
            if pending.swap(false, Ordering::SeqCst) {
                // The tracks went with the old file; only the global settings come back.
                let _ = holder.mpv().set_property("lavfi-complex", "");
                holder.set(false);
                applied = Applied::default();
            }
            match want {
                Want::Set(Some(c)) => apply(&mut holder, &mut applied, &c, &*settled, newer),
                Want::Set(None) => clear(&mut holder, &mut applied),
                Want::Forget => {}
            }
        })?;
        Some(Compositor { latest, forget })
    }

    pub(super) fn set(&self, c: Option<Composite>) {
        self.latest.send(Want::Set(c));
    }

    pub(super) fn forget(&self) {
        self.forget.store(true, Ordering::SeqCst);
        self.latest.send(Want::Forget);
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

fn apply(
    holder: &mut Holder,
    applied: &mut Applied,
    c: &Composite,
    settled: &dyn Fn() -> bool,
    newer: &dyn Fn() -> bool,
) {
    let mpv = holder.mpv();
    // The main video: known once the file is loaded (a file still loading has the old one's).
    let deadline = Instant::now() + TRACK_WAIT;
    let main = loop {
        if let Some(m) = applied
            .main
            .or_else(|| settled().then(|| main_track(mpv)).flatten())
        {
            break m;
        }
        if newer() || Instant::now() > deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    applied.main = Some(main);
    holder.set(true);
    let mpv = holder.mpv();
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

fn clear(holder: &mut Holder, applied: &mut Applied) {
    if applied.graph.is_empty() && applied.tracks.is_empty() && applied.main.is_none() {
        holder.set(false);
        return;
    }
    let mpv = holder.mpv();
    let _ = mpv.set_property("lavfi-complex", "");
    for (_, id) in applied.tracks.drain(..) {
        let _ = mpv.command("video-remove", &[&id.to_string()]);
    }
    let vid = applied
        .main
        .take()
        .map_or_else(|| "auto".to_string(), |m| m.to_string());
    let _ = mpv.set_property("vid", vid.as_str());
    holder.set(false);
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
