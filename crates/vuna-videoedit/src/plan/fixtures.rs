//! A synthetic H.264 like file for the planner's tests: 29.97 fps video with closed GOPs of 2 s
//! and two B frames, and AAC sound.

use crate::index::{MediaIndex, Packet, StreamInfo, StreamKind};
use crate::time::TimeBase;

pub(crate) const VTB: TimeBase = TimeBase { num: 1, den: 30000 };
pub(crate) const ATB: TimeBase = TimeBase { num: 1, den: 48000 };
pub(crate) const FD: i64 = 1001;
/// Frames per GOP: a keyframe every 2 s at 29.97 fps.
pub(crate) const GOP: usize = 60;

/// An H.264 like video: display order frames, key frames every `gop`, `nb` B frames
/// between anchors, decode order with a B frame delay (negative dts like an MP4 edit list).
pub(crate) struct V {
    pub frames: usize,
    pub gop: usize,
    pub nb: usize,
    pub open: bool,
    pub off: i64,
    pub vfr: bool,
}

impl V {
    pub fn closed(frames: usize) -> V {
        V {
            frames,
            gop: 30,
            nb: 2,
            open: false,
            off: 0,
            vfr: false,
        }
    }

    fn pts(&self, d: usize) -> i64 {
        let jitter = if self.vfr {
            (((d * 37) % 11) as i64 - 5) * FD / 20
        } else {
            0
        };
        self.off + d as i64 * FD + jitter
    }

    pub fn packets(&self) -> Vec<Packet> {
        let n = self.frames;
        let anchor = |d: usize| {
            d == n - 1
                || if self.open {
                    d.is_multiple_of(self.nb + 1)
                } else {
                    (d % self.gop).is_multiple_of(self.nb + 1) || d % self.gop == self.gop - 1
                }
        };
        let mut order: Vec<usize> = Vec::new();
        let mut prev: Option<usize> = None;
        for a in (0..n).filter(|&d| anchor(d)) {
            order.push(a);
            if let Some(p) = prev {
                order.extend(p + 1..a);
            }
            prev = Some(a);
        }
        let mut pos = 48;
        order
            .iter()
            .enumerate()
            .map(|(m, &d)| {
                let size = if d.is_multiple_of(self.gop) {
                    20000
                } else if anchor(d) {
                    8000
                } else {
                    2000
                };
                let next = if d + 1 < n {
                    self.pts(d + 1)
                } else {
                    self.pts(d) + FD
                };
                let p = Packet {
                    pts: self.pts(d),
                    dts: self.off - self.nb as i64 * FD + m as i64 * FD,
                    duration: next - self.pts(d),
                    pos,
                    size,
                    key: d.is_multiple_of(self.gop),
                };
                pos += i64::from(size);
                p
            })
            .collect()
    }
}

/// [`V`] with a keyframe every [`GOP`] frames.
pub(crate) fn video(n: usize) -> Vec<Packet> {
    V {
        gop: GOP,
        ..V::closed(n)
    }
    .packets()
}

pub(crate) fn index(frames: usize, codec: &str) -> MediaIndex {
    let v = StreamInfo {
        index: 0,
        kind: Some(StreamKind::Video),
        codec: codec.into(),
        time_base: Some(VTB),
        width: Some(1280),
        height: Some(720),
        has_b_frames: 2,
        avg_frame_rate: Some((30000, 1001)),
        field_order: Some("progressive".into()),
        ..StreamInfo::default()
    };
    let a = StreamInfo {
        index: 1,
        kind: Some(StreamKind::Audio),
        codec: "aac".into(),
        time_base: Some(ATB),
        ..StreamInfo::default()
    };
    let secs = frames as f64 * 1001.0 / 30000.0;
    let audio: Vec<Packet> = (0..(secs * 46.875) as usize + 2)
        .map(|i| Packet {
            pts: i as i64 * 1024,
            dts: i as i64 * 1024,
            duration: 1024,
            pos: 10_000_000 + i as i64 * 300,
            size: 300,
            key: true,
        })
        .collect();
    let mut ix = MediaIndex {
        format_name: "mov,mp4,m4a,3gp,3g2,mj2".into(),
        streams: vec![v, a],
        packets: vec![video(frames), audio],
        ..MediaIndex::default()
    };
    ix.duration_secs = ix.media_secs(0, ix.presentation_end(0).unwrap());
    ix
}
