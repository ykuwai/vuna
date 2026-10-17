# Research: lossless video cut and join (2026-10-03)

Goal: a light, camera style editor in the video tab. Split anywhere, delete segments from the
inside as well as trimming the two ends, and export as fast as possible by copying the compressed
streams instead of re-encoding them (what ffmpeg calls `-c copy`), with the audio staying in sync.
This note answers how vuna gets there with what it ships, which backend to use, what the hard
parts of stream copy editing are, and what must be checked on real cameras. It is phase E4 of the
photo design note (`docs/ja/photo-design.md` sections 7.3 and 8): video cut, join and export as a
gated editing feature (`Feature::VideoTrim`, `VideoJoin`, `VideoExport` in
`vuna-core/src/features.rs`).

Tags: **[V]** verified by our own run on this machine with synthetic clips, **[I]** inference,
documentation or reported behaviour we could not check here. Nothing here is legal advice; the
licensing and patent paragraphs list facts and questions for the owner to review with a
professional.

Where the measurements come from. Ubuntu 24.04, a 20 core desktop CPU, FFmpeg 6.1.1 from the
distribution (GPL build, `--enable-libx264 --enable-libx265`), page cache warm unless stated.
Every clip is generated with `lavfi` (`testsrc2` picture, `sine` audio) or by
`cargo xtask testdata` (the camcorder like clips under `testdata/camcorder/`), never a real
recording. The experiments were driven by a throwaway Python prototype of the planner; the
product code is the Rust crate `crates/vuna-videoedit`, whose tests repeat the important checks.

## Summary

- **Backend.** Primary: a sidecar `ffmpeg` and `ffprobe` executable (a path in the settings, then
  next to the vuna executable, then `PATH`). Fallback for a later build that cannot carry FFmpeg
  (the Mac App Store configuration): a pure Rust MP4/MOV packet copier for fast mode only. Linking
  the libav* libraries is not recommended (section 3).
- **How the cut is done.** One ffmpeg process, one input, every stream copied. Each output stream
  gets two bitstream filters that run on the compressed packets: `noise=drop=<expr>` drops every
  packet outside the kept ranges, chosen per stream at exact packet boundaries computed from an
  `ffprobe` packet index, and `setts=pts=..:dts=..` shifts each kept range so the timestamps are
  continuous. No intermediate files, no concat demuxer, no decoding. On every synthetic source we
  tried (MP4 H.264 with B frames and an edit list, MP4 HEVC 10 bit with HDR10 SEI and open GOPs,
  MKV with two audio tracks and SRT subtitles, MPEG-TS with AC-3, the AVCHD like `.mts`, the HDV
  like `.m2t` with MPEG-2 open GOPs, DV, XAVC S like MP4, rotated and flipped MP4) the output had
  no timestamp backsteps, no frame gaps at the join, no decode errors, and kept rotation and HDR
  metadata [V]. The concat demuxer with `inpoint`/`outpoint`, the usual recipe, failed on the
  same B frame clip (section 4.2) [V].
- **Speed.** Removing the middle third of a 10 minute 1080p30 H.264 file (1.17 GB) took 1.4 s in
  fast mode including the packet index, against 55 s for a full re-encode with libx264 `veryfast`
  CRF 18 on 20 cores [V, warm cache]. A plain `-c copy` of the whole file took 0.6 s. Cold, the
  fast mode is bound by reading the file once: roughly file size divided by disk throughput.
- **Precision.** In fast mode a kept segment can only start on a keyframe; with B frames it can
  only end where the decode order and the display order agree (every 1 to 3 frames, section 4.1).
  "Smart cut" (re-encode only from the cut to the next keyframe, copy the rest) worked for H.264
  on this machine [V] but depends on decoders accepting a second set of parameter sets inside the
  stream, which must be checked on Apple and Windows players; for HEVC it needs `hev1`, which
  Apple players do not accept, so HEVC falls back to a full re-encode. Full re-encode is exact to
  the frame and is the fallback for everything. The editor shows no keyframes: cuts are exactly
  where they are put, and the export chooses a plain copy when that is exact, else smart, else the
  whole video made again (or the whole video when the user asks for it).
