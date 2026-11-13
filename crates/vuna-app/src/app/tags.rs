//! The Tags page (`Page::Tags`, the sidebar's "Tags"): every tag with its files of each kind,
//! sorted and filtered here on the list the page was read with (`HomeData::tag_list`, read on a
//! worker), renamed (merging into a tag of the same key, as the library does) and deleted on a
//! worker. Also what the search results say about tags and memos (`SearchSummary`): the tags
//! offered above the rows and the memo line under each row.

use super::App;
use crate::home::{HomeData, Page};
use crate::{AppWindow, SearchNotes, SearchTag, TagRow, TagsState};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::rc::Rc;
use vuna_library::{TagOverview, note_fold, tag_key};

/// How the Tags page orders its rows (`TagsState.sort`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagSort {
    /// Most files first, then by name.
    Used,
    /// By name.
    Name,
    /// The tag put on a file most recently first.
    Recent,
}

impl TagSort {
    pub fn from_code(code: i32) -> TagSort {
        match code {
            1 => TagSort::Name,
            2 => TagSort::Recent,
            _ => TagSort::Used,
        }
    }

    pub fn code(self) -> i32 {
        match self {
            TagSort::Used => 0,
            TagSort::Name => 1,
            TagSort::Recent => 2,
        }
    }

    /// The name MCP's `open_tags_page` takes.
    pub fn from_name(name: &str) -> Option<TagSort> {
        match name {
            "used" | "most_used" => Some(TagSort::Used),
            "name" => Some(TagSort::Name),
            "recent" => Some(TagSort::Recent),
            _ => None,
        }
    }
}

/// The tags of `list` whose name holds `filter` (widths and case folded, as tag names are
/// compared), in the order `sort` asks for.
pub fn arrange(list: &[TagOverview], filter: &str, sort: TagSort) -> Vec<TagOverview> {
    let wanted = note_fold(filter.trim());
    let mut rows: Vec<TagOverview> = list
        .iter()
        .filter(|t| wanted.is_empty() || note_fold(&t.tag.name).contains(wanted.as_str()))
        .cloned()
        .collect();
    let key = |t: &TagOverview| tag_key(&t.tag.name).unwrap_or_default();
    match sort {
        TagSort::Used => {
            rows.sort_by(|a, b| b.tag.count.cmp(&a.tag.count).then(key(a).cmp(&key(b))))
        }
        TagSort::Name => rows.sort_by(|a, b| crate::folder::natural_cmp(&key(a), &key(b))),
        TagSort::Recent => {
            rows.sort_by(|a, b| b.last_tagged.cmp(&a.last_tagged).then(key(a).cmp(&key(b))))
        }
    }
    rows
}

/// What the results page shows about notes, from the page's data: the tags offered and, row by
/// row, the snippet under it. `None` away from the results.
pub(crate) fn search_notes(
    page: &Page,
    home: &HomeData,
    loaded: bool,
) -> Option<(Vec<SearchTag>, Vec<SharedString>)> {
    if !loaded || !matches!(page, Page::Search(..)) {
        return None;
    }
    let tags = home
        .search
        .tags
        .iter()
        .map(|t| SearchTag {
            name: t.name.as_str().into(),
            count: i32::try_from(t.count).unwrap_or(i32::MAX),
        })
        .collect();
    let snippets = home
        .page_videos
        .iter()
        .map(|e| {
            home.search
                .snippets
                .get(&e.path)
                .map(|s| s.as_str().into())
                .unwrap_or_default()
        })
        .collect();
    Some((tags, snippets))
}

/// Hands the results page its tags and snippets (empty lists away from it).
pub(crate) fn publish_search_notes(
    ui: &AppWindow,
    notes: Option<(Vec<SearchTag>, Vec<SharedString>)>,
) {
    let g = ui.global::<SearchNotes>();
    let (tags, snippets) = notes.unwrap_or_default();
    if g.get_tags().iter().ne(tags.iter().cloned()) {
        g.set_tags(ModelRc::new(VecModel::from(tags)));
    }
    if g.get_snippets().iter().ne(snippets.iter().cloned()) {
        g.set_snippets(ModelRc::new(VecModel::from(snippets)));
    }
}

