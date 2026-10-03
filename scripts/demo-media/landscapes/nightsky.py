"""The night sky: stars, the Milky Way, airglow and aurora curtains. Everything works
from view directions, so a mirrored camera (for reflections in water) gets the same sky
upside down."""

import math

import numpy as np
from scipy import ndimage

from .atmosphere import R_G
from .noise import F32, Noise, fbm, ridged, smoothstep


def project(cam, d):
    """World directions (N, 3) to pixel coordinates; also returns which are in front."""
    fx = d[:, 0] * cam.sn + d[:, 2] * cam.cs
    rx = d[:, 0] * cam.cs - d[:, 2] * cam.sn
    front = fx > 1e-3
    fxs = np.where(front, fx, 1)
    px = cam.cx + cam.f * rx / fxs
    py = cam.cy - cam.f * d[:, 1] / fxs
    return px, py, front


def _bv_color(t):
    """Star colours from blue-white to orange, t in 0..1."""
    stops = np.array([[0.70, 0.80, 1.00], [0.95, 0.96, 1.00], [1.00, 0.93, 0.82], [1.00, 0.78, 0.55]], F32)
    x = np.clip(t, 0, 1) * (len(stops) - 1)
    i = np.minimum(np.floor(x).astype(int), len(stops) - 2)
    f = (x - i)[:, None]
    return stops[i] * (1 - f) + stops[i + 1] * f


class Stars:
    """A fixed random star field (plus extra faint stars along the Milky Way when one is
    given). Rendered per camera by splatting into an image, then sampled."""

    def __init__(self, seed, count=60000, brightness=1.0, milky=None, extinction=None):
        rng = np.random.default_rng(seed)
        z = rng.uniform(-1, 1, count)
        phi = rng.uniform(0, 2 * np.pi, count)
        r = np.sqrt(1 - z * z)
        d = np.stack([r * np.cos(phi), z, r * np.sin(phi)], 1)
        if milky is not None:
            # Extra faint stars concentrated in the band.
            extra = int(count * 1.5)
            d2 = milky.sample_dirs(rng, extra)
            d = np.concatenate([d, d2])
        n = len(d)
        # Magnitudes: many faint, few bright.
        u = rng.uniform(0, 1, n)
        mag = 7.5 - 6.0 * u ** 0.18
        if milky is not None:
            mag[count:] = 7.2 - 3.0 * u[count:] ** 0.3
        self.dirs = d.astype(np.float64)
        self.flux = (10 ** (-0.4 * mag) * brightness * 6.0).astype(F32)
        self.col = _bv_color(rng.beta(2.2, 2.2, n).astype(F32))
        self.extinction = extinction
        self._cache = {}

    def image(self, cam, atm=None):
        key = (id(cam), cam.W, cam.H)
        if key in self._cache:
            return self._cache[key]
        H, W = cam.H, cam.W
        px, py, front = project(cam, self.dirs)
        ok = front & (px >= 0) & (px < W - 1) & (py >= 0) & (py < H - 1) & (self.dirs[:, 1] > -0.02)
        px, py = px[ok] - 0.5, py[ok] - 0.5
        flux = self.flux[ok]
        col = self.col[ok]
        if atm is not None:
            # Dimmer and redder towards the horizon.
            tr = atm.transmittance(np.full(px.shape, max(cam.pos[1], 0.0)), np.clip(self.dirs[ok, 1], 0.0, 1))
            col = col * tr
        img = np.zeros((H, W, 3), F32)
        x0 = np.floor(px).astype(int)
        y0 = np.floor(py).astype(int)
        fx = (px - x0).astype(F32)
        fy = (py - y0).astype(F32)
        for dy, dx, w in ((0, 0, (1 - fx) * (1 - fy)), (0, 1, fx * (1 - fy)), (1, 0, (1 - fx) * fy), (1, 1, fx * fy)):
            for c in range(3):
                np.add.at(img[:, :, c], (np.clip(y0 + dy, 0, H - 1), np.clip(x0 + dx, 0, W - 1)), flux * col[:, c] * w)
        s = max(0.55, 0.75 * W / 3840)
        img = ndimage.gaussian_filter(img, (s, s, 0)) * F32(1 / (2 * math.pi * s * s) * 2.0)
        self._cache = {key: img}
        return img

    def __call__(self, scene, cam, px, py, dirs):
        img = self.image(cam, scene.atm)
        coords = [np.clip(py - 0.5, 0, cam.H - 1), np.clip(px - 0.5, 0, cam.W - 1)]
        return np.stack([ndimage.map_coordinates(img[:, :, c], coords, order=1) for c in range(3)], -1)


