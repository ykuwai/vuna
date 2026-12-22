//! The macOS side of the menu bar: `muda` items made from the model, kept up to date, and the
//! Dock's "reopen" and "quit" requests.
//!
//! Slint's own menu support is not used. Its `MenuBar` belongs to a window and goes with the last
//! one, and the backend would install a default application menu over ours each time a window
//! is activated (`menubar::prepare` turns that off). `muda`'s event handler is global and
//! first-set-wins; Slint installs its own only for a `MenuBar` or a native context menu, which
//! vuna has none of, so a native Slint menu added later would have to share this handler.
//!
//! Only compile-checked on other systems, never run on a Mac yet: see
//! `docs/research/macos-appstore-notes.md` for what has to be looked at on a real one.

use super::model::{self, Accel, Command, EditOp, Id, Item, Native, Role, Source, State};
use crate::{keymap, windows};
use muda::accelerator::{Key, KeyAccelerator, Modifiers};
use muda::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Sel};
use objc2::{ClassType, DeclaredClass, declare_class, msg_send, msg_send_id, mutability, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSEventType};
use objc2_foundation::{
    MainThreadMarker, NSAppleEventManager, NSArray, NSObject, NSObjectProtocol, NSURL,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;

/// How often the enabled state and the texts are looked at (they are cheap to read, and a menu
/// has no "about to open" hook to refresh from).
const REFRESH: Duration = Duration::from_millis(400);

/// AppleEvent codes (four characters as a number): the core event class, "reopen application"
/// and "quit application".
const CORE_EVENT_CLASS: u32 = u32::from_be_bytes(*b"aevt");
const REOPEN_APPLICATION: u32 = u32::from_be_bytes(*b"rapp");
const QUIT_APPLICATION: u32 = u32::from_be_bytes(*b"quit");

struct Bar {
    /// Kept so the system's menu stays alive for the life of the app.
    _menu: Menu,
    items: Vec<(Id, MenuItem)>,
    /// How a press of each item's shown key is run (see `Source`).
    sources: HashMap<Id, Source>,
    labels: HashMap<&'static str, String>,
    /// Keys shown after an item's text only (plain keys the window keeps for itself).
    hints: HashMap<Id, String>,
    /// The menus with the text key of their titles, and the system's own items with their
    /// kind: what a change of language has to give new texts.
    submenus: Vec<(Option<&'static str>, Submenu)>,
    natives: Vec<(Native, PredefinedMenuItem)>,
    /// The text key each item shows now.
    keys: HashMap<Id, &'static str>,
    last: Option<State>,
    _refresh: slint::Timer,
}

thread_local! {
    static BAR: RefCell<Option<Bar>> = const { RefCell::new(None) };
    /// The object the system calls for the AppleEvents; it does not retain it.
    static EVENTS: RefCell<Option<Retained<AppEvents>>> = const { RefCell::new(None) };
}

/// The Dock shows the icon of the .app bundle; a bare binary (`cargo run`, `target/`) has none and
/// would get the generic one. Setting it here covers both; it is the bundle's icon (the mark on its
/// white plate, with Apple's margin), so it is as large as the other icons in the Dock.
fn set_dock_icon() {
    use objc2_app_kit::NSImage;
    use objc2_foundation::NSData;
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let png = include_bytes!("../../../../assets/logo/app/macos/icon-1024.png");
    let data = NSData::with_bytes(png);
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        tracing::warn!("dock icon: the logo could not be decoded");
        return;
    };
    unsafe { NSApplication::sharedApplication(mtm).setApplicationIconImage(Some(&image)) };
}

pub fn install() {
    if BAR.with(|b| b.borrow().is_some()) {
        return;
    }
    set_dock_icon();
    let Some(entry) = windows::last_active() else {
        tracing::warn!("menu bar: no window to take its texts from");
        return;
    };
    let labels: HashMap<&'static str, String> = model::label_keys()
        .into_iter()
        .map(|key| (key, super::text(&entry.ui, key)))
        .collect();
    let st = State {
        windows: windows::count(),
        paused: true,
        ..State::default()
    };

    let menu = Menu::new();
    let mut items = Vec::new();
    let mut keys = HashMap::new();
    let mut roles = Vec::new();
    let mut submenus = Vec::new();
    let mut natives = Vec::new();
    for spec in model::menus_for(model::Surface::Native) {
        let title = spec
            .title
            .and_then(|key| labels.get(key).cloned())
            .unwrap_or_else(|| "vuna".to_owned());
        let submenu = Submenu::new(title, true);
        for item in spec.items {
            let appended = match item {
                Item::Separator => submenu.append(&PredefinedMenuItem::separator()),
                Item::Native(n) => {
                    let item = native(n, &labels);
                    natives.push((n, item.clone()));
                    submenu.append(&item)
                }
                Item::Entry(id) => {
                    let key = id.label_key(&st);
                    let text = labels.get(key).map_or(key, String::as_str);
                    let menu_item =
                        MenuItem::with_id(id.as_str(), text, model::enabled(id, &st), None);
                    let appended = submenu.append(&menu_item);
                    keys.insert(id, key);
                    items.push((id, menu_item));
                    appended
                }
            };
            if let Err(e) = appended {
                tracing::warn!("menu bar: an item was not added: {e}");
            }
        }
        if let Err(e) = menu.append(&submenu) {
            tracing::warn!("menu bar: a menu was not added: {e}");
        }
        submenus.push((spec.title, submenu.clone()));
        roles.push((spec.role, submenu));
    }
    menu.init_for_nsapp();
    // After the menu is the app's: the system lists the windows in one, and adds its search
    // field to the other.
    for (role, submenu) in &roles {
        match role {
            Role::Windows => submenu.set_as_windows_menu_for_nsapp(),
            Role::Help => submenu.set_as_help_menu_for_nsapp(),
            Role::App | Role::Normal => {}
        }
    }

    MenuEvent::set_event_handler(Some(|event: MenuEvent| {
        let Some(id) = Id::from_str(event.id.as_ref()) else {
            return;
        };
        // Whether the key of a menu item started this, found out now: it is the event being
        // handled (a click is a mouse event). A key goes on to the window as that key.
        let keyed = key_down_mods();
        match route(model::command(id), keyed.is_some(), key_window_is_ours()) {
            Route::FirstResponder(op) => {
                send_to_first_responder(op);
                return;
            }
            Route::Swallow => return,
            Route::Run => {}
        }
        let pressed = keyed.and_then(|mods| {
            BAR.with(|b| {
                let b = b.try_borrow().ok()?;
                match b.as_ref()?.sources.get(&id)? {
                    // Only the item's own key: Return in the Help menu's search, or the
                    // arrows and Return that walk the menu, also come as key presses.
                    Source::Keymap(chord) if mods_match(chord.mods, mods) => Some(*chord),
                    Source::Keymap(_) | Source::Fixed => None,
                }
            })
        });
        let _ = slint::invoke_from_event_loop(move || super::run(id, pressed));
    }));

    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, REFRESH, refresh);
    let mut bar = Bar {
        _menu: menu,
        items,
        sources: HashMap::new(),
        hints: HashMap::new(),
        labels,
        submenus,
        natives,
        keys,
        last: None,
        _refresh: timer,
    };
    apply_keys(&mut bar);
    BAR.with(|b| *b.borrow_mut() = Some(bar));
    refresh();

    // The system installs its own handlers for these when the app has finished launching, so
    // ours go in a little after.
    slint::Timer::single_shot(Duration::from_millis(300), register_app_events);
    tracing::info!("menu bar installed");
}

