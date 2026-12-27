# The Microsoft Store page

What is entered in Partner Center for "vuna player" ([microsoft-store.md](microsoft-store.md)).
A program the app needs and does not bring has to be named at the beginning of the description
(Store policy 10.2.4), and other products' names stay out of the search terms (10.1.3).

| Field | Limit | English | Japanese |
| --- | --- | --- | --- |
| Name | | vuna player | the same |
| Category | | Photo & video | the same |
| Price | | Free, all markets | the same |
| Privacy policy | | https://github.com/ykuwai/vuna/blob/main/docs/privacy.md | the same |
| Website | | https://github.com/ykuwai/vuna | the same |
| Support | | https://github.com/ykuwai/vuna/issues | the same |
| Search terms | 7 terms | video player, media player, subtitles, photo viewer, video editor, music player, chapters | 動画プレーヤー, 動画再生, 字幕, 写真 ビューア, 動画編集, 音楽プレーヤー, チャプター |
| License | | GPL-3.0-or-later, https://github.com/ykuwai/vuna/blob/main/LICENSE | the same |

## Short description, English

A free player, library and simple editor for the videos, photos and music on your own PC, with seek bar previews, chapters, resume and a list of what plays next. No ads, no account.

## Short description, Japanese

パソコンの中の動画、写真、音楽のための無料のプレーヤーです。シークバーのプレビュー、チャプター、続きから再生、次の動画の一覧に、かんたんな編集機能も付いています。広告もアカウントもありません。

## Description, English

Editing videos and making subtitles need ffmpeg 5.1 or later, a free program that is not included. vuna shows how to install it. Everything else works without it.

vuna brings what makes video sites pleasant to the files on your own PC. Previews on the seek bar, chapters, resume, and a list of what plays next.

WATCH
• Plays almost any format, with subtitles, audio tracks, speed and frame by frame
• Preview any moment on the seek bar before you jump to it
• Chapters from the file or your own, and bookmarks for favorite scenes
• Keeps playing in a small player while you browse
• Makes subtitles from what is said, on your PC, with a speech model you choose to download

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

Free, with no ads, no account and no tracking. For a song without lyrics, vuna looks them up on LRCLIB by its title, artist, album and length. Settings, Playback turns that off. The source code is open.

## Description, Japanese

動画の編集と字幕の作成には、無料のソフト ffmpeg 5.1 以降が別に必要です (vuna には入っていません)。入れ方は vuna が案内します。それ以外の機能は、ffmpeg がなくても使えます。

動画サイトの見やすさを、手元の動画と写真に。シークバーのプレビュー、チャプター、続きから再生、次の動画の一覧がそろったプレーヤーです。

見る
• ほとんどの形式を再生。字幕、音声の切り替え、再生速度、コマ送りに対応
• シークバーで場面を確かめてから移動
• ファイルのチャプターも、自分で付けるチャプターも。好きな場面にはブックマーク
• 小さなプレーヤーで再生したまま、ほかの動画を探せます
• 話し声から字幕を作成。処理はパソコンの中だけで行い、音声認識のモデルは選んでダウンロードします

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

無料です。広告、アカウント、追跡はありません。歌詞の付いていない曲は、曲名、アーティスト、アルバム、長さを使って LRCLIB で歌詞を探します。設定の「再生」で切れます。ソースコードも公開しています。

## System requirements

Windows 10 version 2004 or later, 64-bit (x64), and a graphics driver with OpenGL 2.0 or later.

## Why it needs runFullTrust

vuna is an ordinary desktop program (Win32), built with Rust. It plays, shows and edits the videos, photos and music that the user opens or whose folders the user adds, wherever they are on the computer, and it saves edited files beside them. For editing it starts ffmpeg when the user has installed it. It asks for no administrator rights and installs no driver or service.

## Notes for certification

vuna is a player, browser and editor for the user's own video, photo and music files. There is no account and nothing to buy. To try it, open any video, or add a folder with videos and photos from the sidebar.

- **ffmpeg** is not in the package. Only editing videos and making subtitles need it. Without it, vuna shows how to install it, and the rest works.
- **Network.** Lyrics from lrclib.net, a free public service, for songs without lyrics (Settings, Playback turns it off). A speech model from Hugging Face, only when the user chooses to download one. Playing on a Chromecast or a TV in the local network, off until the user switches on Play on a device in Settings, Playback. This copy does not update itself.
- **Local connections.** vuna listens on 127.0.0.1 only, so that a second launch hands its files to the running app, and so that an AI assistant the user has set up can control playback (Model Context Protocol). That needs a secret key and can be turned off in Settings, AI assistants. There is no AI in vuna.
- **Microphone.** Only for recording a voice in the video editor.

## Screenshots

PNG, 1366 x 768 or larger, up to ten, at least four. The media is vuna's own (`cargo xtask demo-media`).