class MilkyWay:
    """A band of diffuse light along a great circle, with a bright core and dark dust
    lanes. `pole` is the galactic pole direction, `center` the core direction."""

    def __init__(self, seed, pole, center, brightness=1.0, width=0.16):
        self.n = Noise(seed)
        p = np.asarray(pole, np.float64)
        self.pole = p / np.linalg.norm(p)
        c = np.asarray(center, np.float64)
        c = c - self.pole * (c @ self.pole)
        self.center = c / np.linalg.norm(c)
        self.side = np.cross(self.pole, self.center)
        self.brightness = brightness
        self.width = width

    def coords(self, d):
        lat = np.arcsin(np.clip(d @ self.pole, -1, 1))
        lon = np.arctan2(d @ self.side, d @ self.center)
        return lat, lon

    def sample_dirs(self, rng, n):
        lon = rng.normal(0, 1.4, n)
        lat = rng.normal(0, self.width * 0.7, n) * (1 + 0.8 * np.exp(-lon**2 / 0.3))
        d = (np.cos(lat)[:, None] * (np.cos(lon)[:, None] * self.center + np.sin(lon)[:, None] * self.side)
             + np.sin(lat)[:, None] * self.pole)
        return d

    def __call__(self, scene, cam, px, py, dirs):
        ux, uy, uz = dirs
        d = np.stack([ux, uy, uz], -1).astype(np.float64)
        lat, lon = self.coords(d)
        lat = lat.astype(F32)
        lon = lon.astype(F32)
        core = np.exp(-(lon**2) / F32(0.35)) * np.exp(-(lat**2) / F32(0.012))
        w = F32(self.width) * (1 + 0.6 * np.exp(-(lon**2) / F32(0.4)))
        band = np.exp(-(lat**2) / (w * w)) * (0.25 + 0.75 * np.exp(-(lon**2) / F32(2.5)))
        # Clumpy star clouds and dark dust lanes along the plane.
        u = lon * F32(3.0)
        v = lat * F32(3.0)
        clump = np.clip(0.6 + 0.8 * fbm(self.n, u * 2.0, v * 2.0, 6), 0, 2)
        # Star clouds: a fine, grainy texture of countless faint stars.
        grain = np.clip(0.9 + 0.25 * fbm(self.n, u * 45.0 + 3, v * 45.0, 3), 0.4, 1.4)
        clump = clump * grain
        lane = ridged(self.n, u * 1.4 + 5.0, v * 4.0 + 2.0, 6) / F32(1.8)
        lane_mask = np.exp(-((lat - F32(0.02) * np.sin(lon * 2)) ** 2) / F32(0.006))
        dust = 1 - np.clip(lane * 1.2 * lane_mask + 0.35 * np.clip(fbm(self.n, u * 3 + 9, v * 3, 5), 0, 1) * band, 0, 0.92)
        L = (band * clump * F32(0.5) + core * clump * F32(1.6)) * dust ** 1.5
        warm = np.clip(core * 2.5, 0, 1)[:, None]
        col = np.array([0.85, 0.88, 1.0], F32) * (1 - warm) + np.array([1.0, 0.86, 0.68], F32) * warm
        out = L[:, None] * col * F32(self.brightness)
        tr = scene.atm.transmittance(np.full(uy.shape, max(cam.pos[1], 0.0)), np.clip(uy, 0.0, 1))
        return (out * tr).astype(F32)


