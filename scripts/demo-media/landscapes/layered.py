"""Scenes built from flat layers at known distances (forest in fog, silhouettes under
the night sky). Each layer is a mask drawn with antialiasing plus a colour; haze is
applied per layer by its distance, and light shafts come from a radial blur of the
gaps between them. The layers double as the planes for parallax video."""

import math
from dataclasses import dataclass, field

import numpy as np
from PIL import Image, ImageDraw
from scipy import ndimage

from .noise import F32


@dataclass
class Layer:
    depth: float  # metres, for haze and parallax
    draw: object  # fn(draw: ImageDraw, W, H, ss) draws white where the layer is
    color: object  # fn(W, H, y0, y1) -> (h, w, 3) linear colour, or an RGB tuple
    fog: float = None  # override haze amount 0..1
    shade: object = None  # fn(alpha, W, H) -> (H, W, 3) extra radiance (rim light etc.)


@dataclass
class LayeredScene:
    name: str
    background: object  # fn(W, H) -> (H, W, 3) linear radiance
    layers: list = field(default_factory=list)  # far to near
    fog_color: object = None  # fn(W, H) -> (H, W, 3)
    fog_density: float = 0.006
    rays: dict = None  # dict(x, y (fractions), strength, decay, color)
    post_layers: list = field(default_factory=list)  # fn(img, W, H) -> img, after compositing
    grade: dict = field(default_factory=dict)
    supersample: int = 2
    dof: dict = None  # dict(focus=metres, k=blur scale): depth of field per layer

    def haze(self, layer):
        if layer.fog is not None and not callable(layer.fog):
            return layer.fog
        return 1 - math.exp(-self.fog_density * layer.depth)

    def mask(self, layer, W, H):
        ss = self.supersample
        im = Image.new("L", (W * ss, H * ss), 0)
        layer.draw(ImageDraw.Draw(im), W * ss, H * ss, ss)
        im = im.resize((W, H), Image.BOX)
        return np.asarray(im, dtype=F32) / F32(255)

    def layer_rgb(self, layer, alpha, fogc, W, H):
        c = layer.color(W, H) if callable(layer.color) else np.broadcast_to(np.asarray(layer.color, F32), (H, W, 3))
        if callable(layer.fog):
            f = layer.fog(W, H)[..., None]
        else:
            f = F32(self.haze(layer))
        rgb = c * (1 - f) + fogc * f
        if layer.shade is not None:
            rgb = rgb + layer.shade(alpha, W, H)
        return rgb.astype(F32)

    def render_layers(self, W, H, log=print):
        """Background plus one premultiplied RGBA layer per entry, far to near."""
        bg = self.background(W, H).astype(F32)
        fogc = self.fog_color(W, H).astype(F32) if self.fog_color is not None else bg
        out = []
        for ly in self.layers:
            a = self.mask(ly, W, H)
            rgb = self.layer_rgb(ly, a, fogc, W, H)
            prem = rgb * a[..., None]
            if self.dof:
                sig = self.dof["k"] * W * abs(1 / ly.depth - 1 / self.dof["focus"])
                if sig > 0.4:
                    prem = ndimage.gaussian_filter(prem, (sig, sig, 0))
                    a = ndimage.gaussian_filter(a, sig)
            out.append((prem, a, ly.depth))
        return bg, out

    def render(self, W, H, log=print):
        bg, layers = self.render_layers(W, H, log)
        img = bg.copy()
        occ = np.zeros((H, W), F32)
        for prem, a, _ in layers:
            img = img * (1 - a[..., None]) + prem
            occ = occ + (1 - occ) * a
        if self.rays:
            img = img + god_rays(occ, bg, W, H, **self.rays)
        for fn in self.post_layers:
            img = fn(img, W, H)
        return img


def god_rays(occ, bg, W, H, x, y, strength=0.4, decay=0.97, length=0.9, color=(1.0, 0.9, 0.75),
             samples=72, scale=4):
    """Screen-space light shafts: open sky (bright background not covered by layers)
    smeared along lines towards the light source."""
    h, w = H // scale, W // scale
    src = (1 - occ) * np.clip(bg.mean(axis=2), 0, None)
    small = np.asarray(Image.fromarray(src.astype(np.float32), mode="F").resize((w, h), Image.BILINEAR))
    sx, sy = x * w, y * h
    yy, xx = np.mgrid[0:h, 0:w].astype(F32)
    acc = np.zeros((h, w), F32)
    wsum = 0.0
    wgt = 1.0
    for i in range(samples):
        s = 1 - length * i / samples
        cy = sy + (yy - sy) * F32(s)
        cx = sx + (xx - sx) * F32(s)
        acc += ndimage.map_coordinates(small, [cy, cx], order=1, mode="nearest") * F32(wgt)
        wsum += wgt
        wgt *= decay
    acc /= F32(wsum)
    big = np.asarray(Image.fromarray(acc, mode="F").resize((W, H), Image.BILINEAR))
    return big[..., None] * np.asarray(color, F32) * F32(strength)


def vertical_gradient(H, W, stops):
    """stops: list of (y fraction, rgb) from top to bottom."""
    ys = np.array([s[0] for s in stops], F32)
    cs = np.array([s[1] for s in stops], F32)
    yv = (np.arange(H, dtype=F32) + 0.5) / F32(H)
    col = np.stack([np.interp(yv, ys, cs[:, c]) for c in range(3)], -1).astype(F32)
    return np.broadcast_to(col[:, None, :], (H, W, 3)).copy()


def glow(H, W, x, y, radius, color, power=2.0):
    """A soft radial glow around (x, y) in fractions of the width/height."""
    yy = (np.arange(H, dtype=F32)[:, None] - y * H) / F32(W)
    xx = (np.arange(W, dtype=F32)[None, :] - x * W) / F32(W)
    r = np.sqrt(xx * xx + yy * yy) / F32(radius)
    g = 1 / (1 + r**power)
    return g[..., None] * np.asarray(color, F32)
