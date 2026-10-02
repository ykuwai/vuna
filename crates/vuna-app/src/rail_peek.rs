//! The icon rail's list buttons (playlists, folders, devices): resting the pointer on one opens
//! its list beside it, and the list closes once the pointer has left both the button and the list.
//!
//! The decisions live in [`RailPeek`], a small state machine that is given the time and returns
//! what to do, so it can be tested without a window. [`wire`] connects it to the UI: the UI says
//! which button the pointer is on and whether it is on the list, and one single-shot timer is
//! armed only while a deadline is pending, so nothing runs while the pointer rests.

use crate::AppWindow;
use crate::app::{App, MenuKind};
use slint::ComponentHandle;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// How long the pointer rests on a button before its list opens.
pub const OPEN_DELAY: Duration = Duration::from_millis(220);

/// How long the pointer may be off both the button and the list (crossing the gap between them,
/// or a corner on the way) before the list closes.
pub const LEAVE_GRACE: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Rail {
    Playlists,
    Folders,
    Devices,
}

impl Rail {
    /// The code the UI uses (`rail-hover`), 0, 1 and 2.
    pub fn from_code(code: i32) -> Option<Rail> {
        match code {
            0 => Some(Rail::Playlists),
            1 => Some(Rail::Folders),
            2 => Some(Rail::Devices),
            _ => None,
        }
    }

