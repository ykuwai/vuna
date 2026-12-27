# The store page and the notes for the reviewer

Drafts for App Store Connect ([app-store.md](app-store.md)). Other companies' names stay out of the
name, the subtitle and the keywords (guidelines 2.3.7 and 5.2.1).

The name "vuna" alone was taken in the App Store. Only the store shows the longer one: the app itself is
called vuna.

| Field | Limit | English | Japanese |
| --- | --- | --- | --- |
| Name | 30 | vuna - Video Player | vuna - 動画プレーヤー |
| Subtitle | 30 | Play, browse and edit videos | 動画と写真を見て、探して、編集 |
| Category | | Photo & Video, then Entertainment | the same |
| Price | | Free | Free |
| Keywords | 100 bytes | player,movie,mkv,subtitle,chapters,photo,viewer,music,lyrics,trim,cut,join,library,duplicate | 再生,字幕,プレーヤー,ビューア,音楽,歌詞,カット,結合,倍速,重複,mkv |
| Support URL | | https://github.com/ykuwai/vuna/issues | the same |
| Marketing URL | | https://github.com/ykuwai/vuna | the same |
| Privacy policy | | https://github.com/ykuwai/vuna/blob/main/docs/privacy.md | the same |

## Description, English

vuna brings what makes video sites pleasant to the files on your own Mac. Previews on the seek bar, chapters, resume, and a list of what plays next.

WATCH
• Plays almost any format, with subtitles, audio tracks, speed and frame by frame
• Preview any moment on the seek bar before you jump to it
• Chapters from the file or your own, and bookmarks for favorite scenes
• Keeps playing in a small player while you browse
• Makes subtitles from what is said, on your Mac

BROWSE
• Videos and photos together, as a grid or a list
• Only the folders you add. vuna looks nowhere else
• Notes and tags for every file, and a search that finds them
• Finds duplicate videos and photos and suggests which one to keep

LISTEN
• Songs, albums and artists from your folders, with lyrics line by line
• Podcasts and audiobooks go on where you stopped

EDIT
• Cut, split and join videos. A simple cut keeps the original quality
• Blur faces, add text, images and music, change the speed, record your voice
• Crop, straighten and adjust photos
• Export always makes a new file. Your original is untouched

Free, with no ads, no account and no tracking. The source code is open.

Needs a Mac with Apple silicon and macOS 26 or later.

## Description, Japanese

動画サイトの見やすさを、手元の動画と写真に。シークバーのプレビュー、チャプター、続きから再生、次の動画の一覧がそろったプレーヤーです。

見る
• ほとんどの形式を再生。字幕、音声の切り替え、再生速度、コマ送りに対応
• シークバーで場面を確かめてから移動
• ファイルのチャプターも、自分で付けるチャプターも。好きな場面にはブックマーク
• 小さなプレーヤーで再生したまま、ほかの動画を探せます
• 話し声から字幕を作成。処理は Mac の中だけで行います

探す
• 動画と写真をまとめて、グリッドでもリストでも
• 見るのは自分で追加したフォルダだけ
• ファイルごとのメモとタグ。検索でも見つかります
• 重複した動画と写真を見つけ、残すほうを提案

聴く
• フォルダの曲を、曲、アルバム、アーティストで。歌詞は1行ずつ表示
• ポッドキャストとオーディオブックは続きから

編集する
• 動画のカット、分割、結合。単純なカットなら元の画質のまま
• 顔のぼかし、文字や画像や音楽の追加、速度の変更、声の録音
• 写真の切り抜き、傾きの補正、明るさと色の調整
• 書き出しはいつも新しいファイル。元のファイルは変わりません

無料です。広告、アカウント、追跡はありません。ソースコードも公開しています。

Apple シリコンの Mac と macOS 26 以降が必要です。

## Notes for the reviewer

vuna is a player, browser and editor for the user's own video, photo and music files. There is no account and nothing to buy. To try it, open any video, or add a folder with videos and photos from the sidebar.

- **Movies, Music, Pictures and Downloads folders (read and write).** vuna shows the media folders that the user adds, and saves edited files, frames and subtitles beside them. Any other folder is chosen in the open dialog and kept with a security-scoped bookmark. vuna scans nothing the user has not added.
- **Incoming connections.** (1) While the user plays a video on a Chromecast or a DLNA TV, vuna serves that one file to it on the local network. This is off until the user switches on Settings, Playback, Play on a device; before that vuna neither looks for devices nor asks for the local network. (2) vuna listens on 127.0.0.1 only, so that a second launch hands its files to the running app, and so that an AI assistant the user has set up can control playback (Model Context Protocol). That needs a secret key and can be turned off in Settings, AI assistants.
- **Outgoing connections.** Chromecast and TV playback once it is switched on, and lyrics from lrclib.net, a free public service with an open API, for songs without lyrics (Settings, Playback turns it off).
- **Microphone.** Only for recording a voice in the video editor (open a video, press E, choose the sound tools).
- **Apple Music permission.** The media keys use MPRemoteCommandCenter and the Now Playing panel. vuna does not read the music library.
- **Helper programs.** Contents/Helpers has ffmpeg and ffprobe (LGPL builds, for editing) and a small program for Apple's Speech framework. They run only while vuna needs them, inside vuna's own sandbox. Nothing is downloaded or installed.

## Screenshots

Up to ten, 2880 x 1800, no transparency. The media from `cargo xtask demo-media` is vuna's own work, so it can be shown. In this order: the player with chapters and the seek bar preview, the folder grid, the video editor, a song with lyrics, the photo page, the duplicates page.
