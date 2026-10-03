"""A conifer forest in morning fog: rows of firs fading into the mist, the sun
breaking through the gaps in shafts of light."""

import math

import numpy as np

from ..layered import Layer, LayeredScene, glow, vertical_gradient
from ..noise import F32, Noise, fbm


def fir(d, x, y, h, rng, bare=0.25, ss=1):
    """Draws one spruce: a tapering trunk and whorls of drooping branches, each made of
    a thin limb with tufts of needles hanging from it. Detail scales with the size on
    screen, so far trees are cheap and near ones hold up at full resolution."""
    w = h * rng.uniform(0.2, 0.27)
    tw = max(0.6 * ss, h * 0.0075)
    top = y - h
    d.polygon([(x - tw * 1.8, y), (x - tw * 0.3, top + h * 0.03), (x + tw * 0.3, top + h * 0.03), (x + tw * 1.8, y)], fill=255)
    spacing = max(2.5 * ss, h * 0.016)
    n = int(np.clip(h * (1 - bare) / spacing, 6, 120))
    lean = rng.uniform(-0.015, 0.015) * h
    tuft = max(1.2 * ss, h * 0.0045)
    for i in range(n):
        t = (i + rng.uniform(0.3, 0.9)) / n * (1 - bare)
        yy = top + t * h
        xc = x + lean * (1 - t)
        prof = (t / (1 - bare * 0.6)) ** 0.85
        L = w / 2 * (0.08 + 0.92 * prof) * rng.uniform(0.55, 1.2)
        for side in (-1, 1):
            if rng.random() < 0.1 + 0.15 * t:  # gaps make the crown see-through
                continue
            Ls = L * rng.uniform(0.7, 1.1)
            droop = Ls * rng.uniform(0.15, 0.5)
            lift = Ls * rng.uniform(-0.05, 0.12)
            mid = (xc + side * Ls * 0.5, yy - lift)
            tip = (xc + side * Ls, yy + droop)
            lw = max(1, int(round(max(0.8 * ss, h * 0.004 * (0.4 + prof)))))
            d.line([(xc, yy), mid, tip], fill=255, width=lw)
            k = int(np.clip(Ls / tuft * 1.3, 1, 140))
            for j in range(k):
                f = (j + rng.uniform(0.2, 1.0)) / k
                # Point on the curved limb.
                bx = xc + side * Ls * f
                by = (yy * (1 - f) ** 2 + 2 * (1 - f) * f * (yy - lift) + f * f * (yy + droop))
                s = tuft * rng.uniform(0.6, 1.4) * (1.1 - 0.4 * f)
                hang = s * rng.uniform(1.4, 3.2)
                d.polygon([(bx - s, by - s * 0.4), (bx + s, by - s * 0.3),
                           (bx + side * s * 0.6 + rng.uniform(-s, s) * 0.5, by + hang)], fill=255)
                if rng.random() < 0.5:
                    d.polygon([(bx - s * 0.7, by), (bx + s * 0.7, by),
                               (bx + side * s, by - s * rng.uniform(0.8, 1.6))], fill=255)
    # A spire of needles at the very top.
    d.polygon([(x - tuft * 0.8, top + h * 0.06), (x + lean * 0.0, top - h * 0.01), (x + tuft * 0.8, top + h * 0.06)], fill=255)


def undergrowth(d, xs, ys, size, rng, ss=1):
    """Ferns, grass and seedlings along a ground line: clusters of thin blades."""
    for x, y in zip(xs, ys):
        k = rng.integers(3, 9)
        for _ in range(k):
            hgt = size * rng.uniform(0.3, 1.2)
            bx = x + rng.uniform(-size, size)
            w = max(0.7 * ss, hgt * rng.uniform(0.04, 0.09))
            lean = rng.uniform(-0.5, 0.5) * hgt
            d.polygon([(bx - w, y + w), (bx + w, y + w), (bx + lean, y - hgt)], fill=255)


