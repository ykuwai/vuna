# Notes: the macOS menu bar, the window lifecycle, and a possible Mac App Store build

Tags: **[V]** verified by reading the source on disk (this repository, or a crate's source in the
cargo registry), or by a test run on Linux. **[I]** inference or reported behaviour that nobody
has run on a Mac. Nothing below was run on a Mac.

## 1. What the app does on macOS now

### Window lifecycle

- On macOS vuna keeps the OS frame (`native-frame`; titlebar transparent, full-size content view,
  title hidden) so the native traffic lights sit over vuna's own tab strip, which leaves 72px for
  them. Elsewhere vuna draws its own title bar (`no-frame: true`). The green button's full screen
  Space keeps the tabs; `f` (`fullscreen_step`) hides only the chrome inside such a Space. The
  close button, Cmd+W on the last tab and "Close Window" all go through `windows::close`. [V]
- Closing the last window keeps the app alive on macOS only (`windows::LAST_WINDOW`). On Linux and
  Windows it quits, as before. The choice is one pure function (`decide_close`) with the policy
  passed in, so both branches are unit tested on Linux. [V]
- The event loop is `run_event_loop_until_quit`, which already survives zero windows. [V]
- With the last window gone every tab's player is stopped and its GL resources are freed, exactly
  as for any other window. Checked on Linux with a throwaway build that forced the keep-alive
  policy: after closing the only window (with a video playing) the process stayed up, its thread
  population fell back to that of a process that never played anything, a later `vuna
  --new-window` brought a window back inside the same process, and the MCP server thread
  was still there. The resident memory did not fall back on glibc (freed memory is retained by the
  allocator, which `malloc_trim` handles for tabs only); the macOS allocator behaves differently
  and that is not measured. [V on Linux, I for macOS]
- Background work is idle-safe: the duplicate scan runs at low priority and waits only while a
  video plays; file watchers, volume monitoring and the MCP server do not need a window. An MCP
  request that arrives with no window opens a Home window first (macOS only). [V by reading]
- Reopening: a Dock click raises the last used window (out of the Dock if minimised) or opens a
  Home window when none is open. The closed window's tabs are not remembered; the app has no
  closed-window memory, so Home is the decision. File > New Window, Window > Main Window and
  `vuna file.mp4` from a second launch (single-instance hand-off) do the same. [V by reading]
- The Dock click is the AppleEvent "reopen application" (`aevt`/`rapp`). winit 0.30 installs its
  own `NSApplicationDelegate` without `applicationShouldHandleReopen`, and replacing that delegate
  would break winit, so vuna registers an AppleEvent handler on `NSAppleEventManager` shortly
  after launch instead. The same is done for `aevt`/`quit` (Dock > Quit, log out), so that those
  also close the windows properly. Without it `terminate:` would end the process at once. [I]

### Menu bar

- The menu is made directly with `muda` (0.19, the crate Slint's winit backend uses for its own
  `MenuBar`), installed on `NSApp` once the first window exists, and held by the app, not by a
  window. [V]
- A Slint `MenuBar` was not used: it belongs to a window adapter and goes with the last window,
  it would also draw an in-window bar on Linux, and `MenuItem` is already a struct vuna exports
  from `app.slint`. [V]
- Slint's backend installs its own default application menu on every window activation unless a
  Slint `MenuBar` exists. `BackendSelector` has no switch for that, so the vendored backend has a
  small process-wide switch (`set_default_menu_bar_suppressed`, see
  `third_party/i-slint-backend-winit/VUNA_PATCH.md`). Without it the first window activation
  would replace this menu. [V by reading]
- `muda`'s event handler is global and first-set-wins. Slint installs its own only for a Slint
  `MenuBar` or a native context menu, and vuna uses neither (the UI has no `std-widgets`,
  `LineEdit`, `TextEdit` or `ContextMenuArea`, which are what would bring one in, and Slint's
  `TextInput` has no native context menu). A native Slint menu added later would have to share the
  handler, or its items would be dropped silently. [V]
- Quit (Cmd+Q and the menu item) closes every window through `windows::close`, then ends the loop.
  Checked on Linux with a throwaway hook: two windows closed one after the other, and the process
  exited. [V on Linux]
- Menus: application (About, Settings, Services, Hide, Hide Others, Show All, Quit), File, Edit,
  View, Playback, Window, Help. The model (ids, which command each runs, enabled state, shown
  keys, menu structure) is plain data in `menubar/model.rs` and is unit tested on every platform.
  Only `menubar/macos.rs` (the `muda` and AppKit calls) is built on macOS. [V]
- Texts come from `ui/menustrings.slint` (`@tr("MenuBar" => ...)`) and the Japanese catalogue.
  A test builds the window with Japanese selected and checks every text. [V]
- Each item runs the same keymap action as its key (`keys::perform`), so a key and its menu item
  cannot drift apart. Enabled state follows what is in front (no video: Playback is dimmed; no
  window: only the items that bring one back are enabled). Play/Pause and Enter/Exit Full
  Screen change their text with the state. A 400 ms timer refreshes this, because a menu has no
  "about to open" hook. [V by reading]
- Keys shown follow the user's keymap, and update when it changes. A key is shown only if its
  chord holds Cmd and a character, and is not Cmd+A/C/V/X/Y/Z (text editing) or one of the
  system's (Cmd+Q/H/M). Plain keys (K, J, L, M, arrows ...) cannot be shown: a key equivalent
  without Cmd would take the key from the search box and the rename field. So Playback shows
  almost no keys. [V]