/// Hands the Tags page its rows: `list` is the page's data (`None` away from the page, which
/// leaves the rows as they are, so going back shows them at once).
pub(crate) fn publish_tag_list(ui: &AppWindow, list: Option<Vec<TagOverview>>, loaded: bool) {
    let Some(list) = list else {
        return;
    };
    let g = ui.global::<TagsState>();
    g.set_loading(!loaded);
    if !loaded {
        return;
    }
    let total = i32::try_from(list.len()).unwrap_or(i32::MAX);
    if g.get_total() != total {
        g.set_total(total);
    }
    write_rows(&g, &list);
}

fn write_rows(g: &TagsState<'_>, list: &[TagOverview]) {
    let rows: Vec<TagRow> = arrange(list, &g.get_filter(), TagSort::from_code(g.get_sort()))
        .into_iter()
        .map(|t| {
            let n = |v: usize| i32::try_from(v).unwrap_or(i32::MAX);
            TagRow {
                // Tag ids are SQLite row ids: far below i32::MAX for any real library.
                id: i32::try_from(t.tag.id).unwrap_or(-1),
                name: t.tag.name.as_str().into(),
                videos: n(t.counts.video),
                photos: n(t.counts.image),
                songs: n(t.counts.audio),
                total: n(t.tag.count),
            }
        })
        .collect();
    if g.get_rows().iter().ne(rows.iter().cloned()) {
        g.set_rows(ModelRc::new(VecModel::from(rows)));
    }
}

impl App {
    /// The Tags page, with its filter and order set (MCP's `open_tags_page`).
    pub fn open_tags_page(&mut self, filter: Option<&str>, sort: Option<TagSort>) {
        let ui = self.ui();
        let g = ui.global::<TagsState>();
        if let Some(filter) = filter {
            g.set_filter(filter.into());
        }
        if let Some(sort) = sort {
            g.set_sort(sort.code());
        }
        g.set_renaming(-1);
        if !self.showing_home {
            self.go_home();
        }
        if self.page == Page::Tags {
            self.refresh_history();
        } else {
            self.show_page(Page::Tags);
        }
        self.tags_rearranged();
    }

    /// MCP's `open_tags_page`: the page, with `filter` and `sort` (`used`, `name`, `recent`)
    /// when given. Answers with how many tags there are and how many the filter keeps.
    pub(super) fn mcp_open_tags_page(
        &mut self,
        args: &serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let filter = args.get("filter").and_then(|f| f.as_str());
        let sort = match args.get("sort").and_then(|s| s.as_str()) {
            None => None,
            Some(name) => Some(TagSort::from_name(name).ok_or_else(|| {
                format!("unknown sort {name:?}: use \"used\", \"name\" or \"recent\"")
            })?),
        };
        let list = self
            .library
            .as_ref()
            .ok_or("the library is not open")?
            .tag_overview()
            .map_err(|e| e.to_string())?;
        self.open_tags_page(filter, sort);
        self.sync();
        let ui = self.ui();
        let g = ui.global::<TagsState>();
        let shown = arrange(&list, &g.get_filter(), TagSort::from_code(g.get_sort()));
        Ok(serde_json::json!({
            "ok": true,
            "count": list.len(),
            "shown": shown.iter().map(|t| t.tag.name.clone()).collect::<Vec<_>>(),
        }))
    }

    /// The filter or the order of the Tags page changed: its rows again, from the list it has.
    fn tags_rearranged(&self) {
        let ui = self.ui();
        let list = self.with_home(|h| (h.page == Page::Tags).then(|| h.tag_list.clone()));
        if let Some(list) = list {
            write_rows(&ui.global::<TagsState>(), &list);
        }
    }

    /// The tag a rename of `id` to `text` would merge into, if another tag has its key.
    fn tag_merge_target(&self, id: i64, text: &str) -> Option<String> {
        let key = tag_key(text)?;
        self.with_home(|h| {
            h.tag_list
                .iter()
                .find(|t| t.tag.id != id && tag_key(&t.tag.name).as_deref() == Some(key.as_str()))
                .map(|t| t.tag.name.clone())
        })
    }