/// The language of the interface changed: every title and item gets its text in the new one.
pub fn language_changed() {
    let Some(entry) = windows::last_active() else {
        return;
    };
    let labels: HashMap<&'static str, String> = model::label_keys()
        .into_iter()
        .map(|key| (key, super::text(&entry.ui, key)))
        .collect();
    BAR.with(|b| {
        let Ok(mut b) = b.try_borrow_mut() else {
            return;
        };
        let Some(bar) = b.as_mut() else {
            return;
        };
        for (title, submenu) in &bar.submenus {
            submenu.set_text(
                title
                    .and_then(|key| labels.get(key))
                    .map_or("vuna", String::as_str),
            );
        }
        for (n, item) in &bar.natives {
            if let Some(text) = labels.get(n.label_key()) {
                item.set_text(text);
            }
        }
        for (id, item) in &bar.items {
            if let Some(text) = bar.keys.get(id).and_then(|key| labels.get(key)) {
                item.set_text(model::titled(text, bar.hints.get(id).map(String::as_str)));
            }
        }
        bar.labels = labels;
    });
}

/// The keymap changed: the keys of the items follow.
pub fn keys_changed() {
    BAR.with(|b| {
        if let Ok(mut b) = b.try_borrow_mut()
            && let Some(bar) = b.as_mut()
        {
            apply_keys(bar);
        }
    });
}

