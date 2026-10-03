"""A volcanic island in a deep blue sea on a bright day: green lower slopes, bare dark
ash and lava ridges higher up, a cap of cloud at the summit and surf on the shore."""

import math

import numpy as np

from ..atmosphere import Atmosphere
from ..compose import Scene, Water
from ..noise import F32, Noise, fbm, ridged, smoothstep
from ..render import Terrain
from ..sky import CloudLayer, HeightFog
from ..terrain import cached, eroded_terrain, grid
from . import materials as M

VERSION = 3
X0, X1, Z0, Z1 = -20000, 20000, -2000, 40000
PEAK = (1500.0, 13000.0)


def heights(seed, cell):
    n = Noise(seed)
    X, Z = grid(X0, X1, Z0, Z1, cell)
    px, pz = PEAK
    ang = np.arctan2(Z - pz, X - px)
    r = np.hypot(X - px, (Z - pz) * 1.1)
    # Radial ridges (old lava flows) and an uneven skirt.
    rad = r * (1 + 0.12 * fbm(n, np.cos(ang) * 2 + 3, np.sin(ang) * 2, 4)) + fbm(n, X / F32(3000), Z / F32(3000), 4) * F32(600)
    cone = F32(2300) * np.clip(1 - rad / F32(8000), 0, 1) ** 1.8
    flows = ridged(n, ang * F32(3.0), r / F32(2500), 5) / F32(1.8)
    cone = cone * (0.95 + 0.08 * flows)
    # The crater.
    crater = smoothstep(520, 150, r) * F32(260)
    rim = smoothstep(0, 450, r) * smoothstep(900, 450, r) * F32(60)
    h = cone - crater + rim
    # A second, older and lower shield to the left.
    r2 = np.hypot(X - (px - 6500), Z - (pz + 2500))
    shield = np.clip(1 - r2 / F32(5200), 0, 1)
    h = np.maximum(h, F32(650) * shield ** 1.3 + fbm(n, X / F32(1500), Z / F32(1500), 4) * F32(60) * np.sqrt(shield))
    # The sea floor.
    land = np.maximum(h, 0)
    sea = F32(-40) - smoothstep(6000, 10000, rad) * F32(300)
    return np.where(h > 2, land + F32(3), sea + h * 0.5).astype(F32)


def build(seed=101, quality=1.0):
    cell = 40.0 if quality < 0.6 else 25.0
    h = cached(f"volcano-{VERSION}-{seed}-{cell}",
               lambda: eroded_terrain(lambda c: heights(seed, c), 60.0, cell, seed, 0.8, 0.2))
    dn = Noise(seed + 1)
    tn = Noise(seed + 2)

    def detail(X, Z, fp, base):
        d = fbm(dn, X / F32(250), Z / F32(250), 6, footprint=fp / F32(250)) * F32(10)
        veg = M.canopy(tn, X, Z, fp, base, top=700, h=12, cell=8.0, low=8, density=0.8, broad=True)
        return d + veg

    t = Terrain(h, X0, Z0, cell, detail=detail)
    atm = Atmosphere(sun_elev=38, sun_azim=-50, turbidity=1.6, sun_e=24, multi=0.3)
    t.bake_shadow(atm.sun, max_dist=15000, steps=60, soft=0.04)
    t.bake_ao()
    mn = Noise(seed + 3)

    def material(c):
        n1 = fbm(mn, c.X / F32(400), c.Z / F32(400), 5, footprint=c.fp / F32(400))
        n2 = fbm(mn, c.X / F32(40) + 3, c.Z / F32(40), 4, footprint=c.fp / F32(40))
        ash = M.mix((0.05, 0.045, 0.045), (0.16, 0.13, 0.11), np.clip(0.5 + n1 * 0.8 + n2 * 0.4, 0, 1))
        green = M.mix((0.04, 0.08, 0.025), (0.09, 0.13, 0.04), np.clip(0.5 + n2, 0, 1))
        veg = smoothstep(900, 500, c.h + n1 * 250) * smoothstep(0.55, 0.8, c.ny)
        col = M.mix(ash, green, veg)
        beach = smoothstep(9, 4, c.h)
        return M.mix(col, (0.06, 0.055, 0.05), beach)

    wn = Noise(seed + 4)

    def ripple(X, Z, fp):
        # Wind waves: a few long swells plus choppy short waves, fading with distance.
        a = math.radians(25)
        q = (X * F32(math.cos(a)) + Z * F32(math.sin(a)))
        sw = np.cos(q / F32(7.0) + fbm(wn, X / F32(60), Z / F32(60), 3) * F32(4)) * F32(0.015)
        sx = fbm(wn, X / F32(1.6), Z / F32(2.6), 6, footprint=fp / F32(1.6)) * F32(0.035)
        sz = fbm(wn, X / F32(1.6) + 17, Z / F32(2.6), 6, footprint=fp / F32(1.6)) * F32(0.035) + sw
        far = smoothstep(4.0, 0.4, fp)
        return sx * (0.35 + 0.65 * far), sz * (0.35 + 0.65 * far)

    fo = Noise(seed + 5)

    def foam(X, Z, depth, fp):
        streak = fbm(fo, X / F32(40), Z / F32(40), 4, footprint=fp / F32(40))
        return smoothstep(25.0, 2.0, depth) * np.clip(0.4 + 0.8 * streak, 0, 1) * 0.8

    sc = Scene(
        "volcano",
        atm,
        hfov=50,
        horizon=0.56,
        cam_pos=(0.0, 18.0, 0.0),
        yaw=4,
        terrain=t,
        material=material,
        z_near=10,
        z_far=60000,
        water=Water(0.0, color=(0.006, 0.03, 0.06), ripple=ripple, blur=1.0, foam=foam, foam_albedo=0.7,
                    glint=0.6, glint_rough=0.15),
        clouds=[
            CloudLayer(seed + 6, alt=1500, scale=2600, coverage=0.3, softness=0.25, density=1.2,
                       kind="cumulus", warp=0.35, ambient=1.3, absorb=2.6, offset=(500, 2000)),
            CloudLayer(seed + 7, alt=8000, scale=15000, coverage=0.3, softness=0.45, density=0.4,
                       kind="cirrus", stretch=(1.5, 1.0), ambient=1.0, absorb=0.6, max_alpha=0.45),
        ],
        fogs=[
            # A cap of cloud hanging on the summit, drifting off downwind.
            HeightFog(seed + 8, base=2000, density=0.003, falloff=300.0, noise_scale=900,
                      noise_amount=0.9, max_dist=60000, g=0.55, ambient=1.4, samples=24,
                      region=(PEAK[0] + 700, PEAK[1] - 300, 1300), use_shadow=False),
        ],
        grade=dict(exposure=0.75, contrast=1.08, saturation=1.1, vignette=0.28, bloom=0.03),
    )
    return sc
