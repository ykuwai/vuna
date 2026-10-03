"""The Milky Way rising over a mountain lake on a moonless night. The core sits just
above the ridge, its dust lanes and star clouds mirrored in the still water."""

import numpy as np

from ..atmosphere import Atmosphere
from ..compose import Scene, Water
from ..nightsky import MilkyWay, Stars, night_gradient
from ..noise import F32, Noise, fbm, smoothstep
from ..render import Terrain
from ..terrain import cached, eroded_terrain, grid, horn_peaks, smax
from . import materials as M

VERSION = 2
LAKE = 1450.0
X0, X1, Z0, Z1 = -15000, 15000, -1000, 30000


def heights(seed, cell):
    n = Noise(seed)
    X, Z = grid(X0, X1, Z0, Z1, cell)
    u, v = X / F32(5000), Z / F32(5000)
    hills = np.clip(fbm(n, u + 1.3, v + 4.4, 7) * 0.6 + 0.5, 0, 1.3) * F32(260)
    lake = smoothstep(2600, 1200, np.hypot(X * 0.55, Z - 1300) + fbm(n, u * 4, v * 4, 3) * F32(400))
    hills = hills * (1 - lake) - F32(70) * lake
    peaks = [(-1500, 9000, 1500, 5200), (3500, 11000, 1200, 4500), (-6500, 12000, 1300, 5000),
             (8000, 14000, 1000, 5000)]
    mts = horn_peaks(n, X, Z, peaks, arete=0.5, rough=50)
    return F32(LAKE + 10) + smax(hills, mts, 80) - F32(20)


def build(seed=71, quality=1.0):
    cell = 30.0 if quality < 0.6 else 20.0
    h = cached(f"milkyway-{VERSION}-{seed}-{cell}",
               lambda: eroded_terrain(lambda c: heights(seed, c), 60.0, cell, seed, 2.0, 0.3,
                                      keep_below=LAKE))
    dn = Noise(seed + 1)
    tn = Noise(seed + 2)

    def detail(X, Z, fp, base):
        clear = smoothstep(200, 600, np.hypot(X, Z))
        return fbm(dn, X / F32(180), Z / F32(180), 6, footprint=fp / F32(180)) * F32(6) + \
            M.canopy(tn, X, Z, fp, base, top=2050, h=15, cell=7.0, low=LAKE + 2, density=0.7, mask=clear)

    t = Terrain(h, X0, Z0, cell, detail=detail)
    # Starlight and airglow only: a very faint "sun" well below the horizon is not
    # useful, so the ground gets a dim, cold ambient light instead.
    atm = Atmosphere(sun_elev=-30, sun_azim=0, turbidity=1.1, sun_e=0.0, multi=0.0)
    t.bake_ao()
    mn = Noise(seed + 3)

    def material(c):
        n1 = fbm(mn, c.X / F32(300), c.Z / F32(300), 4, footprint=c.fp / F32(300))
        rock = M.mix((0.07, 0.07, 0.075), (0.16, 0.16, 0.17), np.clip(0.5 + n1, 0, 1))
        snow = smoothstep(2500, 2700, c.h + n1 * 150) * smoothstep(0.55, 0.75, c.ny)
        return M.mix(rock, (0.7, 0.72, 0.78), snow)

    g = np.array([0.0, 0.0, 0.0])
    core = np.array([-0.12, 0.16, 1.0])
    core /= np.linalg.norm(core)
    up = np.array([0.25, 1.0, 0.3])
    pole = np.cross(core, up)
    mw = MilkyWay(seed + 4, pole=pole, center=core, brightness=0.0026, width=0.13)
    stars = Stars(seed + 5, count=80000, brightness=0.004, milky=mw)
    g0 = float(t.height(np.array([0.0], F32), np.array([0.0], F32), np.array([0.01], F32))[0])
    sc = Scene(
        "milky-way",
        atm,
        hfov=58,
        horizon=0.62,
        cam_pos=(0.0, max(LAKE + 1.8, g0 + 1.6), 0.0),
        yaw=0,
        terrain=t,
        material=material,
        z_near=6,
        z_far=50000,
        water=Water(LAKE, color=(0.01, 0.012, 0.015), ripple=None, blur=0.3),
        sky_override=night_gradient((0.00025, 0.00035, 0.0008), (0.0011, 0.0011, 0.0014),
                                    (0.00045, 0.0004, 0.00015), glow_alt=0.05),
        sky_extra=[stars, mw],
        sun_disc=0.0,
        ambient=1.0,
        ambient_tint=(1, 1, 1),
        grade=dict(exposure=90.0, contrast=1.08, saturation=1.05, vignette=0.38, bloom=0.04,
                   grain=0.022, white_balance=(0.95, 1.0, 1.08)),
    )
    # A dim, cold sky light on the ground (the atmosphere gives none with the sun this low).
    sc._e_sky = np.array([0.0012, 0.0014, 0.0022], F32)
    return sc
