//! The callbacks of "Make subtitles" (`SpeechState`): the gear menu's row, the sheet, the
//! badge and Settings → Automatic subtitles.

use crate::app::App;
use crate::{AppWindow, SpeechState};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;

pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let state = ui.global::<SpeechState>();
    on!(app, state.on_make, |a| a.speech_make());
    on!(app, state.on_make_with, |a, i| a.speech_make_with(i));
    on!(app, state.on_export, |a, format| a.speech_export(format));
    on!(app, state.on_start, |a| a.speech_sheet_start());
    on!(app, state.on_close_sheet, |a| a.speech_close_sheet());
    on!(app, state.on_cancel, |a| a.speech_cancel());
    on!(app, state.on_pick_engine, |a, engine| a
        .speech_pick_engine(engine));
    on!(app, state.on_pick_model, |a, id| a
        .speech_pick_model(id.as_str()));
    on!(app, state.on_use_model_path, |a, path| a
        .speech_use_model_path(path.as_str()));
    on!(app, state.on_pick_language, |a, language| a
        .speech_pick_language(language));
    on!(app, state.on_download, |a, id| a
        .speech_download(id.as_str()));
    on!(app, state.on_delete, |a, id| a.speech_delete(id.as_str()));
    on!(app, state.on_cancel_download, |a| a
        .speech_cancel_download());
}
