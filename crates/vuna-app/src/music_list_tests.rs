//! The Music page's lists (musicpage.slint) in a window of the testing backend: a row keeps
//! answering the click it is in the middle of while the page moves under it. The lists make only
//! the rows in view; a count of rows that followed the scroll made every row anew whenever it was
//! read again, and a row made anew between a press and its release never heard the click.

use i_slint_backend_testing::mock_elapsed_time;
use slint::platform::{PointerEventButton, WindowEvent, update_timers_and_animations};
use slint::{ComponentHandle, LogicalPosition, ModelRc, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

slint::slint! {
    import { SongList, AlbumGrid, ArtistGrid, SpokenList } from "../vuna-ui/ui/musicpage.slint";
    import { MusicState, MusicSong, MusicAlbum, MusicArtist, MusicSpoken } from "../vuna-ui/ui/musicstate.slint";
    export { MusicState, MusicSong, MusicAlbum, MusicArtist, MusicSpoken }
    export component ListsHarness inherits Window {
        width: 800px;
        height: 600px;
        // Which list is shown: 0 songs, 1 albums, 2 artists, 3 podcasts and audiobooks.
        in property <int> view;
        // Where the page's view starts, as the page gives it.
        in property <length> view-top;
        if root.view == 0: SongList {
            width: 800px;
            items: MusicState.songs;
            list: 0;
            view-top: root.view-top;
            view-height: 600px;
        }
        if root.view == 1: AlbumGrid {
            width: 800px;
            items: MusicState.albums;
            list: 0;
            view-top: root.view-top;
            view-height: 600px;
        }
        if root.view == 2: ArtistGrid {
            width: 800px;
            items: MusicState.artists;
            view-top: root.view-top;
            view-height: 600px;
        }
        if root.view == 3: SpokenList {
            width: 800px;
            items: MusicState.spoken;
            view-top: root.view-top;
            view-height: 600px;
        }
    }
}

fn tick(ms: u64) {
    for _ in 0..(ms / 16).max(1) {
        mock_elapsed_time(Duration::from_millis(16));
        update_timers_and_animations();
    }
}

/// A click (two, for a double click) at `(x, y)`; `meanwhile` runs while the first button is
/// down.
fn click_at(window: &slint::Window, x: f32, y: f32, double: bool, meanwhile: &dyn Fn()) {
    let position = LogicalPosition::new(x, y);
    window.dispatch_event(WindowEvent::PointerMoved { position });
    tick(100);
    for k in 0..if double { 2 } else { 1 } {
        window.dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        tick(32);
        if k == 0 {
            meanwhile();
            tick(32);
        }
        window.dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
        tick(32);
    }
    tick(800);
}

/// Run by `lane_drag_tests`. In each list (a double click on a song or an episode plays it, a
/// click on an album or an artist opens it), the row under the pointer still answers when the
/// page's view moves while the button is down.
pub(crate) fn the_music_lists_keep_their_rows_through_a_click() {
    let h = ListsHarness::new().unwrap();
    let ms = h.global::<MusicState>();
    let log = Rc::new(RefCell::new(Vec::<String>::new()));
    let l = log.clone();
    ms.on_play(move |list, i| l.borrow_mut().push(format!("play {list} {i}")));
    let l = log.clone();
    ms.on_open_album(move |list, i| l.borrow_mut().push(format!("album {list} {i}")));
    let l = log.clone();
    ms.on_open_artist(move |i| l.borrow_mut().push(format!("artist {i}")));
    let l = log.clone();
    ms.on_play_spoken(move |i| l.borrow_mut().push(format!("spoken {i}")));
    let songs: Vec<MusicSong> = (0..200)
        .map(|i| MusicSong {
            title: format!("song {i}").into(),
            length: "3:00".into(),
            ..Default::default()
        })
        .collect();
    ms.set_songs(ModelRc::new(VecModel::from(songs)));
    let albums: Vec<MusicAlbum> = (0..60)
        .map(|i| MusicAlbum {
            title: format!("album {i}").into(),
            songs: 10,
            ..Default::default()
        })
        .collect();
    ms.set_albums(ModelRc::new(VecModel::from(albums)));
    let artists: Vec<MusicArtist> = (0..60)
        .map(|i| MusicArtist {
            name: format!("artist {i}").into(),
            initial: "A".into(),
            songs: 3,
            ..Default::default()
        })
        .collect();
    ms.set_artists(ModelRc::new(VecModel::from(artists)));
    let spoken: Vec<MusicSpoken> = (0..60)
        .map(|i| MusicSpoken {
            title: format!("episode {i}").into(),
            length: "40:00".into(),
            ..Default::default()
        })
        .collect();
    ms.set_spoken(ModelRc::new(VecModel::from(spoken)));
    h.show().unwrap();
    let mut missed = Vec::new();
    for (view, what) in [(0, "play"), (1, "album"), (2, "artist"), (3, "spoken")] {
        h.set_view(view);
        h.set_view_top(0.0);
        tick(320);
        let double = matches!(view, 0 | 3);
        // The first place down the list where a click does what the list does.
        let mut hit = None;
        let mut y = 4.0;
        while hit.is_none() && y < 300.0 {
            log.borrow_mut().clear();
            click_at(h.window(), 60.0, y, double, &|| {});
            hit = log
                .borrow()
                .iter()
                .find(|d| d.starts_with(what))
                .map(|d| (y, d.clone()));
            y += 8.0;
        }
        let (y, did) = hit.unwrap_or_else(|| panic!("view {view} answers a click"));
        // The page's view moves a pixel while the button is down (the list's first row in view
        // stays the first; only the rows below the view are read again).
        log.borrow_mut().clear();
        click_at(h.window(), 60.0, y, double, &|| {
            h.set_view_top(-1.0);
        });
        if !log.borrow().contains(&did) {
            missed.push(format!("view {view}: {:?}, wanted {did}", log.borrow()));
        }
    }
    assert!(missed.is_empty(), "rows lost the click: {missed:?}");
}
