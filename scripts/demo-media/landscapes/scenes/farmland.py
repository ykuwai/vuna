"""Rolling farmland at sunset: a patchwork of wheat, pasture and ploughed fields,
hedgerows and lone trees throwing long shadows across the slopes."""

import math

import numpy as np

from ..atmosphere import Atmosphere
from ..compose import Scene
from ..noise import F32, Noise, fbm, smoothstep
from ..render import Terrain
from ..sky import CloudLayer, HeightFog
from ..terrain import cached, grid
from . import materials as M

VERSION = 3
X0, X1, Z0, Z1 = -7000, 7000, -500, 15000
FIELD = 210.0  # typical field size in metres

CROPS = np.array([
    [0.42, 0.34, 0.12],  # ripe wheat
    [0.12, 0.17, 0.05],  # pasture
    [0.17, 0.12, 0.08],  # ploughed soil
    [0.30, 0.27, 0.12],  # stubble
    [0.09, 0.14, 0.04],  # young crop
    [0.36, 0.33, 0.08],  # barley
    [0.14, 0.19, 0.06],  # meadow
], np.float32)


def heights(seed, cell):
    n = Noise(seed)
    X, Z = grid(X0, X1, Z0, Z1, cell)
    u, v = X / F32(2500), Z / F32(2500)
    h = fbm(n, u + 0.3, v + 2.2, 6) * F32(70) + fbm(n, u * 0.3, v * 0.3, 3) * F32(90)
    # A rise to stand on, near the camera.
    h = h + smoothstep(900, 0, np.hypot(X, Z + 250)) * F32(60)
    return h.astype(F32) + F32(120)


def fields(fn, X, Z):
    """Field id (0..1), distance to the nearest field border (m), and a direction per
    field for the plough lines."""
    wx = X + fbm(fn, X / F32(900), Z / F32(900), 3) * F32(90)
    wz = Z + fbm(fn, X / F32(900) + 5, Z / F32(900), 3) * F32(90)
    d1, _, _, fid, d2 = fn.cells(wx / F32(FIELD), wz / F32(FIELD), jitter=0.75)
    border = (d2 - d1) * F32(FIELD) * F32(0.5)
    return fid, border


def build(seed=91, quality=1.0):
    cell = 6.0 if quality < 0.6 else 4.0
    h = cached(f"farm-{VERSION}-{seed}-{cell}", lambda: heights(seed, cell))
    fn = Noise(seed + 1)
    tn = Noise(seed + 2)
    dn = Noise(seed + 3)

    def trees_at(X, Z, fp, base, h=8.0):
        fid, border = fields(fn, X, Z)
        # Hedgerows along most borders (with gaps), plus a few lone trees in fields.
        gap = smoothstep(-0.2, 0.15, fbm(tn, X / F32(120), Z / F32(120), 3))
        hedge = smoothstep(7.0, 2.5, border) * gap
        lone = smoothstep(0.62, 0.66, fbm(tn, X / F32(70) + 3, Z / F32(70), 3)) * 0.6
        woods = smoothstep(0.38, 0.5, fbm(tn, X / F32(900) + 7, Z / F32(900), 4))
        mask = np.clip(hedge + lone + woods, 0, 1)
        # Keep the hilltop we stand on open.
        mask = mask * smoothstep(60, 120, np.hypot(X, Z))
        return M.canopy(tn, X, Z, fp, base, top=9999, h=h, cell=9.0, mask=mask, broad=True), mask

    def detail(X, Z, fp, base):
        fid, border = fields(fn, X, Z)
        ang = fid * F32(2 * math.pi)
        q = (X * np.cos(ang) + Z * np.sin(ang)) / F32(1.6)
        furrow = np.sin(q) * F32(0.08) * smoothstep(0.5, 0.15, fp) * (np.abs(fid - 0.33) < 0.12)
        swell = fbm(dn, X / F32(40), Z / F32(40), 4, footprint=fp / F32(40)) * F32(0.6)
        tr, _ = trees_at(X, Z, fp, base, h=2.5)
        return furrow + swell + tr

    t = Terrain(h, X0, Z0, cell, detail=detail)
    atm = Atmosphere(sun_elev=4.0, sun_azim=72, turbidity=2.4, mie_h=1400, sun_e=24, multi=0.4)
    # Hedges and trees cast the long shadows: bake them into the grid used for shadows.
    Xg, Zg = grid(X0, X1, Z0, Z1, cell)
    tr, _ = trees_at(Xg, Zg, np.full_like(Xg, cell * 0.5), t.grid)
    ground = t.grid
    t.grid = ground + tr * F32(0.9)
    t.bake_shadow(atm.sun, max_dist=3000, steps=90, soft=0.01)
    t.grid = ground
    del Xg, Zg, tr
    t.bake_ao(radii=(8.0, 40.0, 200.0), strength=(0.6, 0.5, 0.4))
    mn = Noise(seed + 4)

    def material(c):
        fid, border = fields(fn, c.X, c.Z)
        k = np.minimum((fid * len(CROPS)).astype(int), len(CROPS) - 1)
        col = CROPS[k]
        n1 = fbm(mn, c.X / F32(35), c.Z / F32(35), 4, footprint=c.fp / F32(35))
        col = col * (0.85 + 0.3 * np.clip(0.5 + n1, 0, 1))[:, None]
        # Field margins: a strip of rough grass.
        col = M.mix(col, (0.11, 0.13, 0.05), smoothstep(5, 2, border))
        tr, mask = trees_at(c.X, c.Z, c.fp, c.h, h=2.5)
        leaf = fbm(mn, c.X / F32(2.5) + 9, c.Z / F32(2.5), 4, footprint=c.fp / F32(2.5))
        treecol = M.mix((0.03, 0.05, 0.018), (0.075, 0.085, 0.03), np.clip(0.5 + n1 * 0.6 + leaf * 0.8, 0, 1))
        # Crowns: lighter on top, darker towards their edges, like a ball of leaves.
        crown = smoothstep(0.15, 0.9, tr / F32(2.5))
        col = M.mix(col, treecol * (0.55 + 0.6 * crown)[:, None], smoothstep(0.05, 0.4, tr / F32(2.5)))
        c["amb_vis"] = 1 - 0.35 * smoothstep(0.05, 0.4, tr / F32(2.5)) * (1 - crown)
        return col

    sc = Scene(
        "farmland",
        atm,
        hfov=54,
        horizon=0.4,
        cam_pos=(0.0, 0.0, 0.0),
        yaw=18,
        terrain=t,
        material=material,
        z_near=3,
        z_far=30000,
        steps=3000,
        clouds=[
            CloudLayer(seed + 5, alt=2400, scale=4500, coverage=0.36, softness=0.3, density=0.9,
                       kind="cumulus", warp=0.35, ambient=1.1, absorb=2.2, offset=(3000, 9000)),
        ],
        fogs=[
            HeightFog(seed + 6, base=60, density=0.0004, falloff=80.0, noise_scale=1500,
                      noise_amount=0.4, max_dist=15000, g=0.7, ambient=1.0, samples=10),
        ],
        grade=dict(exposure=1.35, contrast=1.08, saturation=1.1, vignette=0.32, bloom=0.04),
    )
    g = float(t.height(np.array([0.0], F32), np.array([0.0], F32), np.array([0.01], F32))[0])
    sc.cam_pos = (0.0, g + 55.0, 0.0)
    return sc
