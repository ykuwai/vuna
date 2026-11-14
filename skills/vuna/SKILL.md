---
name: vuna
description: Drive the vuna video, photo and music player and its video editor over MCP. Use it when the user wants to play, search or open their local videos, songs, podcasts or audiobooks, jump to a time, change speed, volume, subtitles or audio tracks, add bookmarks, or edit a video: cut parts out, fix the sound (compressor, white-noise reduction, breath pops, clipping), hide faces or numbers with a mosaic, and export a new file.
---

# vuna

vuna is a local player and editor for the user's own videos, photos and music (songs, podcasts
and audiobooks). It runs on the user's computer (Windows, macOS or Linux) and exposes an MCP
server. You never touch the files
yourself: you call the tools below, and vuna does the work in its window, where the user can see
it and undo it.

## Connect

If the `vuna` tools are missing, the server is not registered. Tell the user to run this once
(Settings in vuna shows the line with the real path filled in):

```bash
claude mcp add vuna -- /path/to/vuna mcp
```

`vuna mcp` is a stdio MCP server that relays to the running window and starts vuna when needed.
If every tool answers "AI control is turned off", the user has switched it off in vuna's
Settings, under AI assistant; ask them to turn it on.

## Rules that hold everywhere

- **Call `get_status` first.** It lists every window and tab, what plays, and the `tab` ids.
  Pass `tab` only to act on a tab that is not in front.
- **Times** accept `12:34`, `1:02:03`, `90` or `90s`, `+30s` / `-10` (relative) and `50%`. The
  `edit_*` tools take plain **seconds** from the start of the video.
- **Nothing is deleted or moved.** No tool trashes, moves or overwrites a file. Editing never
  changes the video: `edit_export` writes a **new** file next to it, under a name that was free.
- **Say what you did.** Tools answer with JSON; tell the user in plain words what changed, with
  times they can check. After an edit, read `edit_status` and report the real numbers.
- Do not guess ids or paths. Take them from `get_status`, `search_library` and `edit_status`.

## Playing, finding and opening

| Want | Tool |
|---|---|
| What is open and where | `get_status` |
| Find videos the user has | `search_library` (`query`, optional `folder`, `min_duration_sec`, `sort` ...) |
| Find songs, podcasts, audiobooks | `search_music` (optional `query`, `scope`, `limit`) |
| Open a file (video or audio) | `open` (`path`, optional `start`) |
| Open a video, photo or song on the play page of a browse tab | `play_page_open` (`path`, optional `start`) |
| Back (a play page goes back to the page it came from, paused) or Forward (it plays on) | `navigate_back` (optional `forward`) |
| The mini player (the `I` key): play page to the corner and back, or close it | `mini_player_toggle` (optional `close`) |
| Play / pause | `play`, `pause`, `toggle_pause` |
| Go to a time | `seek` (`12:34`, `+30s`, `50%`) |
| Chapters | `next_chapter`, `previous_chapter` |
| Speed (0.1 to 4; the menu offers up to 3) | `set_speed` |
| Volume, mute | `set_volume`, `set_mute` |
| Subtitles, audio track | `set_subtitles`, `set_audio_track` |
| Bookmarks (they count as chapters) | `list_bookmarks`, `add_bookmark` |
| The user's memo of a file (2+ lines starting `0:00 Title` become its chapters) | `get_memo`, `set_memo`, `list_chapters` |
| Tags (`#travel`) | `list_file_tags`, `add_tags`, `remove_tags`, `list_tags`, `list_tagged_files` |
| Show a tag's files, or the list of every tag | `open_tag_page` (`tag`), `open_tags_page` (optional `filter`, `sort`) |
| Rename a file (its extension, playback and memo, tags, playlists stay) | `rename_file` (`path`, `name`) |
| Make subtitles from what is said (on this computer) | `make_subtitles` (`engine`, `model`, `language`, `download`), then poll `subtitles_status` until `running.finished` |
| Export a video's subtitles as a file | `export_subtitles` (`path`, `format`: `srt`/`vtt`/`txt`, `dest`, `overwrite`) |

`make_subtitles` never downloads a Whisper model unless you pass `download: true`; ask the user
first (models are 32 MB to 1.6 GB). The new `.srt` is loaded into the video when it is ready.