fn apply_keys(bar: &mut Bar) {
    let (shown, hints) = keymap::with(|map| (model::accelerators(map), model::hints(map)));
    let shown: HashMap<Id, model::Shown> = shown.into_iter().collect();
    bar.hints = hints.into_iter().collect();
    bar.sources.clear();
    for (id, item) in &bar.items {
        let accel = shown.get(id);
        if let Err(e) = item.set_key_accelerator(accel.map(|s| key_accelerator(&s.accel))) {
            tracing::warn!("menu bar: no key for {}: {e}", id.as_str());
        }
        if let Some(s) = accel {
            bar.sources.insert(*id, s.source);
        }
        // The hint is part of the title: set it again whenever the keys may have changed.
        if let Some(text) = bar.keys.get(id).and_then(|key| bar.labels.get(key)) {
            item.set_text(model::titled(text, bar.hints.get(id).map(String::as_str)));
        }
    }
}

fn key_accelerator(accel: &Accel) -> KeyAccelerator {
    let mut mods = Modifiers::empty();
    for (on, flag) in [
        (accel.cmd, Modifiers::SUPER),
        (accel.ctrl, Modifiers::CONTROL),
        (accel.alt, Modifiers::ALT),
        (accel.shift, Modifiers::SHIFT),
    ] {
        if on {
            mods |= flag;
        }
    }
    KeyAccelerator::new(Some(mods), Key::Character(accel.key.to_string()))
}

fn native(n: Native, labels: &HashMap<&'static str, String>) -> PredefinedMenuItem {
    let text = labels.get(n.label_key()).map(String::as_str);
    match n {
        Native::Services => PredefinedMenuItem::services(text),
        Native::Hide => PredefinedMenuItem::hide(text),
        Native::HideOthers => PredefinedMenuItem::hide_others(text),
        Native::ShowAll => PredefinedMenuItem::show_all(text),
        Native::BringAllToFront => PredefinedMenuItem::bring_all_to_front(text),
    }
}

/// Brings the enabled state and the texts up to date, when something that decides them changed.
fn refresh() {
    let Some(st) = super::snapshot() else {
        return;
    };
    BAR.with(|b| {
        let Ok(mut b) = b.try_borrow_mut() else {
            return;
        };
        let Some(bar) = b.as_mut() else {
            return;
        };
        if bar.last == Some(st) {
            return;
        }
        for (id, item) in &bar.items {
            let enabled = model::enabled(*id, &st);
            if item.is_enabled() != enabled {
                item.set_enabled(enabled);
            }
            let key = id.label_key(&st);
            if bar.keys.get(id) != Some(&key) {
                if let Some(text) = bar.labels.get(key) {
                    item.set_text(model::titled(text, bar.hints.get(id).map(String::as_str)));
                }
                bar.keys.insert(*id, key);
            }
        }
        bar.last = Some(st);
    });
}