def build(seed=41, quality=1.0):
    hfov = 50.0
    horizon = 0.7
    cam_h = 1.7
    depths = [520, 400, 310, 240, 185, 145, 112, 88, 69, 54, 42, 33, 26]
    gn = Noise(seed)

    def ground(xw, depth):
        # The forest floor rises gently away from us, with some swells.
        return -cam_h + depth * 0.03 + fbm(gn, xw / F32(60), F32(depth / 40.0), 3) * F32(2 + depth * 0.02)

    def make_draw(depth, idx, trees=True, trunks=()):
        def draw(d, W, H, ss):
            f = (W / 2) / math.tan(math.radians(hfov) / 2)
            cx, cy = W / 2, horizon * H
            half = (W / 2) / f * depth * 1.15
            xs = np.linspace(-half, half, 400).astype(F32)
            gy = cy - f * ground(xs, depth) / depth
            px = cx + f * xs / depth
            d.polygon([(float(px[0]), H)] + list(zip(px.tolist(), gy.tolist())) + [(float(px[-1]), H)], fill=255)
            rng = np.random.default_rng(seed * 100 + idx)
            spacing = 4.5 + depth * 0.01
            n = int(2 * half / spacing) if trees else 0
            tx = np.sort(rng.uniform(-half, half, n))
            for x in tx:
                th = rng.uniform(16, 34)
                sx = cx + f * x / depth
                sy = cy - f * float(ground(np.array([x], F32), depth)[0]) / depth + f * 0.3 / depth
                bare = rng.uniform(0.15, 0.45) if depth < 120 else rng.uniform(0.05, 0.2)
                fir(d, sx, sy, f * th / depth, rng, bare=bare, ss=ss)
            # Undergrowth hides where the trunks meet the ground.
            bx = np.linspace(-half, half, int(2 * half / 0.35))
            by = cy - f * ground(bx.astype(F32), depth) / depth
            undergrowth(d, cx + f * bx / depth, by, f * (0.6 if trees else 0.8) / depth, rng, ss)
            for fx_, wid in trunks:
                # A big trunk close to the camera, framing the shot.
                x0 = fx_ * W
                d.polygon([(x0 - wid * W, H), (x0 - wid * W * 0.8, 0), (x0 + wid * W * 0.8, 0), (x0 + wid * W, H)], fill=255)
        return draw

    tree = np.array([0.010, 0.020, 0.012], F32)
    density = 0.0085
    cn = Noise(seed + 7)

    def haze_for(depth):
        # Ground pixels in front of a layer's trees are nearer than the layer: use the
        # distance at which the ground is seen in that row.
        def fog(W, H):
            f = (W / 2) / math.tan(math.radians(hfov) / 2)
            y = np.arange(H, dtype=F32) + F32(0.5) - F32(horizon * H)
            dg = np.where(y > 0, F32(f * cam_h) / np.maximum(y, F32(1e-3)), F32(1e9))
            d = np.minimum(F32(depth), dg)
            return np.broadcast_to((1 - np.exp(-F32(density) * d))[:, None], (H, W))
        return fog

    def tree_color(W, H):
        h, w = max(8, H // 16), max(8, W // 16)
        yy, xx = np.mgrid[0:h, 0:w].astype(F32)
        nz = fbm(cn, xx / F32(w / 6), yy / F32(w / 6), 4)
        from PIL import Image as _I
        big = np.asarray(_I.fromarray(nz, mode="F").resize((W, H), _I.BILINEAR))
        moss = np.array([0.02, 0.03, 0.012], F32)
        return tree + (moss - tree) * np.clip(0.5 + big, 0, 1)[..., None]

    def background(W, H):
        g = vertical_gradient(H, W, [(0.0, (0.42, 0.47, 0.52)), (0.45, (0.78, 0.78, 0.76)), (0.7, (0.86, 0.84, 0.8)), (1.0, (0.7, 0.7, 0.68))])
        g = g + glow(H, W, 0.27, 0.2, 0.12, (2.2, 1.8, 1.25), 1.6) + glow(H, W, 0.27, 0.2, 0.02, (12, 10, 7), 2.0)
        return g

    def fog_color(W, H):
        g = vertical_gradient(H, W, [(0.0, (0.5, 0.54, 0.58)), (0.5, (0.8, 0.79, 0.76)), (1.0, (0.62, 0.62, 0.6))])
        return g + glow(H, W, 0.27, 0.2, 0.25, (0.7, 0.55, 0.35), 1.5)

    layers = [Layer(d, make_draw(d, i), tree_color, fog=haze_for(d)) for i, d in enumerate(depths)]
    # Ground cover close to the camera, soft with depth of field, and one near trunk.
    layers.append(Layer(15.0, make_draw(15.0, 50, trees=False), tree_color, fog=haze_for(15.0)))
    layers.append(Layer(7.0, make_draw(7.0, 51, trees=False, trunks=((0.93, 0.05),)), tree_color, fog=haze_for(7.0)))
    return LayeredScene(
        "forest-fog",
        background,
        layers,
        fog_color=fog_color,
        fog_density=density,
        dof=dict(focus=90.0, k=0.06),
        rays=dict(x=0.27, y=0.2, strength=0.4, decay=0.985, length=0.95, color=(1.0, 0.88, 0.7)),
        grade=dict(exposure=0.95, contrast=1.08, saturation=0.95, vignette=0.35, bloom=0.05,
                   shadows=(0.0, 0.006, 0.012)),
    )