- **Owner decisions** (section 8): whether to bundle FFmpeg in the downloads and which build
  (an LGPL remux only build is enough for fast mode), whether the precise modes rely on
  libx264 (GPL, patent licensed codec) or on the OS encoders, and whether video editing sits in
  the paid tier.

## 1. What vuna has today

- libmpv for playback. On Windows it is the shinchiro `libmpv-2.dll`, which links FFmpeg
  statically and does not export the libav* symbols [I, from the build scripts]. On Linux it is
  the distribution's `libmpv.so.2`, linked dynamically against the distribution's
  `libavformat.so.60` and friends [V, `ldd`]. On macOS it is whatever the bundling step copies
  (Homebrew links FFmpeg dynamically) [I].
- No ffmpeg executable is shipped. `cargo xtask testdata` uses the developer's ffmpeg.
- mpv can remux a part of its demuxer cache (`dump-cache`, `--stream-record`) [I, mpv manual].
  It writes from a keyframe, only what is cached, with the warning that timestamps may be broken,
  and cannot drop the inside of a range. Not usable for this feature.
- Keyframes are not exposed by mpv. The scene detector decodes keyframes through mpv with
  `vd-lavc-skipframe=nonkey`, which is a decode, not an index. The editor needs a packet index
  (section 5).

## 2. Option (a): sidecar ffmpeg and ffprobe

How it is found: an explicit path from the settings (file or folder), then the folder of the vuna
executable (and `Contents/MacOS` or `Contents/Helpers` inside the macOS bundle), then `PATH`.
Before use vuna asks the binary for the two bitstream filters (`ffmpeg -h bsf=noise` must list the
`drop` option, `ffmpeg -h bsf=setts` must exist) and, for the precise modes, for encoders
(`-encoders`). The `drop` option appeared in FFmpeg 5.1 [I, changelog]; `setts` in 4.4 [I]. A
build that fails the check gets a precise message, not a broken export.

| Topic | Facts | Consequence |
|------|------|------|
| Licence | FFmpeg is LGPL 2.1 or later by default; `--enable-gpl` (needed for libx264, libx265) makes the build GPL; `--enable-nonfree` (fdk-aac) makes it not redistributable [I, FFmpeg legal page] | vuna is GPL 3.0 or later and already ships a GPL libmpv, so a GPL ffmpeg adds the same obligation (corresponding source, pinned version, `SOURCES.md`, release plan L11) and nothing new. A separate process is an aggregate either way. The Mac App Store configuration (LGPL libmpv and FFmpeg) can carry an LGPL ffmpeg only |
| A remux only build | Fast mode needs demuxers, muxers, parsers, the `noise`, `setts`, `h264_mp4toannexb`, `hevc_mp4toannexb` bitstream filters and the file protocol. No decoder, no encoder | An LGPL build with `--disable-everything` plus that list is small (a few MB per binary, static) [I, not built here] and avoids shipping codec implementations |
| Size | Common static Windows builds are 80 to 140 MB per executable for "full" or "essentials" GPL builds [I] | Too large for the 50 MB download target. A trimmed build is the only bundling that fits; otherwise rely on `PATH` |
| macOS | Every executable inside the `.app` must be signed with the hardened runtime and the same team, and is notarized with the bundle [I, release plan section on signing]. A child process inherits nothing special; no extra entitlement is needed outside the sandbox. In the App Store sandbox a helper must be signed with `com.apple.security.inherit` [I] | Bundle a static `ffmpeg` and `ffprobe` in `Contents/MacOS`, sign them in the inside-out step of `bundle-macos` |
| Windows | Put `ffmpeg.exe` and `ffprobe.exe` beside `vuna.exe`, sign them with the same Artifact Signing step. Spawn with `CREATE_NO_WINDOW` so no console flashes. The command line is limited to 32767 characters [I, CreateProcess documentation] | The planner caps the number of segments so the bitstream filter expressions fit (section 6) |
| Linux | The AppImage can carry the same static binaries; the tarball and distribution packages use the system ffmpeg (Ubuntu 24.04 has 6.1, which passes the check [V]) | |
| Patents | H.264 (AVC), HEVC and AAC are covered by patent pools (Via LA for AVC and AAC, Access Advance and Via LA for HEVC). Pool licences typically attach to encoders and decoders distributed in products, with per unit royalties above free thresholds. Many early AVC and AAC patents have expired, but not all, and the HEVC landscape is fragmented [I, general knowledge, not checked against current pool terms] | A remux only build copies compressed data and contains no codec, which is the most conservative position. Encoders (libx264, libx265, the native AAC encoder) are the riskier part; the OS encoders (VideoToolbox on macOS, Media Foundation on Windows) shift that licensing to the OS vendor. To be reviewed by the owner with a professional before shipping any encoder |

