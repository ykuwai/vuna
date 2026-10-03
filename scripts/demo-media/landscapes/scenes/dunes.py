"""Sand dunes at golden hour: sinuous sharp crests, steep slip faces in shadow and wind
ripples on the sunlit windward slopes."""

import math

import numpy as np

from ..atmosphere import Atmosphere
from ..compose import Scene
from ..noise import F32, Noise, fbm, smoothstep
from ..render import Terrain
from ..terrain import cached, grid
from . import materials as M

VERSION = 5
X0, X1, Z0, Z1 = -9000, 9000, -200, 22000


def dune_field(n, X, Z, wl, height, wind_deg, crest=0.86, seed_off=0.0, warp=0.35):
    """Transverse dunes: a gentle windward ramp up to a sharp crest, then a steep slip
    face. Crest lines wander with a domain warp; crest height varies along them."""
    a = math.radians(wind_deg)
    along = X * F32(math.cos(a)) + Z * F32(math.sin(a))
    across = -X * F32(math.sin(a)) + Z * F32(math.cos(a))
    u = along / F32(wl)
    v = across / F32(wl)
    w = fbm(n, u * 0.35 + seed_off, v * 0.35 + 3.1 + seed_off, 4) * F32(warp * 3)
    w = w + fbm(n, v * 0.9 + 7.7 + seed_off, u * 0.2, 3) * F32(warp)
    p = u + w
    f = p - np.floor(p)
    ramp = (f / F32(crest)) ** F32(1.25)
    slip = 1 - (f - F32(crest)) / F32(1 - crest)
    prof = np.where(f < crest, ramp, slip)
    # Crests are sharp but not knife edges.
    amp = np.clip(0.6 + 0.7 * fbm(n, u * 0.25 + 11 + seed_off, v * 0.5 + seed_off, 3), 0.15, 1.3)
    return prof * amp * F32(height)


def heights(seed, cell):
    n = Noise(seed)
    X, Z = grid(X0, X1, Z0, Z1, cell)
    big = dune_field(n, X, Z, 950.0, 85.0, 12.0)
    small = dune_field(n, X, Z, 170.0, 8.0, 35.0, crest=0.8, seed_off=5.0, warp=0.5)
    h = big + small * (0.4 + 0.6 * smoothstep(10, 40, big)) + fbm(n, X / F32(3000), Z / F32(3000), 4) * F32(25)
    return h.astype(F32)


def build(seed=31, quality=1.0):
    cell = 6.0 if quality < 0.6 else 4.0
    h = cached(f"dunes-{VERSION}-{seed}-{cell}", lambda: heights(seed, cell))
    rn = Noise(seed + 1)

    def detail(X, Z, fp, base):
        # Wind ripples about 14 cm apart and a few millimetres deep, faded out where they
        # would be smaller than a pixel.
        a = math.radians(30)
        q = (X * F32(math.cos(a)) + Z * F32(math.sin(a))) * F32(2 * math.pi / 0.14)
        q = q + fbm(rn, X / F32(1.5), Z / F32(1.5), 3) * F32(3.0)
        # Asymmetric ripples: a gentle stoss side and a steeper lee side.
        ph = np.sin(q) + F32(0.35) * np.sin(F32(2) * q)
        rip = ph * F32(0.007) * smoothstep(0.03, 0.008, fp)
        undul = fbm(rn, X / F32(30), Z / F32(30), 4, footprint=fp / F32(30)) * F32(0.25)
        return rip + undul

    t = Terrain(h, X0, Z0, cell, detail=detail)
    atm = Atmosphere(sun_elev=6.0, sun_azim=-80, turbidity=2.6, mie_h=1500, sun_e=24, multi=0.3)
    t.bake_shadow(atm.sun, max_dist=1500, steps=90, soft=0.008)
    t.bake_ao(radii=(8.0, 40.0), strength=(0.6, 0.4))
    mn = Noise(seed + 2)

    def material(c):
        g = fbm(mn, c.X / F32(400), c.Z / F32(400), 3, footprint=c.fp / F32(400))
        col = M.mix((0.64, 0.41, 0.23), (0.70, 0.47, 0.27), np.clip(0.5 + g, 0, 1))
        return col

    # Stand on the highest crest near the origin.
    xs = np.linspace(-600, 600, 1201).astype(F32)
    zs = np.zeros_like(xs)
    hs = t.height(xs, zs, np.full_like(xs, 0.01))
    i = int(np.argmax(hs))
    cam_x, cam_h = float(xs[i]), float(hs[i]) + 1.7
    sc = Scene(
        "dunes",
        atm,
        hfov=52,
        horizon=0.40,
        cam_pos=(cam_x, cam_h, 0.0),
        yaw=0,
        terrain=t,
        material=material,
        z_near=1.0,
        z_far=40000,
        steps=3200,
        sun_disc=1.0,
        grade=dict(exposure=0.9, contrast=1.08, saturation=1.02, vignette=0.3, bloom=0.03),
    )
    return sc
