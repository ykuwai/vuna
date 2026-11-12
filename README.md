<h1 align="center">
  <img src="assets/logo/vuna-logo.svg" alt="vuna" width="360">
</h1>

<p align="center">
  <img src="https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg" alt="License">
  <img src="https://img.shields.io/badge/Platform-Windows%20%7C%20macOS%20%7C%20Linux-lightgrey.svg" alt="Platform">
</p>

<h3 align="center">A player for your own videos and photos that feels like watching YouTube.</h3>

<p align="center">vuna plays your local videos with YouTube's keyboard shortcuts and layout, shows your photos in the same library, and lets an AI assistant such as Claude Code drive it over MCP.</p>

<p align="center">
  <img src="docs/images/player-chapters-dark.png" alt="A video playing in vuna with the seek bar preview, favorite scene bookmarks, chapter markers and the chapter panel" width="800">
</p>

## 💡 Why vuna

Desktop players play almost anything, but most still work through menu bars, cramped toolbars and shortcuts nobody remembers. Video sites got the small things right, such as hover previews, chapters, resume and a next-video list. vuna brings that to files on your own disk, and treats photos as part of the same library.

It plays almost any format at full quality, with the video drawn in the same window as the controls, on Windows, macOS and Linux (X11 and Wayland). There is no AI inside the app and no API key to enter. AI assistants connect from the outside through an MCP server.

## ✨ Features

### Watch videos like on YouTube