/// Whether a key press is the event being handled (a menu item chosen by its key, or from the
/// menu with the keyboard) rather than a click.
/// The modifiers held (Command, Option, Shift, Control) when the event being handled is a key
/// press; `None` for anything else (a click).
fn key_down_mods() -> Option<Held> {
    let mtm = MainThreadMarker::new()?;
    let event = NSApplication::sharedApplication(mtm).currentEvent()?;
    // SAFETY: `type` and `modifierFlags` only read the event.
    if unsafe { event.r#type() } != NSEventType::KeyDown {
        return None;
    }
    let flags = unsafe { event.modifierFlags() }.0;
    let on = |f: NSEventModifierFlags| flags & f.0 != 0;
    Some(Held {
        cmd: on(NSEventModifierFlags::NSEventModifierFlagCommand),
        alt: on(NSEventModifierFlags::NSEventModifierFlagOption),
        shift: on(NSEventModifierFlags::NSEventModifierFlagShift),
        ctrl: on(NSEventModifierFlags::NSEventModifierFlagControl),
    })
}

/// The modifiers of a key press.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Held {
    cmd: bool,
    alt: bool,
    shift: bool,
    ctrl: bool,
}

/// Whether the keys held are the chord's own modifiers (Control is never one of a menu key).
fn mods_match(chord: crate::keymap::Mods, held: Held) -> bool {
    chord.cmd == held.cmd && chord.alt == held.alt && chord.shift == held.shift && !held.ctrl
}

/// What a chosen menu item leads to, by what it runs, whether its key chose it and whether the
/// window with the keyboard is vuna's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    /// The item runs in vuna (`super::run`).
    Run,
    /// An Edit item while a file sheet, a panel or another app's window has the keyboard: its
    /// standard action goes to what has it (as in every Mac app).
    FirstResponder(EditOp),
    /// A key while such a window has the keyboard: it is that window's, never replayed into a
    /// vuna window as a bare letter.
    Swallow,
}

fn route(command: Command, keyed: bool, key_window_ours: bool) -> Route {
    if key_window_ours {
        return Route::Run;
    }
    match command {
        Command::Edit(op) => Route::FirstResponder(op),
        _ if keyed => Route::Swallow,
        _ => Route::Run,
    }
}

/// Whether the window with the keyboard is one of vuna's own (winit's), or there is none. A
/// file sheet (`rfd`), a panel of the system or another app's window is not. winit 0.30 makes
/// every window of the app as its class `WinitWindow` (`platform_impl/macos/window.rs`), and
/// Slint's backend (`third_party/i-slint-backend-winit`) subclasses no window of its own.
///
/// Asked with `isKindOfClass:`, not by the name of the object's class: winit observes each
/// window's `effectiveAppearance` with key-value observing, which swaps the object's class for
/// a generated subclass (`NSKVONotifying_WinitWindow`), and the runtime's class of the object is
/// that subclass. A subclass is still a kind of `WinitWindow`.
fn key_window_is_ours() -> bool {
    use objc2::runtime::{AnyClass, Bool};
    let Some(mtm) = MainThreadMarker::new() else {
        return true;
    };
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: `keyWindow` returns the key window or nil, retained here.
    let key: Option<Retained<NSObject>> = unsafe { msg_send_id![&app, keyWindow] };
    let Some(w) = key else {
        return true;
    };
    // No winit class registered means no winit window was ever made, so this one is not ours.
    let Some(winit) = AnyClass::get("WinitWindow") else {
        return false;
    };
    // SAFETY: `isKindOfClass:` takes a class and only reads the object.
    let kind: Bool = unsafe { msg_send![&w, isKindOfClass: winit] };
    kind.as_bool()
}