A search result may say `not_interested: true`: the user set that video aside. Mention it, and do
not open it unasked.

## Music, podcasts and audiobooks

vuna plays audio files too, in its music player rather than in a tab. A song shows on its play
page (the cover or a generated animation, the lyrics when it has them, and the songs up next),
the next page of the browse tab in front; the `I` key or `mini_player_toggle` keeps it playing in
the small player in the corner while the user browses. A video that starts playing pauses the
music.

- **Find** with `search_music`. It matches the title, artist, album and file name, and an empty
  `query` lists the songs by artist, album and track. `scope` is `music` (the default), `spoken`
  (podcasts and audiobooks) or `all`. Each result has `path`, `title`, `artist` and `album` (when
  the tags name them), `spoken` and `duration`. It covers the audio files in the folders the user
  added to vuna's sidebar, once vuna has read their tags (a little after it starts or a folder is
  added). `search_library` finds videos only, never songs.
- **Play** with `open` (or `play_page_open`) and the `path`: it plays in the music player on its
  play page, and the other songs of its folder follow it. The usual tools work on it: `play`, `pause`, `seek`, `set_speed`,
  `set_volume`, `next_chapter` and `previous_chapter`. Without `tab` they reach it while a page is
  in front; while a video tab is in front, pass the music player's `tab` id. A song starts at the
  beginning; a podcast or an audiobook resumes where it stopped. `open` starts one file: no tool
  queues songs or plays a whole album (the user does that from the Music page).
- **Status**: in `get_status` the music player is listed among the tabs with `kind: "audio"` and
  `host: "music"`, the same fields as a video (position, duration, `paused`, `speed`, `chapters`
  ...), `artist` and `album` when the tags name them, `spoken`, and `queue_source` (the list it
  goes through, the place in it and the count). A tab on the Music page is in `browse_tabs` with `page: "music"`; its
  `location` is empty, or the album's title or the artist's name on their pages. A browse tab
  showing a play page has `play_page` (`kind` `video`, `photo` or `audio`, `path`, `playing`), and
  a window with the mini player up has `mini_player` in `windows`.
- The video editor (`edit_*`) is for videos; do not use it on a song.
- Not reachable over MCP: the lyrics, the cover, albums and artists as lists, changing the Up next
  list, shuffle and repeat, and moving to the Music page. Tell the user where to find them in vuna instead.

## Editing a video

The editor works on the video **in front**. The sequence is always: open, wait until ready, read
the status, change, read the status, export.

1. `open` the video (or let the user open it), then `edit_open`.
2. `edit_status` until `ready` is `true`. It reports `duration`, `kept_ranges` (what the result
   contains), `has_changes`, `can_undo`, the `sound` (original volume and fixes, each clip with
   its `id`), the `masks`, and the `export` state.
3. Change things with the tools below. Every change is one step the user can undo with Ctrl or
   Cmd and Z in vuna, and you can undo with `edit_undo`.
4. `edit_export` and poll `edit_status` until `export.state` is `done` (`export.path` is the new
   file) or `failed` (`export.error` says why). `edit_export` takes `quality` (`as_is` copies when it
   can and is fast; `high`, `standard`, `small` make the video again) and `max_height` (1080, 720...
   scales the picture down) for a smaller file, e.g. `standard` and 1080 for an online course.

### Cutting

- `edit_cut` `{ranges: [{start, end}, ...]}` removes ranges from the result.
- `edit_keep_only` `{start, end}` keeps one part and removes the rest.
- `edit_split` `{time}` splits at a time without removing anything.
- `edit_undo`, `edit_redo`.

To cut out silence or a mistake, you need to know where it is: ask the user, or use the times
they give. Do not invent cut points. Cut from the end of the video backwards if you give several
ranges one call at a time; one `edit_cut` call with all the ranges is simpler and safe.

### Speed

`edit_speed` `{start, end, factor}` plays a part faster or slower in the result: `factor` 2 is twice
as fast, 4 four times, 0.5 slow motion (0.25 to 8), 1 puts the part back. The sound keeps its pitch.
Use it for a long, quiet stretch of a screen recording. The result gets shorter (`result_duration`
and `speeds` in `edit_status`). A new part replaces what it covers. The export is made again in full.

### Transitions

