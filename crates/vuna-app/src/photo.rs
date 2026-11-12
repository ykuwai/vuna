//! Photos in the browse pages (D-111, D-112): what a photo card knows, how a folder is read for
//! photos, the scan that fills the library's `image_scan` table, the thumbnails and the window
//! math of the grid that only builds the cards on screen. Opening a photo is a later phase; here
//! photos are listed, ordered and shown.
//!
//! Everything in the submodules that decides something is a pure function with a test; the
//! threads only carry them out.

pub mod glide;
pub mod grid;
pub mod justified;
pub mod scan;
pub mod thumbs;

use crate::home::VideoEntry;
use std::ops::Range;
use std::path::Path;

/// How many thumbnails of one removable volume a request asks for (D-084). The page asks again as
/// it is scrolled, so the ones in view are always made.
pub const DEVICE_THUMBS: usize = 60;

/// How many cards of the rest of the folder are made into the disk cache, after the ones in view
/// and the ones near them.
pub const WARM_CAP: usize = 600;

/// What may be read: the volume gate of D-084, as the caller answers it.
pub struct Gate<'a> {
    /// A file that may be read at all (a removable volume only for the page the user opened or
    /// a saved folder).
    pub allowed: &'a dyn Fn(&Path) -> bool,
    /// A file on a removable volume.
    pub removable: &'a dyn Fn(&Path) -> bool,
    /// The window already holds the real picture of this one: nothing is asked for it.
    pub held: &'a dyn Fn(&Path) -> bool,
    /// The long side of the thumbnails to make (`thumbs::edge_for` the row size).
    pub edge: u32,
}

/// What `plan_requests` decided.
#[derive(Debug, Default)]
pub struct Plan {
    /// The thumbnails to make, in order.
    pub requests: Vec<thumbs::Request>,
    /// The photos in view and near them, whether or not anything is asked for them: the window
    /// keeps their pictures for last when it has to let some go.
    pub keep: Vec<std::path::PathBuf>,
}

/// The thumbnails to ask for while `visible` (indices into `list`) is on screen, in the order to
/// make them: the cards in view, then the ones near them (two screens each way), then the rest
/// of the folder into the disk cache. Only photos are asked for. What the gate refuses is left
/// out, and on a removable volume only the cards in view and near them are made, at most
/// [`DEVICE_THUMBS`] a request: a camera card of thousands is read as it is scrolled, not all at
/// once. A picture the window already holds is not asked for again (scrolling by a row does not
/// read and decode the twenty on screen once more).
#[cfg(test)]
pub fn plan_requests(list: &[VideoEntry], visible: Range<usize>, gate: &Gate<'_>) -> Plan {
    plan_requests_warming(list, visible, gate, WARM_CAP)
}

/// [`plan_requests`] with the number of cards of the rest of the folder that are made into the
/// disk cache (0 while a list is still being read: it changes under the plan).
pub fn plan_requests_warming(
    list: &[VideoEntry],
    visible: Range<usize>,
    gate: &Gate<'_>,
    warm: usize,
) -> Plan {
    use grid::{Tier, priorities};
    let near = (visible.len() * 2).max(12);
    let mut on_device = 0;
    let mut plan = Plan::default();
    for (i, tier) in priorities(list.len(), visible, near, warm) {
        let e = &list[i];
        if e.kind != EntryKind::Photo {
            continue;
        }
        if tier != Tier::Rest {
            plan.keep.push(e.path.clone());
        }
        if !(gate.allowed)(&e.path) || (gate.held)(&e.path) {
            continue;
        }
        if (gate.removable)(&e.path) {
            if tier == Tier::Rest || on_device >= DEVICE_THUMBS {
                continue;
            }
            on_device += 1;
        }
        plan.requests.push(thumbs::Request {
            path: e.path.clone(),
            size: e.photo.size,
            mtime: e.photo.mtime(),
            // What is only made for the cache is kept at the usual size: a large one is made
            // when the card comes into view.
            edge: if tier == Tier::Rest {
                thumbs::LONG_EDGE
            } else {
                gate.edge
            },
            show: tier != Tier::Rest,
        });
    }
    plan
}

/// What an entry of a page's list is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EntryKind {
    #[default]
    Video,
    Photo,
    /// A song or spoken audio on a folder page (D-083): played in the music player, its picture
    /// the cover (see `music::cards`).
    Audio,
}

/// What is known of a photo without opening it for display: the file as the folder listing saw
/// it, and what the library's `image_scan` row says if it is valid for that file.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PhotoFacts {
    /// Size and modification time (ns since the epoch) at the listing: a row of `image_scan`
    /// is valid for the file only while both match, and the thumbnail's cache name uses them.
    pub size: u64,
    pub mtime_ns: i64,
    /// The size once the orientation is applied; 0 until scanned (or when the file cannot be
    /// read as a picture).
    pub width: u32,
    pub height: u32,
    /// When it was taken, unix seconds, if the file says.
    pub taken: Option<i64>,
    pub animated: bool,
    /// The library holds a valid row for the file.
    pub scanned: bool,
}

