"""A still mountain lake at dawn: alpenglow on the peaks, the valley still in blue
shadow, mist lying on the water and the range mirrored in it."""

import numpy as np

from ..atmosphere import Atmosphere
from ..compose import Scene, Water
from ..noise import F32, Noise, fbm, ridged, smoothstep
from ..render import Terrain
from ..sky import CloudLayer, HeightFog
from ..terrain import cached, eroded_terrain, grid, smax
from . import materials as M

LAKE = 1800.0


VERSION = 11


def heights(seed, cell, log=None):
    n = Noise(seed)
    X, Z = grid(-16000, 16000, -2500, 30000, cell)
    u, v = X / F32(9000), Z / F32(9000)
    # Only a gentle, low-frequency warp: strong warps smear terrain into marble.
    wx = fbm(n, u * 0.35 + 4.1, v * 0.35 + 1.9, 3) * F32(0.1)
    wz = fbm(n, u * 0.35 + 7.3, v * 0.35 + 8.2, 3) * F32(0.1)
    b = np.clip(fbm(n, u + wx + 2.0, v + wz + 5.0, 8) * 0.55 + 0.5, 0, 1) ** 1.3
    r = ridged(n, (u + wx) * 0.9 + 7.0, (v + wz) * 0.9 + 1.0, 6) / F32(1.8)
    mount = b * 0.6 + r * 0.4
    xw = X + F32(9000) * wx
    zw = Z + F32(9000) * wz
    # A valley along +z with the lake on its floor: wooded walls on both sides.
    width = 900 + 900 * np.clip(Z / 8000, 0, 1)
    walls = smoothstep(width * 0.6, width + 3500, np.abs(xw - 300 * np.sin(Z / 3000))) * (350 + 1100 * mount)
    walls = walls * (1 - 0.5 * smoothstep(6000, 9000, Z))
    # Horn-shaped peaks closing the valley; arêtes come from ridged noise on their
    # flanks and the droplets carve the couloirs.
    peaks = ((700, 12500, 2700, 5200), (-4200, 10500, 1900, 3800), (4800, 10000, 2100, 4200),
             (-9000, 15500, 2400, 5200), (9500, 16000, 2600, 5600), (2500, 19000, 2300, 5000),
             (-3000, 18000, 2000, 4500))
    massif = np.zeros_like(X)
    # A second, finer warp so the cones lose their symmetry.
    qx = xw + F32(900) * fbm(n, u * 2.5 + 1.1, v * 2.5 + 6.6, 4)
    qz = zw + F32(900) * fbm(n, u * 2.5 + 8.8, v * 2.5 + 2.2, 4)
    for i, (px, pz, ph, pr) in enumerate(peaks):
        ang = 0.7 * i
        ca, sa = np.cos(ang), np.sin(ang)
        dx, dz = qx - px, qz - pz
        d = np.hypot(dx * ca + dz * sa, (-dx * sa + dz * ca) * 0.75) / F32(pr)
        cone = F32(ph) * np.clip(1 - d, 0, 1) ** (1.25 + 0.1 * i)
        massif = np.maximum(massif, cone)
    # Arêtes: ridged noise at the scale of the peaks, applied as a multiplier so the
    # flanks split into ridges and bowls instead of smooth cone sides.
    ar = ridged(n, u * 1.8 + 3.3, v * 1.8 + 8.1, 6, gain=0.5) / F32(1.8)
    massif = massif * (0.62 + 0.55 * ar) + smoothstep(5000, 12000, zw) * F32(500) * mount
    # Knobs and benches so the droplets wander instead of cutting parallel chutes.
    rough = ridged(n, u * 6 + 1.7, v * 6 + 4.4, 4) / F32(1.8)
    massif = massif + rough * F32(70) * smoothstep(200, 1200, massif)
    h = smax(walls, massif, 150) - F32(35)
    h = h + F32(LAKE - 25) + fbm(n, u * 6, v * 6, 4) * F32(12)
    # A low wooded shoulder on the right, nearer the camera, to frame the shot.
    sh = smoothstep(1500, 300, np.hypot((X - 2400) * 0.7, Z - 1800)) * F32(160)
    h = h + sh
    return h


def build(seed=11, quality=1.0):
    cell = 24.0 if quality < 0.6 else 16.0
    h = cached(
        f"alpine-{VERSION}-{seed}-{cell}",
        lambda: eroded_terrain(lambda c: heights(seed, c), 64.0, cell, seed, 2.5, 0.4,
                                       keep_below=LAKE, log=print),
    )
    dn = Noise(seed + 1)
    tn = Noise(seed + 2)

    def detail(X, Z, fp, base):
        nys = t.sample(t.nys, X, Z)
        steep = smoothstep(0.9, 0.62, nys) * smoothstep(2000, 2300, base)
        d = fbm(dn, X / F32(220), Z / F32(220), 6, footprint=fp / F32(220)) * F32(10)
        rock = M.rock_detail(dn, X, Z, fp, base, steep)
        return d + rock + M.canopy(tn, X, Z, fp, base, top=2150, h=14, low=LAKE + 1)

    t = Terrain(h, -16000, -2500, cell, detail=detail)
    atm = Atmosphere(sun_elev=2.5, sun_azim=-108, turbidity=1.4, sun_e=24, multi=0.35)
    t.bake_shadow(atm.sun, max_dist=24000, steps=80, soft=0.03)
    t.bake_ao()
    mat = M.alpine(Noise(seed + 3), treeline=2150, snowline=2350, meadow=LAKE + 25)

    rn = Noise(seed + 4)

    def ripple(X, Z, fp):
        calm = smoothstep(-0.2, 0.4, fbm(rn, X / F32(300), Z / F32(900), 3))
        a = F32(0.0008) + F32(0.004) * calm
        fpn = fp / F32(4)
        sx = fbm(rn, X / F32(4) + 11, Z / F32(9), 4, footprint=fpn) * a
        sz = fbm(rn, X / F32(4) + 41, Z / F32(9) + 3, 4, footprint=fpn) * a
        return sx, sz

    sc = Scene(
        "alpine-lake-dawn",
        atm,
        hfov=58,
        horizon=0.53,
        cam_pos=(-150.0, LAKE + 3.0, -200.0),
        yaw=4,
        terrain=t,
        material=mat,
        z_near=20,
        z_far=60000,
        water=Water(LAKE, color=(0.015, 0.03, 0.035), ripple=ripple, blur=0.6),
        clouds=[
            CloudLayer(seed + 5, alt=5200, scale=4200, coverage=0.38, softness=0.3, density=0.9,
                       kind="altocumulus", warp=0.8, ambient=1.3, absorb=1.5, offset=(5000, 0)),
        ],
        fogs=[
            HeightFog(seed + 6, base=LAKE, density=0.0008, falloff=9.0, noise_scale=180,
                      noise_amount=0.9, stretch=(2.5, 1.0), max_dist=4000, g=0.4, ambient=1.2,
                      samples=12),
        ],
        exposure=2.6,
        grade=dict(exposure=2.6, contrast=1.06, saturation=1.08, vignette=0.3, bloom=0.04),
    )
    return sc
