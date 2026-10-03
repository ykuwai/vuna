"""Short videos made from the scenes.

Each shot renders its scene once on an oversized canvas, together with the distance of
every pixel. Frames are then made by warping that picture the way a slowly moving
camera would see it: each pixel moves by an amount that depends on its own distance, so
near ground slides and grows more than far ridges, and continuous surfaces (water, a
sea of clouds) stay continuous. The flat-layer scenes (forests) move their layers
instead. Drifting fog sheets and moving light shafts are layered on top, then every
frame goes through the same film look as the photos (with lighter grain) and is piped
to ffmpeg. Shots are joined with crossfades, and chapters are separated by a fade to
black, so vuna's scene and chapter detection have real material to work on.
"""

import math
import os
import subprocess
import wave

import numpy as np
from PIL import Image
from scipy import ndimage

from . import post
from .compose import Scene, render_hdr
from .noise import F32, Noise, fbm

FPS = 30

# Shots: scene, seconds, camera move, how the shot begins, chapter title (a new title
# starts a chapter). Moves: pan (metres sideways), dolly (metres forward), yaw (degrees),
# zoom (start, end), fog (strength of drifting fog sheets), rise (metres up).
VIDEOS = {
    "alpine-dawn": dict(
        file="Alpine Dawn.mp4", size=(1920, 1080), seed=1,
        shots=[
            dict(scene="alpine-lake-dawn", secs=13.0, move=dict(dolly=30.0, yaw=2.0, fog=0.5),
                 start="fade", title="Mirror lake"),
            dict(scene="cloud-sea", secs=11.0, move=dict(pan=15.0, yaw=-3.0, fog=0.3), start="xfade"),
            dict(scene="ridgelines", secs=12.0, move=dict(pan=20.0, zoom=(1.0, 1.06), fog=0.6),
                 start="black", title="Ridges in the haze"),
        ]),
    "above-the-clouds-4k": dict(
        file="Above the Clouds 4K.mp4", size=(3840, 2160), seed=2,
        shots=[
            dict(scene="cloud-sea", secs=12.0, move=dict(dolly=40.0, yaw=3.0, fog=0.4),
                 start="fade", title="Sunrise above the clouds"),
            dict(scene="alpine-lake-dawn", secs=10.0, move=dict(yaw=-2.0, zoom=(1.05, 1.0), fog=0.4),
                 start="xfade"),
            dict(scene="fjord", secs=11.0, move=dict(dolly=60.0, fog=0.2), start="black", title="Into the fjord"),
        ]),
    "desert-light": dict(
        file="Desert Light.mp4", size=(1920, 1080), seed=3,
        shots=[
            dict(scene="dunes", secs=12.0, move=dict(pan=-4.0, dolly=3.0, yaw=2.0), start="fade", title="Dunes"),
            dict(scene="dunes", secs=8.0, move=dict(yaw=-5.0, zoom=(1.12, 1.04)), start="cut"),
            dict(scene="canyon", secs=12.0, move=dict(pan=10.0, yaw=4.0, fog=0.25), start="black",
                 title="Canyon rim at sunset"),
        ]),
    "forest-morning": dict(
        file="Forest Morning.mp4", size=(1920, 1080), seed=4,
        shots=[
            dict(scene="forest-fog", secs=14.0, move=dict(dolly=2.5, pan=-1.5, fog=0.9), start="fade",
                 title="Into the forest"),
            dict(scene="autumn", secs=12.0, move=dict(pan=-10.0, yaw=4.0, fog=0.5), start="xfade"),
            dict(scene="farmland", secs=12.0, move=dict(pan=20.0, yaw=3.0, zoom=(1.0, 1.05), fog=0.3),
                 start="black", title="Fields at sunset"),
        ]),
    "coastline": dict(
        file="Coastline.mp4", size=(1920, 1080), seed=5,
        shots=[
            dict(scene="coastal", secs=12.0, move=dict(pan=3.0, zoom=(1.0, 1.05)), start="fade",
                 title="Sea cliffs"),
            dict(scene="volcano", secs=10.0, move=dict(dolly=30.0, yaw=-2.0), start="xfade"),
            dict(scene="fjord", secs=11.0, move=dict(dolly=40.0, fog=0.25), start="black", title="The fjord"),
        ]),
    "northern-nights": dict(
        file="Northern Nights.mp4", size=(1920, 1080), seed=6,
        shots=[
            dict(scene="aurora", secs=14.0, move=dict(yaw=5.0), start="fade", title="Aurora"),
            dict(scene="milky-way", secs=12.0, move=dict(yaw=-3.0, zoom=(1.0, 1.04)), start="black",
                 title="The Milky Way"),
        ]),
    "valley-fog": dict(
        file="valley_fog_timelapse.mp4", size=(1920, 1080), seed=7,
        shots=[
            dict(scene="ridgelines", secs=10.0, move=dict(pan=-30.0, fog=0.8), start="fade", title="Valley fog"),
            dict(scene="ridgelines", secs=8.0, move=dict(zoom=(1.0, 1.15), fog=1.0), start="cut"),
            dict(scene="autumn", secs=9.0, move=dict(dolly=30.0, fog=0.7), start="xfade"),
        ]),
    "island-day": dict(
        file="Island Day Trip.mp4", size=(1920, 1080), seed=8,
        shots=[
            dict(scene="volcano", secs=11.0, move=dict(pan=30.0, yaw=-2.0), start="fade", title="The island"),
            dict(scene="coastal", secs=10.0, move=dict(yaw=-4.0, zoom=(1.06, 1.0)), start="black",
                 title="Evening on the coast"),
            dict(scene="milky-way", secs=9.0, move=dict(yaw=3.0), start="black", title="Night falls"),
        ]),
}