class Aurora:
    """Curtains of aurora: vertical sheets hanging between ~95 and ~300 km altitude
    along wavy lines far to the north, with fine vertical rays. Integrated along each
    view ray through the emitting shell."""

    def __init__(self, seed, curtains, brightness=1.0, samples=56):
        self.n = Noise(seed)
        self.curtains = curtains  # list of dict(dist, amp, wavelength, phase, width, strength)
        self.brightness = brightness
        self.samples = samples
        self.green = np.array([0.18, 1.0, 0.42], F32)
        self.red = np.array([0.9, 0.18, 0.42], F32)
        self.pink = np.array([1.0, 0.35, 0.65], F32)

    def __call__(self, scene, cam, px, py, dirs):
        ux, uy, uz = dirs
        out = np.zeros(ux.shape + (3,), F32)
        m = uy > -0.05
        if not m.any():
            return out
        x, y, z = ux[m].astype(np.float64), uy[m].astype(np.float64), uz[m].astype(np.float64)
        r0 = R_G + cam.pos[1]

        def shell(alt):
            rc = R_G + alt
            return -r0 * y + np.sqrt(np.maximum(r0 * r0 * y * y - r0 * r0 + rc * rc, 0))

        t0 = shell(90e3)
        t1 = shell(320e3)
        # Only march where the curtains are: between the nearest and farthest line.
        zlo = min(c["dist"] - 1.7 * c["amp"] - 3 * c["width"] for c in self.curtains)
        zhi = max(c["dist"] + 1.7 * c["amp"] + 3 * c["width"] for c in self.curtains)
        hz = np.maximum(np.hypot(x, z), 1e-6)
        zz = np.maximum(z / hz, 1e-3)  # horizontal direction's share towards +z
        t0 = np.maximum(t0, max(zlo, 0) / (hz * zz))
        t1 = np.minimum(t1, zhi / (hz * zz))
        t1 = np.maximum(t1, t0)
        acc = np.zeros(x.shape + (3,), F32)
        n = self.samples
        jit = np.random.default_rng(len(x)).random(x.shape)
        for i in range(n):
            t = t0 + (t1 - t0) * (i + jit) / n
            dt = (t1 - t0) / n
            pxw = cam.pos[0] + t * x
            pzw = cam.pos[2] + t * z
            pyw = r0 + t * y
            rr = np.sqrt(pxw * pxw + pyw * pyw + pzw * pzw)
            alt = rr - R_G
            # Ground-projected position along the planet's surface (good enough).
            gx = (pxw * R_G / rr).astype(F32)
            gz = (pzw * R_G / rr).astype(F32)
            alt = alt.astype(F32)
            prof_lo = smoothstep(92e3, 108e3, alt)
            g_part = prof_lo * np.exp(-np.maximum(alt - F32(104e3), 0) / F32(28e3))
            r_part = smoothstep(150e3, 210e3, alt) * np.exp(-np.maximum(alt - F32(220e3), 0) / F32(60e3))
            for c in self.curtains:
                wav = F32(c["wavelength"])
                zc = F32(c["dist"]) + F32(c["amp"]) * np.sin(gx / wav + F32(c["phase"])) \
                    + F32(c["amp"] * 0.6) * fbm(self.n, gx / (wav * 0.6) + F32(c["phase"]), F32(c["phase"] * 3), 3)
                dz = gz - zc
                sheet = np.exp(-(dz / F32(c["width"])) ** 2)
                # Vertical rays: fine structure along the curtain, sheared a little with height.
                q = (gx + alt * F32(0.02)) / F32(c.get("ray", 2500.0))
                rays = np.clip(0.62 + 0.55 * fbm(self.n, q, F32(c["phase"] + 1.7) + alt / F32(400e3), 4), 0, 1.6)
                fold = np.clip(0.5 + 1.0 * fbm(self.n, gx / F32(90000) + F32(c["phase"]), F32(4.2), 3), 0.05, 1.6)
                e = sheet * rays * fold * F32(c["strength"])
                acc += (e * g_part)[:, None] * self.green + (e * r_part * F32(0.18))[:, None] * self.red
                acc += (e * prof_lo * smoothstep(102e3, 95e3, alt) * F32(0.6))[:, None] * self.pink
        acc *= F32(self.brightness) * (dt.astype(F32)[:, None] / F32(10000.0))
        tr = scene.atm.transmittance(np.full(y.shape, max(cam.pos[1], 0.0)), np.clip(y, 0.0, 1))
        out[m] = acc * tr
        return out


def night_gradient(zenith, horizon, airglow=(0.0, 0.0, 0.0), glow_alt=0.12):
    """A dark sky: zenith to horizon colour, plus a faint band of airglow."""
    zenith = np.asarray(zenith, F32)
    horizon = np.asarray(horizon, F32)
    airglow = np.asarray(airglow, F32)

    def fn(scene, cam, ap, px, py, dirs):
        uy = np.clip(dirs[1], -0.2, 1)
        t = np.clip(uy, 0, 1) ** 0.45
        col = horizon[None, :] * (1 - t[:, None]) + zenith[None, :] * t[:, None]
        band = np.exp(-((uy - F32(glow_alt)) / F32(0.12)) ** 2)
        return col + band[:, None] * airglow[None, :]

    return fn