impl PhotoFacts {
    /// The facts a listing alone gives.
    pub fn listed(size: u64, mtime_ns: i64) -> Self {
        PhotoFacts {
            size,
            mtime_ns,
            ..Self::default()
        }
    }

    /// The file's modification time as the thumbnail cache names it.
    pub fn mtime(&self) -> std::time::SystemTime {
        let ns = self.mtime_ns;
        if ns >= 0 {
            std::time::UNIX_EPOCH + std::time::Duration::from_nanos(ns as u64)
        } else {
            std::time::UNIX_EPOCH - std::time::Duration::from_nanos(ns.unsigned_abs())
        }
    }
}

/// The small label on a photo card: the format where it is worth saying (an animation, a phone's
/// HEIC), nothing for the plain JPEG and PNG that most photos are. It goes by the file name, so
/// the card has it before anything is scanned.
pub fn badge_label(path: &Path, animated: bool) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "gif" => "GIF",
        "heic" | "heif" | "hif" => "HEIC",
        "webp" if animated => "WebP",
        "png" if animated => "APNG",
        _ => "",
    }
}

/// The upper case extension a photo card without a picture shows in its place (a file that
/// could not be read as a picture, or one whose thumbnail is still being made).
pub fn extension_label(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_uppercase()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn entry(name: &str, kind: EntryKind) -> VideoEntry {
        VideoEntry {
            kind,
            photo: PhotoFacts::listed(10, 5),
            ..VideoEntry::bare(Path::new(name))
        }
    }

    fn paths(plan: &[thumbs::Request]) -> Vec<String> {
        plan.iter()
            .map(|r| r.path.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn the_plan_asks_for_photos_only_in_view_first_and_the_rest_for_the_cache() {
        let mut list: Vec<VideoEntry> = (0..30)
            .map(|i| entry(&format!("/f/p{i:02}.jpg"), EntryKind::Photo))
            .collect();
        // A video among them is not a photo: no thumbnail request.
        list[11] = entry("/f/clip.mp4", EntryKind::Video);
        let allowed = |_: &Path| true;
        let removable = |_: &Path| false;
        let held = |_: &Path| false;
        let gate = Gate {
            allowed: &allowed,
            removable: &removable,
            held: &held,
            edge: thumbs::LONG_EDGE,
        };
        let plan = plan_requests(&list, 10..14, &gate).requests;
        let names = paths(&plan);
        // The visible ones first, in order, wanted on screen.
        assert_eq!(&names[..3], ["/f/p10.jpg", "/f/p12.jpg", "/f/p13.jpg"]);
        assert!(plan[..3].iter().all(|r| r.show));
        assert!(!names.contains(&"/f/clip.mp4".to_owned()));
        // The sizes and times are the listing's, for the cache name.
        assert_eq!(plan[0].size, 10);
        assert_eq!(plan[0].mtime, PhotoFacts::listed(10, 5).mtime());
        // Every photo is in the plan once; those beyond the near ones are only for the cache.
        assert_eq!(plan.len(), 29);
        assert!(plan.iter().any(|r| !r.show));
        let mut sorted = names.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), names.len());
    }

    #[test]
    fn a_removable_volume_is_read_for_the_cards_in_view_and_near_them_only() {
        let list: Vec<VideoEntry> = (0..400)
            .map(|i| entry(&format!("/card/IMG_{i:04}.JPG"), EntryKind::Photo))
            .collect();
        let allowed = |_: &Path| true;
        let removable = |p: &Path| p.starts_with("/card");
        let held = |_: &Path| false;
        let gate = Gate {
            allowed: &allowed,
            removable: &removable,
            held: &held,
            edge: thumbs::LONG_EDGE,
        };
        let plan = plan_requests(&list, 100..120, &gate).requests;
        // At most 60 a request, all of them wanted on screen (none only for the cache), the
        // ones in view first.
        assert_eq!(plan.len(), DEVICE_THUMBS);
        assert!(plan.iter().all(|r| r.show));
        assert_eq!(plan[0].path, Path::new("/card/IMG_0100.JPG"));
        // Scrolling on asks again for the cards now in view.
        let later = plan_requests(&list, 300..320, &gate).requests;
        assert_eq!(later[0].path, Path::new("/card/IMG_0300.JPG"));
        assert_eq!(later.len(), DEVICE_THUMBS);
    }

    #[test]
    fn the_cards_in_view_ask_for_the_size_the_rows_need_and_the_rest_only_for_the_cache() {
        let list: Vec<VideoEntry> = (0..60)
            .map(|i| entry(&format!("/f/p{i:02}.jpg"), EntryKind::Photo))
            .collect();
        let allowed = |_: &Path| true;
        let removable = |_: &Path| false;
        let held = |_: &Path| false;
        let gate = Gate {
            allowed: &allowed,
            removable: &removable,
            held: &held,
            edge: thumbs::LONG_EDGE_LARGE,
        };
        let plan = plan_requests(&list, 0..4, &gate).requests;
        assert!(plan.iter().any(|r| r.show) && plan.iter().any(|r| !r.show));
        for r in &plan {
            let want = if r.show {
                thumbs::LONG_EDGE_LARGE
            } else {
                thumbs::LONG_EDGE
            };
            assert_eq!(r.edge, want, "{}", r.path.display());
        }
    }

    #[test]
    fn what_the_volume_gate_refuses_is_not_asked_for() {
        let list: Vec<VideoEntry> = (0..6)
            .map(|i| entry(&format!("/x/p{i}.jpg"), EntryKind::Photo))
            .collect();
        let allowed = |p: &Path| !p.ends_with("p1.jpg");
        let removable = |_: &Path| false;
        let held = |_: &Path| false;
        let gate = Gate {
            allowed: &allowed,
            removable: &removable,
            held: &held,
            edge: thumbs::LONG_EDGE,
        };
        let plan = plan_requests(&list, 0..3, &gate).requests;
        assert!(!paths(&plan).contains(&"/x/p1.jpg".to_owned()));
        assert_eq!(plan.len(), 5);
        // Nothing in the list, nothing to ask.
        assert!(plan_requests(&[], 0..0, &gate).requests.is_empty());
    }

    #[test]
    fn a_picture_the_window_holds_is_not_asked_for_again_but_is_kept() {
        let list: Vec<VideoEntry> = (0..40)
            .map(|i| entry(&format!("/f/p{i:02}.jpg"), EntryKind::Photo))
            .collect();
        let allowed = |_: &Path| true;
        let removable = |_: &Path| false;
        // The first twenty are held already.
        let held = |p: &Path| p < Path::new("/f/p20.jpg");
        let gate = Gate {
            allowed: &allowed,
            removable: &removable,
            held: &held,
            edge: thumbs::LONG_EDGE,
        };
        let plan = plan_requests(&list, 5..10, &gate);
        let asked = paths(&plan.requests);
        assert!(
            plan.requests
                .iter()
                .all(|r| r.path.as_path() >= Path::new("/f/p20.jpg"))
        );
        assert_eq!(asked[0], "/f/p20.jpg");
        // Everything in view and near it is kept, held or not, and nothing past the near ones.
        assert!(plan.keep.contains(&PathBuf::from("/f/p05.jpg")));
        assert!(plan.keep.contains(&PathBuf::from("/f/p09.jpg")));
        assert!(plan.keep.contains(&PathBuf::from("/f/p20.jpg")));
        assert!(plan.keep.len() < 40);
        assert!(plan.requests.iter().any(|r| !r.show));
    }

    #[test]
    fn badges_say_what_is_worth_saying() {
        let b = |name: &str, animated| badge_label(Path::new(name), animated);
        assert_eq!(b("a.gif", false), "GIF");
        assert_eq!(b("a.GIF", true), "GIF");
        assert_eq!(b("IMG_1.HEIC", false), "HEIC");
        assert_eq!(b("a.heif", false), "HEIC");
        assert_eq!(b("a.hif", false), "HEIC");
        assert_eq!(b("a.webp", true), "WebP");
        assert_eq!(b("a.webp", false), "");
        assert_eq!(b("a.png", true), "APNG");
        assert_eq!(b("a.png", false), "");
        assert_eq!(b("a.jpg", true), "");
        assert_eq!(b("noext", false), "");
    }

    #[test]
    fn the_extension_label_is_upper_case() {
        assert_eq!(extension_label(Path::new("/x/a.jpeg")), "JPEG");
        assert_eq!(extension_label(Path::new("/x/a")), "");
    }

    #[test]
    fn the_modification_time_survives_the_nanosecond_number() {
        let t = std::time::UNIX_EPOCH + std::time::Duration::new(1_700_000_000, 123_456_789);
        let ns = vuna_library_ns(t);
        let facts = PhotoFacts::listed(10, ns);
        assert_eq!(facts.mtime(), t);
        let before = std::time::UNIX_EPOCH - std::time::Duration::new(5, 500);
        assert_eq!(
            PhotoFacts::listed(1, vuna_library_ns(before)).mtime(),
            before
        );
    }

    /// The number the library stores, from a time (what `vuna_library::mtime_ns` computes from a
    /// file's metadata).
    fn vuna_library_ns(t: std::time::SystemTime) -> i64 {
        match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => d.as_nanos() as i64,
            Err(e) => -(e.duration().as_nanos() as i64),
        }
    }
}
