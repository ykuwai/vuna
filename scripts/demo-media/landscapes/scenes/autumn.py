"""An autumn valley in the morning: slopes of beech and maple in orange, red and gold
with dark conifers between, a river winding along the flat valley floor, mist lifting
off it, and the first snow on the peaks beyond."""

import numpy as np

from ..atmosphere import Atmosphere
from ..compose import Scene, Water
from ..noise import F32, Noise, fbm, smoothstep
from ..render import Terrain
from ..sky import CloudLayer, HeightFog
from ..terrain import cached, eroded_terrain, grid, horn_peaks, smax
from . import materials as M

VERSION = 1
FLOOR = 520.0
X0, X1, Z0, Z1 = -14000, 14000, -1500, 36000

LEAVES = np.array([
    [0.40, 0.12, 0.02],  # orange
    [0.33, 0.05, 0.02],  # red
    [0.45, 0.28, 0.04],  # gold
    [0.30, 0.18, 0.04],  # ochre
    [0.06, 0.09, 0.03],  # still green
    [0.035, 0.055, 0.03],  # spruce
    [0.42, 0.20, 0.03],  # amber
], np.float32)


def river_x(Z):
    return F32(250) * np.sin(Z / F32(900)) + F32(140) * np.sin(Z / F32(370) + F32(1.3)) + Z * F32(0.04)


def heights(seed, cell):
    n = Noise(seed)
    X, Z = grid(X0, X1, Z0, Z1, cell)
    u, v = X / F32(7000), Z / F32(7000)
    xr = river_x(Z)
    d = np.abs(X - xr)
    # A flat floor some 700 m wide, then slopes rising to wooded ridges.
    width = F32(350) + F32(150) * fbm(n, Z / F32(4000), F32(2.0), 3)
    walls = smoothstep(0, 3200, d - width) ** 0.8 * (F32(650) + F32(500) * np.clip(fbm(n, u + 2, v + 1, 6) + 0.5, 0, 1.3))
    peaks = [(-3000, 22000, 2100, 7000), (5000, 26000, 2300, 7500), (12000, 20000, 1800, 6000),
             (-11000, 25000, 2000, 7000)]
    mts = horn_peaks(n, X, Z, peaks, arete=0.5, rough=50)
    h = np.maximum(smax(walls, mts, 200) - F32(50), 0)
    # The river channel.
    chan = smoothstep(26, 8, d) * F32(3.5)
    return (F32(FLOOR) + h - chan).astype(F32)


def build(seed=111, quality=1.0):
    cell = 30.0 if quality < 0.6 else 20.0
    h = cached(f"autumn-{VERSION}-{seed}-{cell}",
               lambda: eroded_terrain(lambda c: heights(seed, c), 60.0, cell, seed, 2.0, 0.4,
                                      keep_below=FLOOR - 0.5))
    dn = Noise(seed + 1)
    tn = Noise(seed + 2)
    cam_x = float(river_x(np.array([0.0], F32))[0]) - 1400

    def detail(X, Z, fp, base):
        d = fbm(dn, X / F32(200), Z / F32(200), 6, footprint=fp / F32(200)) * F32(6)
        flat = smoothstep(FLOOR + 4, FLOOR + 30, base)  # meadows on the valley floor
        clear = smoothstep(70, 160, np.hypot(X - F32(cam_x), Z))
        trees = M.canopy(tn, X, Z, fp, base, top=1500, h=10, cell=6.0, low=FLOOR + 3, density=0.95,
                         mask=flat * clear, broad=True)
        return d * smoothstep(FLOOR + 2, FLOOR + 15, base) + trees

    t = Terrain(h, X0, Z0, cell, detail=detail)
    atm = Atmosphere(sun_elev=11, sun_azim=-68, turbidity=1.8, mie_h=1300, sun_e=24, multi=0.35)
    t.bake_shadow(atm.sun, max_dist=20000, steps=70, soft=0.03)
    t.bake_ao()
    mn = Noise(seed + 3)
    rock_mat = M.alpine(Noise(seed + 4), treeline=1550, snowline=1900, meadow=0)

    def material(c):
        n1 = fbm(mn, c.X / F32(600), c.Z / F32(600), 4, footprint=c.fp / F32(600))
        # Colour per tree: sample the same cells the canopy uses.
        _, _, _, rid, _ = tn.cells(c.X / F32(6.0), c.Z / F32(6.0), jitter=0.9)
        # Trees of a kind grow in stands: the colour follows a patchy field, with a
        # little variation from tree to tree.
        patch = fbm(mn, c.X / F32(140) + 7, c.Z / F32(140), 4) * F32(1.6) + F32(0.5)
        pick = np.clip(patch + (rid - 0.5) * F32(0.25), 0, 0.999)
        k = np.minimum((pick * len(LEAVES)).astype(int), len(LEAVES) - 1)
        # Conifers are commoner higher up.
        k = np.where((c.h > 1150 + n1 * 200) & (rid < 0.55), 5, k)
        leaf = LEAVES[k] * (0.75 + 0.5 * ((rid * 7.1) % 1))[:, None]
        flat = smoothstep(FLOOR + 4, FLOOR + 30, c.h)
        clear = smoothstep(70, 160, np.hypot(c.X - F32(cam_x), c.Z))
        cano = M.canopy(tn, c.X, c.Z, c.fp, c.h, top=1500, h=10, cell=6.0, low=FLOOR + 3, density=0.95,
                        mask=flat * clear, broad=True)
        tree = smoothstep(1.0, 6.0, cano) * smoothstep(1500, 1350, c.h + n1 * 100)
        meadow = M.mix((0.12, 0.13, 0.05), (0.2, 0.16, 0.07), np.clip(0.5 + n1, 0, 1))
        col = M.mix(meadow, leaf, tree)
        high = smoothstep(1400, 1600, c.h + n1 * 150)
        return M.mix(col, rock_mat(c), high)

    sc = Scene(
        "autumn",
        atm,
        hfov=56,
        horizon=0.44,
        cam_pos=(0.0, 0.0, 0.0),
        yaw=16,
        terrain=t,
        material=material,
        z_near=5,
        z_far=60000,
        steps=3000,
        water=Water(FLOOR - 0.5, color=(0.02, 0.03, 0.03), ripple=None, blur=1.0),
        clouds=[
            CloudLayer(seed + 5, alt=3200, scale=4200, coverage=0.32, softness=0.3, density=0.9,
                       kind="cumulus", warp=0.35, ambient=1.2, absorb=2.2, offset=(2000, 8000)),
        ],
        fogs=[
            HeightFog(seed + 6, base=FLOOR, density=0.0035, falloff=45.0, noise_scale=500,
                      noise_amount=0.8, stretch=(1.0, 3.0), max_dist=30000, g=0.6, ambient=1.1,
                      samples=16),
        ],
        grade=dict(exposure=1.6, contrast=1.1, saturation=1.2, vignette=0.3, bloom=0.035),
    )
    # A lookout on the valley side, above the river.
    g = float(t.height(np.array([cam_x], F32), np.array([0.0], F32), np.array([0.01], F32))[0])
    sc.cam_pos = (cam_x, max(g, FLOOR) + 60.0, 0.0)
    return sc