XFADE = 1.2
FADE_OUT = 0.7
BLACK = 0.7
FADE_IN = 0.7


def _ease(u):
    return u * u * (3 - 2 * u)


# -- rendering a shot's canvas --------------------------------------------------------
SKY_DEPTH = 1e7


class Planes:
    """A scene rendered on an oversized canvas: `over` extra field of view, `res` extra
    resolution so the canvas is always sampled down, never up. Terrain scenes keep one
    picture plus a depth map; layered scenes keep their layers."""

    def __init__(self, name, W, H, over=1.16, res=1.12, log=print):
        from .scenes import SCENES

        spec = SCENES[name]
        self.name = name
        scene = spec["build"](quality=min(1.0, W / 3840 * 1.6))
        self.grade = dict(scene.grade)
        self.W, self.H = W, H
        Ws, Hs = int(round(W * over * res / 2)) * 2, int(round(H * over * res / 2)) * 2
        self.Ws, self.Hs = Ws, Hs
        self.res = res
        self.rays = None
        self.depth = None
        if isinstance(scene, Scene):
            f_out = (W / 2) / math.tan(math.radians(scene.hfov) / 2)
            self.f = f_out
            f_s = f_out * res
            cy_out = scene.horizon * H
            cy_s = Hs / 2 + (cy_out - H / 2) * res
            scene.hfov = math.degrees(2 * math.atan(Ws / 2 / f_s))
            scene.horizon = cy_s / Hs
            img, z = render_hdr(scene, Ws, Hs, with_depth=True, log=log)
            self.img = img
            self.depth = np.where(np.isfinite(z), z, F32(SKY_DEPTH)).astype(F32)
            if scene.water is not None:
                self.depth = self._reflection_depth(scene, self.depth, f_s, cy_s)
            ground = z[np.isfinite(z)]
            self.fit_depths = [SKY_DEPTH]
            if ground.size:
                self.fit_depths += [float(np.percentile(ground, q)) for q in (50, 10, 2)]
            band = img[int(Hs * 0.25): int(Hs * 0.5)]
            self.fog_color = np.median(band.reshape(-1, 3), axis=0).astype(F32)
            self.fog_near = float(np.percentile(ground, 30)) if ground.size else 1000.0
            self.cy_s = scene.horizon * Hs
            self.cy_o = (self.cy_s - Hs / 2) / res + H / 2
        else:
            # A layered scene (forest): it draws itself at the size we ask for.
            self.f = (Ws / 2) / math.tan(math.radians(50.0) / 2) / res
            bg, layers = scene.render_layers(Ws, Hs, log=log)
            self.planes = [[bg, np.ones(bg.shape[:2], F32), 1e9]]
            for prem, a, d in layers:
                self.planes.append([prem, a, d])
            self.fit_depths = [p[2] for p in self.planes]
            self.fog_color = np.median(bg.reshape(-1, 3), axis=0).astype(F32) * F32(0.95)
            self.rays = getattr(scene, "rays", None)
            self.bg = bg
            self.cy_s = Hs / 2
            self.cy_o = H / 2
        self.cx_s = Ws / 2
        self.cx_o = W / 2

    @staticmethod
    def _reflection_depth(scene, depth, f, cy):
        """A reflection should move like the thing it mirrors, not like the water it is
        seen on. Water pixels take the depth found at the mirrored row (the reflected
        mountain or sky)."""
        Hs, Ws = depth.shape
        rows = np.arange(Hs, dtype=F32)[:, None] + F32(0.5)
        h = F32(scene.cam_pos[1]) + (F32(cy) - rows) * depth / F32(f)
        water = (h < F32(scene.water.level) + F32(0.4) + depth * F32(0.002)) & (rows > cy)
        mirror = np.clip(np.round(2 * cy - rows - 0.5).astype(int), 0, Hs - 1)
        mirrored = np.where(np.round(2 * cy - rows - 0.5) < 0, F32(SKY_DEPTH), depth[mirror[:, 0]])
        return np.where(water, mirrored, depth).astype(F32)