- A press of a shown key reaches the menu before the window. So that it still takes the usual way
  (a focused text field first, the shortcut sheet waiting for a key, the palette), the handler
  checks whether the current `NSEvent` is a key press and, if so, sends the key to the window
  again as a Slint key event instead of running the action directly. A click on the item runs
  the command directly. [I]
- The Edit menu has no keys. Slint text fields already get Cmd+C/V/X/A/Z as key events, and the
  menu's predefined items work through the responder chain, which winit's view does not
  implement (so they would stay dimmed, and might take Cmd+V). The Edit items are for the
  pointer: they send the same key (with Command held, which Slint calls Control on macOS) to the
  focused text field. [I]
- Cmd+0 is "reset zoom" in the default keymap, so Window > Main Window has no key. Cmd+Shift+W
  is Close Window and Cmd+W closes the tab, as in the app.
- Minimize, Zoom and Full Screen are custom items that call the same code as the title bar
  buttons, not the responder-chain ones (the window is borderless, and vuna keeps its own state
  for maximised and full screen). Hide, Hide Others, Show All, Services, About and Bring All to
  Front are AppKit's. The Window menu is registered as the system's windows menu (the system lists
  the open windows) and Help as the help menu (the system adds its search field). [I]

## 2. Checklist for a clean Mac (not done)

1. The menu bar shows vuna's menus at launch (not a plain "App" menu) and keeps them after a
   window is activated, hidden and shown.
2. Close the window with the title bar's close button: the Dock icon stays running (dot under it),
   the menu bar stays, audio stops. Click the Dock icon: a Home window appears. Repeat with the
   window minimised, then with two windows.
3. File > New Window and Window > Main Window with no window open each open one window, not two.
4. Cmd+Q, App > Quit, and Dock > Quit all end the app; playback positions are saved (reopen the
   video: it continues).
5. Cmd+V, Cmd+C, Cmd+X, Cmd+A, Cmd+Z still work in the search box and the rename field, with
   and without the Edit menu. Edit > Paste with the pointer pastes into the focused field.
6. Cmd+W, Cmd+T, Cmd+N, Cmd+O, Cmd+, work from the keyboard with a text field focused, and
   while the shortcut sheet waits for a key (the key must be captured, not run).
7. Change a shortcut in the sheet: the menu shows the new key. Turn an action off: its key is
   gone from the menu.
8. Playback items are dimmed with no video and enabled with one; Play/Pause and Full Screen
   change their text.
9. The Window menu lists the open windows, and whether the small helper window that follows a
   dragged tab (D-090) shows up in that list while a tab is being dragged (it should not).
10. Japanese texts show with the system in Japanese and English otherwise; no clipped items.
11. Cmd+Ctrl+F and Full Screen from the menu behave like the F key.
12. `open -a vuna file.mp4` with the app running and no window open brings a window back.
13. Dark and light appearance of the menu bar follow the system.

## 3. A possible Mac App Store build (facts only, nothing decided)

The current distribution plan in the notes is a notarised direct download: Developer ID signing,
hardened runtime, no sandbox, `vuna.app` with libmpv and its dylibs in `Contents/Frameworks`.
A Mac App Store build is optional, later, and would be a separate configuration (LGPL libmpv and
FFmpeg, no DVD support, Slint under its royalty-free terms, no licence-key screen).

What a sandboxed player would need:

- Entitlements (exact key names): `com.apple.security.app-sandbox`;
  `com.apple.security.files.user-selected.read-only` (or `.read-write`, if renaming or moving to
  the Trash must keep working: the app renames files and trashes duplicates, so read-write);
  `com.apple.security.files.bookmarks.app-scope` for security-scoped bookmarks;
  `com.apple.security.network.client` because the app connects out (the Cast sender, and online
  lyrics from lrclib.net while that setting is on);
  `com.apple.security.network.server` because the MCP server and the single-instance hand-off both
  listen on `127.0.0.1` (a sandboxed app needs it even for loopback). [I]
- Folder access today: folders are stored as plain paths (the sidebar's `channel` table in the
  library, history and favourites by path, a file watcher per folder). Nothing is a bookmark, so a
  folder chosen in one run would not be readable after a restart in the sandbox. Every place that
  keeps a user-chosen folder or file across runs (saved folders, playlists, history, watched
  folders, `Open with` paths) would need a bookmark created while the access is open, stored beside
  the path, and resolved (with start and stop of access) before the path is used. A drag-and-drop
  URL is only usable inside the callback that received it: create the bookmark inside it and hand
  the resolved URL out afterwards, not the dropped one. [I]
- The app's data directory moves into the sandbox container
  (`~/Library/Containers/<bundle id>/Data/...`), so a store build starts with no data from a
  direct-download install. [I]
- Removable volumes need the user to grant the volume (the plan already lists
  `NSRemovableVolumesUsageDescription`); in the sandbox the volume root must be chosen by the user
  once. [I]
- Every bundled dylib and helper must be signed with the same identity; helper executables need
  `com.apple.security.inherit`. libmpv, FFmpeg and what they pull in are signed at build time and
  the full tree is checked with `codesign --verify --deep --strict`. [I]
- LGPL: the bundled libmpv and FFmpeg are dynamic libraries, but a signed store build cannot have a
  user replace them, so the licence terms about relinking or replacing must be met by offering
  the corresponding source and build instructions (and object files if anything is linked
  statically). Whether that is enough for the store is a question for a lawyer. Every release also
  needs a licence screen with the full texts; the app has none yet (the plan puts generated
  third-party licences behind About). [I]
- Store screenshots: 2880 x 1800 (16:10), PNG or JPEG, no alpha channel (flatten before upload).
  [I]
- In-app purchases need a name and description for every language the store page offers (the app
  itself has an English source and a Japanese catalogue) and a review screenshot per product. [I]
