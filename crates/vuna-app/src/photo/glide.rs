//! How the tiles of a folder page move when its list changes (a download finished, a file was
//! renamed or removed, a scan learned a picture's real shape). The page's cards are keyed, and
//! the listing is updated by what changed, not rebuilt:
//!
//! - a card that stays keeps its tile (its lane in the window's model, so its picture, its hover
//!   and its selection stay with it) and glides from where it was to where the new layout puts it;
//! - a card that is new waits, for a moment at most, until its shape is known (so the layout does
//!   not jump twice), then takes its place and eases in;
//! - a card that is gone fades out where it stood;
//! - if the page is scrolled, the first card in view stays where it is on the screen, and what
//!   changed above it does not move the view.
//!
//! Positions are interpolated here, frame by frame, from the time the caller passes in; nothing
//! here sleeps or wakes anything, and the caller runs its frame timer only while
//! [`Presenter::wants_ticks`] is true, so an idle page costs nothing. Only the tiles near the
//! window are handed out (see `justified.rs`), whatever the length of the list.
//!
//! It is generic over the key of a card, so any list of cards that changes (the folder, or the
//! folder with its subfolders as they are found) can use it.

use super::justified::{Item, Layout, Slot};
use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::ops::Range;
use std::time::{Duration, Instant};

/// How long tiles glide.
pub const DURATION: Duration = Duration::from_millis(240);
/// When the cards were put in another order (see [`reorders`]) the old arrangement goes out and
/// only then does the new one come in, so the names of the two are never read over each other.
/// How long each old tile takes to fade out.
pub const FADE_OUT: Duration = Duration::from_millis(130);
/// How long each new tile takes to fade in.
pub const FADE_IN: Duration = Duration::from_millis(200);
/// How long either half takes to run from the first tile in view (top left) to the last one.
pub const FADE_SPREAD: Duration = Duration::from_millis(80);
/// The most one tile waits for the one before it: a short page goes tile by tile, a long one
/// shares [`FADE_SPREAD`] among the tiles in view.
pub const FADE_STEP: Duration = Duration::from_millis(20);
/// When the first new tile begins to come in: the last old one is gone.
pub const FADE_IN_AT: Duration = FADE_SPREAD.saturating_add(FADE_OUT);
/// The whole fade: out, then in, each running over [`FADE_SPREAD`].
pub const FADE_DURATION: Duration = FADE_IN_AT
    .saturating_add(FADE_SPREAD)
    .saturating_add(FADE_IN);
/// A fade does not begin until the pictures of the new arrangement are in (it would only fade to
/// grey squares and then show the pictures at once), but for no longer than this.
pub const PICTURES_WAIT: Duration = Duration::from_millis(600);
/// Nor does it wait on pictures that have stopped coming: this long without one more arriving.
pub const PICTURES_QUIET: Duration = Duration::from_millis(220);
/// A frame that comes later than this after the one before (the window was busy decoding, say)
/// counts as this much of a transition's time, so a stall cannot swallow the rest of a fade. Off
/// until [`Presenter::set_stall`] says how long (a caller that runs its own frame timer).
pub const STALL: Duration = Duration::from_millis(50);
/// How long a new card waits for its shape before it takes its place with a guessed one.
pub const HOLD: Duration = Duration::from_millis(1200);
/// More new cards than this at once are a different list (a chip, a folder), shown without
/// waiting.
pub const HOLD_AT_MOST: usize = 16;
/// How small a card is as it starts to appear (and ends as it disappears).
pub const ENTER_SCALE: f32 = 0.94;
/// How far beyond the window, in windows, the old tiles of a fade are kept.
pub const FADE_MARGIN: f32 = 0.25;
/// Rows built above and below the ones in view.
pub const BUFFER_ROWS: usize = 2;

/// A line of the shuffle trace (`VUNA_LOG=shuffle=debug`): every stage of a fade, from the press
/// to the last frame, so a log from a real machine says why a fade was or was not seen.
macro_rules! trace_shuffle {
    ($($arg:tt)*) => {
        tracing::debug!(target: "shuffle", $($arg)*)
    };
}

/// What differs first between two lists of cards, for the trace.
fn first_change<K: PartialEq>(old: &[Entry<K>], new: &[Entry<K>]) -> String {
    match old.iter().zip(new).position(|(a, b)| a != b) {
        Some(i) => {
            let (a, b) = (&old[i], &new[i]);
            let what = if a.key != b.key {
                "key"
            } else if a.item != b.item {
                "item"
            } else if a.ready != b.ready {
                "ready"
            } else {
                "model"
            };
            format!("{what} at {i} of {}", new.len())
        }
        None => format!("length {} to {}", old.len(), new.len()),
    }
}

/// Where a tile is, in the section's own coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// What hangs under the picture.
    pub below: f32,
}

impl Rect {
    fn of(s: &Slot) -> Rect {
        Rect {
            x: s.x,
            y: s.y,
            w: s.w,
            h: s.h,
            below: s.below,
        }
    }

    /// Between `self` (at 0) and `to` (at 1).
    pub fn lerp(self, to: Rect, t: f32) -> Rect {
        let mix = |a: f32, b: f32| a + (b - a) * t;
        Rect {
            x: mix(self.x, to.x),
            y: mix(self.y, to.y),
            w: mix(self.w, to.w),
            h: mix(self.h, to.h),
            below: mix(self.below, to.below),
        }
    }

    fn shifted(self, dy: f32) -> Rect {
        Rect {
            y: self.y + dy,
            ..self
        }
    }

    fn bottom(&self) -> f32 {
        self.y + self.h + self.below
    }
}

/// The curve of every move: gentle at both ends.
pub fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// How far the page must scroll down (negative: up) for a card standing from `top` to `bottom`
/// to be wholly in a window that starts `view_top` below the section's top and is `view_height`
/// tall, with `margin` to spare. 0 when it is in view already; never more than it takes (a
/// card taller than the window shows its top).
pub fn reveal(top: f32, bottom: f32, view_top: f32, view_height: f32, margin: f32) -> f32 {
    let margin = margin.min(((view_height - (bottom - top)) / 2.0).max(0.0));
    if top - margin < view_top {
        top - margin - view_top
    } else if bottom + margin > view_top + view_height {
        (bottom + margin - (view_top + view_height)).min(top - margin - view_top)
    } else {
        0.0
    }
}

/// The curve of the fade of one tile: soft at both ends.
pub fn ease_soft(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// What changed between two lists of keys.
#[derive(Debug, Default, PartialEq)]
pub struct Diff {
    /// Keys in both: (index in the old list, index in the new one), in the new list's order.
    pub kept: Vec<(usize, usize)>,
    /// Indices in the new list of the keys that were not in the old one.
    pub born: Vec<usize>,
    /// Indices in the old list of the keys that are not in the new one.
    pub gone: Vec<usize>,
    /// The kept keys are in the same order as before (a pure insertion or removal, no reorder).
    pub in_order: bool,
}

impl Diff {
    /// How many of the kept cards are not in the order the others are in: the fewest that would
    /// have to be taken out and put back for the kept cards to be in their old order (the kept
    /// ones less the longest run that kept its order). A card that was added or removed moves
    /// nobody, so a download or a delete counts 0.
    pub fn moved(&self) -> usize {
        // Longest increasing run of old positions, read in the new order.
        let mut tails: Vec<usize> = Vec::new();
        for &(old, _) in &self.kept {
            let at = tails.partition_point(|&t| t < old);
            match tails.get_mut(at) {
                Some(t) => *t = old,
                None => tails.push(old),
            }
        }
        self.kept.len() - tails.len()
    }
}

/// The cards were put in another order, or so many of them changed places that gliding each to
/// its seat would look like a seat change in a classroom (a sort, shuffle): the page is faded
/// from one arrangement to the next instead. More than a fifth of the kept cards out of their
/// old order. A card added or removed, or one renamed to another place, is not that: it glides.
pub fn reorders(d: &Diff) -> bool {
    !d.in_order && d.moved() * 5 > d.kept.len()
}

/// Compares two lists of keys.
pub fn diff<K: Hash + Eq>(old: &[K], new: &[K]) -> Diff {
    let old_at: HashMap<&K, usize> = old.iter().enumerate().map(|(i, k)| (k, i)).collect();
    let new_keys: HashSet<&K> = new.iter().collect();
    let mut d = Diff::default();
    for (n, key) in new.iter().enumerate() {
        match old_at.get(key) {
            Some(&o) => d.kept.push((o, n)),
            None => d.born.push(n),
        }
    }
    d.gone = (0..old.len())
        .filter(|&o| !new_keys.contains(&old[o]))
        .collect();
    d.in_order = d.kept.windows(2).all(|w| w[0].0 < w[1].0);
    d
}

/// One card handed to the presenter.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry<K> {
    pub key: K,
    /// The shape of the picture and what hangs under it.
    pub item: Item,
    /// Where the card's data is in the page's model (what the UI opens and shows).
    pub model: usize,
    /// The shape is the real one (a new card waits for that, see [`HOLD`]).
    pub ready: bool,
}

/// One tile to draw.
#[derive(Clone, Debug, PartialEq)]
pub struct Tile<K> {
    pub key: K,
    /// A row of the page's model, or (for a card that has gone) of the model of departed cards.
    pub model: usize,
    pub gone: bool,
    pub rect: Rect,
    pub video: bool,
    pub alpha: f32,
    pub scale: f32,
}

/// What the window is to be given.
#[derive(Debug)]
pub struct Frame<K> {
    /// The tiles by lane. A lane keeps the same card while it is near the window; a lane that has
    /// none is `None`.
    pub lanes: Vec<Option<Tile<K>>>,
    /// How tall the whole section is.
    pub height: f32,
    /// The rows of the page's model that are in view (for the thumbnails).
    pub visible: Range<usize>,
    /// How far the page must be scrolled further down (negative: up) to keep the card at the top
    /// of the view where it was. Taken once.
    pub shift: f32,
}