Process handling: the export runs in a worker thread, reads `-progress pipe:1` (key value lines,
`out_time_us`, `progress=end`), keeps the last lines of stderr for the error message, and kills
the child on cancel. ffmpeg writes to a temporary name in the destination folder with an
extension that is not a media kind (so the folder watcher does not list it) and an explicit
`-f <muxer>`; the finished file is published under the final name without ever replacing an
existing file (the rule of `vuna-edit/src/atomic.rs`: hard link, or exclusive reservation plus
rename where hard links do not exist, such as exFAT SD cards).

## 3. Option (b): linking libav* (ffmpeg-next, rsmpeg)

- `ffmpeg-next` (WTFPL wrapper, bindgen through `ffmpeg-sys-next`) and `rsmpeg` (MIT, through
  `rusty_ffmpeg`) need FFmpeg headers and libraries at build time on all three CI systems, matched
  to the crate's major version (FFmpeg 6 versus 7 versus 8 change the API) [I, crate docs].
- Reusing the FFmpeg inside libmpv is not possible on Windows (static, symbols not exported) and
  would tie vuna to the distribution's FFmpeg major version on Linux (`libavformat.so.58` to `.61`
  depending on the release) [I]. So vuna would ship a second FFmpeg anyway.
- In process demuxing gives exact packet control without the bitstream filter trick, and progress
  without parsing text. But a crash in a demuxer takes the player down, every FFmpeg update is a
  Rust build change, and the build and licence burden is the same as bundling the executable plus
  `unsafe` FFI.
- Verdict: not worth it while a sidecar does the same job out of process.

## 4. Option (c): pure Rust demux and mux

- MP4 and MOV: the sample tables (`stss` sync samples, `stts`, `ctts`, `stsz`, `stco`/`co64`)
  give the full packet index without reading the payload, in milliseconds even for hours of
  video [I]. Writing a new MP4 means copying samples and rewriting the tables, `elst` (edit list,
  for the B frame delay and AAC priming), `colr`, `mdcv`, `clli`, `dvcC`/`dvvC`, the display
  matrix (`tkhd`), `udta` and `meta` (Apple `mdta` keys such as location), chapters (Nero `chpl`
  or a QuickTime text track), timecode (`tmcd`) tracks, and `faststart` (moov first). Crates such
  as `mp4` (MIT) read and write the basic boxes but not all of these [I]. Several weeks of work to
  match ffmpeg's coverage, and every gap silently drops metadata.
- MKV/WebM: writable (EBML is simple), but Matroska stores no decode timestamps and laces audio,
  and cues must be rebuilt [I]. MPEG-TS, M2TS (AVCHD), MPEG-PS (`.mod`), AVI: each is its own
  project.
- Verdict: the right fallback for a build that cannot carry FFmpeg, limited to MP4/MOV (which
  covers phones and most current cameras) and to fast mode. Not the primary path.

## 4.1 The hard facts of stream copy editing

- **Starts land on keyframes.** A kept segment must begin with a keyframe (IDR, or a CRA or
  open GOP I frame whose leading pictures are dropped). A fast copy starts at the keyframe before
  the requested start (it keeps a little of the removed part and loses nothing wanted). Phones use
  a keyframe every 0.5 to 2 s; camcorders 0.5 s (AVCHD) to 1 s; screen recorders and some action
  cameras up to 10 s [I]. When a segment's keyframe falls inside the previous kept segment, the two
  merge and the removed part between them cannot be cut in fast mode; the plan says so
  (`PlanWarning::MergedCut`), and the export then makes the parts around the cuts again instead.