def _warp(arr, a, b, c, W, H):
    """Samples arr at (a*x + b, a*y + c) for every output pixel (bilinear)."""
    if arr.ndim == 3:
        return np.stack([_warp(arr[:, :, ch], a, b, c, W, H) for ch in range(arr.shape[2])], -1)
    im = Image.fromarray(np.ascontiguousarray(arr, dtype=np.float32), mode="F")
    return _warp_im(im, a, b, c, W, H)


def _warp_im(im, a, b, c, W, H):
    data = (a, 0.0, b, 0.0, a, c)
    return np.asarray(im.transform((W, H), Image.AFFINE, data, resample=Image.BILINEAR))


class _PlaneImages:
    """The planes as ready-made float images, one per channel, so a frame only pays
    for the resampling."""

    def __init__(self, planes):
        self.items = []
        for prem, alpha, depth in planes.planes:
            chans = [Image.fromarray(np.ascontiguousarray(prem[:, :, c], dtype=np.float32), mode="F") for c in range(3)]
            al = Image.fromarray(np.ascontiguousarray(alpha, dtype=np.float32), mode="F")
            self.items.append((chans, al, depth))


class FogSheet:
    """A wide, soft noise texture that drifts across the frame."""

    def __init__(self, seed, W, H):
        n = Noise(seed)
        w, h = W // 3, H // 3
        yy, xx = np.mgrid[0:h, 0: w * 2].astype(F32)
        tex = fbm(n, xx / F32(w * 0.35), yy / F32(h * 0.22), 5) * F32(0.9) + F32(0.25)
        tex = np.clip(tex, 0, 1) ** 1.5
        # Fog lies low: fade out towards the top of the frame.
        tex *= np.clip((yy / F32(h) - 0.25) / 0.5, 0, 1) ** 0.8
        self.im = Image.fromarray(tex.astype(np.float32), mode="F")
        self.scale = 3

    def at(self, t, speed, W, H, phase=0.0):
        a = 1.0 / self.scale
        b = (t * speed + phase) / self.scale
        return _warp_im(self.im, a, b, 0.0, W, H)


def _xform(planes, depth, u, mv, lam, W, H):
    """Map (a, b, c) from output pixels to the canvas at time u, for things at `depth`
    (a number or an array): canvas = a * out + (b, c). `lam` is (scale of the camera's
    travel, scale of its turn)."""
    lt, lr = lam
    d = mv.get("dolly", 0.0) * lt * u
    tx = mv.get("pan", 0.0) * lt * u
    ty = mv.get("rise", 0.0) * lt * u
    z0, z1 = mv.get("zoom", (1.0, 1.0))
    zoom = z0 + (z1 - z0) * u
    yaw_px = planes.f * math.tan(math.radians(mv.get("yaw", 0.0)) * lr * u)
    dz = np.maximum(depth - d, depth * 0.3)
    s = depth / dz * zoom
    a = planes.res / s
    b = planes.cx_s - a * planes.cx_o + (planes.f * tx / dz + yaw_px) * planes.res
    c = planes.cy_s - a * planes.cy_o - planes.f * ty / dz * planes.res
    return a, b, c


