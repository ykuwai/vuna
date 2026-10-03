"""Sea cliffs at sunset taken as a long exposure: the sea has smoothed into a misty
sheet, with a milky haze of surf around the rocks and sea stacks."""

import numpy as np

from ..atmosphere import Atmosphere
from ..compose import Scene, Water
from ..noise import F32, Noise, fbm, ridged, smoothstep
from ..render import Terrain
from ..sky import CloudLayer
from ..terrain import cached, grid
from . import materials as M

VERSION = 7
CAM_OFF = 330.0  # metres out from the cliff foot, standing on a rock shelf
X0, X1, Z0, Z1 = -8000, 8000, -500, 24000


def coast_x(n, Z):
    """Where the cliff edge runs: a wavy line going away from the camera."""
    return F32(-80) + F32(420) * np.sin(Z / F32(1900) + F32(0.6)) + fbm(n, Z / F32(2500), F32(3.3), 5) * F32(500) \
        + Z * F32(0.12)


def heights(seed, cell):
    n = Noise(seed)
    X, Z = grid(X0, X1, Z0, Z1, cell)
    cx = coast_x(n, Z)
    # Jagged edge: headlands and coves.
    edge = cx + fbm(n, X / F32(300), Z / F32(300), 5) * F32(110)
    d = edge - X  # positive on land
    plateau = F32(85) + fbm(n, X / F32(1800), Z / F32(1800), 5) * F32(35) + Z * F32(0.002)
    cliff = smoothstep(-3, 14, d) ** 0.45
    talus = smoothstep(-60, 0, d) * F32(8)
    seabed = F32(-6) - np.clip(-d, 0, None) * F32(0.05)
    # Shallow rocky ground around the shelf we stand on.
    cam_x = float(coast_x(n, np.array([0.0], F32))[0]) + CAM_OFF
    rc = np.hypot(X - cam_x, Z * 0.6)
    seabed = seabed + (F32(3.8) + fbm(n, X / F32(30), Z / F32(30), 4) * F32(1.0)) * smoothstep(260, 90, rc)
    shelf = F32(1.0) + fbm(n, X / F32(12), Z / F32(12), 4) * F32(0.8)
    m = smoothstep(16, 7, rc + fbm(n, X / F32(8), Z / F32(8), 3) * F32(6))
    seabed = np.maximum(seabed, shelf * m - F32(20) * (1 - m))
    h = np.where(d > -5, plateau * cliff + talus * (1 - cliff), seabed + talus)
    # Sea stacks off the headlands.
    stacks = [(120, 420, 38, 26), (260, 900, 55, 45), (420, 1500, 70, 60), (330, 2600, 40, 35),
              (700, 3400, 60, 70), (520, 2000, 30, 28)]
    for sx, sz, sh, sr in stacks:
        px = coast_x(n, np.array([sz], F32))[0] + sx
        r = np.hypot(X - px, Z - sz) + fbm(n, X / F32(40), Z / F32(40), 3) * F32(sr * 0.35)
        col = smoothstep(sr, sr * 0.75, r) * F32(sh) * (0.85 + 0.3 * smoothstep(sr * 0.9, 0, r))
        h = np.maximum(h, col - F32(6) * (1 - smoothstep(sr * 1.6, sr, r)))
    return h.astype(F32)


