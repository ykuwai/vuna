"""A fjord on a clear summer day: sheer walls dropping into calm, dark water, snow
lingering on the plateau above, a few fair-weather clouds."""

import numpy as np

from ..atmosphere import Atmosphere
from ..compose import Scene, Water
from ..noise import F32, Noise, fbm, smoothstep
from ..render import Terrain
from ..sky import CloudLayer
from ..terrain import cached, eroded_terrain, grid
from . import materials as M

VERSION = 2
X0, X1, Z0, Z1 = -16000, 16000, -1500, 45000


def fjord_x(Z):
    return F32(900) * np.sin(Z / F32(5200) + F32(0.4)) - F32(500) * np.sin(Z / F32(2300)) + Z * F32(-0.05)


def heights(seed, cell):
    n = Noise(seed)
    X, Z = grid(X0, X1, Z0, Z1, cell)
    u, v = X / F32(8000), Z / F32(8000)
    d = np.abs(X - fjord_x(Z)) + fbm(n, u * 3, v * 3, 4) * F32(250)
    width = F32(700) + Z * F32(0.01)
    # A glacial U: flat-ish bottom under water, near-vertical walls, plateau above.
    t = np.clip((d - width) / F32(1700), 0, 1)
    wall = (1 - (1 - t) ** 2.2)
    plateau = F32(1050) + fbm(n, u + 4, v + 1, 7) * F32(380) + np.clip(fbm(n, u * 0.5, v * 0.5, 3), 0, 1) * F32(500)
    floor = F32(-180) * smoothstep(width * 1.2, 0, d)
    h = floor + wall * (plateau + F32(40))
    return h.astype(F32)


def build(seed=121, quality=1.0):
    cell = 30.0 if quality < 0.6 else 20.0
    h = cached(f"fjord-{VERSION}-{seed}-{cell}",
               lambda: eroded_terrain(lambda c: heights(seed, c), 60.0, cell, seed, 2.5, 0.5,
                                      keep_below=0.0))
    dn = Noise(seed + 1)
    tn = Noise(seed + 2)

    def detail(X, Z, fp, base):
        nys = t.sample(t.nys, X, Z)
        steep = smoothstep(0.85, 0.5, nys) * smoothstep(5, 60, base)
        d = fbm(dn, X / F32(220), Z / F32(220), 6, footprint=fp / F32(220)) * F32(8)
        trees = M.canopy(tn, X, Z, fp, base, top=420, h=12, cell=7.0, low=3, density=0.8,
                         mask=smoothstep(0.82, 0.92, nys))
        return d + M.rock_detail(dn, X, Z, fp, base, steep, layer=24.0, amount=0.9) + trees

    t = Terrain(h, X0, Z0, cell, detail=detail)
    atm = Atmosphere(sun_elev=26, sun_azim=-35, turbidity=1.4, sun_e=24, multi=0.3)
    t.bake_shadow(atm.sun, max_dist=20000, steps=70, soft=0.03)
    t.bake_ao()
    rock_mat = M.alpine(Noise(seed + 3), treeline=450, snowline=1300, meadow=2)
    gn = Noise(seed + 7)

    def mat(c):
        col = rock_mat(c)
        # Summer green wherever the slope lets soil and plants hold on.
        g = fbm(gn, c.X / F32(250), c.Z / F32(250), 4, footprint=c.fp / F32(250))
        veg = smoothstep(0.42, 0.62, c.ny + g * 0.12) * smoothstep(1250, 900, c.h + g * 150) * (1 - c.snow)
        green = M.mix((0.035, 0.06, 0.02), (0.09, 0.12, 0.04), np.clip(0.5 + g, 0, 1))
        return M.mix(col, green, veg * 0.9)

    rn = Noise(seed + 4)

    def ripple(X, Z, fp):
        calm = smoothstep(-0.3, 0.3, fbm(rn, X / F32(500), Z / F32(1500), 3))
        a = F32(0.002) + F32(0.012) * calm
        sx = fbm(rn, X / F32(5), Z / F32(12), 4, footprint=fp / F32(5)) * a
        sz = fbm(rn, X / F32(5) + 41, Z / F32(12) + 3, 4, footprint=fp / F32(5)) * a
        return sx, sz

    sc = Scene(
        "fjord",
        atm,
        hfov=60,
        horizon=0.52,
        cam_pos=(0.0, 0.0, 0.0),
        yaw=-2,
        terrain=t,
        material=mat,
        z_near=10,
        z_far=70000,
        water=Water(0.0, color=(0.01, 0.03, 0.035), ripple=ripple, blur=0.8),
        clouds=[
            CloudLayer(seed + 5, alt=2300, scale=3200, coverage=0.3, softness=0.25, density=1.1,
                       kind="cumulus", warp=0.35, ambient=1.25, absorb=2.6, offset=(4000, 9000)),
        ],
        grade=dict(exposure=0.8, contrast=1.1, saturation=1.06, vignette=0.28, bloom=0.03),
    )
    # A boat in mid-fjord, a few metres above the water.
    sc.cam_pos = (float(fjord_x(np.array([0.0], F32))[0]), 6.0, 0.0)
    return sc
