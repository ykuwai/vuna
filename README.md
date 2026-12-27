<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/vuna-logo-dark.png">
    <img src="assets/logo/vuna-logo-light.png" alt="vuna" width="360">
  </picture>
</h1>

<p align="center">
  <img src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg" alt="License">
  <img src="https://img.shields.io/badge/Platform-Windows%20%7C%20macOS%20%7C%20Linux-lightgrey.svg" alt="Platform">
</p>

<h3 align="center">Watch, browse and edit your own videos and photos, the way you watch YouTube.</h3>

https://github.com/user-attachments/assets/f8be9823-b5b2-476d-bb11-f6e8354c303e

## 💡 About

Most desktop players still hide things in menus and toolbars. Video sites got the small things right, such as hover previews, chapters, resume and a next-video list. vuna brings them to the files on your own disk, plays almost any format, and adds a simple video editor. It runs on Windows, macOS and Linux.

<p align="center">
  <img src="docs/images/player-chapters-dark.png" alt="A video playing in vuna with the seek bar preview, favorite scene bookmarks, chapter markers and the chapter panel" width="800">
</p>

There is no AI inside the app. An AI assistant such as Claude Code can drive it from the outside over MCP.

## ✨ Features

### Watch

- YouTube's keys and layout, with a frame preview on the seek bar.
- A click on a video, a song or a photo opens its play page with the player, what the file is, your memo and tags, its chapters or lyrics, and what plays next. Back returns to the grid and pauses it; coming back plays on.
- `I` keeps it playing in a small player in the corner while you browse.
- Chapters from the file, your own, or found from scene changes. Favorite scenes get a bookmark.
- Subtitles, audio tracks, speed, frame stepping, and repeat between two points.
- "Make subtitles" writes subtitles from what is said in a video, on your computer, with Apple's on-device speech recognition on macOS or [whisper.cpp](https://github.com/ggml-org/whisper.cpp) with a model you choose to download (kept in vuna's data folder, `speech-models`). The sound is never sent anywhere. Needs ffmpeg.
- Resume where you stopped, and autoplay through the folder or playlist.
- Picture in picture, and the media keys and system media controls.

### Browse

- Videos and photos in one library, as a grid or a list. Photos open on the play page.
- Folders you add become channels in the sidebar. vuna never scans anything else.
- Tabs, multiple windows, and a command palette (`Ctrl` + `K`).

### Listen

- Songs, albums and artists from your folders on the Music page, plus podcasts and audiobooks, which resume where you stopped.
- A song's page shows its cover, the songs up next with shuffle and repeat, and lyrics synced line by line (from the file, an `.lrc` beside it, or [LRCLIB](https://lrclib.net); turn that off in Settings).
- Trim a song or a voice memo in the editor.

### Edit

- Press `E` on a video. Cut, split and keep only the parts you want, with undo.
- Change the speed of a part, and add transitions between parts.
- Blur or pixelate faces with masks that follow motion. Add text, images or another video on top.
- Adjust the volume, add music, record your voice, and clean up noise and loud peaks.
- Export always writes a new file. A simple cut keeps the original quality and is quick.
- Join several videos into one.
- Crop, rotate and straighten photos, and adjust their light and colour.