def build(seed=81, quality=1.0):
    cell = 6.0 if quality < 0.6 else 4.0
    h = cached(f"coast-{VERSION}-{seed}-{cell}", lambda: heights(seed, cell))
    dn = Noise(seed + 1)

    cam_x = float(coast_x(Noise(seed), np.array([0.0], F32))[0]) + CAM_OFF
    bn = Noise(seed + 9)

    def detail(X, Z, fp, base):
        nys = t.sample(t.nys, X, Z)
        steep = smoothstep(0.85, 0.45, nys) * smoothstep(-2, 6, base)
        grass = fbm(dn, X / F32(60), Z / F32(60), 6, footprint=fp / F32(60)) * F32(1.5)
        out = grass * (1 - steep) + M.rock_detail(dn, X, Z, fp, base, steep, layer=4.0, amount=0.35,
                                                   terraces=0.7)
        # Boulders in the shallows in front of us.
        dc = np.hypot(X - F32(cam_x), Z * F32(0.7))
        near = smoothstep(220, 90, dc) * smoothstep(45, 80, dc)
        # The rock shelf under our feet: rough and fissured.
        shelf = smoothstep(25, 12, dc)
        out = out + ridged(dn, X / F32(1.4), Z / F32(1.4), 5, footprint=fp / F32(1.4)) * F32(0.07) * shelf
        if np.any(near > 0):
            d, _, _, rid, _ = bn.cells(X / F32(9), Z / F32(9), jitter=0.8)
            r = F32(0.3) + F32(0.25) * rid
            prof = np.clip(1 - (d / r) ** 2, 0, 1) ** 0.3
            bump = prof * (F32(2.2) + F32(10.0) * rid) * (rid < 0.16)
            rough = ridged(dn, X / F32(1.2), Z / F32(1.2), 4, footprint=fp / F32(1.2)) * F32(0.15)
            out = out + (bump + rough * (bump > 0)) * near
        return out

    t = Terrain(h, X0, Z0, cell, detail=detail)
    atm = Atmosphere(sun_elev=2.4, sun_azim=34, turbidity=2.0, mie_h=1300, sun_e=24, multi=0.4)
    t.bake_shadow(atm.sun, max_dist=4000, steps=70, soft=0.02)
    t.bake_ao(radii=(10.0, 40.0, 150.0))
    mn = Noise(seed + 2)

    def material(c):
        n1 = fbm(mn, c.X / F32(80), c.Z / F32(80), 5, footprint=c.fp / F32(80))
        strata = fbm(mn, c.h / F32(3.0) + c.X / F32(900), c.Z / F32(900), 3)
        rock = M.mix((0.16, 0.14, 0.12), (0.36, 0.31, 0.25), np.clip(0.5 + 0.6 * strata + 0.3 * n1, 0, 1))
        grass = M.mix((0.07, 0.10, 0.03), (0.16, 0.15, 0.06), np.clip(0.5 + n1, 0, 1))
        top = smoothstep(0.55, 0.75, c.ny + n1 * 0.1) * smoothstep(10, 25, c.h)
        col = M.mix(rock, grass, top)
        wet = smoothstep(4, 0.5, c.h)
        return col * (1 - 0.45 * wet[:, None])

    fn = Noise(seed + 3)

    def foam(X, Z, depth, fp):
        streak = fbm(fn, X / F32(25), Z / F32(60), 4, footprint=fp / F32(25))
        return smoothstep(3.5, 0.0, depth) * np.clip(0.55 + 0.6 * streak, 0, 1)

    sc = Scene(
        "coastal",
        atm,
        hfov=66,
        horizon=0.5,
        cam_pos=(0.0, 0.0, 0.0),
        yaw=4,
        terrain=t,
        material=material,
        z_near=1.5,
        z_far=40000,
        steps=3000,
        water=Water(0.0, color=(0.02, 0.035, 0.04), ripple=None, blur=3.0, long_exposure=0.75, foam=foam,
                    foam_albedo=0.55, refl_clear=30.0),
        clouds=[
            CloudLayer(seed + 4, alt=2200, scale=3800, coverage=0.45, softness=0.3, density=1.0,
                       kind="cumulus", warp=0.3, ambient=1.1, absorb=2.4, offset=(9000, 3000)),
        ],
        grade=dict(exposure=1.6, contrast=1.08, saturation=1.08, vignette=0.32, bloom=0.05),
    )
    g = float(t.height(np.array([cam_x], F32), np.array([5.0], F32), np.array([0.01], F32))[0])
    sc.cam_pos = (cam_x, max(g, 0.0) + 1.8, 5.0)
    return sc