def _fit(planes, mv, W, H):
    """Scales the move down until no plane runs off its canvas: first the turn and
    zoom alone, then the travel (which moves near planes much more than far ones)."""
    Ws, Hs = planes.Ws, planes.Hs

    def fits(lam):
        for u in (0.0, 0.25, 0.5, 0.75, 1.0):
            for depth in planes.fit_depths:
                a, b, c = _xform(planes, depth, u, mv, lam, W, H)
                if b < 1 or c < 1 or b + a * W > Ws - 1 or c + a * H > Hs - 1:
                    return False
        return True

    lr = 1.0
    while lr > 0.02 and not fits((0.0, lr)):
        lr *= 0.9
    lt = 1.0
    while lt > 0.002 and not fits((lt, lr)):
        lt *= 0.85
    return (lt, lr)


def _depth_frames(planes, mv, lam, n, W, H, sheets, fog_k):
    """Frames of a terrain scene: every output pixel looks up where it was on the
    canvas, given its own distance. The distance is found by a few rounds of fixed-point
    iteration (start at the sky, look up the depth there, recompute, repeat)."""
    yy, xx = np.mgrid[0:H, 0:W].astype(F32)
    depth = planes.depth
    chans = [np.ascontiguousarray(planes.img[:, :, c]) for c in range(3)]
    for i in range(n):
        u = _ease(i / max(n - 1, 1))
        a, b, c = _xform(planes, SKY_DEPTH, u, mv, lam, W, H)
        cx = xx * F32(a) + F32(b)
        cy = yy * F32(a) + F32(c)
        for _ in range(3):
            z = ndimage.map_coordinates(depth, [cy, cx], order=0, mode="nearest")
            a, b, c = _xform(planes, z, u, mv, lam, W, H)
            cx = xx * a + b
            cy = yy * a + c
        frame = np.stack([ndimage.map_coordinates(ch, [cy, cx], order=1, mode="nearest") for ch in chans], -1)
        if sheets:
            fa = sheets[0].at(i / FPS, 18.0 * W / 1920, W, H) * 0.6 + sheets[1].at(i / FPS, 31.0 * W / 1920, W, H, 400) * 0.4
            # The sheets drift in the middle distance: nothing close is behind them.
            behind = np.clip((z - F32(planes.fog_near * 0.5)) / F32(planes.fog_near), 0, 1)
            fa = (fa * behind * F32(0.55 * fog_k))[..., None]
            frame = frame * (1 - fa) + planes.fog_color * fa
        yield frame


def shot_frames(planes, shot, W, H, seed, log=print):
    """Yields linear HDR frames for one shot."""
    mv = dict(shot.get("move", {}))
    n = int(round(shot["secs"] * FPS))
    fog_k = mv.get("fog", 0.0)
    sheets = [FogSheet(seed + 11, W, H), FogSheet(seed + 12, W, H)] if fog_k > 0 else []
    near = min(planes.fit_depths)
    mv["dolly"] = min(mv.get("dolly", 0.0), near * 0.35)
    lam = _fit(planes, mv, W, H)
    if min(lam) < 0.999:
        log(f"  move of {shot['scene']} scaled by {lam[0]:.3f} (travel) and {lam[1]:.2f} (turn)")
    if planes.depth is not None:
        yield from _depth_frames(planes, mv, lam, n, W, H, sheets, fog_k)
        return
    ims = _PlaneImages(planes)
    rays = planes.rays
    for i in range(n):
        u = _ease(i / max(n - 1, 1))
        frame = None
        occ = np.zeros((H, W), F32) if rays else None
        bgw = None
        for k, (chans, al_im, depth) in enumerate(ims.items):
            a, b, c = _xform(planes, depth, u, mv, lam, W, H)
            rgb = np.stack([_warp_im(ch, a, b, c, W, H) for ch in chans], -1)
            if frame is None:
                frame = rgb
                bgw = rgb
            else:
                al = _warp_im(al_im, a, b, c, W, H)
                frame = frame * (1 - al[..., None]) + rgb
                if occ is not None:
                    occ = occ + (1 - occ) * al
            # Fog sheets drift between the far layers and the near ones.
            if sheets and k == max(0, len(ims.items) - 3):
                fa = sheets[0].at(i / FPS, 18.0 * W / 1920, W, H) * 0.6 + sheets[1].at(i / FPS, 31.0 * W / 1920, W, H, 400) * 0.4
                fa = (fa * F32(0.55 * fog_k))[..., None]
                frame = frame * (1 - fa) + planes.fog_color * fa
        if rays and mv.get("rays", True):
            # Light shafts shift as the gaps between the trees move.
            from .layered import god_rays

            frame = frame + god_rays(occ, bgw, W, H, **dict(rays))
        yield frame