struct Ghost<K> {
    key: K,
    rect: Rect,
    video: bool,
    /// Where in the fade of the whole page this tile starts (0 the first in view, 1 the last).
    delay: f32,
    /// How much of the tile was left when this transition took it over (1 unless a fade was cut
    /// by another one, which goes on from what the eye saw).
    alpha0: f32,
}

struct Transition<K> {
    /// When it began. A transition made by [`Presenter::set_entries`] has not begun until the
    /// window is first given its frame: the page's models are rebuilt in between, which on a
    /// long list takes longer than the fade, and a fade begun before it would be over unseen.
    start: Instant,
    begun: bool,
    /// When the window was first given the frame of a fade that waits for its pictures, and the
    /// last time one more of them arrived.
    armed: Option<Instant>,
    pictures: (usize, Instant),
    /// The last frame given, to keep a stall from eating the transition.
    last: Instant,
    /// A fade of the whole arrangement ([`reorders`]): nothing moves and the new tiles are all in
    /// place at once, unseen, under the old ones. The old ones fade out one after another from
    /// the top left, and once the last is gone the new ones fade in in the same way: never the
    /// two at once, so no name is read over another.
    fade: bool,
    /// In a fade, the turn of each new tile in its half (0 the first in view, 1 the last); a
    /// tile not here comes in with the last.
    arrive: HashMap<K, f32>,
    /// Cards that move: from, to.
    moves: HashMap<K, (Rect, Rect)>,
    /// Cards that appear, with how far in they already were.
    born: HashMap<K, f32>,
    /// Cards that disappear, in the order of the model of departed cards.
    ghosts: Vec<Ghost<K>>,
}

impl<K> Transition<K> {
    /// How far along the whole transition is, 0 to 1.
    fn progress(&self, now: Instant) -> f32 {
        if !self.begun {
            return 0.0;
        }
        let length = if self.fade { FADE_DURATION } else { DURATION };
        let t = now.saturating_duration_since(self.start).as_secs_f32() / length.as_secs_f32();
        t.clamp(0.0, 1.0)
    }

    /// It has not run its course yet (or has not begun).
    fn running(&self, now: Instant) -> bool {
        !self.begun || self.progress(now) < 1.0
    }

    /// How far along the transition is by its own curve.
    fn eased(&self, now: Instant) -> f32 {
        ease(self.progress(now))
    }

    /// How much of an old tile is left in a fade: it holds until its turn, then fades softly.
    fn ghost_alpha(&self, ghost: &Ghost<K>, now: Instant) -> f32 {
        if !self.begun {
            return ghost.alpha0;
        }
        let elapsed = now.saturating_duration_since(self.start).as_secs_f32();
        let t = (elapsed - ghost.delay * FADE_SPREAD.as_secs_f32()) / FADE_OUT.as_secs_f32();
        ghost.alpha0 * (1.0 - ease_soft(t))
    }
}

impl<K: Hash + Eq> Transition<K> {
    /// How much of a new tile shows in a fade: nothing until every old tile is gone, then it
    /// comes in softly in its turn.
    fn arrival_alpha(&self, key: &K, now: Instant) -> f32 {
        if !self.begun {
            return 0.0;
        }
        let elapsed = now.saturating_duration_since(self.start).as_secs_f32();
        let turn = self.arrive.get(key).copied().unwrap_or(1.0);
        let t = (elapsed - FADE_IN_AT.as_secs_f32() - turn * FADE_SPREAD.as_secs_f32())
            / FADE_IN.as_secs_f32();
        ease_soft(t)
    }
}

/// The justified rows of a page, kept up to date as the page's list changes.
pub struct Presenter<K> {
    /// What was last given: every card of the page.
    incoming: Vec<Entry<K>>,
    /// New cards still waiting for their shape, and since when.
    first_seen: HashMap<K, Instant>,
    /// The cards in the layout: `incoming` less the ones that wait.
    entries: Vec<Entry<K>>,
    items: Vec<Item>,
    at: HashMap<K, usize>,
    layout: Layout,
    /// How many times as high as usual the rows are (the user's thumbnail size).
    scale: f32,
    /// What the grid last said about itself: its width, how far the window's top edge is below
    /// its top edge, and the window's height.
    width: f32,
    above: f32,
    height: f32,
    /// The rows the window holds as tiles now.
    held: Range<usize>,
    /// The cards or the width changed: the window is told again whatever the rows are.
    dirty: bool,
    transition: Option<Transition<K>>,
    lanes: Vec<Option<K>>,
    lane_of: HashMap<K, usize>,
    shift: f32,
    /// Until then a change of the cards is put in place without moving anything.
    calm_until: Option<Instant>,
    /// For each tile of the last fade that the one before it handed on, its row in the model of
    /// departed cards as it was (see [`Presenter::carried`]).
    carried: Vec<usize>,
    /// The longest a frame may count for (see [`STALL`]), if it is limited.
    stall: Option<Duration>,
}

impl<K: Hash + Eq + Clone> Default for Presenter<K> {
    fn default() -> Self {
        Presenter {
            incoming: Vec::new(),
            first_seen: HashMap::new(),
            entries: Vec::new(),
            items: Vec::new(),
            at: HashMap::new(),
            layout: Layout::default(),
            scale: 1.0,
            width: 0.0,
            above: 0.0,
            height: 0.0,
            held: 0..0,
            dirty: false,
            transition: None,
            lanes: Vec::new(),
            lane_of: HashMap::new(),
            shift: 0.0,
            calm_until: None,
            carried: Vec::new(),
            stall: None,
        }
    }
}

impl<K: Hash + Eq + Clone> Presenter<K> {
    /// The page's cards are these. Returns the model rows of the cards that went away, which the
    /// caller must keep a copy of until the glide is over (they fade out; see [`Tile::gone`],
    /// whose `model` counts in this order). Call it before the page's model is changed.
    pub fn set_entries(&mut self, list: Vec<Entry<K>>, now: Instant) -> Vec<usize> {
        self.incoming = list;
        self.carried.clear();
        self.settle(now)
    }

    /// Right after [`Presenter::set_entries`]: when a fade was cut short by another, the tiles
    /// of the first one go on fading, and the caller keeps copies of those too. For each, the
    /// row it had in the model of departed cards the caller made before. The new model is the
    /// rows returned by `set_entries`, then these.
    pub fn carried(&self) -> &[usize] {
        &self.carried
    }

    /// A frame counts for no more than `stall` of the time of a transition (see [`STALL`]).
    pub fn set_stall(&mut self, stall: Duration) {
        self.stall = Some(stall);
    }

    /// The rows are `scale` times as high as usual (the user picked another size).
    pub fn set_scale(&mut self, scale: f32) {
        if (self.scale - scale).abs() > f32::EPSILON {
            self.scale = scale;
            self.snap();
        }
    }

    /// The grid is `width` wide and the window's top edge is `above` below its top edge.
    pub fn set_view(&mut self, width: f32, above: f32, height: f32) {
        // A rebuilt Slint grid reports zero geometry before layout. Keep the established
        // layout until it has a real viewport, rather than emptying and rebuilding it twice.
        if width < 1.0 || height < 1.0 {
            return;
        }
        if (self.width - width).abs() > f32::EPSILON {
            self.snap();
        }
        self.width = width;
        self.above = above;
        self.height = height;
    }

    /// How tall the whole section is at the size it is laid out for now.
    pub fn total_height(&self) -> f32 {
        self.layout.height
    }

    /// The rows the cards are in (where they will rest, not where a glide has them now) and
    /// their shapes, for moving a keyboard focus over them: index `i` is the `i`-th card of
    /// [`Presenter::cards`], which is not its row in the page's model while cards wait.
    pub fn grid(&self) -> (&Layout, &[Item]) {
        (&self.layout, &self.items)
    }

    /// What the grid last said about itself: its width, how far the window's top edge is below
    /// its top edge (rounded down to a step), and the window's height.
    pub fn view(&self) -> (f32, f32, f32) {
        (self.width, self.above, self.height)
    }

    /// The cards that are in the layout, in order.
    pub fn cards(&self) -> &[Entry<K>] {
        &self.entries
    }

    /// Where the card with this key is among [`Presenter::cards`].
    pub fn index_of(&self, key: &K) -> Option<usize> {
        self.at.get(key).copied()
    }

    /// Whether the caller's frame timer should run: tiles are moving, or a card is waiting for
    /// its shape.
    pub fn wants_ticks(&self) -> bool {
        self.transition.is_some() || !self.first_seen.is_empty()
    }

    /// Where the card of `key` stands once the layout has settled, and how far the window's top
    /// edge and its height are (what [`reveal`] needs), if the card is on the page.
    pub fn place_of(&self, key: &K) -> Option<(Rect, f32, f32)> {
        let i = *self.at.get(key)?;
        let slot = self.layout.slot(&self.items, i)?;
        Some((Rect::of(&slot), self.above, self.height))
    }

    /// The page is another page: nothing carries over, and the next cards appear at once.
    pub fn reset(&mut self) {
        trace_shuffle!(
            running = self.transition.is_some(),
            "presenter reset (another page)"
        );
        *self = Presenter {
            scale: self.scale,
            width: self.width,
            above: self.above,
            height: self.height,
            calm_until: self.calm_until,
            stall: self.stall,
            ..Presenter::default()
        };
    }

    /// Until `until`, whatever changes in the list is put in place at once, with no gliding or
    /// fading (a page that is shown again, whose list is read again behind it).
    pub fn hold_still(&mut self, until: Instant) {
        self.calm_until = Some(until);
    }

    /// Positions are not carried over a change of the layout itself.
    fn snap(&mut self) {
        if self.transition.is_some() {
            trace_shuffle!("transition cut: layout changed (size or scale)");
        }
        self.transition = None;
        self.layout = Layout::default();
        self.dirty = true;
    }

