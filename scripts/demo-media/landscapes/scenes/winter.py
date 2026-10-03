"""A snowy spruce forest at sunrise: snow loaded on the branches, a low sun glowing
through frost haze, and long blue tree shadows reaching across the snow."""

import math

import numpy as np
from scipy import ndimage

from ..layered import Layer, LayeredScene, glow, vertical_gradient
from ..noise import F32, Noise, fbm
from .forest_fog import fir


def build(seed=141, quality=1.0):
    hfov = 58.0
    horizon = 0.6
    cam_h = 1.6
    depths = [700, 480, 340, 240, 170, 120, 85, 60, 42, 30, 21]
    gn = Noise(seed)
    density = 0.0032
    sun = (0.66, 0.36)  # where the sun sits in the frame (fractions)
    sun_elev = math.radians(4.0)
    sun_az = math.atan((sun[0] - 0.5) * 2 * math.tan(math.radians(hfov) / 2))

    def ground(xw, depth):
        return -cam_h + depth * 0.012 + fbm(gn, xw / F32(80), F32(depth / 50.0), 3) * F32(1.5 + depth * 0.012)

    def trees(depth, idx):
        """Tree positions (metres across), heights and how bare the trunks are."""
        rng = np.random.default_rng(seed * 100 + idx)
        f_half = math.tan(math.radians(hfov) / 2) * 1.15
        half = depth * f_half
        spacing = 5.5 + depth * 0.012
        n = int(2 * half / spacing)
        cand = rng.uniform(-half, half, n * 3)
        # Trees grow in clumps with clearings between them.
        keep = fbm(gn, cand.astype(F32) / F32(40 + depth * 0.2), F32(idx * 3.1), 3) > -0.05
        xs = np.sort(cand[keep][:n])
        return [(float(x), float(rng.uniform(12, 26)), float(rng.uniform(0.0, 0.12)), int(rng.integers(1 << 30)))
                for x in xs]

    def project(W, H):
        f = (W / 2) / math.tan(math.radians(hfov) / 2)
        return f, W / 2, horizon * H

    def make_draw(depth, idx):
        def draw(d, W, H, ss):
            f, cx, cy = project(W, H)
            half = (W / 2) / f * depth * 1.15
            xs = np.linspace(-half, half, 400).astype(F32)
            gy = cy - f * ground(xs, depth) / depth
            px = cx + f * xs / depth
            d.polygon([(float(px[0]), H)] + list(zip(px.tolist(), gy.tolist())) + [(float(px[-1]), H)], fill=255)
            for x, th, bare, s in trees(depth, idx):
                sx = cx + f * x / depth
                sy = cy - f * float(ground(np.array([x], F32), depth)[0]) / depth + f * 0.4 / depth
                fir(d, sx, sy, f * th / depth, np.random.default_rng(s), bare=bare, ss=ss)
        return draw

    def make_shadows(depth, idx):
        """The trees' shadows: long wedges on the snow running towards the camera, away
        from the sun."""
        def draw(d, W, H, ss):
            f, cx, cy = project(W, H)
            for x, th, bare, sd in trees(depth, idx):
                rng = np.random.default_rng(sd + 7)
                L = th / math.tan(sun_elev)
                crown = th * rng.uniform(0.05, 0.08)
                left, right = [], []
                # Points along the shadow, spaced evenly on screen rather than on the
                # ground, so the near end is smooth too. It runs out of frame near us.
                reach = L * math.cos(sun_az)
                for dd in np.geomspace(depth, max(depth - reach, 2.0), 24):
                    t = (depth - dd) / reach
                    # Trunk first, then the crown: widest at its base, a point at the top.
                    w = 0.3 if t < bare else 0.3 + crown * (1 - t) / max(1 - bare, 1e-3)
                    w *= rng.uniform(0.9, 1.1)
                    xx = x - (depth - dd) * math.tan(sun_az)
                    g = float(ground(np.array([xx], F32), dd)[0])
                    sx, sy = cx + f * xx / dd, cy - f * g / dd
                    left.append((sx - f * w / dd, sy))
                    right.append((sx + f * w / dd, sy))
                if len(left) > 1:
                    d.polygon(left + right[::-1], fill=150)
        return draw

    def haze_for(depth):
        def fog(W, H):
            f, cx, cy = project(W, H)
            y = np.arange(H, dtype=F32) + F32(0.5) - F32(cy)
            dg = np.where(y > 0, F32(f * cam_h) / np.maximum(y, F32(1e-3)), F32(1e9))
            dd = np.minimum(F32(depth), dg)
            return np.broadcast_to((1 - np.exp(-F32(density) * dd))[:, None], (H, W))
        return fog

    tree = np.array([0.008, 0.016, 0.014], F32)
    snow_shade = np.array([0.40, 0.48, 0.68], F32)  # snow lit by the blue sky
    snow_sun = np.array([1.30, 1.00, 0.72], F32)  # snow catching the low sun
    shadow_col = np.array([0.20, 0.27, 0.50], F32)

    def shadow_mask(i, W, H):
        """Shadows of every row from i outwards, drawn on the snow. Only the part that
        lands on row i's stretch of ground will show, the rest is covered."""
        from PIL import Image, ImageDraw

        ss = 2
        im = Image.new("L", (W * ss, H * ss), 0)
        d = ImageDraw.Draw(im)
        for j in range(i + 1):
            make_shadows(depths[j], j)(d, W * ss, H * ss, ss)
        im = im.resize((W, H), Image.BOX)
        m = np.asarray(im, dtype=F32) / F32(255)
        # Soft edges, and broken up a little by the snow's surface.
        m = ndimage.gaussian_filter(m, max(1.0, H / 500))
        return m

    def snow_for(i, depth):
        """Snow on whatever faces up: the top edge of every branch, and the ground, with
        the long shadows of the trees across it."""
        hz = haze_for(depth)

        def shade(alpha, W, H):
            k = max(1, int(round(H / 700)))
            below = np.zeros_like(alpha)
            below[k:] = alpha[:-k]
            cap = np.clip(alpha - below, 0, 1)
            cap = ndimage.gaussian_filter(cap, 0.5)
            f, cx, cy = project(W, H)
            xs = (np.arange(W, dtype=F32) + 0.5 - W / 2) / F32(f) * F32(depth)
            gy = cy - f * ground(xs, depth) / depth
            yy = np.arange(H, dtype=F32)[:, None]
            gmask = np.clip((yy - gy[None, :] + 2.0) / 2.0, 0, 1)
            snow = np.clip(cap * 3.0 + gmask, 0, 1) * alpha
            xx = (np.arange(W, dtype=F32) / F32(W))[None, :]
            warm = np.clip(1.0 - np.abs(xx - sun[0]) * 1.4, 0, 1) ** 1.5
            col = snow_shade[None, None, :] + (snow_sun - snow_shade)[None, None, :] * (warm[..., None] * 0.8)
            shd = shadow_mask(i, W, H) * gmask
            col = col + (shadow_col - col) * shd[..., None]
            haze = hz(W, H)[..., None]
            base = tree[None, None, :] * (1 - haze)
            return (col * (1 - haze) - base) * snow[..., None]

        return shade

    def background(W, H):
        g = vertical_gradient(H, W, [(0.0, (0.30, 0.42, 0.62)), (0.35, (0.62, 0.66, 0.78)),
                                     (0.6, (1.05, 0.86, 0.72)), (1.0, (0.80, 0.80, 0.86))])
        g = g + glow(H, W, sun[0], sun[1], 0.10, (2.6, 1.7, 0.9), 1.5) + glow(H, W, sun[0], sun[1], 0.012, (40, 30, 18), 2.2)
        return g

    def fog_color(W, H):
        g = vertical_gradient(H, W, [(0.0, (0.55, 0.62, 0.78)), (0.6, (0.86, 0.84, 0.86)), (1.0, (0.78, 0.82, 0.92))])
        return g + glow(H, W, sun[0], sun[1], 0.18, (0.8, 0.55, 0.3), 1.6)

    layers = []
    for i, dep in enumerate(depths):
        layers.append(Layer(dep, make_draw(dep, i), tree, fog=haze_for(dep), shade=snow_for(i, dep)))
    return LayeredScene(
        "winter",
        background,
        layers,
        fog_color=fog_color,
        fog_density=density,
        dof=dict(focus=150.0, k=0.015),
        rays=dict(x=sun[0], y=sun[1], strength=0.2, decay=0.98, length=0.95, color=(1.0, 0.82, 0.6)),
        grade=dict(exposure=0.85, contrast=1.1, saturation=1.08, vignette=0.32, bloom=0.06),
    )