- The same keys and layout as YouTube, with a seek bar that previews the frame under the pointer.
- A click on a video, a song or a photo opens its play page, the next page of the tab: the player at the left with the title, what the file is, its folder or album and buttons to star, save, edit or show it in its folder; at the right its chapters (or a song's lyrics), what plays next with autoplay, chips that choose the list (all, this folder, unwatched, recently added) and the list itself. Under the player, how often it was played, when it came, its tags and your memo, written in place: lines that start with a time (`1:12 Summit`) are links that seek, and two or more of them become the chapters. Back returns to the grid where you were and pauses it; Forward or another visit to that page plays on. `F` or a double click is full screen. The setting "How videos open" can still open them in a tab of their own.
- `I` on the play page keeps it playing in a small player in the bottom-right corner while you browse the other pages and tabs of the window, with previous, play/pause, next and close; click it to go back to the play page.
- Chapters from the file, ones you add, rename, move and delete, or ones found from scene changes and fades to black, always starting at 0:00. Favorite scenes are marked apart from the chapters, with a bookmark on the seek bar. Plus subtitles, audio tracks, speed and frame stepping.
- Playback resumes where you stopped (or always starts from the beginning, as you choose in the settings; a note at the bottom left offers the other way), and autoplay follows the folder, playlist or search results you came from.
- The play, pause, next and previous keys of a keyboard or headset work, and vuna shows what is playing in the system's media controls (Control Center, the Windows media overlay, MPRIS on Linux).
- Picture in picture (`Ctrl` + `Shift` + `P`, or the button on the control bar) turns the window into a small one that stays above the others, with the seek bar, previous and next, volume and a close button. It is the same window and the same player, so playback does not break, and leaving it brings the window back as it was. On X11, Windows and macOS the window stays on top. Wayland offers applications no way to ask for that, so there it is a small window that the compositor places and stacks like any other; keep it above the others with the compositor's own window menu if it has one.

### Browse videos and photos together

- Videos and photos share one library. A folder shows both in a tidy layout with every picture fully visible, and photos open on the play page, with the next and previous ones beside them.
- A folder can also be a list (the two buttons at the top right switch between grid and list): one row per file with its picture, name, date, size and length, with column widths you drag, a pencil beside the name (or `F2`) to rename it (the extension stays), and a pane at the right that shows what is picked (a video plays its preview as you move across it; several files show their total length and size). Right-click the empty part of a folder, or use the button at the top right, for a new folder; `Ctrl` + `R` or `F5` reads the folder from the disk again.
- Folders are channels. Add the ones you use and they appear in the sidebar. vuna never scans a folder you have not added.
- Browser-style tabs, with windows you can drag a tab out into, and a command palette (`Ctrl+K`) for everything else.

### Listen to music, podcasts and audiobooks

- Audio files in your folders play too. The Music page in the sidebar lists your songs, albums and artists from their tags, plus podcasts and audiobooks, which resume where you stopped.
- A song plays in the music player, not in a tab, on its play page: the cover on a blurred copy of itself (or a generated animation), play/pause, previous and next, the volume and a seek line that shows the lyric line at the time under the pointer; beside it the lyrics, synced line by line when they have times, and the songs up next with shuffle and repeat, and chips for the album, the artist and what was added last. Press `I` to keep the song in the small player in the corner while you browse. A video that starts playing pauses the music. Podcasts and audiobooks get skip back and forward buttons, a speed button and their chapters.
- Lyrics come from the file's tags or an `.lrc` file beside it. For a song with neither, vuna asks [LRCLIB](https://lrclib.net) online, sending only the song's title, artist, album and length. A song whose tags name no artist or no title (or that LRCLIB does not match) is searched for once its Lyrics tab is shown or it has played a few seconds, with words taken from its file name (for example "Coldplay Yellow" from `01 Coldplay - Yellow (Official Video).mp3`), and the Lyrics tab lists what was found to pick from; names that are not a song's (`IMG_1234`, `New Recording 3`, dates, numbers) and podcasts and audiobooks are never sent. The pick is remembered for the file. Turn all of this off in Settings, Playback, "Online lyrics (LRCLIB)".
- Folder pages list songs beside the videos and photos, with an Audio chip next to Videos and Photos where a folder holds more than one kind; folders of songs show in the sidebar's tree too.
- Trim a song, a podcast or a voice memo: "Trim…" on its card or Edit on its play page open it in the editor with its waveform. Drag the ends in, or cut parts out, and export: the sound is copied in its own format with its tags and cover, next to the original (`name_edit.mp3`), which never changes. This needs ffmpeg, like the video editor.

### Edit videos and photos

- Press `E` on a video to open the editor under the player. Split at the playhead (`X`), mark a part with `I` and `O` or by dragging on the filmstrip, then remove it, keep only it, or invert the choice. Every step can be undone, and unfinished edits are kept beside the video until you export.
- Change the speed of a part (0.25× to 8×, the voice keeps its pitch), and put one transition on every join (fades, wipes, slides, zoom and more).
- Hide faces or number plates with a mosaic, a blur or a solid shape that follows motion points, or zoom in on part of the picture. Lay a video, an image or text over the picture, with its own position, size and motion.
- Sound: turn tracks and parts up or down, fade them, add music, or record your voice from the playhead or over a range. Fixes level a quiet voice, reduce hiss, soften "p" and "b" pops and repair clipping.
- Export writes a new file and never changes the original. "As it is" copies the picture and only makes the frames around each cut again, so a simple cut is quick and keeps the quality; High, Standard and Small make the whole video again, at its size, 1080p or 720p. The location data can be removed on the way. Editing needs ffmpeg 5.1 or later; the export sheet shows how to install it.
- Pick several videos (they are numbered in the order you pick them) and choose "Join..." to make one file. Videos with the same picture and sound are joined without being made again; others become one MP4. The originals can stay, go to the trash or move to a folder, and the sheet remembers your choices.
- Press `E` on a photo to crop, rotate, flip and straighten it, and to adjust brightness, contrast, highlights, shadows, saturation, warmth and sharpness. Save a copy, replace the original (it goes to the trash), or save it at another size as JPEG, PNG or WebP.

### Stay organized, make it yours

- Chapters you edit, favorite scenes, favorites and resume positions follow a fingerprint of the file, so they survive a move or a rename. The duplicates page finds identical videos and photos, and near-identical photos, and suggests which to keep.
- vuna never deletes anything for good. Removing a file sends it to the system trash: `Delete` does it at once and offers "Undo" for a few seconds (put back where it was, on Windows and Linux), and the right-click menu asks first.
- Every shortcut can be changed. Light and dark themes, accent colours, UI zoom, and an English or Japanese interface.

<p align="center">
  <img src="docs/images/home-dark.png" alt="The Home page with recently watched videos, playlists and folders in the sidebar" width="49%">
  <img src="docs/images/folder-light.png" alt="A folder of landscape photos in the light theme" width="49%">
</p>

<p align="center">
  <img src="docs/images/photo-viewer-dark.png" alt="A landscape photo open in the floating photo viewer" width="49%">
  <img src="docs/images/favorites-dark.png" alt="The Favorites page with videos and photos, and a bookmark with a count on videos that have favorite scenes" width="49%">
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
| `Ctrl` + `Shift` + `P` | Picture in picture: the small window that stays on top (press again, or `Esc`, to leave it) |
| `Shift` + `N` / `Shift` + `P` | Next or previous video |
| `r` / `Shift` + `R` | Repeat between two points: set the start, then the end, then clear (`Shift` + `R` clears at once) |
| `z` / `Shift` + `Z`, `d` / `Shift` + `D` | Show the subtitles, or play the sound, earlier or later by 0.1 seconds |
| `Ctrl` + `C` / `Ctrl` + `S` | Copy the frame as an image, or save it to Pictures/vuna |
| `Shift` + `B` | Add a chapter here (`b` marks a favorite scene) |
| `Ctrl` + `K` | Command palette |
| `F2` | Rename the file the keyboard is on (folder pages) |
| `Delete` | Move the picked files to the trash, with an undo for a few seconds |
| `Ctrl` + `R` / `F5` | Read the folder again |
| `Ctrl` + `T` / `Ctrl` + `W` | New tab or close the tab |
| `Ctrl` + `N` | New window |
| `Shift` + `?` | Show every shortcut |

In the photo viewer, `Space` or `N` goes to the next photo, `Shift` + `Space` or `P` to the previous one, and `Esc` closes the viewer (with the info panel open, the first `Esc` closes the panel and the next one the viewer). Press `Shift` + `?` in the app for the complete list, and change any key in Settings.

<p align="center">
  <img src="docs/images/editor-dark.png" alt="The video editor under the player, with a filmstrip for choosing the parts to use" width="49%">
  <img src="docs/images/duplicates-dark.png" alt="The Duplicates page listing copies with a suggested copy to keep" width="49%">
</p>

## 🤖 Connect an AI assistant (MCP)

vuna includes an MCP server. It listens only on `127.0.0.1`, requires a token that vuna keeps in its own config folder, and can be turned off in Settings. No tool deletes or moves a file.

| Category | Tools |
|---|---|
| Status | `get_status` reports what is open in every window and tab, and where |
| Playback | `play`, `pause`, `toggle_pause`, `seek` (`12:34`, `+30s`, `50%`), `next_chapter`, `previous_chapter`, `set_speed`, `set_volume`, `set_mute` |
| Tracks | `set_subtitles`, `set_audio_track` |
| Library | `open` a file, `search_library`, `search_music` (songs, podcasts and audiobooks) |
| Bookmarks | `list_bookmarks`, `add_bookmark` |
| Memos and tags | `get_memo`, `set_memo` (timestamp lines become chapters), `list_chapters`, `list_file_tags`, `add_tags`, `remove_tags`, `list_tags`, `list_tagged_files` |
| Video editor | `edit_open`, `edit_status`, `edit_cut`, `edit_keep_only`, `edit_split`, `edit_undo`, `edit_redo`, `edit_set_sound`, `edit_speed`, `edit_transition`, `edit_sound_fix` (compressor, noise reduction, breath pops, clipping), `edit_add_mask`, `edit_export` |

You can then say things like "play from 12:34", "turn on the English subtitles", "find the videos in my travel folder and open the newest one", or "cut 3:10 to 3:40 out of this video, level the voice and export it". Editing never changes the video: an export writes a new file, and nothing moves or trashes the original.

The [`skills/vuna`](skills/vuna/SKILL.md) skill teaches an assistant how to use these tools well (install it with `npx skills add <owner>/vuna --skill vuna`, or copy it into `~/.claude/skills/`).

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

## 🌐 Languages

vuna speaks English and Japanese. Settings, Appearance, Language follows the system language by default, or you can pick one, and the change shows at once. More languages are welcome: `cargo xtask i18n add <code>` starts one, and [docs/translating.md](docs/translating.md) explains the rest.

## 📄 License

[GPL-3.0-or-later](LICENSE). vuna links against a GPL build of libmpv. It does not bundle libdvdcss or libaacs.
