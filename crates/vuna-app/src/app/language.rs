//! Settings, Language: choosing the language of the interface (see `crate::language`).

use super::App;

impl App {
    /// Settings: row `row` of the language picker was chosen (0 is Automatic). The language is
    /// the app's, so every window follows at once.
    pub fn set_language(&mut self, row: i32) {
        let Some(setting) = crate::language::setting_of_row(row) else {
            return;
        };
        if self.prefs.borrow().language == setting {
            return;
        }
        crate::prefs::update(&self.prefs, |p| p.language = setting.to_owned());
        crate::language::select(setting);
        crate::windows::each_ui(|ui| crate::language::publish(ui, setting));
        crate::menubar::language_changed();
        self.language_changed();
        crate::windows::each_other_app(App::language_changed);
    }

    /// The texts of the window that Rust built from translated words (tab titles, list headings,
    /// track names, the shortcut list) are made again in the language now showing. What the
    /// `.slint` files bind to `@tr` follows by itself.
    pub fn language_changed(&mut self) {
        self.view.panel_sig.set(0);
        self.view.reveal_sig.set(0);
        self.view.home_applied.set(0);
        *self.view.home_applied_page.borrow_mut() = None;
        self.refresh_shortcuts();
        self.sync();
    }
}