- **Ends land where the decode order is complete.** With B frames, packets are stored out of
  display order. A copy can end after packet `i` only if every frame shown before the cut has been
  stored before it and no frame stored before it is shown after it: the largest presentation time
  of packets `0..i` is smaller than the smallest of packets `i..` ("clean end"). On the x264 clip
  with two B frames this is every third frame [V]. Cutting anywhere else leaves a frame from beyond
  the cut that collides with the next segment; that is exactly what the concat demuxer produced
  (a backstep of 0.1 s and four decode errors at the join) [V].
- **Open GOPs.** x265 uses open GOPs by default; its CRA keyframes are followed in decode order
  by leading pictures that reference the previous GOP. Starting a segment there without dropping
  them gave "Could not find ref with POC" errors and a backstep [V]; adding `pts >= start` to the
  drop condition fixed it [V]. The same holds for MPEG-2 (HDV, `.mod`) [V].
- **Edit lists and negative timestamps.** MP4 from ffmpeg and from phones starts the video's
  decode timestamps below zero (B frame delay) and hides AAC encoder priming (1024 samples) with
  an edit list [V]. The planner works in presentation time, keeps the first kept range's leading
  packets when it starts at the very beginning (so a file whose only change is trimmed end is
  bit for bit the same up to the cut), and lets the MP4 muxer write a new edit list. No
  `-avoid_negative_ts` is needed for MP4, MKV or TS [V]; MPEG-PS output could not be made to work
  with shifted timestamps and is replaced by MKV output.
- **Audio.** Audio is cut at packet boundaries (AAC 21.3 ms at 48 kHz, AC-3 32 ms, MP2 24 ms).
  For each kept range the planner picks the audio packets whose boundaries are closest to where
  the accumulated audio should start and end, so the audio to video offset at every join stays
  within half an audio packet and does not drift over many joins (unit tested with 50 joins).
  The first audio frame after an inner join is decoded without the previous frame's overlap, a
  short artefact of one frame that is usually inaudible [I]; only re-encoding the audio removes
  it. Several packets can share one byte position (several audio frames in one TS or PS PES packet,
  Matroska lacing); the planner never cuts inside such a group, and selects by packet ordinal when
  positions are missing [V: AC-3 in the AVCHD like clip and MP2 in HDV failed with position
  selection and passed with ordinal selection].
- **Several audio tracks, subtitles, chapters.** Every audio track gets its own packet ranges
  (tested with AAC plus Opus) [V]. Text subtitles are selected by presentation time; an event that
  spans a cut is kept if it starts inside a kept range [V, SRT in MKV]. Chapters are recomputed for
  the kept ranges and written through an `ffmetadata` input; the QuickTime chapter text track that
  ffmpeg adds to MP4 is a data stream and must not be mapped (mapping it broke the mux) [V]. Data
  tracks (`tmcd`, `mebx`, GoPro telemetry) are left out in this version.
- **Rotation and colour.** The display matrix (rotation and flips) survived on all six rotated
  test files, and HEVC HDR10 kept its `colr` box, mastering display and content light SEI [V].
  Dolby Vision configuration (`dvcC`) is carried by ffmpeg's MP4 muxer when the input has it [I,
  not tested; needs a real iPhone clip].
- **Variable frame rate.** Nothing assumes a frame rate: every decision uses the packets'
  presentation times, so VFR phone clips cut the same way (unit tested with synthetic VFR maps).
- **Joining segments of one source.** Because every packet keeps its codec parameters, joined
  ranges of one source are always compatible. The output timestamps are continuous by
  construction: the video of range `k` is shifted by `start_k - output_start_k`, and each audio
  track by its own shift derived from its chosen packets.
- **Containers.** The output uses the source's container: MP4/MOV/M4V to MP4 or MOV with
  `+faststart`, MKV to MKV, WebM to WebM, MPEG-TS to TS, `.m2ts`/`.mts` to M2TS (192 byte
  packets), AVI to AVI, MPEG-PS (`.mod`, `.tod`, `.mpg`, `.vob`) to MKV. Apple metadata keys
  (location, make, model) are only kept with `-movflags +use_metadata_tags` [I].

## 4.2 Methods tried