    /// Renames or deletes a tag on a worker; the pages that show tags are read again after.
    fn tag_write(
        &self,
        write: impl FnOnce(&vuna_library::Library) -> vuna_library::Result<()> + Send + 'static,
    ) {
        let Some(lib) = self.library.clone() else {
            return;
        };
        crate::spawn::named("vuna-tag-edit", move || {
            if let Err(e) = write(&lib) {
                tracing::warn!("tag: {e}");
            }
            crate::app::notes_changed();
            let _ = slint::invoke_from_event_loop(|| {
                crate::windows::each_other_app(|app| {
                    if matches!(app.page, Page::Tags | Page::Tag(_) | Page::Search(..)) {
                        app.refresh_history();
                    }
                });
            });
        });
    }
}

/// Connects the Tags page and the tags the results page offers.
pub(crate) fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let g = ui.global::<TagsState>();
    let a = app.clone();
    g.on_changed(move || {
        if let Ok(app) = a.try_borrow() {
            app.tags_rearranged();
        }
    });
    let a = app.clone();
    g.on_open(move |name| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.play_open_tag(&name);
        }
    });
    let a = app.clone();
    g.on_merge_into(move |id, text| {
        a.try_borrow()
            .ok()
            .and_then(|app| app.tag_merge_target(i64::from(id), &text))
            .unwrap_or_default()
            .into()
    });
    let a = app.clone();
    g.on_rename(move |id, text| {
        let text = text.to_string();
        if let Ok(app) = a.try_borrow() {
            // An empty or too long name is refused by the library; the row keeps its name.
            app.tag_write(move |lib| lib.rename_tag(i64::from(id), &text).map(|_| ()));
        }
    });
    let a = app.clone();
    g.on_delete(move |id| {
        if let Ok(app) = a.try_borrow() {
            app.tag_write(move |lib| lib.delete_tag(i64::from(id)));
        }
    });
    let a = app.clone();
    ui.global::<SearchNotes>().on_open_tag(move |name| {
        if let Ok(mut app) = a.try_borrow_mut() {
            app.play_open_tag(&name);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use vuna_library::{Tag, TagKindCounts};

    fn tag(id: i64, name: &str, count: usize, last: i64) -> TagOverview {
        TagOverview {
            tag: Tag {
                id,
                name: name.into(),
                count,
                created_at: 0,
            },
            counts: TagKindCounts {
                video: count,
                image: 0,
                audio: 0,
            },
            last_tagged: last,
        }
    }

    fn names(rows: &[TagOverview]) -> Vec<&str> {
        rows.iter().map(|t| t.tag.name.as_str()).collect()
    }

    #[test]
    fn the_tags_page_sorts_and_filters_its_list() {
        let list = vec![
            tag(1, "travel", 5, 100),
            tag(2, "Beach", 5, 300),
            tag(3, "ep10", 1, 50),
            tag(4, "ep2", 9, 200),
        ];
        assert_eq!(
            names(&arrange(&list, "", TagSort::Used)),
            ["ep2", "Beach", "travel", "ep10"]
        );
        assert_eq!(
            names(&arrange(&list, "", TagSort::Name)),
            ["Beach", "ep2", "ep10", "travel"]
        );
        assert_eq!(
            names(&arrange(&list, "", TagSort::Recent)),
            ["Beach", "ep2", "travel", "ep10"]
        );
        // The filter folds width and case.
        assert_eq!(
            names(&arrange(&list, " ＥＰ ", TagSort::Name)),
            ["ep2", "ep10"]
        );
        assert!(arrange(&list, "zzz", TagSort::Used).is_empty());
        assert_eq!(TagSort::from_code(TagSort::Recent.code()), TagSort::Recent);
        assert_eq!(TagSort::from_name("name"), Some(TagSort::Name));
        assert_eq!(TagSort::from_name("x"), None);
    }
}
