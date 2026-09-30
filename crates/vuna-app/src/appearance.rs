//! Light and dark (Settings → Theme, D-033): the user's choice, the OS's own setting when that
//! choice is System, and applying the result to the UI (`Theme.dark`) and to the window (the
//! title bar on Windows, menus and dialogs on macOS).
//!
//! Where the OS's setting comes from:
//! - Windows and macOS: winit (`Window::theme()` and `WindowEvent::ThemeChanged`).
//! - Linux and the BSDs: winit knows nothing there (X11 always says `None`; Wayland only echoes
//!   what the app set), so the XDG desktop portal is asked directly (`portal`), the same source
//!   GTK, Qt and browsers use. Without a portal, System means dark.

use crate::{AppWindow, Theme};
use slint::ComponentHandle;
use slint::winit_030::{WinitWindowAccessor, winit};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use vuna_core::Theme as Mode;

/// Whether winit reports the OS's light/dark on this platform.
const WINIT_KNOWS: bool = cfg!(any(target_os = "windows", target_os = "macos"));

/// What shows: the choice, or for System the OS's setting (dark when it is unknown, as vuna
/// always looked before themes).
pub fn is_dark(mode: Mode, system_dark: Option<bool>) -> bool {
    match mode {
        Mode::Dark => true,
        Mode::Light => false,
        Mode::System => system_dark.unwrap_or(true),
    }
}

/// Settings → Theme's row, in its order: System, Light, Dark.
pub fn mode_index(mode: Mode) -> i32 {
    match mode {
        Mode::System => 0,
        Mode::Light => 1,
        Mode::Dark => 2,
    }
}

pub fn mode_from_index(i: i32) -> Option<Mode> {
    match i {
        0 => Some(Mode::System),
        1 => Some(Mode::Light),
        2 => Some(Mode::Dark),
        _ => None,
    }
}

/// Display name for an accent (the same in every language: they are names, like "Moss").
pub fn accent_name(a: vuna_core::Accent) -> &'static str {
    use vuna_core::Accent;
    match a {
        Accent::Iris => "Iris",
        Accent::Tide => "Tide",
        Accent::Ember => "Ember",
        Accent::Moss => "Moss",
        Accent::Rose => "Rose",
        Accent::Gold => "Gold",
    }
}

/// A `0xRRGGBB` value as a Slint color.
pub fn color(rgb: u32) -> slint::Color {
    slint::Color::from_rgb_u8((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

struct State {
    /// Every window (D-062): the theme is the app's, so all of them show the same.
    uis: RefCell<Vec<slint::Weak<AppWindow>>>,
    mode: Cell<Mode>,
    /// The OS's setting, when known.
    system_dark: Cell<Option<bool>>,
}

impl State {
    /// The windows still open (closed ones are forgotten).
    fn windows(&self) -> Vec<AppWindow> {
        let mut uis = self.uis.borrow_mut();
        uis.retain(|w| w.upgrade().is_some());
        uis.iter().filter_map(slint::Weak::upgrade).collect()
    }
}

thread_local! {
    // The UI thread's windows. Set by `init`; the portal thread reaches it through
    // `slint::invoke_from_event_loop`.
    static STATE: RefCell<Option<Rc<State>>> = const { RefCell::new(None) };
}

fn with_state(f: impl FnOnce(&State)) {
    let state = STATE.with(|s| s.borrow().clone());
    if let Some(state) = state {
        f(&state);
    }
}

/// Sets up the theme before the first window shows: `mode` from the settings, and on Linux the
/// portal's answer if it comes quickly (so a light desktop doesn't flash dark at start).
pub fn init(mode: Mode) {
    let state = Rc::new(State {
        uis: RefCell::default(),
        mode: Cell::new(mode),
        system_dark: Cell::new(None),
    });
    STATE.with(|s| *s.borrow_mut() = Some(state));

    #[cfg(not(any(
        target_os = "windows",
        target_vendor = "apple",
        target_os = "android",
        target_arch = "wasm32"
    )))]
    {
        let first = portal::watch(std::time::Duration::from_millis(300), |dark| {
            let _ = slint::invoke_from_event_loop(move || system_changed(dark));
        });
        if let Some(dark) = first {
            with_state(|s| s.system_dark.set(dark));
        }
    }
}

