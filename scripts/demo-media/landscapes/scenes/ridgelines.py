"""Layered forested ridgelines at sunrise: each ridge further away is paler and bluer,
fog lies in the valleys and glows where the low sun shines through it."""

import numpy as np

from ..atmosphere import Atmosphere
from ..compose import Scene
from ..noise import F32, Noise, fbm, ridged, smoothstep
from ..render import Terrain
from ..sky import CloudLayer, HeightFog
from ..terrain import cached, eroded_terrain, grid
from . import materials as M

VERSION = 2
X0, X1, Z0, Z1 = -45000, 45000, -2000, 90000


def heights(seed, cell):
    n = Noise(seed)
    X, Z = grid(X0, X1, Z0, Z1, cell)
    u, v = X / F32(12000), Z / F32(12000)
    wx = fbm(n, u * 0.5 + 2.2, v * 0.5 + 7.1, 4)
    # Long ridges running across the view, wavy and broken up.
    period = F32(5200)
    phase = Z / period * F32(2 * np.pi) + wx * F32(2.2) + fbm(n, u * 1.5 + 4, v * 1.5, 3) * F32(1.2)
    crest = (0.5 + 0.5 * np.cos(phase)) ** 1.6
    along = np.clip(fbm(n, u * 1.2 + 9.3, v * 0.6 + 3.3, 5) * 0.8 + 0.6, 0.15, 1.2)
    rid = ridged(n, u * 2.5 + 1.1, v * 2.5 + 5.5, 6) / F32(1.8)
    h = F32(350) + crest * along * F32(650) + rid * F32(260) + fbm(n, u * 6, v * 6, 4) * F32(40)
    # The summit we stand on, falling away in front of the camera.
    d = np.hypot(X * 0.8, Z + 300)
    h = np.maximum(h, F32(1180) - d * F32(0.55) + fbm(n, u * 20, v * 20, 4) * F32(30))
    return h


def build(seed=21, quality=1.0):
    cell = 60.0 if quality < 0.6 else 40.0
    h = cached(f"ridges-{VERSION}-{seed}-{cell}",
               lambda: eroded_terrain(lambda c: heights(seed, c), 120.0, cell, seed, 1.5, 0.3))
    dn = Noise(seed + 1)
    tn = Noise(seed + 2)

    def detail(X, Z, fp, base):
        d = fbm(dn, X / F32(300), Z / F32(300), 6, footprint=fp / F32(300)) * F32(12)
        return d + M.canopy(tn, X, Z, fp, base, top=2000, h=22, cell=9.0, broad=True)

    t = Terrain(h, X0, Z0, cell, detail=detail)
    atm = Atmosphere(sun_elev=5.5, sun_azim=24, turbidity=1.3, mie_h=1400, mie_g=0.82, sun_e=24, multi=0.4)
    t.bake_shadow(atm.sun, max_dist=30000, steps=70, soft=0.03)
    t.bake_ao()
    mn = Noise(seed + 3)

    def material(c):
        g = fbm(mn, c.X / F32(800), c.Z / F32(800), 4, footprint=c.fp / F32(800))
        col = M.mix((0.03, 0.045, 0.025), (0.05, 0.06, 0.03), np.clip(0.5 + g, 0, 1))
        rock = smoothstep(0.75, 0.55, c.ny) * 0.5
        return M.mix(col, (0.12, 0.11, 0.1), rock)

    sc = Scene(
        "ridgelines",
        atm,
        hfov=24,
        horizon=0.40,
        cam_pos=(0.0, 1195.0, 0.0),
        yaw=0,
        terrain=t,
        material=material,
        z_near=15,
        z_far=95000,
        steps=2800,
        clouds=[] and [
            CloudLayer(seed + 4, alt=6500, scale=9000, coverage=0.3, softness=0.35, density=0.5,
                       kind="cirrus", stretch=(1.6, 1.0), ambient=1.0, absorb=0.6, max_alpha=0.35),
        ],
        fogs=[
            HeightFog(seed + 5, base=430, density=0.006, falloff=90.0, noise_scale=1500,
                      noise_amount=0.7, max_dist=60000, g=0.75, ambient=0.8, samples=30,
                      sun_scale=1.0),
        ],
        grade=dict(exposure=0.9, contrast=1.1, saturation=1.05, white_balance=(0.9, 1.0, 1.12), vignette=0.32, bloom=0.06),
    )
    return sc
