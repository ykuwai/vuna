"""A sea of clouds at sunrise seen from a summit: peaks rise out of it like islands and
throw long shadows across the cloud tops."""

import numpy as np

from ..atmosphere import Atmosphere
from ..compose import Scene
from ..noise import F32, Noise, fbm, smoothstep
from ..render import Terrain
from ..sky import HeightFog
from ..terrain import cached, eroded_terrain, grid, horn_peaks
from . import materials as M

VERSION = 3
X0, X1, Z0, Z1 = -30000, 30000, -3000, 60000
CLOUD = 2650.0


def heights(seed, cell):
    n = Noise(seed)
    X, Z = grid(X0, X1, Z0, Z1, cell)
    peaks = [
        (0, 250, 3000, 3200),  # the summit we stand on
        (-6500, 14000, 2500, 5200), (5200, 11000, 2100, 4200), (12000, 21000, 2700, 6000),
        (-15000, 24000, 2600, 6200), (1500, 30000, 2400, 6500), (-3000, 8000, 1200, 2600),
        (9000, 5500, 900, 2400), (-11000, 8000, 1500, 3500), (20000, 12000, 2000, 5000),
        (-22000, 15000, 1800, 5000), (6000, 42000, 2600, 8000),
    ]
    h = F32(1500) + horn_peaks(n, X, Z, peaks, arete=0.5, rough=60)
    h = h + fbm(n, X / F32(5000), Z / F32(5000), 5) * F32(250)
    return h


class CloudSea(Terrain):
    """Ground plus a billowy cloud-top surface; whichever is higher is what is seen."""

    def __init__(self, ground, cloud, *a, **k):
        super().__init__(ground, *a, **k)
        self.cloud = cloud

    def ground_height(self, X, Z, fp):
        return super().height(X, Z, fp)

    def height(self, X, Z, fp):
        return np.maximum(super().height(X, Z, fp), self.cloud(X, Z, fp))


def billow(n, x, y, octaves, footprint=None, gain=0.5):
    total = np.zeros(np.broadcast(x, y).shape, F32)
    amp, freq = 1.0, 1.0
    for i in range(octaves):
        w = 1.0 if footprint is None else np.clip(F32(1.6) - footprint * F32(freq) * F32(2.2), 0, 1)
        total += np.abs(n.perlin(x * F32(freq) + F32(i * 3.1), y * F32(freq) + F32(i * 1.7))) * F32(amp) * w
        amp *= gain
        freq *= 2.03
    return total


def build(seed=51, quality=1.0):
    cell = 40.0 if quality < 0.6 else 25.0
    h = cached(f"cloudsea-{VERSION}-{seed}-{cell}",
               lambda: eroded_terrain(lambda c: heights(seed, c), 80.0, cell, seed, 2.0, 0.3))
    cn = Noise(seed + 5)
    dn = Noise(seed + 1)

    def cloud(X, Z, fp):
        u, v = X / F32(1400), Z / F32(1400)
        wu = u + fbm(cn, u * 0.25 + 3, v * 0.25, 3) * F32(1.2)
        wv = v + fbm(cn, u * 0.25 + 7, v * 0.25 + 2, 3) * F32(1.2)
        b = billow(cn, wu, wv, 6, footprint=None if fp is None else fp / F32(1400), gain=0.42)
        # Round off the creases between the billows.
        b = np.sqrt(b * b + F32(0.01))
        swell = fbm(cn, X / F32(12000), Z / F32(12000), 3) * F32(120)
        return F32(CLOUD) + swell + b * F32(130) - F32(70)

    def detail(X, Z, fp, base):
        nys = t.sample(t.nys, X, Z)
        steep = smoothstep(0.92, 0.6, nys)
        return fbm(dn, X / F32(200), Z / F32(200), 6, footprint=fp / F32(200)) * F32(8) + \
            M.rock_detail(dn, X, Z, fp, base, steep, layer=30.0)

    t = CloudSea(h, cloud, X0, Z0, cell, detail=detail)
    atm = Atmosphere(sun_elev=2.0, sun_azim=24, turbidity=1.1, sun_e=24, multi=0.35)
    # Shadows fall on the cloud tops too: bake them from ground and cloud together.
    Xg, Zg = grid(X0, X1, Z0, Z1, cell)
    cg = cloud(Xg, Zg, np.full_like(Xg, cell))
    ground_grid = t.grid
    t.grid = np.maximum(ground_grid, cg)
    t.bake_shadow(atm.sun, max_dist=30000, steps=80, soft=0.02)
    t.grid = ground_grid
    t.bake_ao()
    del Xg, Zg, cg
    rock_mat = M.alpine(Noise(seed + 3), treeline=1800, snowline=3500, meadow=0)

    def material(c):
        g = t.ground_height(c.X, c.Z, c.fp)
        cl = smoothstep(0.0, 3.0, c.h - g)
        rock = rock_mat(c)
        col = M.mix(rock, (0.92, 0.92, 0.94), cl)
        s = atm.sun
        ndl = np.clip(c.nx * F32(s[0]) + c.ny * F32(s[1]) + c.nz * F32(s[2]), -1, 1)
        wrap = np.clip((ndl + 0.6) / 1.6, 0, 1)
        c["ndl"] = np.clip(ndl, 0, 1) * (1 - cl) + wrap * cl
        c["amb_vis"] = 1 + 0.8 * cl
        # Light scatters through a cloud, so the shadows on it are soft and open.
        c["shadow"] = c.shadow * (1 - cl) + (0.45 + 0.55 * c.shadow) * cl
        return col

    # Stand just behind the highest point of the near summit.
    gx, gz = np.meshgrid(np.linspace(-900, 900, 181), np.linspace(-700, 900, 161))
    gx, gz = gx.astype(F32).ravel(), gz.astype(F32).ravel()
    gh = t.ground_height(gx, gz, np.full_like(gx, 1.0))
    i = int(np.argmax(gh))
    # Clear everything within 60 m, rock detail included, so no crag stands in front.
    lx, lz = np.meshgrid(np.linspace(-60, 60, 61), np.linspace(-60, 60, 61))
    lx = (lx.ravel() + gx[i]).astype(F32)
    lz = (lz.ravel() + gz[i]).astype(F32)
    top = float(np.max(t.ground_height(lx, lz, np.full_like(lx, 0.05))))
    cam = (float(gx[i]), top + 4.0, float(gz[i]))
    sc = Scene(
        "cloud-sea",
        atm,
        hfov=62,
        horizon=0.42,
        cam_pos=cam,
        yaw=0,
        terrain=t,
        material=material,
        z_near=8,
        z_far=70000,
        steps=3000,
        fogs=[
            HeightFog(seed + 6, base=CLOUD + 30, density=0.0012, falloff=45.0, noise_scale=2500,
                      noise_amount=0.35, max_dist=60000, g=0.65, ambient=1.2, samples=16),
        ],
        grade=dict(exposure=1.4, contrast=1.06, saturation=1.06, vignette=0.3, bloom=0.05),
    )
    return sc
