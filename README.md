<p align="center">
  <img src="assets/logo/vuna-256.png" alt="vuna" width="88">
</p>

<h1 align="center">vuna</h1>

<p align="center">
  <img src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg" alt="License">
  <img src="https://img.shields.io/badge/Platform-Windows%20%7C%20macOS%20%7C%20Linux-lightgrey.svg" alt="Platform">
</p>

<h3 align="center">A player for your own videos and photos that feels like watching YouTube.</h3>

<p align="center">vuna plays your local videos with YouTube's keyboard shortcuts and layout, shows your photos in the same library, and lets an AI assistant such as Claude Code drive it over MCP.</p>

<p align="center">
  <img src="docs/images/player-chapters-dark.png" alt="A video playing in vuna with the seek bar preview, chapter markers and the chapter panel" width="800">
</p>

## 💡 Why vuna

Desktop players play almost anything, but most still work through menu bars, cramped toolbars and shortcuts nobody remembers. Video sites got the small things right, such as hover previews, chapters, resume and a next-video list. vuna brings that to files on your own disk, and treats photos as part of the same library.

It plays almost any format at full quality, with the video drawn in the same window as the controls, on Windows, macOS and Linux (X11 and Wayland). There is no AI inside the app and no API key to enter. AI assistants connect from the outside through an MCP server.

## ✨ Features

- **Watch like on YouTube.** The same keys and layout, a seek bar that previews the frame under the pointer, chapters from the file, your bookmarks or detected scene changes, subtitles, audio tracks, speed and frame stepping. Playback resumes where you stopped, and autoplay follows the folder, playlist or search results you came from.
- **Videos and photos together.** A folder shows its videos and photos in one tidy layout, with the whole picture visible whatever its shape. Photos open in a floating viewer with zoom, rotation and a side list of the folder. JPEG, PNG, WebP, GIF, HEIC and more are supported. Thumbnails resize with one control.
- **Folders are channels.** Add the folders you use and they appear in the sidebar. vuna never scans a folder you have not added. You can search them, sort them, pull in everything below a folder, or run a command palette (`Ctrl+K`) that finds commands, tabs, folders and files.
- **Tabs and windows.** Open videos and pages as browser-style tabs, keep audio playing in the background, and drag a tab out into its own window.
- **Bookmarks that stay attached.** Bookmarks, favorites, resume positions and history follow a fingerprint of the file, so they survive a move or a rename. The duplicates page finds identical copies and suggests which to keep.
- **Safe by design.** vuna never deletes anything for good. Removing a file sends it to the system trash after you confirm.
- **Yours to shape.** Every keyboard shortcut can be changed, turned off or extended. Light and dark themes, accent colours, UI zoom, and an English or Japanese interface.
- **Camcorder friendly.** AVCHD, HDV, DV and XAVC S footage plays and lists like any other video, with interlaced footage deinterlaced for you.

<p align="center">
  <img src="docs/images/home-dark.png" alt="The Home page with recently watched videos and the folder list in the sidebar" width="49%">
  <img src="docs/images/folder-light.png" alt="A folder page in the light theme" width="49%">
</p>

## ⌨️ Keyboard shortcuts

Everything YouTube's player has uses the same key and does the same thing. On macOS, `Ctrl` below is `Cmd` and `Alt` is `Option`.

| Key | Action |
|---|---|
| `k` or `Space` | Play or pause |
| `j` / `l` | Back or forward 10 seconds |
| `←` / `→` | Back or forward 5 seconds |
| `<` / `>` | Slower or faster |
| `,` / `.` | Step one frame back or forward while paused |
| `f` | Full screen |
| `Shift` + `N` / `Shift` + `P` | Next or previous video |
| `Ctrl` + `K` | Command palette |
| `Ctrl` + `T` / `Ctrl` + `W` | New tab or close the tab |
| `Ctrl` + `N` | New window |
| `Shift` + `?` | Show every shortcut |

In the photo viewer, `Space` or `N` goes to the next photo, `Shift` + `Space` or `P` to the previous one, and `Esc` closes the viewer. Press `Shift` + `?` in the app for the complete list, and change any key in Settings.

<p align="center">
  <img src="docs/images/settings-dark.png" alt="The settings dialog" width="49%">
  <img src="docs/images/duplicates-dark.png" alt="The Duplicates page listing copies with a suggested copy to keep" width="49%">
</p>

## 🤖 Connect an AI assistant (MCP)

vuna includes an MCP server. It listens only on `127.0.0.1`, requires a token that vuna keeps in its own config folder, and can be turned off in Settings. No tool deletes or moves a file.

| Category | Tools |
|---|---|
| Status | `get_status` reports what is open in every window and tab, and where |
| Playback | `play`, `pause`, `toggle_pause`, `seek` (`12:34`, `+30s`, `50%`), `next_chapter`, `previous_chapter`, `set_speed`, `set_volume`, `set_mute` |
| Tracks | `set_subtitles`, `set_audio_track` |
| Library | `open` a file, `search_library` |
| Bookmarks | `list_bookmarks`, `add_bookmark` |

You can then say things like "play from 12:34", "turn on the English subtitles" or "find the videos in my travel folder and open the newest one".

The `vuna mcp` command is a standard stdio MCP server. It relays to the running vuna window and starts vuna if it is not running yet, so the client config holds no port and no secret. Settings shows both forms below with your real path filled in.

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

## 📄 License

[GPL-3.0-or-later](LICENSE). vuna links against a GPL build of libmpv. It does not bundle libdvdcss or libaacs.