    fn ensure_layout(&mut self) {
        if self.entries.is_empty() || self.width < 1.0 {
            return;
        }
        if self.layout.width != self.width || self.layout.rows.is_empty() {
            if self.layout.width != self.width {
                if self.transition.is_some() {
                    trace_shuffle!(
                        old = self.layout.width,
                        new = self.width,
                        "transition cut: grid width changed"
                    );
                }
                self.transition = None;
            }
            self.layout = Layout::scaled(&self.items, self.width, self.scale);
            self.dirty = true;
        }
    }

    /// Decides which of the incoming cards are in the layout now, and moves to it.
    fn settle(&mut self, now: Instant) -> Vec<usize> {
        self.ensure_layout();
        let kept = self
            .incoming
            .iter()
            .filter(|e| self.at.contains_key(&e.key))
            .count();
        // A change of the same list (cards came, went or changed shape) glides. Something that
        // shares less than half with what is shown is another list (a chip, a folder): at once.
        let animate = self.width >= 1.0
            && self.calm_until.is_none_or(|until| now >= until)
            && !self.entries.is_empty()
            && !self.layout.rows.is_empty()
            && kept * 2 >= self.entries.len();
        let waiting = self
            .incoming
            .iter()
            .filter(|e| !e.ready && !self.at.contains_key(&e.key))
            .count();
        let may_wait = animate && waiting <= HOLD_AT_MOST;
        let live: HashSet<&K> = self.incoming.iter().map(|e| &e.key).collect();
        self.first_seen
            .retain(|k, _| live.contains(k) && !self.at.contains_key(k));
        let mut next = Vec::with_capacity(self.incoming.len());
        for e in &self.incoming {
            let shown = self.at.contains_key(&e.key)
                || e.ready
                || !may_wait
                || now >= *self.first_seen.entry(e.key.clone()).or_insert(now) + HOLD;
            if shown {
                self.first_seen.remove(&e.key);
                next.push(e.clone());
            }
        }
        if next == self.entries {
            return Vec::new();
        }
        if tracing::enabled!(target: "shuffle", tracing::Level::DEBUG) {
            trace_shuffle!(change = %first_change(&self.entries, &next), "list changed");
        }
        trace_shuffle!(
            animate,
            incoming = self.incoming.len(),
            shown = self.entries.len(),
            kept,
            width = self.width,
            calm = self.calm_until.is_some_and(|until| now < until),
            "set_entries"
        );
        let departed = if animate {
            self.glide_to(next, now)
        } else {
            if self.transition.is_some() {
                trace_shuffle!("transition cut: list changed without animation");
            }
            self.transition = None;
            self.adopt(next);
            Vec::new()
        };
        self.dirty = true;
        departed
    }

    fn adopt(&mut self, next: Vec<Entry<K>>) {
        self.items = next.iter().map(|e| e.item).collect();
        self.at = next
            .iter()
            .enumerate()
            .map(|(i, e)| (e.key.clone(), i))
            .collect();
        self.entries = next;
        self.layout = if self.width >= 1.0 {
            Layout::scaled(&self.items, self.width, self.scale)
        } else {
            Layout::default()
        };
    }

    /// Where card `i` of the current cards is drawn at `now`.
    fn rect_now(&self, i: usize, now: Instant) -> Rect {
        if let Some(t) = &self.transition
            && let Some((from, to)) = t.moves.get(&self.entries[i].key)
        {
            return from.lerp(*to, t.eased(now));
        }
        self.layout
            .slot(&self.items, i)
            .map(|s| Rect::of(&s))
            .unwrap_or_default()
    }

    /// How far in a card is at `now` (1 when it is not appearing).
    fn presence(&self, key: &K, now: Instant) -> f32 {
        match &self.transition {
            Some(t) if t.fade => t.arrival_alpha(key, now),
            Some(t) => t
                .born
                .get(key)
                .map_or(1.0, |from| from + (1.0 - from) * t.eased(now)),
            None => 1.0,
        }
    }

    /// The part of the section around the window that is worth moving tiles in.
    fn reach(&self) -> (f32, f32) {
        let h = self.height.max(600.0);
        (self.above - h, self.above + 2.0 * h)
    }

    fn glide_to(&mut self, next: Vec<Entry<K>>, now: Instant) -> Vec<usize> {
        let old_keys: Vec<&K> = self.entries.iter().map(|e| &e.key).collect();
        let new_keys: Vec<&K> = next.iter().map(|e| &e.key).collect();
        let d = diff(&old_keys, &new_keys);
        let new_items: Vec<Item> = next.iter().map(|e| e.item).collect();
        let new_layout = Layout::scaled(&new_items, self.width, self.scale);
        let new_at: HashMap<K, usize> = next
            .iter()
            .enumerate()
            .map(|(i, e)| (e.key.clone(), i))
            .collect();
        let fade = reorders(&d);
        trace_shuffle!(
            kept = d.kept.len(),
            moved = d.moved(),
            born = d.born.len(),
            gone = d.gone.len(),
            in_order = d.in_order,
            fade,
            "diff"
        );

        // The page's list is often told twice for one change (the order, then the same cards
        // with their pictures' shapes). The second telling must not cut a fade short: the new
        // arrangement is put in place under it and the fade goes on.
        if !fade
            && self
                .transition
                .as_ref()
                .is_some_and(|t| t.fade && t.running(now))
        {
            trace_shuffle!("second telling of the order absorbed, the fade goes on");
            self.adopt(next);
            return Vec::new();
        }

        // The first card in view stays where it is on the screen.
        let mut shift = 0.0;
        if self.above > 1.0 && d.in_order {
            let rows = self.layout.rows_near(self.above, self.above, 0);
            let first = self
                .layout
                .rows
                .get(rows.start)
                .map_or(0, |r| r.items.start);
            let anchor = (first..self.entries.len()).find_map(|o| {
                let n = *new_at.get(&self.entries[o].key)?;
                Some((self.rect_now(o, now).y, new_layout.slot(&new_items, n)?.y))
            });
            if let Some((was, is)) = anchor {
                shift = is - was;
            }
        }
        if shift.abs() < 0.5 {
            shift = 0.0;
        }

        let (top, bottom) = self.reach();
        let old_window = self.layout.rows_near(top, bottom, 0);
        let old_near: Vec<usize> = self
            .layout
            .slots(&self.items, old_window)
            .into_iter()
            .map(|s| s.index)
            .collect();
        let new_window = new_layout.rows_near(top + shift, bottom + shift, 0);
        let new_near: Vec<usize> = new_layout
            .slots(&new_items, new_window.clone())
            .into_iter()
            .map(|s| s.index)
            .collect();

        let mut moves: HashMap<K, (Rect, Rect)> = HashMap::new();
        let mut born: HashMap<K, f32> = HashMap::new();
        let mut ghosts = Vec::new();
        let mut departed = Vec::new();
        let old_at = &self.at;
        let consider = |o: usize, n: usize, moves: &mut HashMap<K, (Rect, Rect)>| {
            let key = &self.entries[o].key;
            let Some(slot) = new_layout.slot(&new_items, n) else {
                return;
            };
            let (from, to) = (self.rect_now(o, now).shifted(shift), Rect::of(&slot));
            if from != to {
                moves.insert(key.clone(), (from, to));
            }
        };
        for &o in &old_near {
            match new_at.get(&self.entries[o].key) {
                Some(&n) if !fade => consider(o, n, &mut moves),
                // A fade keeps a copy of every old tile near the window, which goes out where it
                // stood while the new arrangement comes in.
                Some(_) => {
                    // Only what is in view, and a little around it, is worth a copy: each one
                    // is a card drawn every frame, and the fade is over before the page can be
                    // scrolled to the rest.
                    let rect = self.rect_now(o, now);
                    let margin = self.height.max(600.0) * FADE_MARGIN;
                    let (near_top, near_bottom) = (
                        self.above - margin,
                        self.above + self.height.max(600.0) + margin,
                    );
                    if rect.bottom() > near_top && rect.y < near_bottom {
                        // As much of it as shows now: a tile still coming in from a fade before
                        // goes out from there.
                        let key = &self.entries[o].key;
                        ghosts.push(Ghost {
                            key: key.clone(),
                            rect,
                            video: self.entries[o].item.video,
                            delay: 0.0,
                            alpha0: self.presence(key, now),
                        });
                        departed.push(self.entries[o].model);
                    }
                }
                None => {
                    ghosts.push(Ghost {
                        key: self.entries[o].key.clone(),
                        rect: self.rect_now(o, now).shifted(shift),
                        video: self.entries[o].item.video,
                        delay: 0.0,
                        alpha0: 1.0,
                    });
                    departed.push(self.entries[o].model);
                }
            }
        }
        for &n in &new_near {
            let key = &next[n].key;
            match old_at.get(key) {
                _ if fade => {}
                Some(&o) if !moves.contains_key(key) => consider(o, n, &mut moves),
                Some(_) => {}
                None => {
                    born.insert(key.clone(), 0.0);
                }
            }
        }
        // A card still on its way in keeps how far in it was.
        if let Some(prev) = self.transition.as_ref().filter(|_| !fade) {
            for key in prev.born.keys().filter(|k| new_at.contains_key(*k)) {
                let in_now = self.presence(key, now);
                if in_now < 1.0 {
                    born.insert(key.clone(), in_now);
                }
            }
        }
        let mut arrive = HashMap::new();
        if fade {
            self.stagger(&mut ghosts);
            // The new tiles come in in reading order too, over the same view.
            let slots = new_layout.slots(&new_items, new_window);
            let rects: Vec<Rect> = slots.iter().map(Rect::of).collect();
            for (s, turn) in slots.iter().zip(self.turns(&rects)) {
                arrive.insert(next[s.index].key.clone(), turn);
            }
            // A fade cut short by another one: the tiles of the one before go on fading from
            // how much of them the eye saw, over the tiles of the arrangement they were hiding,
            // which now fade out in their turn. Nothing jumps.
            self.carried.clear();
            if let Some(prev) = self.transition.as_ref().filter(|t| t.fade) {
                for (g, old) in prev.ghosts.iter().enumerate() {
                    let alpha = prev.ghost_alpha(old, now);
                    if alpha > 0.02 {
                        self.carried.push(g);
                        ghosts.push(Ghost {
                            key: old.key.clone(),
                            rect: old.rect,
                            video: old.video,
                            delay: 0.0,
                            alpha0: alpha,
                        });
                    }
                }
            }
        }
        trace_shuffle!(
            ghosts = ghosts.len(),
            moves = moves.len(),
            born = born.len(),
            replaced_running = self.transition.as_ref().is_some_and(|t| t.running(now)),
            "transition made"
        );
        self.above += shift;
        self.shift += shift;
        self.items = new_items;
        self.at = new_at;
        self.entries = next;
        self.layout = new_layout;
        self.transition =
            (!moves.is_empty() || !born.is_empty() || !ghosts.is_empty()).then_some(Transition {
                start: now,
                begun: false,
                armed: None,
                pictures: (0, now),
                last: now,
                fade,
                arrive,
                moves,
                born,
                ghosts,
            });
        departed
    }

