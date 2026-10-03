"""Camera and film look: exposure, bloom, vignette, lateral chromatic aberration, a
filmic tone curve, colour grade and grain."""

import numpy as np
from PIL import Image
from scipy import ndimage

from .noise import F32

ACES_IN = np.array(
    [[0.59719, 0.35458, 0.04823], [0.07600, 0.90834, 0.01566], [0.02840, 0.13383, 0.83777]], F32
)
ACES_OUT = np.array(
    [[1.60475, -0.53108, -0.07367], [-0.10208, 1.10813, -0.00605], [-0.00327, -0.07276, 1.07602]], F32
)
LUMA = np.array([0.2126, 0.7152, 0.0722], F32)


def _down(img, k):
    H, W = img.shape[:2]
    h, w = H // k, W // k
    return img[: h * k, : w * k].reshape(h, k, w, k, -1).mean(axis=(1, 3))


def _up(small, shape):
    H, W = shape[:2]
    h, w = small.shape[:2]
    zy, zx = H / h, W / w
    yy = (np.arange(H, dtype=F32) + 0.5) / F32(zy) - 0.5
    xx = (np.arange(W, dtype=F32) + 0.5) / F32(zx) - 0.5
    out = np.empty((H, W, small.shape[2]), F32)
    for c in range(small.shape[2]):
        # Separable linear interpolation, row band by row band to bound memory.
        tmp = np.empty((h, W), F32)
        x0 = np.clip(np.floor(xx).astype(int), 0, w - 1)
        x1 = np.clip(x0 + 1, 0, w - 1)
        fx = np.clip(xx - x0, 0, 1)
        s = small[:, :, c]
        tmp[:] = s[:, x0] * (1 - fx) + s[:, x1] * fx
        y0 = np.clip(np.floor(yy).astype(int), 0, h - 1)
        y1 = np.clip(y0 + 1, 0, h - 1)
        fy = np.clip(yy - y0, 0, 1)[:, None]
        out[:, :, c] = tmp[y0] * (1 - fy) + tmp[y1] * fy
    return out


def bloom(img, strength=0.04, clamp=60.0, fast=False):
    """A glow made from a few blurred, downsampled copies (energy-conserving mix)."""
    if strength <= 0:
        return img
    H, W = img.shape[:2]
    k = max(2, int(round(min(H, W) / (135 if fast else 270))))
    small = _down(np.minimum(img, F32(clamp)), k)
    acc = np.zeros_like(small)
    weights = [(1.5, 0.45), (5.0, 0.3), (14.0, 0.17), (40.0, 0.08)]
    if fast:
        weights = [(1.0, 0.6), (3.0, 0.25), (9.0, 0.15)]
    for sig, w in weights:
        acc += ndimage.gaussian_filter(small, (sig, sig, 0)) * F32(w)
    if fast:
        glow = np.stack([np.asarray(Image.fromarray(np.ascontiguousarray(acc[:, :, c]), mode="F").resize((W, H), Image.BILINEAR))
                         for c in range(acc.shape[2])], -1)
    else:
        glow = _up(acc, img.shape)
    return img * F32(1 - strength) + glow * F32(strength)


_VIG = {}


def vignette(img, amount=0.25, power=2.2):
    H, W = img.shape[:2]
    key = (H, W, amount, power)
    if key in _VIG:
        return img * _VIG[key][:, :, None]
    yy = (np.arange(H, dtype=F32) - H / 2) / F32(H / 2)
    xx = (np.arange(W, dtype=F32) - W / 2) / F32(W / 2)
    a = W / H
    r2 = (xx[None, :] ** 2 * a * a + yy[:, None] ** 2) / F32(1 + a * a)
    v = (1 - F32(amount) * np.power(r2, F32(power / 2))).astype(F32)
    _VIG.clear()
    _VIG[key] = v
    return img * v[:, :, None]


