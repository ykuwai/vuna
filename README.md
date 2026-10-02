<p align="center">
  <img src="assets/logo/vuna-256.png" alt="vuna" width="88">
</p>

<h1 align="center">vuna</h1>

<p align="center">
  <img src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg" alt="License">
  <img src="https://img.shields.io/badge/Platform-Windows%20%7C%20macOS%20%7C%20Linux-lightgrey.svg" alt="Platform">
</p>

<h3 align="center">A video player for your own files that feels like watching YouTube.</h3>

<p align="center">vuna plays your local videos with YouTube's keyboard shortcuts and layout, and lets an AI assistant such as Claude Code drive it over MCP.</p>

<p align="center">
  <img src="docs/images/player-chapters-dark.png" alt="A video playing in vuna with the seek bar preview, chapter markers and the chapter panel" width="800">
</p>

## 💡 Why vuna

Desktop players play almost anything, but most still work through menu bars, cramped toolbars and shortcuts nobody remembers. Video sites got the small things right, such as hover previews, chapters, resume and a next-video list. vuna brings that to files on your own disk.

It plays almost any format at full quality, and the video is drawn in the same window as the controls, on Windows, macOS and Linux (X11 and Wayland). There is no AI inside the app and no API key to enter. AI assistants connect from the outside through an MCP server.

## ✨ Features

### 1. Watching

- YouTube's shortcuts and behaviour, with a seek bar that previews the frame under the pointer and shows chapters.
- Every keyboard shortcut can be changed, turned off or extended.
- Chapters come from the file, from your bookmarks, or from scene changes that vuna detects for you.
- Subtitles (embedded or from the same folder), audio track switching, speed control and frame stepping.
- Camcorder footage plays and lists like any other video: AVCHD (`.mts`, `.m2ts`), HDV (`.m2t`), DV (`.dv`), XAVC S (`.mp4`) and JVC or Panasonic (`.mod`, `.tod`, listed by name; `.mod` only when the file really is MPEG video). Interlaced footage is deinterlaced automatically, and progressive video is left alone.
- Resume playback from where you stopped.
- Autoplay moves on to the next video in the same folder or playlist, and the panel beside the video lets you reorder that list.
- Copy the current frame to the clipboard at the video's own resolution, with the subtitles if they are showing.

### 2. Tabs and windows

- Browse pages and videos open as browser-style tabs. Switching tabs does not stop a video, so audio keeps playing in the background, and each tab can be muted on its own.
- Middle-click or Ctrl-click opens a card in a background tab.
- Drag a tab out of the strip, or use its menu, to move it into a new window. Every window has its own tabs, sidebar and queue.
- Tabs along the top or down the left edge.

### 3. Library

- Folders are channels. Add the folders you use and they appear in the sidebar. vuna never scans a folder you have not added.
- Folders without videos are hidden, and a chain of single-child folders such as `PRIVATE / AVCHD / BDMV / STREAM` shows as one entry (can be turned off in Settings).
- Home, Library, History, Favorites, Playlists and Duplicates pages, plus a queue for "play next".
- Hovering a thumbnail plays the video itself, jumping through highlights at 10%, 30%, 50% and so on.
- Search by file name, folder name or bookmark note, with filters and sorting; results update by themselves when files come or go in your folders.
- A command palette (`Ctrl+K`) finds commands, open tabs, playlists, folders and videos in one box.
- Drag a card or row out of vuna and drop it into another app as a file.

### 4. Bookmarks and duplicates

- Bookmarks, favorites, playback position and history are tied to a fingerprint of the file's contents, not its path. Move or rename a file, or open a copy from another folder, and they stay attached.
- The duplicates page groups byte-identical files, compares their size, resolution, bitrate and codec, and suggests which copy to keep. For photos it also finds the same picture saved another way (resized, recompressed, in another format, turned by an EXIF tag, slightly cropped) with a perceptual hash, at a strict, normal or loose setting, and lists those groups apart from the identical ones. Photos are only looked at once the page is opened with photos in view.
- vuna never deletes anything for good. A copy you remove goes to the operating system's trash, only after you confirm, and the confirmation dialog starts on Cancel.

### 5. Look and feel

- Light and dark themes that follow the system or your choice, six accent colours, and UI zoom from 50% to 300%.
- English and Japanese interface, switchable while the app runs.
- Open videos by dropping them on the window, from the file manager's "Open with", or from the command line.

<p align="center">
  <img src="docs/images/home-dark.png" alt="The Home page with recently watched videos and the folder list in the sidebar" width="49%">
  <img src="docs/images/folder-light.png" alt="A folder page in the light theme, with sort buttons and a badge on a file that exists in two places" width="49%">
</p>

## ⌨️ Keyboard shortcuts

Everything YouTube's player has uses the same key and does the same thing. On macOS, `Ctrl` in the table below is `Cmd` (and `Alt` is `Option`) where a modifier applies.

| Key | Action |
|---|---|
| `k` or `Space` | Play or pause |
| `j` / `l` | Back or forward 10 seconds |
| `←` / `→` | Back or forward 5 seconds |
| `0` to `9` | Jump to 0% to 90% of the video |
| `<` / `>` | Slower or faster |
| `,` / `.` | Step one frame back or forward while paused |
| `f` | Full screen |
| `c` | Subtitles on or off |
| `m` | Mute |
| `Shift` + `N` / `Shift` + `P` | Next or previous video in the folder or playlist |
| `Shift` + `?` | Show every shortcut |

Keys vuna adds for its own features.

