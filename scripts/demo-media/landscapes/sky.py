"""Things in the air: cloud layers, height fog and mist."""

import math

import numpy as np

from .atmosphere import R_G
from .noise import F32, Noise, fbm, smoothstep


class CloudLayer:
    """A cloud deck at a fixed altitude, traced as a curved shell around the planet so
    clouds bunch up naturally towards the horizon. Shading is 2.5D: light is dimmed by
    the density met when stepping towards the sun, with a forward-scattering lobe for
    silver linings."""

    def __init__(
        self, seed, alt=2500.0, scale=6000.0, coverage=0.5, softness=0.25, density=1.0,
        stretch=(1.0, 1.0), octaves=7, warp=0.6, kind="cumulus", tint=(1.0, 1.0, 1.0),
        ambient=1.0, light_step=0.18, absorb=3.0, offset=(0.0, 0.0), max_alpha=1.0,
        forward=0.6, sun_scale=1.0, lit_floor=0.0,
    ):
        self.n = Noise(seed)
        self.alt, self.scale, self.coverage = alt, scale, coverage
        self.softness, self.density, self.stretch = softness, density, stretch
        self.octaves, self.warp, self.kind = octaves, warp, kind
        self.tint = np.asarray(tint, F32)
        self.ambient, self.light_step, self.absorb = ambient, light_step, absorb
        self.offset = offset
        self.max_alpha = max_alpha
        self.forward = forward
        self.sun_scale = sun_scale
        self.lit_floor = lit_floor

    def field(self, X, Z, fp=None):
        u = (X + self.offset[0]) / F32(self.scale * self.stretch[0])
        v = (Z + self.offset[1]) / F32(self.scale * self.stretch[1])
        fpn = None if fp is None else fp / F32(self.scale)
        if self.warp > 0:
            wx = fbm(self.n, u * 0.5 + 3.1, v * 0.5 + 7.7, 3)
            wy = fbm(self.n, u * 0.5 + 9.4, v * 0.5 + 1.3, 3)
            u = u + F32(self.warp) * wx
            v = v + F32(self.warp) * wy
        if self.kind == "cirrus":
            base = fbm(self.n, u, v * 4.0, self.octaves, footprint=fpn) * 0.6 + 0.5
        else:
            base = fbm(self.n, u, v, self.octaves, gain=0.52, footprint=fpn) * 0.62 + 0.5
            if self.kind == "cumulus":
                # Billowy tops: fold the detail so edges get cauliflower lobes.
                det = np.abs(fbm(self.n, u * 4 + 1.3, v * 4 + 5.1, 4, footprint=None if fpn is None else fpn * 4))
                base = base - det * F32(0.12)
        c0 = 1 - self.coverage
        return smoothstep(c0, c0 + self.softness, base) * F32(self.density)

    def shade(self, scene, cam, ap, px, py, dirs):
        ux, uy, uz = dirs
        atm = scene.atm
        n = ux.shape[0]
        Lc = np.zeros((n, 3), F32)
        ac = np.zeros(n, F32)
        r0 = R_G + cam.pos[1]
        rc = R_G + self.alt
        if cam.pos[1] < self.alt:
            m = uy > -0.03
        else:
            m = uy < 0.03
        if not m.any():
            return Lc, ac
        y = uy[m].astype(np.float64)
        disc = r0 * r0 * y * y - r0 * r0 + rc * rc
        ok = disc >= 0
        t = np.where(ok, -r0 * y + np.sign(self.alt - cam.pos[1]) * np.sqrt(np.maximum(disc, 0)), np.inf)
        if cam.pos[1] > self.alt:
            t = np.where(ok, -r0 * y - np.sqrt(np.maximum(disc, 0)), np.inf)
        t = np.where(t > 0, t, np.inf)
        good = np.isfinite(t) & (t < 4e5)
        idx = np.nonzero(m)[0][good]
        t = t[good].astype(F32)
        if len(t) == 0:
            return Lc, ac
        X = F32(cam.pos[0]) + t * ux[idx]
        Z = F32(cam.pos[2]) + t * uz[idx]
        fp = t / F32(cam.f)
        d = self.field(X, Z, fp)
        s = atm.sun
        hl = math.hypot(s[0], s[1] * 0 + s[2]) or 1.0
        step = self.light_step * self.scale
        ls = self.field(X + F32(s[0] / hl * step), Z + F32(s[2] / hl * step), fp)
        ls2 = self.field(X + F32(s[0] / hl * step * 2.5), Z + F32(s[2] / hl * step * 2.5), fp)
        occ = ls * 0.65 + ls2 * 0.35
        light = np.exp(-F32(self.absorb) * occ) * (1 - np.exp(-d * 2.0) * 0.5)
        light = np.maximum(light, F32(self.lit_floor))
        cos_t = ux[idx] * F32(s[0]) + uy[idx] * F32(s[1]) + uz[idx] * F32(s[2])
        ph = atm.phase_m(cos_t.astype(np.float64), g=self.forward).astype(F32)
        ph = ph * F32(4 * math.pi) * 0.5 + 0.5
        # Thin parts let forward light through: brighter silver lining.
        thin = np.exp(-d * 2.5)
        mu_s = F32(s[1]) + (X * F32(s[0]) + Z * F32(s[2])) / F32(R_G)
        E = atm.sunlight(np.full(t.shape, self.alt, F32), mu_s) * F32(self.sun_scale)
        esky = scene.e_sky()
        sun_term = E * (light * (ph * (0.55 + 0.45 * thin)))[:, None] / F32(math.pi)
        amb = esky[None, :] * (F32(self.ambient) * (1 - 0.45 * d / (d + 0.5)))[:, None] / F32(math.pi)
        L = (sun_term + amb) * self.tint
        path = 1 / np.maximum(np.abs(uy[idx]), F32(0.04))
        a = 1 - np.exp(-d * F32(1.6) * np.sqrt(path))
        a = np.clip(a, 0, 1) * F32(self.max_alpha)
        S, T = ap.lookup(px[idx], py[idx], t)
        L = L * T + S
        Lc[idx] = (L * a[:, None]).astype(F32)
        ac[idx] = a
        return Lc, ac