    fn kind(self) -> MenuKind {
        match self {
            Rail::Playlists => MenuKind::RailPlaylists,
            Rail::Folders => MenuKind::RailFolders,
            Rail::Devices => MenuKind::RailDevices,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    /// Show this button's list (replacing one that is open).
    Open(Rail),
    /// Close the list.
    Close,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Idle,
    /// The pointer is on `rail`'s button since `since`.
    Arming {
        rail: Rail,
        since: Instant,
    },
    /// `rail`'s list is shown by us.
    Open {
        rail: Rail,
        on_button: bool,
        on_list: bool,
        /// Since when the pointer is on neither.
        outside_since: Option<Instant>,
    },
}

#[derive(Debug)]
pub struct RailPeek {
    state: State,
}

impl Default for RailPeek {
    fn default() -> Self {
        RailPeek { state: State::Idle }
    }
}

impl RailPeek {
    /// The pointer is on `rail`'s button, or on none of them (`None`).
    pub fn hover(&mut self, now: Instant, rail: Option<Rail>) -> Option<Action> {
        match (self.state, rail) {
            (State::Idle, Some(rail)) => {
                self.state = State::Arming { rail, since: now };
                None
            }
            (State::Idle, None) => None,
            (State::Arming { rail: armed, .. }, Some(rail)) if armed == rail => None,
            (State::Arming { .. }, Some(rail)) => {
                self.state = State::Arming { rail, since: now };
                None
            }
            (State::Arming { .. }, None) => {
                self.state = State::Idle;
                None
            }
            (
                State::Open {
                    rail: open,
                    on_list,
                    outside_since,
                    ..
                },
                Some(rail),
            ) if open == rail => {
                self.state = Self::open_state(open, true, on_list, outside_since, now);
                None
            }
            // Over to another button: its list follows after the usual wait.
            (State::Open { .. }, Some(rail)) => {
                self.state = State::Arming { rail, since: now };
                Some(Action::Close)
            }
            (
                State::Open {
                    rail: open,
                    on_list,
                    outside_since,
                    ..
                },
                None,
            ) => {
                self.state = Self::open_state(open, false, on_list, outside_since, now);
                None
            }
        }
    }

    /// The pointer entered or left the open list.
    pub fn list_hover(&mut self, now: Instant, on: bool) {
        if let State::Open {
            rail,
            on_button,
            outside_since,
            ..
        } = self.state
        {
            self.state = Self::open_state(rail, on_button, on, outside_since, now);
        }
    }

    /// A click on `rail`'s button: the list opens at once.
    pub fn click(&mut self, now: Instant, rail: Rail) -> Option<Action> {
        if let State::Open { rail: open, .. } = self.state
            && open == rail
        {
            return None;
        }
        self.state = Self::open_state(rail, true, false, None, now);
        Some(Action::Open(rail))
    }

    /// The list is not ours any more: it was closed (Escape, a choice) or replaced by another menu.
    pub fn list_gone(&mut self) {
        if matches!(self.state, State::Open { .. }) {
            self.state = State::Idle;
        }
    }

    /// `Action::Open` could not be carried out (another menu is open, or nothing to list).
    pub fn refused(&mut self) {
        self.state = State::Idle;
    }

    /// The timer set for [`RailPeek::deadline`] ran out.
    pub fn due(&mut self, now: Instant) -> Option<Action> {
        match self.state {
            State::Arming { rail, since } if now >= since + OPEN_DELAY => {
                self.state = Self::open_state(rail, true, false, None, now);
                Some(Action::Open(rail))
            }
            State::Open {
                outside_since: Some(t),
                ..
            } if now >= t + LEAVE_GRACE => {
                self.state = State::Idle;
                Some(Action::Close)
            }
            _ => None,
        }
    }

    /// When [`RailPeek::due`] should be called next, if anything is waiting.
    pub fn deadline(&self) -> Option<Instant> {
        match self.state {
            State::Arming { since, .. } => Some(since + OPEN_DELAY),
            State::Open {
                outside_since: Some(t),
                ..
            } => Some(t + LEAVE_GRACE),
            _ => None,
        }
    }

    /// An open list with the pointer on the button and/or the list; `outside_since` keeps its
    /// instant while the pointer stays off both.
    fn open_state(
        rail: Rail,
        on_button: bool,
        on_list: bool,
        outside_since: Option<Instant>,
        now: Instant,
    ) -> State {
        State::Open {
            rail,
            on_button,
            on_list,
            outside_since: (!on_button && !on_list).then(|| outside_since.unwrap_or(now)),
        }
    }
}

/// Shared by the callbacks below.
struct Wiring {
    ui: slint::Weak<AppWindow>,
    app: Rc<RefCell<App>>,
    peek: RefCell<RailPeek>,
    timer: slint::Timer,
    /// Where the open list goes (window coordinates), as the UI last said.
    anchor: std::cell::Cell<(f32, f32)>,
}

impl Wiring {
    fn act(self: &Rc<Self>, action: Option<Action>) {
        if let (Some(action), Some(ui)) = (action, self.ui.upgrade()) {
            match action {
                Action::Close => {
                    ui.set_menu_open(false);
                }
                Action::Open(rail) => {
                    // A menu of another kind (right-click) is never taken over.
                    let busy = ui.get_menu_open() && !ui.get_menu_peek();
                    let shown = !busy && {
                        let (x, y) = self.anchor.get();
                        self.app.borrow_mut().open_menu(rail.kind(), 0, 0, x, y);
                        ui.get_menu_open()
                    };
                    if shown {
                        ui.set_menu_peek(true);
                    } else {
                        self.peek.borrow_mut().refused();
                    }
                }
            }
        }
        self.arm();
    }

    fn arm(self: &Rc<Self>) {
        let deadline = self.peek.borrow().deadline();
        match deadline {
            Some(at) => {
                let me = Rc::downgrade(self);
                self.timer.start(
                    slint::TimerMode::SingleShot,
                    at.saturating_duration_since(Instant::now()),
                    move || {
                        if let Some(me) = me.upgrade() {
                            let action = me.peek.borrow_mut().due(Instant::now());
                            me.act(action);
                        }
                    },
                );
            }
            None => self.timer.stop(),
        }
    }
}

/// Connects the rail's buttons and the open list to the state machine.
pub fn wire(ui: &AppWindow, app: &Rc<RefCell<App>>) {
    let w = Rc::new(Wiring {
        ui: ui.as_weak(),
        app: app.clone(),
        peek: RefCell::new(RailPeek::default()),
        timer: slint::Timer::default(),
        anchor: std::cell::Cell::new((0.0, 0.0)),
    });
    let me = w.clone();
    ui.on_rail_hover(move |code, x, y| {
        let rail = Rail::from_code(code);
        if rail.is_some() {
            me.anchor.set((x, y));
        }
        let action = me.peek.borrow_mut().hover(Instant::now(), rail);
        me.act(action);
    });
    let me = w.clone();
    ui.on_rail_click(move |code, x, y| {
        let Some(rail) = Rail::from_code(code) else {
            return;
        };
        me.anchor.set((x, y));
        let action = me.peek.borrow_mut().click(Instant::now(), rail);
        me.act(action);
    });
    let me = w.clone();
    ui.on_rail_list_hover(move |on| {
        me.peek.borrow_mut().list_hover(Instant::now(), on);
        me.act(None);
    });
    let me = w;
    ui.on_rail_list_gone(move || {
        me.peek.borrow_mut().list_gone();
        me.act(None);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64, base: Instant) -> Instant {
        base + Duration::from_millis(ms)
    }

    #[test]
    fn a_pointer_passing_over_a_button_opens_nothing() {
        let t0 = Instant::now();
        let mut p = RailPeek::default();
        assert_eq!(p.hover(t0, Some(Rail::Folders)), None);
        assert_eq!(p.due(at(100, t0)), None);
        assert_eq!(p.hover(at(150, t0), None), None);
        assert_eq!(p.deadline(), None);
        assert_eq!(p.due(at(1000, t0)), None);
    }

    #[test]
    fn resting_on_a_button_opens_its_list_after_the_delay() {
        let t0 = Instant::now();
        let mut p = RailPeek::default();
        p.hover(t0, Some(Rail::Playlists));
        assert_eq!(p.deadline(), Some(t0 + OPEN_DELAY));
        assert_eq!(p.due(at(219, t0)), None);
        assert_eq!(p.due(at(220, t0)), Some(Action::Open(Rail::Playlists)));
        assert_eq!(p.deadline(), None);
    }

    #[test]
    fn every_visit_behaves_the_same() {
        let t0 = Instant::now();
        let mut p = RailPeek::default();
        for round in 0..5u64 {
            let t = at(round * 5000, t0);
            p.hover(t, Some(Rail::Folders));
            assert_eq!(
                p.due(t + OPEN_DELAY),
                Some(Action::Open(Rail::Folders)),
                "visit {round}"
            );
            p.hover(t + Duration::from_millis(400), None);
            p.list_hover(t + Duration::from_millis(400), false);
            assert_eq!(
                p.due(t + Duration::from_millis(400) + LEAVE_GRACE),
                Some(Action::Close),
                "visit {round}"
            );
        }
    }

    #[test]
    fn moving_from_the_button_to_the_list_keeps_it_open() {
        let t0 = Instant::now();
        let mut p = RailPeek::default();
        p.hover(t0, Some(Rail::Folders));
        p.due(at(220, t0));
        // Off the button, across the gap, onto the list.
        p.hover(at(500, t0), None);
        assert_eq!(p.deadline(), Some(at(500, t0) + LEAVE_GRACE));
        p.list_hover(at(560, t0), true);
        assert_eq!(p.deadline(), None);
        assert_eq!(p.due(at(5000, t0)), None);
    }

    #[test]
    fn leaving_both_closes_after_the_grace() {
        let t0 = Instant::now();
        let mut p = RailPeek::default();
        p.hover(t0, Some(Rail::Devices));
        p.due(at(220, t0));
        p.hover(at(300, t0), None);
        assert_eq!(p.due(at(599, t0)), None);
        assert_eq!(p.due(at(600, t0)), Some(Action::Close));
        assert_eq!(p.deadline(), None);
    }

    #[test]
    fn leaving_the_list_and_coming_back_in_time_keeps_it() {
        let t0 = Instant::now();
        let mut p = RailPeek::default();
        p.hover(t0, Some(Rail::Folders));
        p.due(at(220, t0));
        p.hover(at(300, t0), None);
        p.list_hover(at(310, t0), true);
        p.list_hover(at(900, t0), false);
        assert_eq!(p.deadline(), Some(at(900, t0) + LEAVE_GRACE));
        p.hover(at(1000, t0), Some(Rail::Folders));
        assert_eq!(p.deadline(), None);
    }

    #[test]
    fn the_wait_to_close_is_not_restarted_by_a_second_leave_report() {
        let t0 = Instant::now();
        let mut p = RailPeek::default();
        p.hover(t0, Some(Rail::Folders));
        p.due(at(220, t0));
        p.hover(at(300, t0), None);
        p.list_hover(at(400, t0), false);
        assert_eq!(p.deadline(), Some(at(300, t0) + LEAVE_GRACE));
    }

    #[test]
    fn a_dismissed_list_does_not_come_back_while_the_pointer_rests() {
        let t0 = Instant::now();
        let mut p = RailPeek::default();
        p.hover(t0, Some(Rail::Folders));
        p.due(at(220, t0));
        // Escape closes it with the pointer still on the button: no new event arrives.
        p.list_gone();
        assert_eq!(p.deadline(), None);
        assert_eq!(p.due(at(5000, t0)), None);
        // Leaving and coming back is a new visit.
        p.hover(at(6000, t0), None);
        p.hover(at(6100, t0), Some(Rail::Folders));
        assert_eq!(p.due(at(6320, t0)), Some(Action::Open(Rail::Folders)));
    }

    #[test]
    fn going_to_another_button_swaps_the_lists() {
        let t0 = Instant::now();
        let mut p = RailPeek::default();
        p.hover(t0, Some(Rail::Folders));
        p.due(at(220, t0));
        p.hover(at(400, t0), None);
        assert_eq!(
            p.hover(at(410, t0), Some(Rail::Playlists)),
            Some(Action::Close)
        );
        assert_eq!(p.due(at(630, t0)), Some(Action::Open(Rail::Playlists)));
    }

    #[test]
    fn a_click_opens_at_once_and_a_second_click_changes_nothing() {
        let t0 = Instant::now();
        let mut p = RailPeek::default();
        p.hover(t0, Some(Rail::Folders));
        assert_eq!(
            p.click(at(50, t0), Rail::Folders),
            Some(Action::Open(Rail::Folders))
        );
        assert_eq!(p.due(at(300, t0)), None);
        assert_eq!(p.click(at(400, t0), Rail::Folders), None);
    }

    #[test]
    fn a_refused_open_is_forgotten() {
        let t0 = Instant::now();
        let mut p = RailPeek::default();
        p.hover(t0, Some(Rail::Devices));
        assert_eq!(p.due(at(220, t0)), Some(Action::Open(Rail::Devices)));
        p.refused();
        assert_eq!(p.deadline(), None);
        // The list that replaced ours is not ours to close.
        p.list_gone();
        assert_eq!(p.due(at(5000, t0)), None);
    }

    #[test]
    fn a_list_replaced_by_another_menu_is_left_alone() {
        let t0 = Instant::now();
        let mut p = RailPeek::default();
        p.hover(t0, Some(Rail::Folders));
        p.due(at(220, t0));
        p.hover(at(300, t0), None);
        p.list_gone();
        assert_eq!(p.deadline(), None);
        assert_eq!(p.due(at(2000, t0)), None);
    }
}
