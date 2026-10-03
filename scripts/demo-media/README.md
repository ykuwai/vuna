# Demo media generator

This program draws the landscape photos and short videos that appear in the screenshots of
vuna's README. Nothing is downloaded and no photo or footage has to be licensed. Every picture
is computed from a fixed seed, so a rerun gives the same files.

The output goes to `testdata/demo-media/`, which git ignores. Only this generator is kept in
the repository.

## What it makes

- 14 photos in `photos/`, at 3840x2160, 4000x3000 and in portrait at 3000x4000. Among them are
  a mountain lake at dawn, hazy ridgelines, dunes, a forest in fog, a sea of clouds, an aurora,
  the Milky Way, sea cliffs, farmland, a volcanic island, an autumn valley, a fjord, a canyon
  and a snowy forest.
- 8 videos in `videos/`, 25 to 38 seconds long at 30 fps, seven at 1920x1080 and one at
  3840x2160. They are H.264 with an AAC ambient sound bed, joined by crossfades and hard cuts,
  with fades to black between chapters and chapter titles in the file.
- Three contact sheets for a quick look (`sheet-photos.jpg`, `sheet-photos-large.jpg` and
  `sheet-videos.jpg`, the last one with frames taken from the encoded videos).
- `manifest.json` with the time each file took to render.

## Running it

It needs Python 3.10 or later with numpy, scipy and Pillow, and ffmpeg with libx264 for the
videos. From the repository root:

```
cargo xtask demo-media                  # everything (skips files that already exist)
cargo xtask demo-media --list           # the photos and videos it knows
cargo xtask demo-media --only dunes,coastline --force
cargo xtask demo-media --scale 0.25 --no-videos   # quick previews in testdata/demo-media/preview-0.25/
```

`python3 scripts/demo-media/generate.py` takes the same options. Each render runs in its own
process with one thread at the lowest priority, and `--jobs` (2 by default, at most 4) sets how
many run at once. A render needs up to about 3 GB of memory. The slow terrain simulations are
cached in `testdata/demo-media/.cache/`.

A full run takes about an hour on a recent desktop (photos with `--jobs 3`, videos with
`--jobs 2`). A photo takes from under half a minute to about five minutes, a 1080p video 7 to
17 minutes and the 4K video about 40. The x264 encoder of each video uses one thread, two
for the 4K one.

## How the pictures are made

- Terrain starts as noise shaped into valleys, cones and dune fields. Particle erosion carves
  it (thousands of droplets that pick up and drop sediment), first on a coarse grid for the big
  valleys and then on the fine one for gullies. Rock gets crags and ledges, and trees are small
  bumps on the height field that blend into an average canopy once they are smaller than a
  pixel.
- The renderer traces the height field column by column, since a camera that does not tilt
  sees every image column as a vertical plane. Sunlight and sky colour come from a small
  single-scattering model of the atmosphere, so a low sun turns orange by itself and distant
  ridges fade into blue haze. On top of that come soft shadows, cloud layers, patchy height fog,
  water with reflections, ripples, sun glints and a long-exposure mode, and a night sky with
  stars, the Milky Way and aurora curtains.
- The two forests are drawn as flat layers of trees at known distances, with depth of field,
  light shafts and, in the snow, long tree shadows.
- A film look finishes every frame. It adds bloom, vignetting, slight chromatic aberration,
  an ACES tone curve, a colour grade and grain.
- Videos render each scene once on an oversized canvas together with the distance of every
  pixel, then warp it for every frame the way a slowly moving camera would see it, so near
  ground slides more than far ridges while water and cloud tops stay seamless. Reflections move
  with what they mirror. The forest scenes move their tree layers instead. Drifting fog sheets
  go on top, and the frames are piped to ffmpeg.

The code is in `landscapes/`. Each scene in `landscapes/scenes/` is a short file that sets up
the terrain, materials, light and camera, and `landscapes/video.py` lists the videos shot by
shot.
