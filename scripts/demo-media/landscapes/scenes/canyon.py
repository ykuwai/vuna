"""A desert canyon at sunset seen from the rim: layered red rock stepping down in
cliffs and slopes, buttes standing in the gorge, deep blue shadow below the light."""

import numpy as np

from ..atmosphere import Atmosphere
from ..compose import Scene
from ..noise import F32, Noise, fbm, ridged, smoothstep
from ..render import Terrain
from ..sky import CloudLayer
from ..terrain import cached, eroded_terrain, grid

VERSION = 5
X0, X1, Z0, Z1 = -14000, 14000, -1000, 32000
RIM = 2100.0

# Rock beds from the top down: (thickness m, hardness 0..1, colour).
BEDS = [
    (90, 0.9, (0.60, 0.43, 0.29)),
    (110, 0.4, (0.50, 0.27, 0.15)),
    (160, 0.95, (0.62, 0.36, 0.20)),
    (140, 0.3, (0.48, 0.25, 0.15)),
    (220, 0.9, (0.58, 0.30, 0.17)),
    (120, 0.35, (0.44, 0.30, 0.22)),
    (200, 0.85, (0.40, 0.25, 0.18)),
    (300, 0.5, (0.36, 0.20, 0.13)),
]


def bed_tables():
    tops = []
    z = RIM
    for th, hard, col in BEDS:
        tops.append((z, th, hard, col))
        z -= th
    return tops


def terrace(h, n, X, Z):
    """Hard beds stand as cliffs, soft beds weather into slopes."""
    out = h.copy()
    jitter = fbm(n, X / F32(3000), Z / F32(3000), 3) * F32(25)
    hh = h + jitter
    for top, th, hard, _ in bed_tables():
        bottom = top - th
        inside = (hh <= top) & (hh > bottom)
        f = (top - hh) / F32(th)  # 0 at the top of the bed, 1 at its bottom
        # Hard beds: most of the drop happens at the top edge (a cliff), then a bench.
        k = F32(0.06 + 0.3 * (1 - hard))
        prof = np.where(f < k, f / k * 0.85, 0.85 + (f - k) / (1 - k) * 0.15) if hard > 0.6 else f
        out = np.where(inside, top - prof * F32(th) - jitter, out)
    return out


def gorge_x(n, Z):
    return F32(1500) * np.sin(Z / F32(6000) + F32(1.0)) + F32(600) * fbm(n, Z / F32(4500), F32(1.0), 3)


def heights(seed, cell):
    n = Noise(seed)
    X, Z = grid(X0, X1, Z0, Z1, cell)
    u, v = X / F32(9000), Z / F32(9000)
    # The gorge: a dendritic network cut into the plateau.
    main = np.abs(X - gorge_x(n, Z))
    side = ridged(n, u * 2.2 + 3, v * 2.2 + 1, 5) / F32(1.8)
    rim = F32(3000) + fbm(n, u * 4, v * 4 + 3, 4) * F32(500)
    depth = np.clip((rim - main) / rim, 0, 1) ** 0.55 * F32(1250)
    depth = depth + side * F32(350) * smoothstep(rim + 1500, rim - 200, main) * smoothstep(0, 400, rim - main + 300)
    h = F32(RIM) - depth * (0.75 + 0.35 * np.clip(fbm(n, u * 3, v * 3, 4) + 0.5, 0, 1))
    h = np.maximum(h, F32(RIM - 1290))
    # Buttes left standing in the gorge.
    for bx, bz, br in ((800, 6000, 500), (2200, 9500, 650), (400, 14000, 800), (1900, 3300, 380)):
        r = np.hypot(X - bx, Z - bz) + fbm(n, X / F32(400), Z / F32(400), 3) * F32(br * 0.4)
        h = np.maximum(h, F32(RIM - 120) - smoothstep(br * 0.7, br * 1.4, r) * F32(1300))
    # Stand on a point of the rim, just above the drop.
    return h.astype(F32)