| Key | Action |
|---|---|
| `b` | Bookmark the current time |
| `s` | Add to or remove from favorites |
| `Ctrl` + `K` | Command palette |
| `Ctrl` + `T` / `Ctrl` + `W` | New tab or close the tab |
| `Ctrl` + `N` | New window |
| `Ctrl` + `C` | Copy the current frame as an image |
| `Ctrl` + `Shift` + `L` | Switch between light and dark |

These are the defaults. Press `Shift` + `?` and choose Edit, or use Settings, to change, turn off or add keys.

Press `Shift` + `?` in the app to see the complete list. Every shortcut can be changed, turned off or extended in that sheet.

<p align="center">
  <img src="docs/images/settings-dark.png" alt="The settings dialog with theme, accent colour, display size, autoplay and ambient mode" width="49%">
  <img src="docs/images/duplicates-dark.png" alt="The Duplicates page listing copies with size, resolution and bitrate and a suggested copy to keep" width="49%">
</p>

## 🤖 Connect an AI assistant (MCP)

vuna includes an MCP server with 16 tools. It listens only on `127.0.0.1`, requires a token that vuna keeps in its own config folder, and can be turned off in Settings. No tool deletes or moves a file.

| Category | Tools | What they do |
|---|---:|---|
| Status | 1 | `get_status` reports what is playing in every window and tab, and where |
| Playback | 9 | `play`, `pause`, `toggle_pause`, `seek` (`12:34`, `+30s`, `50%`), `next_chapter`, `previous_chapter`, `set_speed`, `set_volume`, `set_mute` |
| Tracks | 2 | `set_subtitles`, `set_audio_track` |
| Library | 2 | `open` a file, `search_library` |
| Bookmarks | 2 | `list_bookmarks`, `add_bookmark` |

You can then say things like "play from 12:34", "turn on the English subtitles" or "find the videos in my travel folder and open the newest one".

The `vuna mcp` command is a standard stdio MCP server. It relays to the running vuna window, and starts vuna if it is not running yet, so the client config holds no port and no secret. Replace `/path/to/vuna` with the path to the executable. Settings shows both forms below with your real path filled in.

```bash
claude mcp add vuna -- /path/to/vuna mcp
```

```json
{
  "mcpServers": {
    "vuna": {
      "command": "/path/to/vuna",
      "args": ["mcp"]
    }
  }
}
```

Commands go to the visible tab of the window you used last. Each tool also takes a `tab` argument to target a specific tab.

## 🛠️ Build from source

You need [rustup](https://rustup.rs/) (the exact toolchain is pinned in `rust-toolchain.toml` and installs itself on the first `cargo` run) and libmpv. ffmpeg is only needed to generate test media.

```bash
git clone https://github.com/ykuwai/vuna.git
cd vuna
cargo xtask doctor          # checks rustc, ffmpeg, libmpv and the test media
cargo xtask fetch-libmpv    # see the table below
cargo build --release -p vuna-app
./target/release/vuna path/to/video.mkv
```

| OS | libmpv |
|---|---|
| Windows | `cargo xtask fetch-libmpv` downloads a GPL build into `vendor/libmpv/` (it needs 7-Zip or `tar` on the PATH). Keep `libmpv-2.dll` next to `vuna.exe`. |
| macOS | `brew install mpv` |
| Linux | `sudo apt install pkg-config libmpv-dev` on Debian and Ubuntu, `sudo dnf install mpv-devel` on Fedora. `cargo xtask fetch-libmpv` checks that it is found. |

On Linux, `cargo xtask install-desktop` adds the release build to the application menu and dock with its icon.

All development tasks go through `cargo xtask`.

| Task | What it does |
|---|---|
| `doctor` | Checks the development environment |
| `fetch-libmpv` | Windows downloads libmpv, macOS and Linux check that it is installed |
| `testdata` | Generates synthetic test videos into `testdata/` (git-ignored) with ffmpeg |
| `testdata-dupes` | Generates only the folder tree the duplicate finder tests use |
| `testdata-photo-dupes` | Generates pictures saved in many ways (copies, resized, other formats, turned, trimmed) for the photo side of the duplicates page (`testdata/photo-dupes/`) |
| `testdata-compact` | Generates only the folder tree for hiding empty folders and joining chains (`testdata/compact/`) |
| `install-desktop` | Linux menu entry and icon for the release build |
| `dist` | Builds the release binary and gathers only what runs it into `dist/` (git-ignored): `vuna`, plus `libmpv-2.dll` on Windows. The folder is emptied first; nothing outside it is touched |

Run the tests with `cargo test --workspace`. Test media is always synthetic, so real video folders are never touched during development.

## 🧱 Crates

| Crate | Role |
|---|---|
| `vuna-app` | The `vuna` executable. Application windows, tabs, pages and the Slint UI |
| `vuna-core` | Shared types such as `PlayerCommand`, `PlayerState` and the file fingerprint |
| `vuna-player` | The libmpv wrapper. Playback, rendering, seek bar thumbnails and scene detection |
| `vuna-library` | Folder scanning, the SQLite database, fingerprints and duplicate detection |
| `vuna-mcp` | The MCP server and the `vuna mcp` stdio bridge |
| `vuna-image` | Pure Rust photo toolkit covering format detection, EXIF, decoding with orientation and ICC to sRGB, thumbnails, animation frames and HEIC (see [its README](crates/vuna-image/README.md)) |
| `vuna-edit` | Pure Rust photo editing kept apart from the viewer, covering edit operations as data, undo and redo, rotate, flip, crop, straighten and safe saving. Depends on `vuna-image` only |
| `xtask` | The `cargo xtask` tasks above |

The keyboard and the MCP server send the same `PlayerCommand`s, so an assistant controls the player through the same path as your keys.

## 📄 License

[GPL-3.0-or-later](LICENSE). vuna links against a GPL build of libmpv. It does not bundle libdvdcss or libaacs.