/// The standard action of an Edit item (`copy:`, `paste:` ...) sent to whatever has the
/// keyboard, as the system's own Edit menu would.
fn send_to_first_responder(op: EditOp) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let action: Sel = match op {
        EditOp::Undo => sel!(undo:),
        EditOp::Redo => sel!(redo:),
        EditOp::Cut => sel!(cut:),
        EditOp::Copy => sel!(copy:),
        EditOp::Paste => sel!(paste:),
        EditOp::SelectAll => sel!(selectAll:),
    };
    let app = NSApplication::sharedApplication(mtm);
    let none: *const AnyObject = std::ptr::null();
    // SAFETY: a nil target sends the action along the responder chain of the key window; a
    // responder that does not know it is skipped.
    let _: bool = unsafe { msg_send![&app, sendAction: action, to: none, from: none] };
}

declare_class!(
    /// What the system calls for the AppleEvents vuna answers: a click on the Dock icon, and a
    /// quit from the Dock's menu or at log out.
    struct AppEvents;

    unsafe impl ClassType for AppEvents {
        type Super = NSObject;
        type Mutability = mutability::MainThreadOnly;
        const NAME: &'static str = "VunaAppEvents";
    }

    impl DeclaredClass for AppEvents {
        type Ivars = ();
    }

    unsafe impl NSObjectProtocol for AppEvents {}

    unsafe impl AppEvents {
        #[method(handleReopen:withReplyEvent:)]
        fn handle_reopen(&self, _event: &NSObject, _reply: &NSObject) {
            let _ = slint::invoke_from_event_loop(windows::reopen);
        }

        #[method(handleQuit:withReplyEvent:)]
        fn handle_quit(&self, _event: &NSObject, _reply: &NSObject) {
            // The usual way out, so the windows close properly first: the system's own would
            // end the process at once.
            let _ = slint::invoke_from_event_loop(|| {
                windows::quit();
            });
        }
    }
);

impl AppEvents {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(());
        // SAFETY: `init` of the NSObject superclass.
        unsafe { msg_send_id![super(this), init] }
    }
}

fn register_app_events() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let handler = AppEvents::new(mtm);
    // SAFETY: `setEventHandler:andSelector:forEventClass:andEventID:` takes the object, a
    // selector that object answers (with the event and the reply event as arguments) and two
    // four-character codes. The manager does not retain the object, so it is kept in `EVENTS`.
    unsafe {
        let manager = NSAppleEventManager::sharedAppleEventManager();
        let _: () = msg_send![
            &*manager,
            setEventHandler: &*handler,
            andSelector: sel!(handleReopen:withReplyEvent:),
            forEventClass: CORE_EVENT_CLASS,
            andEventID: REOPEN_APPLICATION
        ];
        let _: () = msg_send![
            &*manager,
            setEventHandler: &*handler,
            andSelector: sel!(handleQuit:withReplyEvent:),
            forEventClass: CORE_EVENT_CLASS,
            andEventID: QUIT_APPLICATION
        ];
    }
    EVENTS.with(|e| *e.borrow_mut() = Some(handler));
}

