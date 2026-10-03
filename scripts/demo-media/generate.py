#!/usr/bin/env python3
"""Renders the demo landscapes (photos and short videos) used for vuna's README
screenshots. Everything is procedural and seeded, so a rerun gives the same pictures.

    python3 scripts/demo-media/generate.py              # everything
    python3 scripts/demo-media/generate.py --list       # what there is
    python3 scripts/demo-media/generate.py --only alpine-lake-dawn --scale 0.25

See README.md next to this file.
"""

import os

# Keep numerical libraries to a few threads; set before numpy is imported.
for _var in ("OMP_NUM_THREADS", "OPENBLAS_NUM_THREADS", "MKL_NUM_THREADS", "NUMEXPR_NUM_THREADS"):
    os.environ.setdefault(_var, "1")
os.environ.setdefault("PYTHONDONTWRITEBYTECODE", "1")

import argparse  # noqa: E402
import json  # noqa: E402
import sys  # noqa: E402
import time  # noqa: E402
from concurrent.futures import ProcessPoolExecutor, as_completed  # noqa: E402

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
sys.path.insert(0, HERE)


def _be_nice():
    try:
        os.nice(19 - os.nice(0))
    except (AttributeError, OSError):
        pass


def _photo_job(name, out_dir, scale, force):
    _be_nice()
    import numpy as np
    from PIL import Image

    from landscapes import terrain
    from landscapes.post import finish
    from landscapes.scenes import SCENES

    terrain.CACHE_DIR = os.path.join(out_dir, ".cache")
    spec = SCENES[name]
    W, H = spec["size"]
    W, H = int(round(W * scale)), int(round(H * scale))
    path = os.path.join(out_dir, "photos", spec["file"])
    if os.path.exists(path) and not force:
        return name, path, 0.0, "kept"
    t0 = time.time()
    scene = spec["build"](quality=scale)
    hdr = scene.render(W, H)
    img = finish(hdr, scene.grade, seed=spec.get("seed", 1))
    del hdr
    os.makedirs(os.path.dirname(path), exist_ok=True)
    tmp = path + ".tmp.jpg"
    Image.fromarray(img).save(tmp, quality=93, subsampling=0, optimize=True)
    os.replace(tmp, path)
    return name, path, time.time() - t0, f"{W}x{H}"


def _video_job(name, out_dir, scale, force):
    _be_nice()
    from landscapes import terrain, video

    terrain.CACHE_DIR = os.path.join(out_dir, ".cache")
    t0 = time.time()
    path, info = video.render(name, out_dir, scale=scale, force=force)
    return name, path, time.time() - t0, info


def _manifest(out_dir):
    path = os.path.join(out_dir, "manifest.json")
    try:
        with open(path) as f:
            return path, json.load(f)
    except (OSError, ValueError):
        return path, {"photos": {}, "videos": {}}


def main():
    _be_nice()
    from landscapes.scenes import SCENES
    from landscapes.video import VIDEOS

    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--out", default=os.path.join(REPO, "testdata", "demo-media"))
    ap.add_argument("--only", help="comma-separated scene or video names")
    ap.add_argument("--no-photos", action="store_true")
    ap.add_argument("--no-videos", action="store_true")
    ap.add_argument("--no-sheets", action="store_true")
    ap.add_argument("--scale", type=float, default=1.0, help="resolution scale for quick previews")
    ap.add_argument("--jobs", type=int, default=2, help="parallel renders (each uses one core)")
    ap.add_argument("--force", action="store_true", help="re-render files that already exist")
    ap.add_argument("--list", action="store_true")
    args = ap.parse_args()

    if args.list:
        for k, v in SCENES.items():
            print(f"photo  {k:24s} {v['size'][0]}x{v['size'][1]}  {v['file']}")
        for k, v in VIDEOS.items():
            print(f"video  {k:24s} {v['size'][0]}x{v['size'][1]}  {v['file']}")
        return
    only = set(args.only.split(",")) if args.only else None
    out = os.path.abspath(args.out)
    if args.scale != 1.0:
        out = os.path.join(out, f"preview-{args.scale:g}")
    os.makedirs(out, exist_ok=True)
    jobs = []
    if not args.no_photos:
        jobs += [("photos", _photo_job, n) for n in SCENES if only is None or n in only]
    if not args.no_videos:
        jobs += [("videos", _video_job, n) for n in VIDEOS if only is None or n in only]
    mpath, manifest = _manifest(out)
    start = time.time()
    with ProcessPoolExecutor(max_workers=max(1, min(args.jobs, 4))) as ex:
        futs = {ex.submit(fn, n, out, args.scale, args.force): (kind, n) for kind, fn, n in jobs}
        for fut in as_completed(futs):
            kind, n = futs[fut]
            try:
                name, path, secs, info = fut.result()
            except Exception as e:  # keep going with the rest
                print(f"FAILED {kind} {n}: {e!r}", flush=True)
                continue
            print(f"{kind[:-1]:5s} {name:24s} {secs:7.1f} s  {info}  {os.path.relpath(path, out)}", flush=True)
            if info != "kept":
                manifest.setdefault(kind, {})[name] = {
                    "file": os.path.relpath(path, out), "seconds": round(secs, 1), "info": info,
                }
                with open(mpath, "w") as f:
                    json.dump(manifest, f, indent=2, sort_keys=True)
    if not args.no_sheets:
        from landscapes import sheets

        for p in sheets.make_all(out):
            print(f"sheet {os.path.relpath(p, out)}")
    print(f"done in {time.time() - start:.0f} s")


if __name__ == "__main__":
    main()