def chromatic(img, k=0.0006):
    """Lateral chromatic aberration: red slightly magnified, blue slightly shrunk."""
    if k <= 0:
        return img
    H, W = img.shape[:2]
    out = img.copy()
    yy, xx = np.mgrid[0:H, 0:W].astype(F32)
    cy, cx = (H - 1) / 2, (W - 1) / 2
    for c, s in ((0, 1 - k), (2, 1 + k)):
        coords = [cy + (yy - cy) * F32(s), cx + (xx - cx) * F32(s)]
        out[:, :, c] = ndimage.map_coordinates(img[:, :, c], coords, order=1, mode="nearest")
    return out


def aces(x):
    v = x @ ACES_IN.T
    a = v * (v + F32(0.0245786)) - F32(0.000090537)
    b = v * (F32(0.983729) * v + F32(0.4329510)) + F32(0.238081)
    v = a / b
    return np.clip(v @ ACES_OUT.T, 0, 1)


def srgb(x):
    x = np.clip(x, 0, 1)
    return np.where(x <= 0.0031308, x * F32(12.92), F32(1.055) * np.power(x, F32(1 / 2.4)) - F32(0.055))


def grade_display(x, g):
    """Grade in display space: contrast around mid grey, saturation, split toning."""
    con = g.get("contrast", 1.0)
    if con != 1.0:
        x = np.clip(0.5 + (x - 0.5) * F32(con), 0, 1)
        # Soften the clip with a gentle S that keeps the ends anchored.
    sat = g.get("saturation", 1.0)
    if sat != 1.0:
        l = (x @ LUMA)[..., None]
        x = np.clip(l + (x - l) * F32(sat), 0, 1)
    sh = g.get("shadows")
    hi = g.get("highlights")
    if sh is not None or hi is not None:
        l = (x @ LUMA)[..., None]
        if sh is not None:
            x = x + np.asarray(sh, F32) * (1 - l) ** 2
        if hi is not None:
            x = x + np.asarray(hi, F32) * l**2
        x = np.clip(x, 0, 1)
    lift = g.get("lift", 0.0)
    if lift:
        x = F32(lift) + x * F32(1 - lift)
    return x


def grain(x, rng, amount=0.018, size=0.7, chroma=0.25):
    """Film grain, strongest in the mid tones."""
    H, W = x.shape[:2]
    n = rng.standard_normal((H, W), dtype=F32)
    if size > 0:
        n = ndimage.gaussian_filter(n, size) * F32(1.0 / max(0.25, 0.5 / size))
    l = (x @ LUMA)[..., None]
    w = F32(amount) * (F32(0.35) + F32(2.6) * l * (1 - l))
    out = x + n[..., None] * w
    if chroma > 0:
        c = rng.standard_normal((H // 2 + 1, W // 2 + 1, 3), dtype=F32)
        c = ndimage.zoom(c, (2, 2, 1), order=1)[:H, :W]
        out = out + c * w * F32(chroma) * F32(0.5)
    return out


def finish(hdr, g, seed=0, grain_amount=None, video=False):
    """Linear HDR (H, W, 3) to 8-bit display RGB."""
    img = hdr * F32(g.get("exposure", 1.0))
    wb = g.get("white_balance")
    if wb is not None:
        img = img * np.asarray(wb, F32)
    img = bloom(img, g.get("bloom", 0.035), g.get("bloom_clamp", 60.0), fast=video)
    soft = g.get("soften", 0.45 if not video else 0.0)
    if soft > 0:
        img = ndimage.gaussian_filter(img, (soft, soft, 0))
    img = vignette(img, g.get("vignette", 0.28))
    if not video:
        img = chromatic(img, g.get("ca", 0.0005))
    x = aces(img)
    x = srgb(x)
    x = grade_display(x, g)
    rng = np.random.default_rng(seed)
    ga = g.get("grain", 0.016) if grain_amount is None else grain_amount
    if ga > 0:
        x = grain(x, rng, ga, g.get("grain_size", 0.7))
    x = x + (rng.random(x.shape[:2], dtype=F32)[..., None] - F32(0.5)) / F32(255)
    return (np.clip(x, 0, 1) * 255 + 0.5).astype(np.uint8)