| Method | Result |
|------|------|
| Concat demuxer, same file twice, `inpoint`/`outpoint` | Packets after a non clean end and before an `inpoint` that is not a keyframe come through with overlapping timestamps: backsteps and decode errors at the join. `outpoint` is one value for all streams, so audio and video cannot end at their own packet boundaries [V] |
| Segment files then concat | Same timestamp selection problem per segment, plus temporary files and a second pass [I] |
| Per stream `noise=drop` plus `setts` (chosen) | Clean on every source above [V]. One process, one read of the file. `setts=ts=` (one expression for both) misbehaved on FFmpeg 6.1 and must not be used; separate `pts=` and `dts=` work [V] |
| Input seek before the first kept range | With selection by byte position and `-copyts`, `-ss` before `-i` skips the unwanted head without changing a single output frame (framemd5 identical) [V]. Not possible with ordinal selection |

Byte position selection is used when every packet of a stream has a position and the positions
increase; otherwise the stream is selected by ordinal and the whole file is read from the start.
The timestamp shift is keyed on the packet's presentation time, which works in both modes
(keying it on the ordinal does not, because `setts` counts only the packets that `noise` let
through) [V].

## 4.3 Precise modes

- **Smart cut** (なるべく正確). For a kept range starting between keyframes: re-encode from the
  requested start to the next keyframe, copy from there. The re-encoded part has its own sequence
  and picture parameter sets; with libx264 `sps-id=1` they do not clash with the source's id 0.
  Pieces are written as MPEG-TS (parameter sets in band) and joined; the join decoded without
  errors in FFmpeg [V]. The MP4 sample entry then lists only the first set; whether Apple and
  Windows decoders accept the second set in band inside an `avc1` track is the open question and
  must be checked on real devices. HEVC would need `hev1` (parameter sets in band), which Apple's
  players refuse [I], so smart cut is H.264 only. Not offered for interlaced sources or Dolby
  Vision, and the re-encoded part must match the source's profile, level, size, pixel format,
  colour tags and B frame delay. The TS intermediate loses the display matrix, which has to be set
  again on the final mux [V].
- **Full re-encode** (完全に正確). One decode, `trim`/`atrim` per kept range, `concat` filter,
  libx264 CRF 18 (or the OS encoder) and AAC. Exact to the frame and sample (the 399.7 s request
  produced 399.700 s [V]). 40 times slower than fast mode on the test file [V]. HDR10 static
  metadata and Dolby Vision are lost unless passed to the encoder explicitly [I].

## 5. The packet index

`ffprobe -show_entries packet=stream_index,pts,dts,duration,size,pos,flags` lists every packet
without decoding. It still reads every payload, so it costs one read of the file: 0.25 s for the
1.17 GB test file warm [V], file size over disk speed cold. It is built when the editor opens, in a
worker, cancellable, and cached in memory by path, size and modification time. 46 thousand packets
for 10 minutes; a 2 hour 60 fps file is about 750 thousand packets (24 bytes each in memory). For
MP4 a later optimisation can read the sample tables directly in Rust (section 4).

## 6. Limits of this version

- Command line length on Windows caps the number of kept segments (the expressions grow by about
  150 characters per segment per stream). The planner refuses beyond the cap with a clear message.
- Removed parts in the middle are still read (one sequential pass). For a 2 hour file with a 1 hour
  hole on a hard disk this is minutes; a later version can split the read with the concat demuxer
  at keyframe aligned pieces.
- Data tracks (timecode, telemetry, Apple `mebx`) and attachments (MKV fonts) are not copied.
- Joining different files (`Feature::VideoJoin`) is not part of this version.

## 7. What was verified here and what needs real devices

Verified here [V]: everything marked so above, on synthetic clips. Needs real files:

1. iPhone 4K HEVC HDR (Dolby Vision 8.4) `.mov`: rotation, `dvcC`, HDR in Photos and QuickTime
   after a fast cut; location and creation date in Photos.
2. Android phone `.mp4` (H.264 and HEVC, VFR, `©xyz` location, 180 degree rotation).
3. AVCHD `.mts` from a camcorder (interlaced 1080i, open or closed GOP, AC-3 or linear PCM), as
   a single file and as a clip spanning files; playback of the `.mts` output on a TV or Blu-ray
   player.
