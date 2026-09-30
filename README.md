# vuna

A beautiful, lightweight video player for your local library — with the feel of YouTube.

> **Status:** a working app. There are no packaged releases yet; build it from source (see Development).

## Why

Desktop video players are mature, but most of them still look and feel like the 2000s:
menu bars, cramped toolbars, and shortcuts nobody remembers.
vuna aims to make watching local files feel as natural as watching YouTube.

## Features

- **Plays almost anything** — built on [libmpv](https://mpv.io/), with high-quality scaling, debanding and HDR tone mapping.
- **YouTube keyboard shortcuts** — `k` `j` `l` `f` `c` `m`, `0`–`9`, `,` `.`, `<` `>` and friends.
- **A seek bar worth looking at** — hover previews, chapters, and your own bookmarks shown as chapters.
- **Folders as channels** — pin the folders you use, browse them as a grid, and hover a thumbnail to preview highlights.
- **Duplicate finder** — spots identical copies and repeated downloads; bookmarks follow the content, not the path.
- **MCP server** — let an AI assistant such as Claude Code control playback ("play from 12:34", "turn on subtitles") and search your library. No AI runs inside the app, and no API keys are needed.
- **Dark and light themes**, multilingual UI (English and Japanese first).
- **Cross-platform** — written for Windows, macOS and Linux; so far it has been run mainly on Linux (X11).

## Development

Requirements: [rustup](https://rustup.rs/) (the toolchain version is pinned in `rust-toolchain.toml`), ffmpeg for test media, and libmpv.

```sh
cargo xtask doctor         # check your environment
cargo xtask fetch-libmpv   # Windows: download libmpv into vendor/; macOS/Linux: tell you how to install it
cargo xtask testdata       # generate synthetic test videos into testdata/
cargo test --workspace
cargo run --release -p vuna-app -- path/to/video.mkv
cargo xtask install-desktop  # Linux: app menu entry + dock icon for the release build
```

### Connect an AI assistant (MCP)

`vuna mcp` is a standard stdio MCP server. It relays to the vuna window (and starts vuna if it
isn't running). Settings (gear, top right) shows both forms with the real path to copy:

```sh
claude mcp add vuna -- /path/to/vuna mcp
```

```json
{ "mcpServers": { "vuna": { "command": "/path/to/vuna", "args": ["mcp"] } } }
```

## Documentation

Design and development notes are written in Japanese: [`docs/ja/`](docs/ja/README.md).

## License

[GPL-3.0-or-later](LICENSE)