class HeightFog:
    """Exponential height fog with patchy density, integrated with a few samples per
    ray. Light is sunlight (optionally blocked by the terrain's shadow map) and sky."""

    def __init__(
        self, seed, base=0.0, density=1e-3, falloff=60.0, top=None, albedo=(1, 1, 1),
        noise_scale=600.0, noise_amount=0.6, stretch=(1.0, 1.0), g=0.5, samples=10,
        max_dist=20000.0, sun_scale=1.0, ambient=1.0, use_shadow=True, near=0.0,
        drift=(0.0, 0.0), region=None,
    ):
        self.n = Noise(seed)
        self.base, self.density, self.falloff, self.top = base, density, falloff, top
        self.albedo = np.asarray(albedo, F32)
        self.noise_scale, self.noise_amount, self.stretch = noise_scale, noise_amount, stretch
        self.g, self.samples, self.max_dist = g, samples, max_dist
        self.sun_scale, self.ambient, self.use_shadow = sun_scale, ambient, use_shadow
        self.near = near
        self.drift = drift
        self.region = region  # (x, z, radius): a local cloud (a summit cap or a plume)
        self.flip = None

    def mirrored(self, level):
        f = HeightFog.__new__(HeightFog)
        f.__dict__.update(self.__dict__)
        f.flip = level
        return f

    def dens(self, h, X, Z):
        if self.flip is not None:
            h = F32(self.flip) + np.abs(h - F32(self.flip))
        above = np.maximum(h - F32(self.base), 0)
        rho = F32(self.density) * np.exp(-above / F32(self.falloff))
        if self.top is not None:
            rho = rho * smoothstep(self.top, self.top - self.falloff * 0.5, h)
        if self.region is not None:
            rx, rz, rr = self.region
            rho = rho * np.exp(-((X - F32(rx)) ** 2 + (Z - F32(rz)) ** 2) / F32(rr * rr))
        if self.noise_amount > 0:
            u = (X + F32(self.drift[0])) / F32(self.noise_scale * self.stretch[0])
            v = (Z + F32(self.drift[1])) / F32(self.noise_scale * self.stretch[1])
            nz = fbm(self.n, u + h / F32(self.falloff * 6), v, 4)
            rho = rho * np.clip(1 + F32(self.noise_amount) * nz * 2.2, 0, 3)
        return rho

    def apply(self, scene, cam, ux, uy, uz, d):
        """Returns transmittance and in-scattered radiance along each ray."""
        atm = scene.atm
        dmax = np.minimum(d, F32(self.max_dist))
        n = self.samples
        cx, cy, cz = cam.pos
        trans = np.ones(d.shape, F32)
        acc = np.zeros(d.shape + (3,), F32)
        s = atm.sun
        cos_t = (ux * F32(s[0]) + uy * F32(s[1]) + uz * F32(s[2])).astype(np.float64)
        ph = atm.phase_m(cos_t, g=self.g).astype(F32) * F32(self.sun_scale)
        # Mist is optically thick enough to scatter light many times, so it glows
        # about as bright as a white surface lit by the sky (E / pi), not E / 4pi.
        esky = scene.e_sky() * F32(self.ambient) / F32(math.pi)
        terrain = scene.terrain
        # Only the stretch of each ray inside the fog's height band gets samples.
        hi = (self.top if self.top is not None else self.base + 7 * self.falloff)
        lo = -1e7 if self.flip is None else 2 * self.flip - hi
        uy64 = np.where(np.abs(uy) < 1e-7, F32(1e-7), uy).astype(np.float64)
        ta = (lo - cy) / uy64
        tb = (hi - cy) / uy64
        t_in = np.maximum(np.minimum(ta, tb), max(self.near, 0.0)).astype(F32)
        t_out = np.minimum(np.maximum(ta, tb), dmax).astype(F32)
        if self.region is not None:
            rx, rz, rr = self.region
            hl2 = np.maximum(ux * ux + uz * uz, F32(1e-6))
            tc = ((F32(rx) - F32(cx)) * ux + (F32(rz) - F32(cz)) * uz) / hl2
            reach = F32(2.6 * rr) / np.sqrt(hl2)
            t_in = np.maximum(t_in, tc - reach)
            t_out = np.minimum(t_out, tc + reach)
        live = t_out > t_in
        if not live.any():
            return trans, acc
        t_in = np.where(live, t_in, 0)
        span = np.where(live, t_out - t_in, 0)
        # A per-pixel jitter turns banding from the few samples into fine noise.
        rng = np.random.default_rng(len(d) + int(1000 * self.base))
        jit = rng.random(d.shape, dtype=F32)
        t_prev = t_in.copy()
        for i in range(n):
            f1 = min(1.0, (i + 1) / n)
            t1 = t_in + span * F32(f1)
            tm = t_prev + (t1 - t_prev) * jit
            dt = t1 - t_prev
            h = F32(cy) + tm * uy + tm * tm / F32(2 * R_G)
            X = F32(cx) + tm * ux
            Z = F32(cz) + tm * uz
            rho = self.dens(h, X, Z)
            sun = np.ones(d.shape, F32)
            if self.use_shadow and terrain is not None and terrain.shadow is not None:
                sun = terrain.sample(terrain.shadow, X, Z)
            hh = h if self.flip is None else F32(self.flip) + np.abs(h - F32(self.flip))
            E = atm.sunlight(np.maximum(hh, 0), np.full(d.shape, s[1], F32))
            C = (E * (ph * sun)[:, None] + esky[None, :]) * self.albedo
            st = np.exp(-rho * dt)
            acc += (trans * (1 - st))[:, None] * C
            trans *= st
            t_prev = t1
        return trans, acc