/// `application:openURLs:` on the app delegate: how AppKit hands over the files of Finder's
/// "Open With", a double click, or a drop on the Dock icon, at launch and later. winit 0.30's
/// delegate (`WinitApplicationDelegate`) has no such method, so AppKit falls back to its document
/// machinery, which knows no vuna document and says it "cannot open files in the ... format".
/// The method is added to that delegate's class.
pub fn accept_opened_files() {
    use objc2::ffi;
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(mtm);
    // SAFETY: reading the delegate the backend set; it lives as long as the app.
    let Some(delegate) = (unsafe { app.delegate() }) else {
        tracing::warn!("no app delegate: files opened from Finder will not reach vuna");
        return;
    };
    // SAFETY: a protocol object is an Objective-C object.
    let delegate_object: &AnyObject = unsafe { &*Retained::as_ptr(&delegate).cast::<AnyObject>() };
    let class: *const objc2::runtime::AnyClass = delegate_object.class();
    let open: unsafe extern "C" fn(&AnyObject, Sel, &AnyObject, &NSArray<NSURL>) = open_urls;
    // SAFETY: the function has the C signature of `-(void)application:(NSApplication *)app
    // openURLs:(NSArray<NSURL *> *)urls` ("v@:@@"). `class_addMethod` adds it only when the
    // class has no method of that name, and never replaces one.
    let added = unsafe {
        ffi::class_addMethod(
            class.cast_mut().cast(),
            sel!(application:openURLs:).as_ptr(),
            std::mem::transmute::<
                unsafe extern "C" fn(&AnyObject, Sel, &AnyObject, &NSArray<NSURL>),
                ffi::IMP,
            >(open),
            c"v@:@@".as_ptr(),
        )
    };
    if !added {
        tracing::warn!("the app delegate already answers application:openURLs:");
    }
    // AppKit notes which methods a delegate has when it is set: set it again so the new one
    // counts.
    app.setDelegate(Some(&delegate));
}

unsafe extern "C" fn open_urls(
    _this: &AnyObject,
    _cmd: Sel,
    _app: &AnyObject,
    urls: &NSArray<NSURL>,
) {
    let paths: Vec<std::path::PathBuf> = urls
        .iter()
        .filter(|url| unsafe { url.isFileURL() })
        .filter_map(|url| unsafe { url.path() })
        .map(|path| std::path::PathBuf::from(path.to_string()))
        .collect();
    tracing::info!("opened from the system: {} file(s)", paths.len());
    // In the App Sandbox the Finder's open is a grant of these files until vuna quits.
    crate::access::keep_all(paths.iter().map(std::path::PathBuf::as_path));
    windows::open_from_system(paths);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keymap::Mods;

    #[test]
    fn only_the_items_own_key_counts_as_a_press_of_it() {
        let cmd_z = Mods {
            cmd: true,
            alt: false,
            shift: false,
        };
        let held = |cmd, alt, shift, ctrl| Held {
            cmd,
            alt,
            shift,
            ctrl,
        };
        assert!(mods_match(cmd_z, held(true, false, false, false)));
        // Return in the Help menu's search, the arrows walking the menu: no Command.
        assert!(!mods_match(cmd_z, held(false, false, false, false)));
        assert!(
            !mods_match(cmd_z, held(true, false, true, false)),
            "Shift+Cmd+Z is Redo"
        );
        assert!(!mods_match(cmd_z, held(true, false, false, true)));
        assert!(!mods_match(cmd_z, held(true, true, false, false)));
    }

    /// The decision only: whether the key window is ours is asked of the system in
    /// `key_window_is_ours` (checked by hand on a Mac: with a vuna window in front, Cmd+N opens a
    /// window, Cmd+Z undoes in the video editor, Cmd+C/V work in a text field; with the folder
    /// sheet open, Cmd+V pastes into its path field and a menu key does nothing in the window).
    #[test]
    fn a_vuna_window_in_front_runs_every_item_and_another_window_keeps_its_keys() {
        let undo = Command::Edit(EditOp::Undo);
        let open = Command::NewWindow;
        // A vuna window has the keyboard: chosen by key or by click, the item runs in vuna (Edit
        // items included: nothing in winit or Slint answers `copy:` along the responder chain).
        for keyed in [false, true] {
            assert_eq!(route(undo, keyed, true), Route::Run);
            assert_eq!(route(open, keyed, true), Route::Run);
        }
        // A file sheet or another app's window has it.
        assert_eq!(
            route(undo, true, false),
            Route::FirstResponder(EditOp::Undo)
        );
        assert_eq!(
            route(undo, false, false),
            Route::FirstResponder(EditOp::Undo)
        );
        assert_eq!(route(open, true, false), Route::Swallow);
        assert_eq!(
            route(open, false, false),
            Route::Run,
            "a click still runs the item"
        );
    }
}