# -- audio -----------------------------------------------------------------------------
def ambient(seconds, seed, breaks, rate=48000):
    """A soft ambient bed: wind (filtered noise with slow gusts), a quiet chord pad with
    a slow swell, and the odd water lap. Dips to silence at the black breaks."""
    rng = np.random.default_rng(seed)
    n = int(seconds * rate)
    t = np.arange(n) / rate
    out = np.zeros((n, 2))
    # Wind: pink-ish noise, low-passed, with slow gusts; independent per channel.
    for ch in range(2):
        w = rng.standard_normal(n)
        w = ndimage.gaussian_filter1d(w, 6.0) * 6
        w = w - ndimage.gaussian_filter1d(w, 400.0)
        gust = 0.55 + 0.45 * np.sin(2 * np.pi * (t / 11.0 + rng.uniform())) * np.sin(2 * np.pi * (t / 4.7 + rng.uniform()))
        out[:, ch] += w * gust * 0.05
    # Pad: a soft major-seventh chord, notes fading in and out.
    root = rng.choice([110.0, 123.47, 130.81, 146.83])
    for k, ratio in enumerate((1.0, 1.25, 1.5, 1.875, 2.0, 3.0)):
        fr = root * ratio
        amp = 0.03 / (1 + k * 0.4)
        lfo = 0.5 + 0.5 * np.sin(2 * np.pi * (t / (7.0 + 2.3 * k) + rng.uniform()))
        det = 1 + 0.0015 * np.sin(2 * np.pi * t / 5.0)
        sig = np.sin(2 * np.pi * fr * det * t + rng.uniform(0, 6)) * amp * lfo
        pan_ = 0.5 + 0.35 * math.sin(k * 1.7)
        out[:, 0] += sig * (1 - pan_)
        out[:, 1] += sig * pan_
    # Envelope: fade in and out, and dip at the chapter breaks.
    env = np.clip(t / 2.0, 0, 1) * np.clip((seconds - t) / 2.0, 0, 1)
    for b0, b1 in breaks:
        dip = np.clip(np.abs(t - (b0 + b1) / 2) / ((b1 - b0) / 2 + 0.6), 0, 1)
        env *= 0.25 + 0.75 * dip
    out *= env[:, None]
    peak = np.max(np.abs(out)) + 1e-9
    out *= 0.35 / peak  # soft: peaks around -9 dBFS
    return (np.clip(out, -1, 1) * 32767).astype(np.int16)


# -- the timeline -----------------------------------------------------------------------
def timeline(shots):
    """Start times of each shot and the chapter breaks (black spans)."""
    t = 0.0
    starts = []
    breaks = []
    chapters = []
    for i, s in enumerate(shots):
        kind = s.get("start", "cut")
        if i > 0 and kind == "xfade":
            t -= XFADE
        if i > 0 and kind == "black":
            b0 = t
            t += BLACK
            breaks.append((b0, t))
        starts.append(t)
        if s.get("title"):
            chapters.append((t, s["title"]))
        t += s["secs"]
    return starts, breaks, chapters, t


