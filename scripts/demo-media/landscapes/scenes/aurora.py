"""Aurora over snowy hills on a winter night, mirrored in a still lake. The snow is lit
by the moon behind the camera and tinted by the aurora."""

import numpy as np

from ..atmosphere import Atmosphere
from ..compose import Scene, Water
from ..nightsky import Aurora, Stars, night_gradient
from ..noise import F32, Noise, fbm, smoothstep
from ..render import Terrain
from ..terrain import cached, eroded_terrain, grid, horn_peaks, smax
from . import materials as M

VERSION = 3
LAKE = 300.0
X0, X1, Z0, Z1 = -20000, 20000, -1500, 40000


def heights(seed, cell):
    n = Noise(seed)
    X, Z = grid(X0, X1, Z0, Z1, cell)
    u, v = X / F32(6000), Z / F32(6000)
    hills = np.clip(fbm(n, u + 1.3, v + 4.4, 7) * 0.6 + 0.45, 0, 1.2) ** 1.4 * F32(420)
    # The lake: a broad hollow in front of the camera.
    lake = smoothstep(3000, 1500, np.hypot((X - 300) * 0.5, Z - 1500) + fbm(n, u * 4, v * 4, 3) * F32(400))
    hills = hills * (1 - lake) + F32(-25) * lake
    peaks = [(-6000, 21000, 1100, 7000), (4000, 25000, 1300, 7500), (12000, 19000, 900, 6000),
             (-14000, 26000, 1200, 7000), (0, 33000, 1000, 8000)]
    mts = horn_peaks(n, X, Z, peaks, arete=0.45, rough=40)
    return F32(LAKE + 8) + smax(hills, mts, 80) - F32(20)


def build(seed=61, quality=1.0):
    cell = 30.0 if quality < 0.6 else 20.0
    h = cached(f"aurora-{VERSION}-{seed}-{cell}",
               lambda: eroded_terrain(lambda c: heights(seed, c), 60.0, cell, seed, 1.5, 0.3,
                                      keep_below=LAKE))
    dn = Noise(seed + 1)
    tn = Noise(seed + 2)

    def detail(X, Z, fp, base):
        d = fbm(dn, X / F32(180), Z / F32(180), 6, footprint=fp / F32(180)) * F32(6)
        # No trees right around the camera: we stand on an open shore.
        clear = smoothstep(250, 700, np.hypot(X, Z))
        trees = M.canopy(tn, X, Z, fp, base, top=650, h=13, cell=6.0, low=LAKE + 2, density=0.75,
                         mask=clear)
        return d + trees

    t = Terrain(h, X0, Z0, cell, detail=detail)
    # The "sun" here is the moon: same physics, a few hundred thousand times dimmer.
    atm = Atmosphere(sun_elev=14, sun_azim=-160, turbidity=1.2, sun_e=0.006, multi=0.3)
    t.bake_shadow(atm.sun, max_dist=15000, steps=60, soft=0.03)
    t.bake_ao()
    mn = Noise(seed + 3)

    def material(c):
        n1 = fbm(mn, c.X / F32(300), c.Z / F32(300), 4, footprint=c.fp / F32(300))
        snow = np.array([0.82, 0.86, 0.92], F32)
        rock = np.array([0.08, 0.08, 0.09], F32)
        tree = np.array([0.02, 0.03, 0.025], F32)
        # Trees: where the canopy lifts the surface above the bare ground.
        flat = smoothstep(0.45, 0.7, c.ny + n1 * 0.1)
        col = M.mix(rock, snow, flat)
        forest = smoothstep(650, 560, c.h + n1 * 60) * smoothstep(LAKE + 2, LAKE + 8, c.h)
        forest = forest * smoothstep(250, 700, np.hypot(c.X, c.Z))
        dens = smoothstep(-0.1, 0.4, fbm(tn, c.X / F32(500), c.Z / F32(500), 3))
        col = M.mix(col, tree, forest * dens * smoothstep(0.92, 0.75, c.ny) * 0.9)
        # The aurora lights the snow from the north with a faint green.
        c["emit"] = (np.array([0.0, 0.0004, 0.0002], F32)[None, :] * np.clip(-c.nz * 0.5 + 0.6, 0, 1)[:, None]
                     * col)
        return col

    aurora = Aurora(seed + 4, [
        dict(dist=300e3, amp=80e3, wavelength=170e3, phase=0.4, width=8e3, strength=1.0, ray=4000.0),
        dict(dist=470e3, amp=140e3, wavelength=240e3, phase=2.1, width=14e3, strength=0.5, ray=5000.0),
    ], brightness=0.008, samples=64)
    stars = Stars(seed + 5, count=45000, brightness=0.004)
    g0 = float(t.height(np.array([0.0], F32), np.array([0.0], F32), np.array([0.01], F32))[0])
    cam_y = max(LAKE + 2.5, g0 + 1.7)
    sc = Scene(
        "aurora",
        atm,
        hfov=72,
        horizon=0.55,
        cam_pos=(0.0, cam_y, 0.0),
        yaw=0,
        terrain=t,
        material=material,
        z_near=8,
        z_far=60000,
        water=Water(LAKE, color=(0.01, 0.012, 0.015), ripple=None, blur=0.4),
        sky_override=night_gradient((0.0004, 0.0006, 0.0013), (0.0010, 0.0013, 0.0020), (0.0001, 0.0004, 0.0002)),
        sky_extra=[stars, aurora],
        sun_disc=0.0,
        ambient=1.0,
        grade=dict(exposure=60.0, contrast=1.05, saturation=1.1, vignette=0.32, bloom=0.05,
                   grain=0.02),
    )
    return sc