    /// Gives the old tiles of a fade their turns: the ones in view go out in reading order, the
    /// first at once and the last [`FADE_SPREAD`] later; those above the view go with the first
    /// and those below with the last, so the whole thing stays as short however long the page is.
    fn stagger(&self, ghosts: &mut [Ghost<K>]) {
        let rects: Vec<Rect> = ghosts.iter().map(|g| g.rect).collect();
        for (g, turn) in ghosts.iter_mut().zip(self.turns(&rects)) {
            g.delay = turn;
        }
    }

    /// The turn of each of `rects` (in reading order) in a half of a fade, as a share of
    /// [`FADE_SPREAD`]: the ones in view one after another, at most [`FADE_STEP`] apart; those
    /// above the view with the first and those below with the last.
    fn turns(&self, rects: &[Rect]) -> Vec<f32> {
        let (top, bottom) = (self.above, self.above + self.height.max(600.0));
        let in_view = |r: &Rect| r.bottom() > top && r.y < bottom;
        let seen = rects.iter().filter(|r| in_view(r)).count();
        let step = if seen < 2 {
            0.0
        } else {
            (FADE_STEP.as_secs_f32() / FADE_SPREAD.as_secs_f32()).min(1.0 / (seen - 1) as f32)
        };
        let mut rank = 0usize;
        rects
            .iter()
            .map(|r| {
                if r.bottom() <= top {
                    0.0
                } else if r.y >= bottom {
                    1.0
                } else {
                    rank += 1;
                    (rank - 1) as f32 * step
                }
            })
            .collect()
    }

    /// What the window must be given at `now`, if anything changed since it was last given.
    #[cfg(test)]
    pub fn update(&mut self, now: Instant) -> Option<Frame<K>> {
        self.update_when(now, |_| true)
    }

    /// [`Presenter::update`], where `ready` says whether the picture of a tile that is in view
    /// is there. A fade of the whole page does not begin until the new arrangement has its
    /// pictures (or they stop coming, or [`PICTURES_WAIT`] is up): the old tiles stay whole
    /// meanwhile, so nothing is seen of the wait.
    pub fn update_when(
        &mut self,
        now: Instant,
        ready: impl Fn(&Tile<K>) -> bool,
    ) -> Option<Frame<K>> {
        self.settle_waiting(now);
        self.ensure_layout();
        if let Some(t) = self.transition.as_mut() {
            if !t.begun {
                t.armed.get_or_insert(now);
                if !t.fade {
                    t.start = now;
                    t.begun = true;
                    t.last = now;
                }
            } else {
                let gap = now.saturating_duration_since(t.last);
                if let Some(stall) = self.stall.filter(|&stall| gap > stall) {
                    t.start += gap - stall;
                }
                t.last = now;
            }
        }
        if let Some(t) = self.transition.as_ref().filter(|t| t.fade) {
            trace_shuffle!(
                begun = t.begun,
                progress = t.progress(now),
                since_start_ms = now.saturating_duration_since(t.start).as_millis() as u64,
                gap_ms = now.saturating_duration_since(t.last).as_millis() as u64,
                "frame"
            );
        }
        if self
            .transition
            .as_ref()
            .is_some_and(|t| t.progress(now) >= 1.0)
        {
            // The last frame of the glide is the settled layout.
            trace_shuffle!("transition finished");
            self.transition = None;
            self.dirty = true;
        }
        if self.entries.is_empty() {
            let had = self.dirty || !self.held.is_empty() || !self.lanes.is_empty();
            self.layout = Layout::default();
            self.held = 0..0;
            self.dirty = false;
            self.lanes.clear();
            self.lane_of.clear();
            return had.then(|| Frame {
                lanes: Vec::new(),
                height: 0.0,
                visible: 0..0,
                shift: std::mem::take(&mut self.shift),
            });
        }
        if self.width < 1.0 {
            return None;
        }
        let (top, bottom) = (self.above, self.above + self.height.max(0.0));
        let rows = self.layout.rows_near(top, bottom, BUFFER_ROWS);
        if !self.dirty && self.transition.is_none() && rows == self.held {
            return None;
        }
        self.dirty = false;
        self.held = rows.clone();

        let mut tiles: Vec<Tile<K>> = Vec::new();
        let mut near: HashSet<K> = HashSet::new();
        let slots = self.layout.slots(&self.items, rows);
        let e = self.transition.as_ref().map_or(1.0, |t| t.eased(now));
        for s in &slots {
            let entry = &self.entries[s.index];
            near.insert(entry.key.clone());
            let rect = match self
                .transition
                .as_ref()
                .and_then(|t| t.moves.get(&entry.key))
            {
                Some((from, to)) => from.lerp(*to, e),
                None => Rect::of(s),
            };
            tiles.push(self.tile(entry, rect, s.video, now));
        }
        if let Some(t) = &self.transition {
            // Cards gliding from or to somewhere outside the rows held, but still near the window.
            let (reach_top, reach_bottom) = self.reach();
            for (key, (from, to)) in &t.moves {
                if near.contains(key) {
                    continue;
                }
                let Some(&i) = self.at.get(key) else { continue };
                let rect = from.lerp(*to, e);
                if rect.bottom() >= reach_top && rect.y <= reach_bottom {
                    tiles.push(self.tile(&self.entries[i], rect, self.items[i].video, now));
                }
            }
            for (g, ghost) in t.ghosts.iter().enumerate() {
                tiles.push(Tile {
                    key: ghost.key.clone(),
                    model: g,
                    gone: true,
                    rect: ghost.rect,
                    video: ghost.video,
                    alpha: if t.fade {
                        t.ghost_alpha(ghost, now)
                    } else {
                        1.0 - e
                    },
                    scale: if t.fade {
                        1.0
                    } else {
                        1.0 - (1.0 - ENTER_SCALE) * e
                    },
                });
            }
        }
        self.begin_when_pictures_are_in(&tiles, now, &ready);
        let visible = self.layout.items_in(top, bottom);
        let visible = match (self.entries.get(visible.start), visible.end.checked_sub(1)) {
            (Some(first), Some(last)) if !visible.is_empty() => {
                first.model..self.entries[last].model + 1
            }
            _ => 0..0,
        };
        Some(Frame {
            lanes: self.assign_lanes(tiles),
            height: self.layout.height,
            visible,
            shift: std::mem::take(&mut self.shift),
        })
    }

    /// A fade that waits for its pictures begins once the tiles in view have them.
    fn begin_when_pictures_are_in(
        &mut self,
        tiles: &[Tile<K>],
        now: Instant,
        ready: &impl Fn(&Tile<K>) -> bool,
    ) {
        let (top, bottom) = (self.above, self.above + self.height.max(0.0));
        let Some(t) = self.transition.as_mut().filter(|t| !t.begun) else {
            return;
        };
        let (mut seen, mut have) = (0usize, 0usize);
        for tile in tiles
            .iter()
            .filter(|t| !t.gone && t.rect.bottom() > top && t.rect.y < bottom)
        {
            seen += 1;
            have += usize::from(ready(tile));
        }
        let armed = t.armed.unwrap_or(now);
        if have != t.pictures.0 {
            t.pictures = (have, now);
        }
        if have == seen
            || now >= armed + PICTURES_WAIT
            || now >= t.pictures.1.max(armed) + PICTURES_QUIET
        {
            trace_shuffle!(
                seen,
                have,
                waited_ms = now.saturating_duration_since(armed).as_millis() as u64,
                all_in = have == seen,
                wait_cap = now >= armed + PICTURES_WAIT,
                went_quiet = now >= t.pictures.1.max(armed) + PICTURES_QUIET,
                "fade begins"
            );
            t.start = now;
            t.begun = true;
            t.last = now;
        }
    }

    fn tile(&self, entry: &Entry<K>, rect: Rect, video: bool, now: Instant) -> Tile<K> {
        let presence = self.presence(&entry.key, now);
        let fade = self.transition.as_ref().is_some_and(|t| t.fade);
        Tile {
            key: entry.key.clone(),
            model: entry.model,
            gone: false,
            rect,
            video,
            alpha: presence,
            // The tiles of a fade are in place and whole from the start; they come in once the
            // old ones are gone.
            scale: if fade {
                1.0
            } else {
                ENTER_SCALE + (1.0 - ENTER_SCALE) * presence
            },
        }
    }

    /// Cards that waited long enough take their place.
    fn settle_waiting(&mut self, now: Instant) {
        if self.first_seen.values().any(|t| now >= *t + HOLD) {
            self.settle(now);
        }
    }