/// A new window, before it first shows: it takes the theme showing in the others.
pub fn add_window(ui: &AppWindow) {
    with_state(|s| {
        s.uis.borrow_mut().push(ui.as_weak());
        apply_ui_to(s, ui);
    });
}

/// The window exists: hand it the theme for its own parts, and on Windows and macOS read the
/// OS's setting from it.
pub fn window_ready(ui: &AppWindow) {
    with_state(|s| {
        apply_window_to(s, ui);
        apply_ui(s);
    });
}

/// The user picked a theme: saved as their choice and shown in every window.
pub fn choose_mode(prefs: &RefCell<crate::prefs::Prefs>, mode: Mode) {
    crate::prefs::update(prefs, |p| p.theme = mode);
    set_mode(mode);
}

/// Settings → Theme, for every window.
pub fn set_mode(mode: Mode) {
    with_state(|s| {
        s.mode.set(mode);
        for ui in s.windows() {
            apply_window_to(s, &ui);
        }
        apply_ui(s);
    });
}

/// winit's `ThemeChanged` (Windows, macOS). With a forced theme it reports that one, so it only
/// counts while the choice is System.
pub fn winit_theme_changed(theme: winit::window::Theme) {
    if !WINIT_KNOWS {
        return;
    }
    with_state(|s| {
        if s.mode.get() == Mode::System {
            s.system_dark.set(Some(theme == winit::window::Theme::Dark));
            apply_ui(s);
        }
    });
}

/// The OS's setting changed (from the portal on Linux).
#[cfg(not(any(
    target_os = "windows",
    target_vendor = "apple",
    target_os = "android",
    target_arch = "wasm32"
)))]
fn system_changed(dark: Option<bool>) {
    with_state(|s| {
        s.system_dark.set(dark);
        apply_ui(s);
    });
}

/// The window's own parts (title bar, menus) follow the choice; for System, the OS's setting is
/// read from it where winit knows it.
fn apply_window_to(s: &State, ui: &AppWindow) {
    let mode = s.mode.get();
    ui.window().with_winit_window(|w: &winit::window::Window| {
        // None: the OS's own (and winit then reports it again, and its changes).
        w.set_theme(match mode {
            Mode::System => None,
            Mode::Light => Some(winit::window::Theme::Light),
            Mode::Dark => Some(winit::window::Theme::Dark),
        });
        if WINIT_KNOWS
            && mode == Mode::System
            && let Some(t) = w.theme()
        {
            s.system_dark.set(Some(t == winit::window::Theme::Dark));
        }
    });
}

/// Every window's UI shows the theme.
fn apply_ui(s: &State) {
    for ui in s.windows() {
        apply_ui_to(s, &ui);
    }
}

fn apply_ui_to(s: &State, ui: &AppWindow) {
    let mode = s.mode.get();
    ui.global::<Theme>()
        .set_dark(is_dark(mode, s.system_dark.get()));
    ui.set_theme_mode(mode_index(mode));
}

/// The desktop's color scheme from the XDG settings portal (`org.freedesktop.appearance
/// color-scheme`: 0 no preference, 1 dark, 2 light), read over D-Bus with zbus (already in the
/// tree through Slint). No preference counts as light: it is what GNOME's "Default" style and
/// others send when the user hasn't picked dark.
#[cfg(not(any(
    target_os = "windows",
    target_vendor = "apple",
    target_os = "android",
    target_arch = "wasm32"
)))]
mod portal {
    use std::sync::mpsc;
    use std::time::Duration;
    use zbus::zvariant::OwnedValue;