4. Smart cut output on QuickTime, Windows Media Player, iOS Photos, a browser.
5. Action cameras (GoPro: long GOP, `tmcd` and telemetry tracks), screen recordings (very long
   GOPs).
6. A bundled static FFmpeg 7.x or 8.x on Windows and macOS (the checks ran with 6.1).

## 8. Decisions for the owner

1. Bundle FFmpeg in the downloads or rely on `PATH` and a settings field. Recommended: bundle an
   LGPL, remux only `ffmpeg` and `ffprobe` (fast mode everywhere, a few MB), and use a system or
   user supplied full FFmpeg for the precise modes.
2. Encoders for the precise modes: libx264 (GPL, patent pool licensing to review) versus the OS
   encoders (VideoToolbox, Media Foundation; quality varies, licensing with the OS vendor).
3. Video editing in the paid tier: the gate exists (`video.trim`, `video.export`), and a source
   build has everything, as for photos.

## 9. After implementing (2026-10-03)

- Fast mode through the app, 10 minute 1080p30 file (1.17 GB), keep [0, 180) and [420, 600):
  about 1.3 s from the click to the published file, 700 MB, 10800 frames, no gaps, no decode
  errors [V, warm cache]. The backend's own timing test (keep [0, 200.4) and [400.7, 600)):
  index 0.36 s, plan about 1 ms, fast 1.6 s, exact 68 s with libx264 `medium` CRF 18 [V].
- Smart mode must decode its re-encoded pieces with `-noautorotate`: otherwise ffmpeg turns the
  pixels of a rotated phone clip while the copied pieces keep the display matrix, and the joined
  file shows those frames turned and mirrored [V, found in the app, fixed and tested].
- `setts` counts only the packets that `noise` let through, so a shift keyed on the ordinal `N`
  is wrong; the shift is keyed on the packet's own `PTS` [V].
- Smart mode re-encodes with `-frames:v N` rather than `-t`, because an input `-t` cuts by decode
  time and lets extra B frames through [V].
- Known small gap: in smart mode a chapter boundary at a cut can land one frame after the cut
  (the video itself is exact) [V].

## 10. Videos placed over the picture (2026-10-16)

The model, the export and the preview of overlays (`crates/vuna-videoedit/src/overlay.rs`,
`plan/masks.rs`, `ffmpeg/smart.rs`, `ffmpeg/command.rs`, `vuna-player/src/player/composite.rs`).
Measured with FFmpeg 9.0.2 and mpv 0.41 on macOS (Apple Silicon), synthetic clips only.

- **Export.** An overlay is one more input of the run that makes a piece again (`-noautorotate`,
  `-noaccurate_seek -ss` a little before the part needed): its frames keep their times relative
  to the seek point, so `setpts` places them exactly, and the frame before the seek point is
  there. With `-noaccurate_seek` an input `-t` counts from the keyframe decoding starts at, not
  from the seek point, and cut the overlay short; the graph's `trim=end` ends the input instead
  [V]. Accurate seeking drops the frame that a screen recording holds through a still stretch
  (no frame for seconds); `overlay` holds the latest frame by itself [V]. The frames of `tpad`
  after `concat` come a few microseconds short of their nominal times, so an overlay placed
  exactly showed one frame late in an exact export's tail: overlays are placed 1 ms early [V].
  `alphamerge` keeps using a single alpha frame (made once by `geq` on a `color` source) for every
  frame, also with negative times [V]. Only the GOPs an overlay touches are made again; the
  copied ones decode to identical frames [V, `tests/overlays.rs`].
- **Preview: a `movie=` source in the `vf` graph** is exact (mpv rebuilds the graph on every
  seek) but decodes the overlay from its start (or a fixed seek point) after every seek: 2.0 s
  for a 150 s seek into an 886x1920 60 fps clip [V]. Not used.