Editing videos needs [ffmpeg](https://ffmpeg.org/) 5.1 or later; vuna shows how to install it.

### Organize

- Favorites, chapters and resume positions survive moving or renaming a file.
- A memo per file (lines that start with a time become chapters) and tags, with a page for each tag.
- Find duplicate videos and photos, with a suggestion of which copy to keep.
- Nothing is deleted for good. Removed files go to the trash, with undo.
- Every shortcut can be changed. Light and dark themes, accent colours, English and Japanese.

<p align="center">
  <img src="docs/images/editor-dark.png" alt="The video editor under the player, with a filmstrip for choosing the parts to use" width="49%">
  <img src="docs/images/home-dark.png" alt="The Home page with recently watched videos, playlists and folders in the sidebar" width="49%">
</p>

<p align="center">
  <img src="docs/images/folder-light.png" alt="A folder of landscape photos in the light theme" width="49%">
  <img src="docs/images/duplicates-dark.png" alt="The Duplicates page listing copies with a suggested copy to keep" width="49%">
</p>

## ⌨️ Keyboard shortcuts

The player uses YouTube's keys. On macOS, `Ctrl` is `Cmd`.

| Key | Action |
|---|---|
| `k` or `Space` | Play or pause |
| `j` / `l` | Back or forward 10 seconds |
| `←` / `→` | Back or forward 5 seconds |
| `<` / `>` | Slower or faster |
| `,` / `.` | Previous or next frame |
| `f` | Full screen |
| `Shift` + `N` / `Shift` + `P` | Next or previous video |
| `b` / `Shift` + `B` | Mark a favorite scene / add a chapter |
| `e` | Open the editor |
| `Ctrl` + `Shift` + `P` | Picture in picture |
| `i` | The play page to the mini player and back |
| `Ctrl` + `K` | Command palette |
| `Shift` + `?` | Show every shortcut |

## 🤖 Connect an AI assistant (MCP)

vuna has a built-in MCP server. It listens only on `127.0.0.1`, needs a token, and can be turned off in Settings. No tool deletes or moves a file.

An assistant can control playback, search the library and the music, open the play page, keep memos and tags, add bookmarks, make subtitles from speech and edit videos. For example "play from 12:34", "open the newest video in my travel folder", "make Japanese subtitles for this video", or "cut 3:10 to 3:40 out of this video and export it".

```bash
claude mcp add vuna -- /path/to/vuna mcp
```

For other clients, use the command `/path/to/vuna` with the argument `mcp`. Settings shows both with your real path. The [`skills/vuna`](skills/vuna/SKILL.md) skill teaches an assistant to use the tools well.

## 📦 Install

Download vuna from the [latest release](https://github.com/ykuwai/vuna/releases/latest). It keeps itself up to date from then on, and the settings can turn that off.

- **Windows** (64-bit) Run `vuna-win-Setup.exe`. It is not signed yet, so SmartScreen warns once. Choose "More info", then "Run anyway". If it says that vuna is already installed, choose "Update" or "Repair": both install this version over the old one, and your library and settings stay. See the [Code signing policy](docs/code-signing-policy.md).
- **macOS** 26 or later, on Apple silicon. Open `vuna-osx-Setup.pkg`.
- **Linux** (64-bit) On Ubuntu 24.04 or later, open `vuna-linux-Setup.deb` and choose Install. What vuna needs is installed with it, and vuna appears in the app menu. On other distributions, install libmpv 2, then make `vuna.AppImage` executable and run it.

On Ubuntu 24.04 or later, vuna can also come from its own apt repository. `apt upgrade` then updates it together with everything else.

```bash
sudo wget -O /etc/apt/sources.list.d/vuna.sources https://ykuwai.github.io/vuna/apt/vuna.sources
sudo apt update
sudo apt install vuna
```

### Building from source

You need the Rust toolchain from [rustup](https://rustup.rs) (the version in `rust-toolchain.toml` is installed for you) and libmpv.

- **Windows** `cargo xtask fetch-libmpv` downloads libmpv into `vendor/`.
- **macOS** `brew install mpv` is enough to run it. `cargo xtask dist` needs the LGPL libmpv that `scripts/build-libmpv-lgpl.sh` builds ([docs/libmpv.md](docs/libmpv.md)).
- **Linux** Install `libmpv-dev` and `libasound2-dev` (Debian and Ubuntu), or the same libraries from your distribution.

Then build and run it.

```bash
cargo xtask doctor   # checks what is missing
cargo xtask dist     # builds a release into dist/
```

On Linux, `cargo xtask install-desktop` adds vuna to the app menu. Building the UI takes a lot of memory, about 10 GB.

## 🌐 Languages

English and Japanese. To add a language, start with `cargo xtask i18n add <code>` and see [docs/translating.md](docs/translating.md).

## 🤝 Contributing

Bug reports, ideas and pull requests are welcome. See [CONTRIBUTING.md](CONTRIBUTING.md). Please report security problems privately, as [SECURITY.md](SECURITY.md) explains.

## 📄 License

[GPL-3.0-or-later](LICENSE). The macOS and Windows builds ship LGPL builds of libmpv and FFmpeg ([docs/libmpv.md](docs/libmpv.md)). It does not bundle libdvdcss or libaacs.

The name vuna and its logo are not covered by the licence. Forks are welcome, under a name and logo of their own.