    const NAMESPACE: &str = "org.freedesktop.appearance";
    const KEY: &str = "color-scheme";

    pub fn parse(value: &OwnedValue) -> Option<bool> {
        // Old portals (`Read`) wrap the value in one more variant; `downcast_ref` unwraps it.
        match value.downcast_ref::<u32>() {
            Ok(1) => Some(true),
            Ok(0 | 2) => Some(false),
            _ => None,
        }
    }

    fn read(proxy: &zbus::blocking::Proxy<'_>) -> Option<bool> {
        let args = (NAMESPACE, KEY);
        let value: zbus::Result<OwnedValue> = match proxy.call("ReadOne", &args) {
            // Portals before 1.15 (Ubuntu 22.04) only have the deprecated `Read`.
            Err(zbus::Error::MethodError(name, ..))
                if name.as_str() == "org.freedesktop.DBus.Error.UnknownMethod" =>
            {
                proxy.call("Read", &args)
            }
            other => other,
        };
        value.ok().and_then(|v| parse(&v))
    }

    /// Reads the setting and then follows it on a background thread, calling `on_change` with
    /// each value (the first one too). Returns the first value if it arrived within `wait`.
    pub fn watch(
        wait: Duration,
        on_change: impl Fn(Option<bool>) + Send + 'static,
    ) -> Option<Option<bool>> {
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("vuna-color-scheme".into())
            .spawn(move || {
                let proxy = zbus::blocking::Connection::session().and_then(|c| {
                    zbus::blocking::Proxy::new_owned(
                        c,
                        "org.freedesktop.portal.Desktop",
                        "/org/freedesktop/portal/desktop",
                        "org.freedesktop.portal.Settings",
                    )
                });
                let proxy = match proxy {
                    Ok(p) => p,
                    Err(e) => {
                        tracing::info!("no desktop portal for the color scheme: {e}");
                        let _ = tx.send(None);
                        return;
                    }
                };
                // Subscribe before reading, so a change in between isn't missed.
                let changes = proxy.receive_signal("SettingChanged");
                let first = read(&proxy);
                // Sent both ways: if the UI thread stopped waiting, the callback still gets it.
                let _ = tx.send(first);
                on_change(first);
                let Ok(changes) = changes else { return };
                for message in changes {
                    let Ok((namespace, key, value)) =
                        message.body().deserialize::<(String, String, OwnedValue)>()
                    else {
                        continue;
                    };
                    if namespace == NAMESPACE && key == KEY {
                        on_change(parse(&value));
                    }
                }
            });
        if spawned.is_err() {
            return None;
        }
        rx.recv_timeout(wait).ok()
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use zbus::zvariant::Value;

        fn owned(v: Value<'_>) -> OwnedValue {
            OwnedValue::try_from(v).unwrap()
        }

        #[test]
        fn portal_values() {
            assert_eq!(parse(&owned(Value::U32(1))), Some(true));
            assert_eq!(parse(&owned(Value::U32(2))), Some(false));
            assert_eq!(parse(&owned(Value::U32(0))), Some(false));
            assert_eq!(parse(&owned(Value::U32(7))), None);
            // `Read` (old portals): the value inside another variant.
            let nested = owned(Value::Value(Box::new(Value::U32(1))));
            assert_eq!(parse(&nested), Some(true));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_shows() {
        assert!(is_dark(Mode::Dark, Some(false)));
        assert!(!is_dark(Mode::Light, Some(true)));
        assert!(is_dark(Mode::System, Some(true)));
        assert!(!is_dark(Mode::System, Some(false)));
        // Unknown OS setting: dark, as before themes existed.
        assert!(is_dark(Mode::System, None));
    }

    #[test]
    fn settings_row_order() {
        for m in [Mode::System, Mode::Light, Mode::Dark] {
            assert_eq!(mode_from_index(mode_index(m)), Some(m));
        }
        assert_eq!(mode_index(Mode::System), 0);
        assert_eq!(mode_from_index(3), None);
    }
}