- **Preview: an extra video track and `lavfi-complex` (used).** The overlay is added with
  `video-add edl://...,start=<source_in - at>,length=...` (a negative start lines its source time
  up with the main timeline), and the graph is `[vid1]...[vidN]...overlay...[vo]`. Seeks cost what
  a seek costs (0.66 s for the whole run against 0.63 s without), frame for frame the same as the
  export (a constant difference of about 2 levels in mid gray from mpv's own conversion) [V],
  real time playback of a long overlay drops no frame [V], a Japanese path with a space works
  (the EDL length is in bytes) [V], a TS main video with a start time of 2.8 s lines up [V].
  mpv's precise seek drops each track's frames before the target, so after a seek into a still
  stretch the overlay was missing until its next frame; the track runs 4 s ahead (and the graph
  moves its frames back), which holds still stretches up to that long for 40 to 80 ms more per
  seek [V]. Setting `lavfi-complex` to empty leaves no video selected: `vid` is set again [V].
  `--vf` runs after `lavfi-complex`, so while overlays are shown the masks move into the graph,
  before the overlays [V]. Hardware decoding with `lavfi-complex` in the app's own video output
  could not be checked here (no window); the player switches to `hwdec=auto-copy` while a graph is
  set.
- **Not here.** HDR overlays are converted to 8 bit without tone mapping. After the end of the
  video the player has no picture to draw over: the editor shows a still of the overlay there.

## 11. Review fixes in the backend (2026-10-16)

Measured with FFmpeg 9.0.2 and mpv 0.41 on macOS (Apple Silicon), synthetic clips only.

- **Smart pieces in MPEG-TS.** ffmpeg's input seek in a transport stream lands on the first
  keyframe *after* the asked time [V]: a piece seeked to just before its first frame decoded the
  wrong frames (masked moments came out unmasked, a held tail held a frame from the removed
  part). A re-encoded piece now reads with `-copyts` from a GOP and a second before the keyframe
  it needs (`-noaccurate_seek`), keeps its frames with `trim` on their own source times, and is
  counted after writing (`ffprobe -count_packets`): a piece without exactly its frames fails the
  export [V, `tests/masks.rs`, `tests/tail.rs`].
- **Mirrored display matrices** (negative determinant, front cameras): ffprobe reports a plain
  left-right mirror as rotation -180. `StreamInfo::mirrored` is read from the matrix; smart (and
  fast with masks) is refused (`SmartUnavailable`), exact draws the masks right [V]. mpv shows
  such a video mirrored, but turned half a turn instead as soon as any `vf` is set (`--vo=image`)
  [V]: the masks' preview of a mirrored video cannot match its picture.
- **Many masks.** Masks that each split the previous one's output and overlay onto it made
  libavfilter's frame requests double with every mask: 14 masks took 68 s before the first
  frame, 30 never finished [V]. Every mask now takes its copy from one `split` of the input.
- **The preview's time.** The editor's `vf` is timed in media seconds with no offset, also for a
  transport stream that starts a second or more in: the app's player gives its filters `t` from
  0 at the start of the file [V, `mpv_draws_a_transport_streams_masks_at_their_time` in the app].
  (An earlier note here said the opposite, from a run of the mpv command line with `--vo=image`;
  the offset it led to is gone.)
- **The preview with hardware decoding.** Frames on the GPU are refused by `crop`, `geq`,
  `overlay`: the masks did not show (and a refused `set vf` kept the previous filter). The player
  now sets the `vf` on a thread of its own, with `hwdec` of the copy-back kind while a filter is
  set (shared with the composite), clears a refused filter and keeps its error
  (`Player::video_filter_status`). Not checked with the app's own GPU output here (no window).
- **Long graphs** go to ffmpeg in files: `-/filter_complex <file>` (FFmpeg 7 and later; 9 has
  no `-filter_complex_script` any more [V]), `-filter_complex_script` before 7 (not run here).
- **Location tags.** `ExportOptions::strip_location` (off by default) leaves out `location`,
  `location-eng` and `com.apple.quicktime.location.*`; other tags stay [V]. Pass it with
  `Backend::export_with` / `ExportJob::start_with`.
- **Sound.** 0 percent is silence (it was -60 dB, audible); a mono take into a stereo mix goes to
  both sides at its own level (ffmpeg's upmix put it 3 dB down) [V]; `alimiter` at -1 dBFS (level
  off, delay compensated, sample exact [V]) only where layers can sum over full scale.

## 12. The code as it is (2026-10-17)

After a clean-up pass, where each concept lives:

- `vuna-videoedit`: `edl.rs` (segments and the `Layers` over them: sound, overlays and masks,
  with one undo history for all of it), `lane.rs` (the lanes masks and overlays sit on: one
  allocator, one rule for a move onto a busy lane), `audio.rs`
  and `audio/track.rs` (the sound's clips and tracks, `AudioTimeline::pieces`), `mask.rs` and
  `overlay.rs` (with `overlay/filter.rs`) for the pictures drawn over the video, `keyframe.rs`
  (the moving rectangle both use), `span.rs` (merging and cutting time ranges, trimming a part
  of a file placed on the timeline), `graph.rs` (numbers, keyframe expressions, `enable`, pixel
  formats, the `split` fan-out of every filter graph), `sidecar.rs` (the edit file; masks and
  overlays are `{"version", "items"}` blocks read and written by one pair of functions that keep
  what this build cannot read), `plan.rs` (one planner per precision: `plan_fast`, `plan_smart`,
  `plan_exact`, then streams, `estimate_bytes` and `seek_to`; `plan/masks.rs` and `plan/tail.rs`
  turn a plan into pieces made again), `ffmpeg.rs` (checks, the temporary file, one run or the
  smart pieces, verify, publish) with `ffmpeg/{command, smart, mix, script, run, still, verify,
  waveform, locate}.rs`.
- `vuna-record`: everything private but `fake`; the root exports what a take, the monitor and
  the meter need. The input callback's sink without rings only measures the level (the monitor).
- `vuna-player`: `player/latest.rs` applies the latest video filter or composite on a thread of
  its own; `player/hwhold.rs` holds copy-back decoding per holder.
- `vuna-app`, `edit_host/video`: the `Editor` keeps a part of its state per concern (`Export` in
  `job.rs`, `Strip` in `view.rs`, `Parts` in `range.rs`, the preview, `Sound`, `Masks`,
  `Overlays`, `Tail`); `lanes.rs` holds what masks and overlays share in the window (the chosen
  one, select, move, trim, the box over the picture, delete), so `masks.rs` and `overlays.rs`
  only add their inspectors and their preview (the player's `vf` or composite). Undo and Redo
  are the edit list's own.
- Tests: `vuna-videoedit/tests/common` makes the clips, exports and reads pictures and sound
  back for every end to end test; `vuna-player/src/test_support.rs` does the same for the
  player's unit tests. A source clip takes 0.2 to 0.3 s to make, so the end to end tests' time is
  the exports themselves (the longest about 6 s each), not the clips.

## 13. Running every test, ffmpeg and mpv included (2026-10-17)

The end-to-end tests of the editor (vuna-videoedit's `tests/`, the player's `vf_tests` and
`composite_tests`, a few in vuna-app) make clips with the `ffmpeg` on `PATH`, export them and
read them back, and some play them in mpv. Where a tool or an encoder is missing they print
`SKIPPED: ...` and pass, so a machine without them (the Windows CI runner installs no ffmpeg)
runs none of them. To make sure they run, set `VUNA_REQUIRE_TOOLS=1`: every such skip is then a
failure (`vuna_core::tools_missing`).

- macOS: `brew install ffmpeg mpv`.
- Linux (Debian, Ubuntu): `sudo apt install ffmpeg mpv libmpv-dev`.
- Windows: an ffmpeg build from ffmpeg.org (with libx264 and aac) and mpv's `mpv.exe` on `PATH`;
  libmpv as for building vuna (`cargo xtask libmpv`).

Then, one build at a time:

    VUNA_REQUIRE_TOOLS=1 cargo test -p vuna-core -p vuna-record -p vuna-edit -p vuna-player \
        -p vuna-videoedit -p vuna-app -p xtask

(PowerShell: `$env:VUNA_REQUIRE_TOOLS=1` first.) The two heaviest tests, a whole take into the
previewed mix (vuna-app `sound/preview_tests.rs`) and the masks of a transport stream in mpv
(vuna-app `masks.rs`), are `#[ignore]`: `cargo test -p vuna-app -- --ignored` runs them, with
the same variable.
