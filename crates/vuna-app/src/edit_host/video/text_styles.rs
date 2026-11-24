//! The user's own text styles: a look saved from a text and put on another with one click,
//! kept in `text-styles.css` in the profile's settings folder. The file is plain CSS (see
//! `vuna_videoedit::overlay::style`), so it can be opened and changed by hand, and styles come
//! in from CSS and ASS subtitle files and go out as CSS.

use super::*;
use crate::{StillState, Strings};
use slint::{ModelRc, SharedString, VecModel};
use std::path::PathBuf;
use vuna_videoedit::overlay::style::{self, Imported, TextStyle};

/// The most styles kept; a longer list would only be scrolled past.
const MOST_STYLES: usize = 40;
/// The longest name a style gets from its text.
const NAME_CHARS: usize = 24;

/// Text styles read from a file the user chose, waiting for the UI thread.
type Inbox = std::sync::Arc<std::sync::Mutex<Option<Imported>>>;

fn inbox() -> Inbox {
    static INBOX: std::sync::OnceLock<Inbox> = std::sync::OnceLock::new();
    INBOX.get_or_init(Inbox::default).clone()
}

fn file() -> Option<PathBuf> {
    crate::prefs::config_dir().map(|d| d.join("text-styles.css"))
}

/// The styles in the file; none when there is no file (or it holds none).
pub(super) fn load() -> Vec<TextStyle> {
    file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .map(|src| style::from_css(&src).styles)
        .unwrap_or_default()
}

fn save(styles: &[TextStyle]) -> std::io::Result<()> {
    let Some(f) = file() else {
        return Err(std::io::Error::other("no settings folder"));
    };
    if let Some(dir) = f.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = f.with_extension("css.tmp");
    std::fs::write(&tmp, style::to_css(styles))?;
    std::fs::rename(&tmp, &f)
}

/// `incoming` added to `styles`: a style of a name already there replaces it, in its place.
/// Gives how many came in.
pub(super) fn merge(styles: &mut Vec<TextStyle>, incoming: Vec<TextStyle>) -> usize {
    let n = incoming.len();
    for s in incoming {
        match styles.iter_mut().find(|t| t.name == s.name) {
            Some(slot) => *slot = s,
            None => styles.push(s),
        }
    }
    styles.truncate(MOST_STYLES);
    n
}

/// A name for a style saved from a text: its first line, cut short, or "Style n".
pub(super) fn name_for(text: &str, styles: &[TextStyle]) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let mut name: String = line.chars().take(NAME_CHARS).collect();
    if line.chars().count() > NAME_CHARS {
        name.push('…');
    }
    if name.is_empty() {
        let mut n = styles.len() + 1;
        while styles.iter().any(|s| s.name == format!("Style {n}")) {
            n += 1;
        }
        name = format!("Style {n}");
    }
    name
}

/// The names to the panel.
pub(super) fn push(ui: &AppWindow) {
    let names: Vec<SharedString> = load().iter().map(|s| s.name.as_str().into()).collect();
    ui.global::<StillState>()
        .set_styles(ModelRc::new(VecModel::from(names)));
}

impl App {
    /// A saved style put on the chosen text (its words kept).
    fn text_style_apply(&mut self, index: i32) {
        let Some(chosen) = load().into_iter().nth(index.max(0) as usize) else {
            return;
        };
        self.text_change(move |t| {
            let next = chosen.applied_to(t);
            let changed = next != *t;
            *t = next;
            changed
        });
    }

    /// The chosen text's look saved as a style, named by its words.
    fn text_style_save(&mut self) {
        let Some(spec) = self
            .picture_editor()
            .and_then(|e| e.chosen_text().map(|(_, t)| t.clone()))
        else {
            return;
        };
        let mut styles = load();
        let name = name_for(&spec.text, &styles);
        merge(&mut styles, vec![TextStyle::from_spec(name.clone(), &spec)]);
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        let note = match save(&styles) {
            Ok(()) => strings.invoke_text_style_saved(name.into()),
            Err(e) => {
                tracing::warn!("text styles: {e}");
                strings.get_text_styles_not_saved()
            }
        };
        push(&ui);
        self.note_requested_for(note, 2500);
    }