    /// Puts each tile in the lane its card had, and the others in free lanes. The tiles of cards
    /// that are going are put after all the others, so they are drawn over them (a card that is
    /// only in a different place has a tile of each kind, with the same key).
    fn assign_lanes(&mut self, tiles: Vec<Tile<K>>) -> Vec<Option<Tile<K>>> {
        let mut lanes: Vec<Option<Tile<K>>> = (0..self.lanes.len()).map(|_| None).collect();
        let mut rest = Vec::new();
        let mut going = Vec::new();
        for tile in tiles {
            if tile.gone {
                going.push(tile);
                continue;
            }
            match self.lane_of.get(&tile.key) {
                Some(&l) if l < lanes.len() && lanes[l].is_none() => lanes[l] = Some(tile),
                _ => rest.push(tile),
            }
        }
        for tile in rest {
            match lanes.iter().position(Option::is_none) {
                Some(l) => lanes[l] = Some(tile),
                None => lanes.push(Some(tile)),
            }
        }
        while lanes.last().is_some_and(Option::is_none) {
            lanes.pop();
        }
        self.lanes = lanes
            .iter()
            .map(|t| t.as_ref().map(|t| t.key.clone()))
            .collect();
        self.lane_of = self
            .lanes
            .iter()
            .enumerate()
            .filter_map(|(l, k)| Some((k.clone()?, l)))
            .collect();
        lanes.extend(going.into_iter().map(Some));
        lanes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 1000.0;

    fn entry(key: u32, aspect: f32) -> Entry<u32> {
        Entry {
            key,
            item: Item {
                aspect,
                below: 0.0,
                video: false,
            },
            model: key as usize,
            ready: true,
        }
    }

    /// Cards numbered from `range`, all 3:2, `model` counting from the first.
    fn list(range: Range<u32>) -> Vec<Entry<u32>> {
        range
            .enumerate()
            .map(|(m, k)| Entry {
                model: m,
                ..entry(k, 1.5)
            })
            .collect()
    }

    /// A presenter that has been given `cards` and a window `above` pixels down, and its first
    /// frame.
    fn presenter(cards: Vec<Entry<u32>>, above: f32) -> (Presenter<u32>, Instant, Frame<u32>) {
        let t0 = Instant::now();
        let mut p = Presenter::default();
        p.set_view(W, above, 600.0);
        p.set_entries(cards, t0);
        let first = p.update(t0).expect("the first frame");
        (p, t0, first)
    }

    /// `list(0..n)` with `new` put in at `at`, the model rows counted again.
    fn with(n: u32, at: usize, new: Vec<Entry<u32>>) -> Vec<Entry<u32>> {
        let mut cards = list(0..n);
        for (i, c) in new.into_iter().enumerate() {
            cards.insert(at + i, c);
        }
        for (m, c) in cards.iter_mut().enumerate() {
            c.model = m;
        }
        cards
    }

    fn tile_of(frame: &Frame<u32>, key: u32) -> Option<Tile<u32>> {
        frame
            .lanes
            .iter()
            .flatten()
            .find(|t| t.key == key && !t.gone)
            .cloned()
    }

    fn after(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn transient_zero_geometry_keeps_the_grid_and_scroll_position() {
        let (mut p, t0, _) = presenter(list(0..200), 1200.0);
        let before = p.view();
        let height = p.total_height();
        p.set_view(0.0, 0.0, 0.0);
        assert_eq!(p.view(), before);
        assert_eq!(p.total_height(), height);
        assert!(p.update(after(t0, 10)).is_none());
    }

    #[test]
    fn the_diff_tells_new_and_gone_cards_and_whether_the_order_held() {
        let d = diff(&[1, 2, 3, 4], &[1, 5, 3, 4, 6]);
        assert_eq!(d.kept, vec![(0, 0), (2, 2), (3, 3)]);
        assert_eq!(d.born, vec![1, 4]);
        assert_eq!(d.gone, vec![1]);
        assert!(d.in_order);
        // The same cards in another order are kept, but not in order.
        let d = diff(&[1, 2, 3], &[3, 1, 2]);
        assert_eq!(d.kept.len(), 3);
        assert!(d.born.is_empty() && d.gone.is_empty() && !d.in_order);
        // Front, middle and end insertions, and nothing.
        assert_eq!(diff(&[1, 2], &[0, 1, 2]).born, vec![0]);
        assert_eq!(diff(&[1, 2], &[1, 9, 2]).born, vec![1]);
        assert_eq!(diff(&[1, 2], &[1, 2, 9]).born, vec![2]);
        assert_eq!(diff(&[1, 2], &[1, 2]), diff(&[1, 2], &[1, 2]));
        assert!(diff::<u32>(&[], &[]).in_order);
        assert_eq!(diff(&[1, 2], &[]).gone, vec![0, 1]);
    }

    #[test]
    fn the_curve_starts_and_ends_at_rest_and_never_overshoots() {
        assert_eq!(ease(0.0), 0.0);
        assert_eq!(ease(1.0), 1.0);
        assert!((ease(0.5) - 0.5).abs() < 1e-6);
        assert_eq!(ease(-3.0), 0.0);
        assert_eq!(ease(7.0), 1.0);
        let mut last = 0.0;
        for i in 0..=100 {
            let v = ease(i as f32 / 100.0);
            assert!(v >= last && v <= 1.0);
            last = v;
        }
    }

    #[test]
    fn rects_are_interpolated_in_every_part() {
        let a = Rect {
            x: 0.0,
            y: 10.0,
            w: 100.0,
            h: 50.0,
            below: 0.0,
        };
        let b = Rect {
            x: 200.0,
            y: 110.0,
            w: 300.0,
            h: 150.0,
            below: 20.0,
        };
        assert_eq!(a.lerp(b, 0.0), a);
        assert_eq!(a.lerp(b, 1.0), b);
        let m = a.lerp(b, 0.5);
        assert_eq!(
            (m.x, m.y, m.w, m.h, m.below),
            (100.0, 60.0, 200.0, 100.0, 10.0)
        );
    }

    #[test]
    fn an_inserted_card_makes_the_ones_after_it_glide_and_not_jump() {
        let (mut p, t0, first) = presenter(list(0..30), 0.0);
        assert!(
            p.update(after(t0, 1)).is_none(),
            "nothing changed, nothing to give"
        );
        let was = tile_of(&first, 0).unwrap().rect;
        assert_eq!(was.x, 0.0);
        // Card 100 arrives in front of everything.
        let gone = p.set_entries(with(30, 0, vec![entry(100, 1.5)]), after(t0, 10));
        assert!(gone.is_empty());
        let start = p.update(after(t0, 10)).unwrap();
        let mid = p.update(after(t0, 130)).unwrap();
        let end = p.update(after(t0, 400)).unwrap();
        // Card 0 was first; it ends up second, and in between it is somewhere between.
        let (a, b, c) = (
            tile_of(&start, 0).unwrap().rect,
            tile_of(&mid, 0).unwrap().rect,
            tile_of(&end, 0).unwrap().rect,
        );
        assert_eq!(a, was, "the glide starts where the card was");
        assert!(c.x > 0.0);
        let travelled = (b.x - a.x).abs() + (b.y - a.y).abs();
        let whole = (c.x - a.x).abs() + (c.y - a.y).abs();
        assert!(
            travelled > 0.0 && travelled < whole,
            "{travelled} of {whole}"
        );
        // The new card is on its way in, then in.
        let (s, e) = (tile_of(&start, 100).unwrap(), tile_of(&end, 100).unwrap());
        assert!(s.alpha < 0.05 && s.scale < 0.95);
        assert_eq!((e.alpha, e.scale), (1.0, 1.0));
        // And the glide is over: no more ticks wanted.
        assert!(!p.wants_ticks());
    }

    #[test]
    fn a_card_keeps_its_lane_while_the_cards_around_it_change() {
        let (mut p, t0, first) = presenter(list(0..30), 0.0);
        let lane_of = |f: &Frame<u32>, key: u32| {
            f.lanes
                .iter()
                .position(|t| t.as_ref().is_some_and(|t| t.key == key && !t.gone))
        };
        // Lanes were handed out in layout order: card 10 is in lane 10.
        assert_eq!(lane_of(&first, 10), Some(10));
        p.set_entries(with(30, 3, vec![entry(100, 1.0)]), after(t0, 5));
        let f = p.update(after(t0, 5)).unwrap();
        // After the insertion it still is, although it now stands one place later in the list.
        assert_eq!(lane_of(&f, 10), Some(10));
        assert_eq!(f.lanes[10].as_ref().unwrap().model, 11);
        assert!(lane_of(&f, 100).is_some());
    }

    #[test]
    fn a_removed_card_fades_out_where_it_stood_and_is_gone_when_the_glide_ends() {
        let (mut p, t0, first) = presenter(list(0..30), 0.0);
        let stood = tile_of(&first, 4).unwrap().rect;
        let mut cards = list(0..30);
        cards.remove(4);
        for (m, c) in cards.iter_mut().enumerate() {
            c.model = m;
        }
        let gone = p.set_entries(cards, after(t0, 20));
        assert_eq!(
            gone,
            vec![4],
            "the model row of the card, to be copied before it goes"
        );
        let f = p.update(after(t0, 20)).unwrap();
        let ghost = f.lanes.iter().flatten().find(|t| t.gone).unwrap();
        assert_eq!(ghost.model, 0);
        assert_eq!(ghost.rect, stood);
        assert!(ghost.alpha > 0.99);
        let f = p.update(after(t0, 20 + 120)).unwrap();
        let ghost = f.lanes.iter().flatten().find(|t| t.gone).unwrap();
        assert!(ghost.alpha > 0.2 && ghost.alpha < 0.8);
        let f = p.update(after(t0, 20 + 300)).unwrap();
        assert!(f.lanes.iter().flatten().all(|t| !t.gone));
        assert!(!p.wants_ticks());
    }

    #[test]
    fn a_new_card_waits_for_its_shape_but_not_for_long() {
        let (mut p, t0, _) = presenter(list(0..30), 0.0);
        let height = p.total_height();
        let waiting = |key: u32, model: usize| Entry {
            ready: false,
            model,
            ..entry(key, 4.0 / 3.0)
        };
        let mut cards = list(0..30);
        cards.push(waiting(100, 30));
        p.set_entries(cards.clone(), after(t0, 10));
        // Held out: not in the layout, but the frame timer is wanted.
        assert!(p.wants_ticks());
        assert!(p.update(after(t0, 600)).is_none());
        assert_eq!(p.total_height(), height);
        // Its shape is known now: it takes its place.
        cards[30].ready = true;
        p.set_entries(cards.clone(), after(t0, 700));
        assert!(p.update(after(t0, 700)).is_some());
        assert!(p.at.contains_key(&100));
        // One that is never ready is let in once the wait is over, and not before.
        cards.push(waiting(101, 31));
        p.set_entries(cards, after(t0, 1000));
        assert!(!p.at.contains_key(&101));
        let hold = HOLD.as_millis() as u64;
        let _ = p.update(after(t0, 1000 + hold - 50));
        assert!(!p.at.contains_key(&101));
        assert!(p.update(after(t0, 1000 + hold + 50)).is_some());
        assert!(p.at.contains_key(&101));
    }

    #[test]
    fn the_first_cards_of_a_page_and_a_different_list_appear_at_once() {
        let t0 = Instant::now();
        let mut p: Presenter<u32> = Presenter::default();
        p.set_view(W, 0.0, 600.0);
        let mut cards = list(0..20);
        cards.iter_mut().for_each(|c| c.ready = false);
        p.set_entries(cards, t0);
        let f = p.update(t0).unwrap();
        assert!(!p.wants_ticks());
        assert!(
            f.lanes
                .iter()
                .flatten()
                .all(|t| t.alpha == 1.0 && t.scale == 1.0)
        );
        // Almost nothing in common with what is shown: another list, no ghosts and no waiting.
        let mut other = list(100..120);
        other.iter_mut().for_each(|c| c.ready = false);
        let gone = p.set_entries(other, after(t0, 50));
        assert!(gone.is_empty() && !p.wants_ticks());
        let f = p.update(after(t0, 50)).unwrap();
        assert!(f.lanes.iter().flatten().all(|t| !t.gone && t.alpha == 1.0));
    }

    #[test]
    fn a_page_scrolled_down_keeps_the_card_at_the_top_of_the_view_where_it_was() {
        // Far enough down that several rows of cards are above the view.
        let (mut p, t0, before) = presenter(list(0..200), 1200.0);
        // The first card of the first row that ends below the view's top edge.
        let anchor = before
            .lanes
            .iter()
            .flatten()
            .filter(|t| t.rect.bottom() > 1200.0)
            .min_by(|a, b| a.rect.y.total_cmp(&b.rect.y).then(a.model.cmp(&b.model)))
            .unwrap()
            .clone();
        // Six cards come in at the very top of the list.
        p.set_entries(with(200, 0, list(1000..1006)), after(t0, 10));
        let f = p.update(after(t0, 10)).unwrap();
        assert!(
            f.shift > 0.0,
            "the page must move down by what came in above"
        );
        // On the screen a card is at its y less how far the page is scrolled. The page moved by
        // `shift`, so the anchor is where it was when the glide starts and when it ends.
        let start = tile_of(&f, anchor.key).unwrap();
        assert!((start.rect.y - f.shift - anchor.rect.y).abs() < 0.01);
        let end = p.update(after(t0, 500)).unwrap();
        let last = tile_of(&end, anchor.key).unwrap();
        assert!((last.rect.y - f.shift - anchor.rect.y).abs() < 0.01);
        // Taken once.
        assert_eq!(end.shift, 0.0);
    }

    #[test]
    fn a_page_at_the_top_is_not_anchored_and_a_reorder_is_not_either() {
        let (mut p, t0, _) = presenter(list(0..60), 0.0);
        p.set_entries(with(60, 0, list(2000..2004)), after(t0, 5));
        assert_eq!(p.update(after(t0, 5)).unwrap().shift, 0.0);
        // Scrolled, but the cards were reordered: the view does not run after one card.
        let (mut p, t0, _) = presenter(list(0..200), 1200.0);
        let mut cards = list(0..200);
        cards.reverse();
        for (m, c) in cards.iter_mut().enumerate() {
            c.model = m;
        }
        p.set_entries(cards, after(t0, 5));
        assert_eq!(p.update(after(t0, 5)).unwrap().shift, 0.0);
    }

    #[test]
    fn a_change_of_width_or_size_is_not_animated() {
        let (mut p, t0, _) = presenter(list(0..40), 0.0);
        p.set_view(500.0, 0.0, 600.0);
        let f = p.update(after(t0, 5)).unwrap();
        assert!(!p.wants_ticks());
        assert!(f.lanes.iter().flatten().all(|t| t.alpha == 1.0));
        p.set_scale(2.0);
        assert!(p.update(after(t0, 6)).is_some());
        assert!(!p.wants_ticks());
    }

    #[test]
    fn a_second_change_during_a_glide_goes_on_from_where_the_tiles_are() {
        let (mut p, t0, _) = presenter(list(0..40), 0.0);
        p.set_entries(with(40, 0, vec![entry(100, 1.5)]), after(t0, 0));
        p.update(after(t0, 0)).unwrap();
        let mid = p.update(after(t0, 120)).unwrap();
        let seen = tile_of(&mid, 5).unwrap().rect;
        let fresh = tile_of(&mid, 100).unwrap();
        // Another card comes in before the first glide is over.
        let mut cards = with(40, 0, vec![entry(100, 1.5)]);
        cards.insert(0, entry(101, 1.5));
        for (m, c) in cards.iter_mut().enumerate() {
            c.model = m;
        }
        p.set_entries(cards, after(t0, 120));
        let again = p.update(after(t0, 120)).unwrap();
        assert_eq!(tile_of(&again, 5).unwrap().rect, seen);
        // The first new card does not start over from nothing.
        let carried = tile_of(&again, 100).unwrap();
        assert!((carried.alpha - fresh.alpha).abs() < 1e-5 && carried.alpha > 0.05);
    }

    #[test]
    fn nothing_is_given_twice_and_an_empty_page_empties_the_window_once() {
        let (mut p, t0, _) = presenter(list(0..30), 0.0);
        assert!(p.update(after(t0, 1)).is_none());
        p.set_entries(Vec::new(), after(t0, 2));
        let f = p
            .update(after(t0, 2))
            .expect("the window still holds the old tiles");
        assert!(f.lanes.is_empty() && f.height == 0.0 && f.visible.is_empty());
        assert!(p.update(after(t0, 3)).is_none());
    }

    #[test]
    fn a_window_below_the_end_of_the_cards_holds_none() {
        let (_, _, f) = presenter(list(0..10), 90_000.0);
        assert!(f.lanes.is_empty() && f.visible.is_empty());
    }

    /// `list(0..n)` in another order: `order` gives the keys, the model rows counted again.
    fn arranged(order: impl IntoIterator<Item = u32>) -> Vec<Entry<u32>> {
        order
            .into_iter()
            .enumerate()
            .map(|(m, k)| Entry {
                model: m,
                ..entry(k, 1.5)
            })
            .collect()
    }

    #[test]
    fn the_moved_share_counts_what_left_the_order_and_not_what_was_added_or_removed() {
        // Pure insertions and removals move nobody.
        assert_eq!(diff(&[1, 2, 3, 4], &[9, 1, 2, 8, 3, 4]).moved(), 0);
        assert_eq!(diff(&[1, 2, 3, 4], &[1, 3]).moved(), 0);
        // One card to the front: one moved, the others kept their order.
        assert_eq!(diff(&[1, 2, 3, 4, 5], &[3, 1, 2, 4, 5]).moved(), 1);
        // Reversed: all but one.
        assert_eq!(diff(&[1, 2, 3, 4], &[4, 3, 2, 1]).moved(), 3);
        assert_eq!(diff::<u32>(&[], &[]).moved(), 0);
    }

    #[test]
    fn only_a_reorder_or_a_wide_shuffle_is_faded() {
        let old: Vec<u32> = (0..100).collect();
        // A download, a delete and a change of the same cards in place glide.
        let mut added = old.clone();
        added.insert(0, 500);
        assert!(!reorders(&diff(&old, &added)));
        assert!(!reorders(&diff(&old, &old[3..])));
        assert!(!reorders(&diff(&old, &old)));
        // A rename that put one card elsewhere glides too.
        let mut one = old.clone();
        let card = one.remove(10);
        one.insert(60, card);
        assert!(!reorders(&diff(&old, &one)));
        // Name, newest, shuffle: the same cards in another order fade.
        let mut reversed = old.clone();
        reversed.reverse();
        assert!(reorders(&diff(&old, &reversed)));
        let shuffled: Vec<u32> = (0..100).map(|i| (i * 37) % 100).collect();
        assert!(reorders(&diff(&old, &shuffled)));
        // Even with a card arriving at the same time.
        let mut both = reversed.clone();
        both.insert(5, 500);
        assert!(reorders(&diff(&old, &both)));
        // Just over a fifth out of order fades, just under does not.
        let mut some = old.clone();
        for i in 0..21 {
            some.swap(i * 4, i * 4 + 1);
        }
        let d = diff(&old, &some);
        assert_eq!(d.moved(), 21);
        assert!(reorders(&d));
        let mut few = old.clone();
        for i in 0..19 {
            few.swap(i * 4, i * 4 + 1);
        }
        assert!(!reorders(&diff(&old, &few)));
    }

    fn old_tiles(f: &Frame<u32>) -> Vec<Tile<u32>> {
        f.lanes
            .iter()
            .flatten()
            .filter(|t| t.gone)
            .cloned()
            .collect()
    }

    #[test]
    fn a_fade_keeps_copies_of_the_old_tiles_in_view_and_not_of_the_whole_page() {
        let (mut p, t0, first) = presenter(list(0..400), 0.0);
        let in_view = first
            .lanes
            .iter()
            .flatten()
            .filter(|t| t.rect.y < 600.0)
            .count();
        let departed = p.set_entries(arranged((0..400).rev()), after(t0, 10));
        assert!(!departed.is_empty());
        let old = old_tiles(&p.update(after(t0, 10)).unwrap());
        assert!(old.iter().any(|t| t.rect.y < 600.0));
        // A window and a quarter above and below it, never the three windows of reach.
        assert!(
            old.len() <= in_view * 2,
            "{} copies for {in_view} in view",
            old.len()
        );
    }

    #[test]
    fn a_reorder_puts_the_new_arrangement_in_place_and_fades_the_old_one_out_over_it() {
        let (mut p, t0, first) = presenter(list(0..30), 0.0);
        assert!(!first.lanes.is_empty());
        let departed = p.set_entries(arranged((0..30).rev()), after(t0, 10));
        assert!(
            !departed.is_empty(),
            "the old tiles are kept for fading out"
        );
        let start = p.update(after(t0, 10)).unwrap();
        assert!(p.wants_ticks());
        let new_tiles: Vec<_> = start.lanes.iter().flatten().filter(|t| !t.gone).collect();
        let old = old_tiles(&start);
        assert!(!new_tiles.is_empty() && !old.is_empty());
        // The new tiles are where they will rest from the first frame, whole but not shown yet;
        // the old ones are all there.
        assert!(new_tiles.iter().all(|t| t.alpha == 0.0 && t.scale == 1.0));
        assert!(old.iter().all(|t| t.alpha > 0.99 && t.scale == 1.0));
        let settled = {
            let mut fresh = Presenter::default();
            fresh.set_view(W, 0.0, 600.0);
            fresh.set_entries(arranged((0..30).rev()), t0);
            fresh.update(t0).unwrap()
        };
        for t in &new_tiles {
            if let Some(end) = tile_of(&settled, t.key) {
                assert_eq!(t.rect, end.rect, "nothing moves");
            }
        }
        // The old ones stand where the cards were.
        let mut compared = 0;
        for g in &old {
            if let Some(was) = tile_of(&first, g.key) {
                assert_eq!(g.rect, was.rect);
                compared += 1;
            }
        }
        assert!(compared > 0);
        // They go out one after another from the top left: at any moment an earlier tile has
        // faded at least as far as a later one, and half way through some have and some have not.
        let mid = old_tiles(&p.update(after(t0, 10 + 140)).unwrap());
        let mut in_order = mid.clone();
        in_order.sort_by(|a, b| {
            (a.rect.y, a.rect.x)
                .partial_cmp(&(b.rect.y, b.rect.x))
                .unwrap()
        });
        assert!(in_order.windows(2).all(|w| w[0].alpha <= w[1].alpha + 1e-4));
        assert!(in_order.first().unwrap().alpha < 0.5);
        assert!(in_order.last().unwrap().alpha > 0.5);
        // Done: nothing left of the old one, the new one whole, and no more ticks.
        let done = 10 + FADE_DURATION.as_millis() as u64 + 10;
        let end = p.update(after(t0, done)).unwrap();
        assert!(
            end.lanes
                .iter()
                .flatten()
                .all(|t| !t.gone && t.alpha == 1.0)
        );
        assert!(!p.wants_ticks());
        assert!(p.update(after(t0, done + 100)).is_none());
    }

    #[test]
    fn the_old_tiles_of_a_fade_are_drawn_over_the_new_ones() {
        let (mut p, t0, _) = presenter(list(0..30), 0.0);
        p.set_entries(arranged((0..30).rev()), t0);
        let f = p.update(t0).unwrap();
        let first_old = f
            .lanes
            .iter()
            .position(|t| t.as_ref().is_some_and(|t| t.gone));
        let last_new = f
            .lanes
            .iter()
            .rposition(|t| t.as_ref().is_some_and(|t| !t.gone));
        assert!(first_old.unwrap() > last_new.unwrap());
        // Over the frames the new tiles keep their lanes.
        let lane_of = |f: &Frame<u32>, k: u32| {
            f.lanes
                .iter()
                .position(|t| t.as_ref().is_some_and(|t| t.key == k && !t.gone))
        };
        let later = p.update(after(t0, 100)).unwrap();
        for k in 0..30 {
            assert_eq!(lane_of(&f, k), lane_of(&later, k));
        }
    }

    #[test]
    fn on_a_scrolled_page_the_fade_runs_over_what_is_in_view_and_not_from_the_top_of_the_page() {
        let (mut p, t0, first) = presenter(list(0..300), 3000.0);
        let mut cards = list(0..300);
        cards.reverse();
        for (m, c) in cards.iter_mut().enumerate() {
            c.model = m;
        }
        assert!(
            first
                .lanes
                .iter()
                .flatten()
                .all(|t| t.rect.bottom() > 2000.0)
        );
        p.set_entries(cards, t0);
        p.update(t0).unwrap();
        // A little in: the tiles at the top of the view are already going, those at its foot not.
        let f = p.update(after(t0, 60)).unwrap();
        let mut old = old_tiles(&f);
        old.retain(|t| t.rect.bottom() > 3000.0 && t.rect.y < 3600.0);
        old.sort_by(|a, b| a.rect.y.partial_cmp(&b.rect.y).unwrap());
        assert!(old.first().unwrap().alpha < 0.95);
        assert!(old.last().unwrap().alpha > 0.99);
        // And it is over in the usual time.
        p.update(after(t0, FADE_DURATION.as_millis() as u64 + 10))
            .unwrap();
        assert!(!p.wants_ticks());
    }

    #[test]
    fn a_second_telling_of_the_same_order_does_not_cut_a_fade_short() {
        let (mut p, t0, _) = presenter(list(0..30), 0.0);
        p.set_entries(arranged((0..30).rev()), t0);
        p.update(t0).unwrap();
        // Part way through, the same cards arrive again with their pictures' shapes now known.
        let again: Vec<Entry<u32>> = (0..30)
            .rev()
            .enumerate()
            .map(|(m, k)| Entry {
                model: m,
                ..entry(k, 1.25)
            })
            .collect();
        p.set_entries(again, after(t0, 60));
        let f = p.update(after(t0, 70)).unwrap();
        assert!(p.wants_ticks(), "the fade goes on");
        assert!(!old_tiles(&f).is_empty());
        // The new arrangement is the one with the shapes now known.
        let reference = {
            let (mut q, q0, _) = presenter(list(0..30), 0.0);
            q.set_entries(
                (0..30)
                    .rev()
                    .enumerate()
                    .map(|(m, k)| Entry {
                        model: m,
                        ..entry(k, 1.25)
                    })
                    .collect(),
                q0,
            );
            q.update(q0).unwrap()
        };
        let live = |f: &Frame<u32>| {
            f.lanes
                .iter()
                .flatten()
                .filter(|t| !t.gone)
                .map(|t| (t.key, t.rect))
                .collect::<HashMap<_, _>>()
        };
        assert_eq!(live(&f), live(&reference));
        p.update(after(t0, FADE_DURATION.as_millis() as u64 + 10))
            .unwrap();
        assert!(!p.wants_ticks());
    }

    #[test]
    fn a_fade_does_not_begin_until_the_window_is_first_given_it() {
        let (mut p, t0, _) = presenter(list(0..30), 0.0);
        p.set_entries(arranged((0..30).rev()), t0);
        // Rebuilding the page's models took longer than the whole fade.
        let late = after(t0, 600);
        let f = p.update(late).unwrap();
        assert!(old_tiles(&f).iter().all(|t| t.alpha > 0.99));
        assert!(p.wants_ticks());
        p.update(after(late, FADE_DURATION.as_millis() as u64 + 10))
            .unwrap();
        assert!(!p.wants_ticks());
    }

    #[test]
    fn a_fade_is_short_and_every_tile_gets_its_turn_within_it() {
        assert!(FADE_DURATION <= Duration::from_millis(500));
        assert_eq!(FADE_DURATION, FADE_SPREAD * 2 + FADE_OUT + FADE_IN);
        let total = FADE_DURATION.as_millis() as u64;
        // A long page takes as long as a short one: the tiles in view share the spread.
        for n in [8u32, 30, 400] {
            let (mut p, t0, _) = presenter(list(0..n), 0.0);
            p.set_entries(arranged((0..n).rev()), t0);
            p.update(t0).unwrap();
            assert!(p.update(after(t0, total - 10)).is_some());
            p.update(after(t0, total + 5)).unwrap();
            assert!(!p.wants_ticks(), "{n} cards");
        }
        assert_eq!(ease_soft(0.0), 0.0);
        assert_eq!(ease_soft(1.0), 1.0);
        assert!((ease_soft(0.5) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn a_card_out_of_view_is_scrolled_to_by_as_little_as_it_takes() {
        // In view: nothing.
        assert_eq!(reveal(300.0, 400.0, 200.0, 600.0, 16.0), 0.0);
        // Below the window: down until its foot and the margin show.
        assert_eq!(reveal(900.0, 1000.0, 200.0, 600.0, 16.0), 216.0);
        // Above it: up until its top and the margin show.
        assert_eq!(reveal(100.0, 200.0, 400.0, 600.0, 16.0), -316.0);
        // Half in view counts as out.
        assert_eq!(reveal(750.0, 850.0, 200.0, 600.0, 0.0), 50.0);
        // Taller than the window: its top, not its foot.
        assert_eq!(reveal(1000.0, 1900.0, 0.0, 600.0, 0.0), 1000.0);
        // Not further than it takes on a short window: the margin gives way.
        assert_eq!(reveal(300.0, 400.0, 0.0, 110.0, 50.0), 295.0);
    }

    #[test]
    fn a_calm_presenter_puts_changes_in_place_without_moving_anything() {
        let (mut p, t0, _) = presenter(list(0..30), 0.0);
        p.hold_still(after(t0, 1500));
        p.set_entries(with(30, 0, vec![entry(100, 1.5)]), after(t0, 10));
        let f = p.update(after(t0, 10)).unwrap();
        assert!(!p.wants_ticks());
        assert!(f.lanes.iter().flatten().all(|t| t.alpha == 1.0 && !t.gone));
        // And a reorder is no fade then.
        p.set_entries(arranged((0..30).rev()), after(t0, 20));
        let f = p.update(after(t0, 20)).unwrap();
        assert!(!p.wants_ticks());
        assert!(f.lanes.iter().flatten().all(|t| t.alpha == 1.0 && !t.gone));
        // Later on it glides again.
        p.set_entries(with(30, 0, vec![entry(101, 1.5)]), after(t0, 2000));
        p.update(after(t0, 2000)).unwrap();
        assert!(p.wants_ticks());
    }

    #[test]
    fn a_fade_is_long_and_gentle_enough_to_see() {
        assert_eq!(FADE_DURATION, Duration::from_millis(490));
        let (mut p, t0, _) = presenter(list(0..30), 0.0);
        p.set_entries(arranged((0..30).rev()), t0);
        p.update(t0).unwrap();
        // At the very start hardly any tile has begun to go.
        let early = old_tiles(&p.update(after(t0, 12)).unwrap());
        assert!(early.iter().all(|t| t.alpha > 0.9));
        // The picture keeps changing from frame to frame all the way through.
        let mut seen = Vec::new();
        for ms in (0..=FADE_DURATION.as_millis() as u64).step_by(16) {
            if let Some(f) = p.update(after(t0, ms)) {
                let sum: f32 = f.lanes.iter().flatten().map(|t| t.alpha).sum();
                seen.push((sum * 1000.0) as i64);
            }
        }
        seen.dedup();
        assert!(seen.len() >= 20, "{} distinct frames", seen.len());
    }

    fn old_alphas(f: &Frame<u32>) -> Vec<(u32, f32)> {
        old_tiles(f).iter().map(|t| (t.key, t.alpha)).collect()
    }

    #[test]
    fn a_shuffle_pressed_mid_fade_goes_on_from_what_is_seen_without_a_jump() {
        let (mut p, t0, _) = presenter(list(0..30), 0.0);
        p.set_entries(arranged((0..30).rev()), t0);
        p.update(t0).unwrap();
        let seen = p.update(after(t0, 170)).unwrap();
        let before = old_alphas(&seen);
        assert!(before.iter().any(|&(_, a)| a < 0.9 && a > 0.02));
        // Pressed again at that moment.
        let order: Vec<u32> = (0..30).map(|i| (i * 7 + 3) % 30).collect();
        let departed = p.set_entries(arranged(order), after(t0, 170));
        assert!(!departed.is_empty());
        let carried = p.carried().to_vec();
        assert!(!carried.is_empty(), "the tiles still showing are handed on");
        let again = p.update(after(t0, 170)).unwrap();
        let ghosts = old_tiles(&again);
        // The tiles of the arrangement that was under come first and whole; the handed-on ones
        // after them (so drawn over them), each as faded as it was.
        assert_eq!(ghosts.len(), departed.len() + carried.len());
        // The arrangement that was under had not begun to come in: it goes out unseen.
        assert!(ghosts[..departed.len()].iter().all(|t| t.alpha < 0.02));
        for (j, t) in ghosts[departed.len()..].iter().enumerate() {
            let (key, want) = before[carried[j]];
            assert_eq!(t.key, key);
            assert!((t.alpha - want).abs() < 1e-4, "{} vs {want}", t.alpha);
        }
        // The handed-on tiles only fade further, and in the end nothing of either is left.
        let mut last: Vec<f32> = ghosts[departed.len()..].iter().map(|t| t.alpha).collect();
        for ms in (186..=500).step_by(16) {
            let f = p.update(after(t0, ms)).unwrap();
            let now: Vec<f32> = old_tiles(&f)[departed.len()..]
                .iter()
                .map(|t| t.alpha)
                .collect();
            assert!(now.iter().zip(&last).all(|(a, b)| a <= &(b + 1e-4)));
            last = now;
        }
        let done = 170 + FADE_DURATION.as_millis() as u64 + 20;
        let end = p.update(after(t0, done)).unwrap();
        assert!(
            end.lanes
                .iter()
                .flatten()
                .all(|t| !t.gone && t.alpha == 1.0)
        );
        assert!(!p.wants_ticks());
    }

    #[test]
    fn a_fade_that_is_not_cut_short_hands_nothing_on() {
        let (mut p, t0, _) = presenter(list(0..30), 0.0);
        p.set_entries(arranged((0..30).rev()), t0);
        assert!(p.carried().is_empty());
        p.update(t0).unwrap();
        p.update(after(t0, 600)).unwrap();
        assert!(!p.wants_ticks());
        p.set_entries(arranged(0..30), after(t0, 700));
        assert!(p.carried().is_empty());
    }

    #[test]
    fn a_fade_waits_for_the_pictures_of_the_new_arrangement_and_not_for_ever() {
        let none = |_: &Tile<u32>| false;
        let (mut p, t0, _) = presenter(list(0..30), 0.0);
        p.set_entries(arranged((0..30).rev()), t0);
        // Nothing has arrived: the old tiles stay whole and the clock does not run.
        for ms in [0, 60, 120, 200] {
            let f = p.update_when(after(t0, ms), none).unwrap();
            assert!(old_tiles(&f).iter().all(|t| t.alpha == 1.0), "at {ms}");
        }
        // They are in: the fade begins now, from the start.
        let f = p.update_when(after(t0, 210), |_| true).unwrap();
        assert!(old_tiles(&f).iter().all(|t| t.alpha == 1.0));
        let f = p.update_when(after(t0, 210 + 150), |_| true).unwrap();
        assert!(old_tiles(&f).iter().any(|t| t.alpha < 0.9));
        // Pictures that keep coming are waited for, up to the limit.
        let (mut q, t0, _) = presenter(list(0..30), 0.0);
        q.set_entries(arranged((0..30).rev()), t0);
        let wait = PICTURES_WAIT.as_millis() as u64;
        for (n, ms) in (0..wait - 20).step_by(100).enumerate() {
            // One more picture each time (the first tile in view is key 29).
            let f = q
                .update_when(after(t0, ms), |t| 29 - t.key as usize <= n)
                .unwrap();
            assert!(old_tiles(&f).iter().all(|t| t.alpha == 1.0), "at {ms}");
        }
        let f = q.update_when(after(t0, wait + 40), none).unwrap();
        assert!(old_tiles(&f).iter().all(|t| t.alpha == 1.0));
        let f = q.update_when(after(t0, wait + 40 + 200), none).unwrap();
        assert!(
            old_tiles(&f).iter().any(|t| t.alpha < 1.0),
            "begun at the limit"
        );
        // Pictures that stopped coming are not waited for any longer.
        let (mut r, t0, _) = presenter(list(0..30), 0.0);
        r.set_entries(arranged((0..30).rev()), t0);
        let quiet = PICTURES_QUIET.as_millis() as u64;
        r.update_when(t0, none).unwrap();
        r.update_when(after(t0, quiet + 10), none).unwrap();
        let f = r.update_when(after(t0, quiet + 10 + 200), none).unwrap();
        assert!(old_tiles(&f).iter().any(|t| t.alpha < 1.0));
    }

    #[test]
    fn a_stalled_frame_does_not_swallow_the_fade() {
        let (mut p, t0, _) = presenter(list(0..30), 0.0);
        p.set_stall(STALL);
        p.set_entries(arranged((0..30).rev()), t0);
        p.update(t0).unwrap();
        p.update(after(t0, 16)).unwrap();
        // The window was busy for most of the fade.
        let f = p.update(after(t0, 16 + 300)).unwrap();
        let least = old_tiles(&f).iter().map(|t| t.alpha).fold(1.0f32, f32::min);
        assert!(
            least > 0.3,
            "only a stall's worth of the fade went by: {least}"
        );
        assert!(p.wants_ticks());
    }

    #[test]
    fn a_shuffle_never_shows_the_old_and_the_new_tiles_at_once() {
        for n in [5u32, 30, 400] {
            let (mut p, t0, _) = presenter(list(0..n), 0.0);
            let order: Vec<u32> = (0..n).map(|i| (i * 7 + 3) % n).collect();
            p.set_entries(arranged(order), t0);
            p.update(t0).unwrap();
            let mut came_in = false;
            for ms in (0..=FADE_DURATION.as_millis() as u64 + 8).step_by(4) {
                let Some(f) = p.update(after(t0, ms)) else {
                    continue;
                };
                let tiles: Vec<&Tile<u32>> = f.lanes.iter().flatten().collect();
                let old = tiles
                    .iter()
                    .filter(|t| t.gone)
                    .map(|t| t.alpha)
                    .fold(0.0f32, f32::max);
                let new = tiles
                    .iter()
                    .filter(|t| !t.gone)
                    .map(|t| t.alpha)
                    .fold(0.0f32, f32::max);
                assert!(
                    old < 0.02 || new < 0.02,
                    "{n} cards at {ms} ms: old {old}, new {new}"
                );
                came_in |= new > 0.02 && new < 0.98;
            }
            assert!(came_in, "{n} cards: the new tiles fade in");
            assert!(!p.wants_ticks());
        }
    }

    #[test]
    fn the_new_tiles_of_a_shuffle_come_in_from_the_top_left() {
        let (mut p, t0, _) = presenter(list(0..30), 0.0);
        p.set_entries(arranged((0..30).rev()), t0);
        p.update(t0).unwrap();
        // Part way into the second half.
        let at = (FADE_IN_AT + FADE_SPREAD / 2 + FADE_IN / 4).as_millis() as u64;
        let f = p.update(after(t0, at)).unwrap();
        let mut new: Vec<Tile<u32>> = f
            .lanes
            .iter()
            .flatten()
            .filter(|t| !t.gone && t.rect.y < 600.0)
            .cloned()
            .collect();
        new.sort_by(|a, b| {
            (a.rect.y, a.rect.x)
                .partial_cmp(&(b.rect.y, b.rect.x))
                .unwrap()
        });
        assert!(new.windows(2).all(|w| w[0].alpha + 1e-4 >= w[1].alpha));
        assert!(new.first().unwrap().alpha > new.last().unwrap().alpha);
    }
}