`edit_transition` `{kind, seconds?}` sets the effect made where kept parts meet after cuts: `fade`
(cross dissolve, the usual choice), `fade_black`, `fade_white`, `wipe_left`, `wipe_right`,
`slide_left`, `slide_right`, `circle`, `vertical_open`, `zoom_in`, `pixelize`, `radial`, or `none`.
One effect and length (0.1 to 5 s, 0.6 by default) for every join. Each join makes the result
that much shorter (`result_duration` in `edit_status`). It is seen in the exported file, not in
the player, and the export is made again in full (slower than a plain cut). Do the cuts first.

### Fixing the sound

`edit_set_sound` `{target, volume_db?, muted?, fade_in?, fade_out?}` sets the volume (0 dB is unchanged, -6 half as
loud, +6 twice) or mutes. `target` is `original` (the video's own sound) or a clip id. `fade_in` and `fade_out` (seconds) fade the sound in and out: for `original` at the
start and end of the result (wherever cuts put them), for a clip at its own start and end. Use them
when music plays under the voice.

`edit_sound_fix` `{target, compressor?, noise?, plosives?, clipping?, off?}` turns fixes on, sets
them and turns them off:

| Fix | What it does | When to use it |
|---|---|---|
| `compressor` | Evens out loud and soft parts. Presets: `gentle` (light, safe), `voice` (the usual choice), `lecture` (steady level for phones and cars), `strong` (two speakers of different loudness, a noisy room), `peaks_only` (only stops peaks going over) | Almost any spoken video. Start with `voice`. |
| `noise` | Takes out steady hiss (white noise): a fan, a room, the microphone's own. `amount_db` (3 to 40, default 12); the noise level is measured by vuna on the quietest steady stretch unless `floor_db` is given | When a constant "shhh" is heard. Too much (above about 20 dB) makes the voice watery. |
| `plosives` | Turns down the low thump of "p" and "b" breath on the microphone, only where vuna finds it. `sensitivity` 0 to 1 | A close microphone with pop sounds. |
| `clipping` | Rebuilds peaks that were flattened because the recording was too loud | When the sound is distorted at loud moments. |

Notes:

- Plosives, clipping and the noise level need vuna to read the sound first. The call returns at
  once with a note; call `edit_status` a moment later and look at `sound.<target>.fixes`: the
  `spans` lists are the places it found (an empty list after a while means none were found).
- Order they are applied in: clipping, plosives, noise, then the compressor. Do not turn the
  compressor up to hide a noise problem; reduce the noise first.
- Fixes are settings, not new files: they are heard when the user plays the result in the editor
  (Space) and are applied by `edit_export`.
- Be modest. A good default for a lecture or tutorial voice is
  `{"target":"original","compressor":{"preset":"voice"}}`, plus `noise` only if a hiss is
  audible and `plosives` only if the user hears pops. Say what you turned on and why.

### Hiding parts of the picture

`edit_add_mask` `{start, end, x, y, width, height, kind?}` covers a rectangle with a mosaic (or
`kind: "blur"`) for a stretch of time. `x`, `y`, `width`, `height` are fractions of the picture
(0 to 1, from the top left). The rectangle does not move; for a moving subject tell the user to
adjust the mask in the editor (its motion points), or add several masks.

### Exporting

`edit_export` `{name?}` starts the export and returns at once. Poll `edit_status`. An export made
by you leaves the original where it is: it does not move or trash it and does not open the new
tab; the user does that in vuna if they want it. It needs ffmpeg; if it is missing the status says
so, and the user can install it (vuna's editor shows the steps for their system).

## When something fails

- "the editor is not open on the video in front": call `edit_open`, then wait for `ready`.
- "an export is running": wait; do not start another.
- "no video is open": use `open` with a path from `search_library` (or `search_music`).
- `search_music` finds nothing: the folder may not be in vuna's sidebar yet, or vuna has not read
  it yet. Ask the user to add the folder, or wait a little and search again.
- A tool says the app did not respond in time: vuna may be busy or showing a dialog; ask the
  user to look at its window, then retry once.

## Good habits

- Ask before an edit that discards a lot (cutting more than a few minutes, keeping a short part
  of a long video), and before turning on fixes the user did not ask for.
- Prefer reversible steps. Never claim the file was changed: it is the export that makes a file.
- Keep answers short. The user is usually watching vuna while you work.