    fn text_style_remove(&mut self, index: i32) {
        let mut styles = load();
        if (index as usize) < styles.len() && index >= 0 {
            styles.remove(index as usize);
            if let Err(e) = save(&styles) {
                tracing::warn!("text styles: {e}");
            }
        }
        push(&self.ui());
    }

    /// Styles from a CSS or ASS file, added to the user's (a name already there is replaced).
    fn text_styles_import(&mut self) {
        let dialog = rfd::AsyncFileDialog::new()
            .add_filter("CSS, ASS", &["css", "ass", "ssa", "txt"])
            .add_filter("*", &["*"]);
        let inbox = inbox();
        self.pick(
            dialog,
            rfd::AsyncFileDialog::pick_file,
            move |file| {
                let got = std::fs::read(file.path())
                    .map(|bytes| style::import(&String::from_utf8_lossy(&bytes)))
                    .unwrap_or_else(|e| Imported {
                        styles: Vec::new(),
                        notes: vec![e.to_string()],
                    });
                *inbox.lock().unwrap_or_else(|e| e.into_inner()) = Some(got);
            },
            |ui| ui.global::<StillState>().invoke_styles_arrived(),
        );
    }

    /// What an import read, taken in on the UI thread.
    fn text_styles_arrived(&mut self) {
        let Some(got) = inbox().lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return;
        };
        for n in &got.notes {
            tracing::info!("text style import: {n}");
        }
        let ui = self.ui();
        let strings = ui.global::<Strings>();
        let note = if got.styles.is_empty() {
            strings.get_text_styles_none()
        } else {
            let mut styles = load();
            let n = merge(&mut styles, got.styles);
            match save(&styles) {
                Ok(()) => strings.invoke_text_styles_imported(n as i32),
                Err(e) => {
                    tracing::warn!("text styles: {e}");
                    strings.get_text_styles_not_saved()
                }
            }
        };
        push(&ui);
        self.note_requested_for(note, 3000);
    }

    /// Every saved style written to a CSS file the user names.
    fn text_styles_export(&mut self) {
        let styles = load();
        let ui = self.ui();
        if styles.is_empty() {
            let note = ui.global::<Strings>().get_text_styles_none_saved();
            self.note_requested_for(note, 2500);
            return;
        }
        let css = style::to_css(&styles);
        let dialog = rfd::AsyncFileDialog::new()
            .add_filter("CSS", &["css"])
            .set_file_name("vuna-text-styles.css");
        self.pick(
            dialog,
            rfd::AsyncFileDialog::save_file,
            move |file| {
                if let Err(e) = std::fs::write(file.path(), css) {
                    tracing::warn!("text styles export: {e}");
                }
            },
            |_| {},
        );
    }
}

pub(super) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let st = ui.global::<StillState>();
    on!(app, st.on_apply_style, |a, i| a.text_style_apply(i));
    on!(app, st.on_save_style, |a| a.text_style_save());
    on!(app, st.on_remove_style, |a, i| a.text_style_remove(i));
    on!(app, st.on_import_styles, |a| a.text_styles_import());
    on!(app, st.on_export_styles, |a| a.text_styles_export());
    on!(app, st.on_styles_arrived, |a| a.text_styles_arrived());
    push(ui);
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_videoedit::overlay::TextSpec;

    #[test]
    fn a_style_of_a_name_already_kept_replaces_it_in_its_place() {
        let mut styles = vec![
            TextStyle::from_spec("a", &TextSpec::title("")),
            TextStyle::from_spec("b", &TextSpec::label("")),
        ];
        let n = merge(
            &mut styles,
            vec![
                TextStyle::from_spec("a", &TextSpec::subtitle("")),
                TextStyle::from_spec("c", &TextSpec::label("")),
            ],
        );
        assert_eq!(n, 2);
        let names: Vec<_> = styles.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["a", "b", "c"]);
        assert!(
            styles[0].look.outline.is_some(),
            "a is the subtitle look now"
        );
    }

    #[test]
    fn a_saved_style_is_named_by_its_words() {
        assert_eq!(name_for("Opening\nsecond line", &[]), "Opening");
        assert_eq!(
            name_for("abcdefghijklmnopqrstuvwxyz", &[]),
            "abcdefghijklmnopqrstuvwx…"
        );
        let one = [TextStyle::from_spec("Style 2", &TextSpec::title(""))];
        assert_eq!(name_for("  ", &one), "Style 3");
    }
}
