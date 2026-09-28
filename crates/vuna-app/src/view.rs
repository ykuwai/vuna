//! Copies `PlayerState` into the window's properties.

use crate::app::App;
use crate::{MenuItem, PanelItem, Segment, Strings};
use slint::ComponentHandle;
use slint::{ModelRc, VecModel};
use vuna_core::Track;
use vuna_core::command::SPEED_STEPS;
use vuna_core::{Clock, PlayerState, TrackKind};

pub fn sync(app: &App) {
    let ui = app.ui();
    let st = app.state();
    let duration = st.duration();

    ui.set_paused(st.paused || st.eof);
    ui.set_progress(if duration > 0.0 {
        (st.position / duration).clamp(0.0, 1.0) as f32
    } else {
        0.0
    });
    ui.set_time_text(format!("{} / {}", Clock(st.position), Clock(duration)).into());
    ui.set_chapter_title(chapter_at(st, st.position).unwrap_or_default().into());
    ui.set_volume(st.volume as f32);
    ui.set_muted(st.muted);
    let has_subs = st.tracks_of(TrackKind::Subtitle).next().is_some();
    ui.set_has_subtitles(has_subs);
    ui.set_subtitles_on(st.selected(TrackKind::Subtitle).is_some() && st.subtitle_visible);
    if let Some(media) = &st.media {
        ui.set_media_title(media.title.as_str().into());
    }

    // Side panel
    let (files, current) = app.siblings();
    let items: Vec<PanelItem> = files
        .iter()
        .enumerate()
        .map(|(i, p)| PanelItem {
            title: crate::folder::file_name(p).into(),
            detail: Default::default(),
            current: Some(i) == current,
        })
        .collect();
    ui.set_panel_files(ModelRc::new(VecModel::from(items)));
    let folder_name = app
        .current_path()
        .and_then(|p| p.parent().map(crate::folder::file_name))
        .unwrap_or_default();
    ui.set_folder_name(folder_name.into());
    let current_chapter = st
        .chapters
        .iter()
        .rposition(|c| c.time <= st.position + 1e-3);
    let chapters: Vec<PanelItem> = st
        .chapters
        .iter()
        .enumerate()
        .map(|(i, c)| PanelItem {
            title: c.title.clone().unwrap_or_default().into(),
            detail: Clock(c.time).to_string().into(),
            current: Some(i) == current_chapter,
        })
        .collect();
    ui.set_panel_chapters(ModelRc::new(VecModel::from(chapters)));

    // Settings menu
    let strings = ui.global::<Strings>();
    let ext = strings.get_external_file().to_string();
    let speed_label = |s: f64| -> String {
        if (s - 1.0).abs() < 1e-6 {
            strings.get_normal_speed().to_string()
        } else {
            format!("{s}x")
        }
    };
    ui.set_speed_value(speed_label(st.speed).into());
    let speeds: Vec<MenuItem> = SPEED_STEPS
        .iter()
        .map(|&s| MenuItem {
            label: speed_label(s).into(),
            selected: (s - st.speed).abs() < 1e-6,
        })
        .collect();
    ui.set_speed_items(ModelRc::new(VecModel::from(speeds)));
    let audio: Vec<&Track> = st.tracks_of(TrackKind::Audio).collect();
    ui.set_audio_value(
        st.selected(TrackKind::Audio)
            .map(|t| track_label(t, &ext))
            .unwrap_or_default()
            .into(),
    );
    ui.set_audio_items(ModelRc::new(VecModel::from(
        audio
            .iter()
            .map(|t| MenuItem {
                label: track_label(t, &ext).into(),
                selected: t.selected,
            })
            .collect::<Vec<_>>(),
    )));
    let subs_on = st.selected(TrackKind::Subtitle).is_some() && st.subtitle_visible;
    ui.set_subtitle_value(
        if subs_on {
            st.selected(TrackKind::Subtitle)
                .map(|t| track_label(t, &ext))
                .unwrap_or_default()
        } else {
            strings.get_off().to_string()
        }
        .into(),
    );
    let mut subtitle_items = vec![MenuItem {
        label: strings.get_off(),
        selected: !subs_on,
    }];
    subtitle_items.extend(st.tracks_of(TrackKind::Subtitle).map(|t| MenuItem {
        label: track_label(t, &ext).into(),
        selected: subs_on && t.selected,
    }));
    ui.set_subtitle_items(ModelRc::new(VecModel::from(subtitle_items)));

    let segments = segments(st);
    if segments_changed(&ui.get_segments(), &segments) {
        ui.set_segments(ModelRc::new(VecModel::from(segments)));
    }
}

/// One segment per chapter; a single full-length segment when there are none.
fn segments(st: &PlayerState) -> Vec<Segment> {
    let duration = st.duration();
    if duration <= 0.0 || st.chapters.len() < 2 {
        return vec![Segment {
            start: 0.0,
            end: 1.0,
            bookmark: false,
        }];
    }
    let mut starts: Vec<f64> = st
        .chapters
        .iter()
        .map(|c| (c.time / duration).clamp(0.0, 1.0))
        .collect();
    if starts[0] > 0.0 {
        starts.insert(0, 0.0);
    }
    starts
        .iter()
        .enumerate()
        .map(|(i, &s)| Segment {
            start: s as f32,
            end: starts.get(i + 1).copied().unwrap_or(1.0) as f32,
            bookmark: false,
        })
        .collect()
}

fn segments_changed(current: &ModelRc<Segment>, new: &[Segment]) -> bool {
    use slint::Model;
    current.row_count() != new.len()
        || current
            .iter()
            .zip(new)
            .any(|(a, b)| a.start != b.start || a.end != b.end || a.bookmark != b.bookmark)
}

/// Title of the chapter containing `t` seconds.
pub fn chapter_at(st: &PlayerState, t: f64) -> Option<String> {
    st.chapters
        .iter()
        .rev()
        .find(|c| c.time <= t + 1e-3)
        .and_then(|c| c.title.clone())
}

/// "English 660Hz (eng)", "日本語 (ja) · external", or "Track 2".
pub fn track_label(t: &Track, external_mark: &str) -> String {
    let mut label = match (&t.title, &t.language) {
        (Some(title), Some(lang)) => format!("{title} ({lang})"),
        (Some(title), None) => title.clone(),
        (None, Some(lang)) => lang.clone(),
        (None, None) => format!("#{}", t.id),
    };
    if t.external {
        label.push_str(" · ");
        label.push_str(external_mark);
    }
    label
}