def render(name, out_dir, scale=1.0, force=False, log=print):
    spec = VIDEOS[name]
    W, H = spec["size"]
    W, H = int(round(W * scale / 2)) * 2, int(round(H * scale / 2)) * 2
    path = os.path.join(out_dir, "videos", spec["file"])
    if os.path.exists(path) and not force:
        return path, "kept"
    os.makedirs(os.path.dirname(path), exist_ok=True)
    shots = spec["shots"]
    starts, breaks, chapters, total = timeline(shots)
    seed = spec["seed"]
    tmp_wav = path + ".wav"
    tmp_meta = path + ".chapters.txt"
    tmp_mp4 = path + ".tmp.mp4"
    with wave.open(tmp_wav, "wb") as wv:
        wv.setnchannels(2)
        wv.setsampwidth(2)
        wv.setframerate(48000)
        wv.writeframes(ambient(total, seed, breaks).tobytes())
    with open(tmp_meta, "w") as fm:
        fm.write(";FFMETADATA1\n")
        bounds = [c[0] for c in chapters] + [total]
        for (t0, title), t1 in zip(chapters, bounds[1:]):
            # A chapter starts at the first picture after the black.
            fm.write(f"[CHAPTER]\nTIMEBASE=1/1000\nSTART={int(round(t0 * 1000))}\nEND={int(round(t1 * 1000))}\ntitle={title}\n")
    cmd = [
        "ffmpeg", "-y", "-v", "error",
        "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{W}x{H}", "-r", str(FPS), "-i", "-",
        "-i", tmp_wav, "-i", tmp_meta,
        "-map", "0:v", "-map", "1:a", "-map_metadata", "2", "-map_chapters", "2",
        "-vf", "scale=out_color_matrix=bt709:out_range=tv,format=yuv420p",
        "-c:v", "libx264", "-preset", "medium", "-crf", "18", "-threads", "2" if W > 2000 else "1",
        "-x264-params", "keyint=60:min-keyint=30",
        "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv",
        "-c:a", "aac", "-b:a", "160k",
        "-fflags", "+bitexact", "-flags:v", "+bitexact", "-flags:a", "+bitexact",
        "-movflags", "+faststart", "-shortest", tmp_mp4,
    ]
    proc = subprocess.Popen(cmd, stdin=subprocess.PIPE)
    total_frames = int(round(total * FPS))
    cache = {}
    grain_rng = np.random.default_rng(seed)

    def planes_for(scene_name):
        if scene_name not in cache:
            log(f"  {name}: rendering planes for {scene_name}")
            cache.clear()
            cache[scene_name] = Planes(scene_name, W, H, log=lambda *a: None)
        return cache[scene_name]

    # Frames of each shot, generated lazily; overlapping shots (crossfades) are blended
    # in display space.
    gens = {}
    try:
        for fi in range(total_frames):
            t = fi / FPS
            layers = []
            for k, s in enumerate(shots):
                t0 = starts[k]
                if t0 - 1e-6 <= t < t0 + s["secs"] - 1e-6:
                    if k not in gens:
                        pl = planes_for(s["scene"]) if (s["scene"] not in cache) else cache[s["scene"]]
                        gens[k] = (shot_frames(pl, s, W, H, seed + k, log), pl)
                    gen, pl = gens[k]
                    hdr = next(gen)
                    g = dict(pl.grade)
                    img = post.finish(hdr, g, seed=0, grain_amount=0.0, video=True).astype(F32)
                    w = 1.0
                    if s.get("start") == "xfade" and k > 0 and t < t0 + XFADE:
                        w = (t - t0) / XFADE
                    layers.append((k, img, w))
            if not layers:
                frame = np.zeros((H, W, 3), np.uint8)
            else:
                layers.sort()
                img = layers[0][1]
                for _, im2, w in layers[1:]:
                    img = img * (1 - w) + im2 * w
                k = layers[-1][0]
                s = shots[k]
                t0 = starts[k]
                # Fades: in at the start of the video and after a black break; out before
                # a break and at the end.
                fade = 1.0
                if s.get("start") in ("fade", "black"):
                    fade = min(fade, (t - t0) / FADE_IN)
                nxt = shots[k + 1] if k + 1 < len(shots) else None
                end = t0 + s["secs"]
                if nxt is None or nxt.get("start") == "black":
                    fade = min(fade, (end - t) / FADE_OUT)
                fade = float(np.clip(fade, 0, 1)) ** 1.5
                # Light grain from a seeded generator, the same on every run.
                img = img + grain_rng.standard_normal((H, W, 1), dtype=np.float32) * F32(1.6)
                frame = np.clip(img * fade + 0.5, 0, 255).astype(np.uint8)
                if fade <= 0.02:
                    frame[:] = 0
            # Drop generators of shots that have ended.
            for k in list(gens):
                if t >= starts[k] + shots[k]["secs"]:
                    del gens[k]
            proc.stdin.write(frame.tobytes())
            if fi % 150 == 0:
                log(f"  {name}: frame {fi}/{total_frames}")
        proc.stdin.close()
        if proc.wait() != 0:
            raise RuntimeError(f"ffmpeg failed for {name}")
    finally:
        if proc.poll() is None:
            proc.kill()
        for p in (tmp_wav, tmp_meta):
            if os.path.exists(p):
                os.remove(p)
    os.replace(tmp_mp4, path)
    return path, f"{W}x{H} {total:.1f}s {len(chapters)} chapters"