def build(seed=131, quality=1.0):
    cell = 30.0 if quality < 0.6 else 20.0
    n = Noise(seed)

    def make():
        # Erode first, then cut the beds: the strata then follow the contours of the
        # eroded ground, cliffs and benches wrapping round every side canyon.
        h = eroded_terrain(lambda c: heights(seed, c), 60.0, cell, seed, 0.6, 0.2)
        X, Z = grid(X0, X1, Z0, Z1, cell)
        return terrace(h, n, X, Z)

    h = cached(f"canyon-{VERSION}-{seed}-{cell}", make)
    dn = Noise(seed + 1)

    def detail(X, Z, fp, base):
        nys = t.sample(t.nys, X, Z)
        steep = smoothstep(0.85, 0.45, nys)
        rough = fbm(dn, X / F32(150), Z / F32(150), 6, footprint=fp / F32(150)) * F32(6)
        crag = ridged(dn, X / F32(40), Z / F32(40), 5, footprint=fp / F32(40)) * F32(5) * steep
        return rough + crag

    t = Terrain(h, X0, Z0, cell, detail=detail)
    atm = Atmosphere(sun_elev=14.0, sun_azim=-35, turbidity=1.5, mie_h=1500, sun_e=24, multi=0.4)
    t.bake_shadow(atm.sun, max_dist=25000, steps=80, soft=0.02)
    t.bake_ao(radii=(40.0, 160.0, 600.0))
    mn = Noise(seed + 2)
    tops = bed_tables()

    def material(c):
        hh = c.h + fbm(mn, c.X / F32(3000), c.Z / F32(3000), 3) * F32(25)
        col = np.tile(np.array(BEDS[-1][2], F32), (len(hh), 1))
        for top, th, hard, cc in tops:
            m = (hh <= top) & (hh > top - th)
            col[m] = cc
        n1 = fbm(mn, c.X / F32(60), c.Z / F32(60), 4, footprint=c.fp / F32(60))
        streak = fbm(mn, c.X / F32(15), c.h / F32(3), 3, footprint=c.fp / F32(15))
        col = col * (0.8 + 0.25 * np.clip(0.5 + n1 + streak * 0.5, 0, 1))[:, None]
        # Desert scrub on the benches.
        scrub = smoothstep(0.85, 0.95, c.ny) * np.clip(0.4 + n1, 0, 1)
        return col * (1 - 0.2 * scrub)[:, None]

    sc = Scene(
        "canyon",
        atm,
        hfov=52,
        horizon=0.36,
        cam_pos=(0.0, 0.0, 0.0),
        yaw=50,
        terrain=t,
        material=material,
        z_near=4,
        z_far=60000,
        steps=3000,
        clouds=[
            CloudLayer(seed + 3, alt=4500, scale=5000, coverage=0.3, softness=0.35, density=0.7,
                       kind="altocumulus", warp=0.4, ambient=1.1, absorb=1.8, offset=(1000, 6000)),
        ],
        grade=dict(exposure=1.0, contrast=1.12, saturation=1.2, vignette=0.32, bloom=0.04),
    )
    # On the rim, a little back from the drop, looking across the gorge.
    xs = np.linspace(-8000, 1500, 1901).astype(F32)
    hs = t.height(xs, np.zeros_like(xs), np.full_like(xs, 0.1))
    drop = np.nonzero(hs < RIM - 400)[0]
    i = int(drop[0]) if len(drop) else 1000
    j = i - int(np.argmax(hs[:i][::-1] > RIM - 40))  # last point still on the rim
    cx = float(xs[max(j - 6, 0)])
    # Stand high enough that no rock within 150 m blocks the view.
    lx, lz = np.meshgrid(np.linspace(-150, 150, 61), np.linspace(-150, 150, 61))
    lx = (lx.ravel() + cx).astype(F32)
    lz = lz.ravel().astype(F32)
    top = float(np.max(t.height(lx, lz, np.full_like(lx, 0.05))))
    sc.cam_pos = (cx, top + 3.0, 0.0)
    return sc
