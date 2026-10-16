//! What masks and videos over the picture share in the window (videolanes.slint): a bar on a
//! lane, a box over the picture, and what the window last got of them.

use crate::{LaneBar, PictureBox};
use slint::{ModelRc, VecModel};
use vuna_videoedit::MediaIndex;
use vuna_videoedit::mask::{Picture, Rect};

/// The picture the player's filters get, and the shown picture's width over height.
pub(super) fn picture_of(index: &MediaIndex) -> Option<(Picture, f64)> {
    let v = index.main_video()?;
    let pic = Picture::coded(&index.streams[v]);
    let (w, h) = pic.display_size();
    (w > 0 && h > 0).then(|| (pic, f64::from(w) / f64::from(h)))
}

/// A bar from `start` to `end` on `lane`, with its motion points at `keys`.
pub(super) fn bar(
    id: u64,
    lane: u32,
    (start, end): (f64, f64),
    selected: bool,
    keys: impl IntoIterator<Item = f64>,
) -> LaneBar {
    let keys: Vec<f32> = keys.into_iter().map(|t| t as f32).collect();
    LaneBar {
        id: id as i32,
        lane: lane as i32,
        start: start as f32,
        end: end as f32,
        selected,
        keys: ModelRc::new(VecModel::from(keys)),
        ..LaneBar::default()
    }
}

/// A box over the picture at `r`; `radius` is a fraction of its shorter side.
pub(super) fn picture_box(id: u64, r: Rect, selected: bool, radius: f64) -> PictureBox {
    PictureBox {
        id: id as i32,
        x: r.x as f32,
        y: r.y as f32,
        w: r.w as f32,
        h: r.h as f32,
        selected,
        radius: radius as f32,
        ..PictureBox::default()
    }
}

/// What the window last got of one kind: the version of its bars, and its boxes.
#[derive(Default)]
pub(super) struct Shown {
    bars: Option<u64>,
    boxes: Vec<PictureBox>,
}

impl Shown {
    /// Whether the bars of `version` are new to the window; they count as given from now on.
    pub fn bars_new(&mut self, version: u64) -> bool {
        let new = self.bars != Some(version);
        self.bars = Some(version);
        new
    }

    /// Gives the window `boxes` when they differ from what it has.
    pub fn boxes(&mut self, boxes: Vec<PictureBox>, set: impl FnOnce(ModelRc<PictureBox>)) {
        if boxes != self.boxes {
            set(ModelRc::new(VecModel::from(boxes.clone())));
            self.boxes = boxes;
        }
    }

    /// The window was cleared (another tab, the editor closed): everything goes to it again.
    pub fn forget(&mut self) {
        *self = Shown::default();
    }
}
