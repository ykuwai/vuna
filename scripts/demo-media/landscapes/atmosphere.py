"""A small single-scattering model of Earth's atmosphere (Rayleigh, Mie and ozone on a
spherical planet). It gives the sky colour, the colour of sunlight that reaches a point
at a given altitude, and the haze (aerial perspective) between the camera and anything
it looks at. Units are metres; radiance is in arbitrary linear units."""

import numpy as np

F32 = np.float32
R_G = 6360e3
R_T = 6420e3
BETA_R = np.array([5.802e-6, 13.558e-6, 33.1e-6])
BETA_M_SCA = 3.996e-6
BETA_M_EXT = 4.40e-6
BETA_O = np.array([0.650e-6, 1.881e-6, 0.085e-6])
H_R = 8000.0


def sun_vector(elev_deg, azim_deg):
    """World direction to the sun. x right, y up, z ahead; azimuth is measured from +z
    towards +x."""
    e = np.radians(elev_deg)
    a = np.radians(azim_deg)
    return np.array([np.sin(a) * np.cos(e), np.sin(e), np.cos(a) * np.cos(e)])


class Atmosphere:
    def __init__(
        self,
        sun_elev,
        sun_azim,
        turbidity=1.0,
        mie_g=0.8,
        mie_h=1200.0,
        rayleigh=1.0,
        ozone=1.0,
        sun_e=20.0,
        sun_tint=(1.0, 1.0, 1.0),
        multi=0.25,
    ):
        self.sun = sun_vector(sun_elev, sun_azim)
        self.sun_elev = sun_elev
        self.beta_r = BETA_R * rayleigh
        self.beta_ms = BETA_M_SCA * turbidity
        self.beta_me = BETA_M_EXT * turbidity
        self.beta_o = BETA_O * ozone
        self.mie_g = mie_g
        self.mie_h = mie_h
        self.sun_e = sun_e * np.asarray(sun_tint, dtype=np.float64)
        self.multi = multi
        self._build_transmittance()

    # -- densities --------------------------------------------------------------------
    def _ext(self, h):
        h = np.maximum(h, 0.0)
        rr = np.exp(-h / H_R)
        rm = np.exp(-h / self.mie_h)
        ro = np.maximum(0.0, 1.0 - np.abs(h - 25000.0) / 15000.0)
        return (
            rr[..., None] * self.beta_r
            + (rm * self.beta_me)[..., None]
            + ro[..., None] * self.beta_o
        ), rr, rm

    # -- transmittance to the top of the atmosphere ------------------------------------
    def _build_transmittance(self, nh=64, nmu=640, steps=40):
        u = np.linspace(0, 1, nh)
        self._lut_h = (u * u) * (R_T - R_G - 1.0)
        self._lut_mu = np.linspace(-0.6, 1.0, nmu)
        hh, mm = np.meshgrid(self._lut_h, self._lut_mu, indexing="ij")
        r = R_G + hh
        disc = r * r * (mm * mm - 1) + R_T * R_T
        dist = -r * mm + np.sqrt(np.maximum(disc, 0))
        tau = np.zeros(hh.shape + (3,))
        # Non-uniform steps: denser near the start, where the air is thickest.
        s = (np.arange(steps) + 0.5) / steps
        ds = 1.0 / steps
        for k in range(steps):
            t = dist * (s[k] ** 2)
            dt = dist * (2 * s[k] * ds)
            hs = np.sqrt(r * r + t * t + 2 * r * mm * t) - R_G
            ext, _, _ = self._ext(hs)
            tau += ext * dt[..., None]
        hits = (mm < 0) & (r * r * (mm * mm - 1) + R_G * R_G >= 0)
        # A soft edge instead of a hard cut where the ground starts to block the sun.
        grazing = r * r * (mm * mm - 1) + R_G * R_G
        soft = np.clip(grazing / (2 * r * 3000.0), 0, 1)
        trans = np.exp(-tau)
        trans = np.where(hits[..., None], trans * (1 - soft[..., None]), trans)
        self._lut = trans.astype(F32)

    def transmittance(self, h, mu):
        """Transmittance from altitude h towards a direction with cosine mu from the
        zenith, up to space (0 where the planet blocks it)."""
        h = np.asarray(h, np.float64)
        mu = np.asarray(mu, np.float64)
        u = np.sqrt(np.clip(h, 0, R_T - R_G - 1) / (R_T - R_G - 1)) * (len(self._lut_h) - 1)
        v = (np.clip(mu, -0.6, 1.0) + 0.6) / 1.6 * (len(self._lut_mu) - 1)
        i0 = np.clip(np.floor(u).astype(np.int64), 0, len(self._lut_h) - 2)
        j0 = np.clip(np.floor(v).astype(np.int64), 0, len(self._lut_mu) - 2)
        fu = (u - i0)[..., None]
        fv = (v - j0)[..., None]
        L = self._lut
        a = L[i0, j0] * (1 - fv) + L[i0, j0 + 1] * fv
        b = L[i0 + 1, j0] * (1 - fv) + L[i0 + 1, j0 + 1] * fv
        return (a * (1 - fu) + b * fu).astype(F32)

    def sunlight(self, h, mu_s=None):
        """Sun irradiance (RGB) arriving at altitude h."""
        if mu_s is None:
            mu_s = np.full(np.shape(h), self.sun[1])
        return self.transmittance(h, mu_s) * self.sun_e.astype(F32)

    # -- phase functions --------------------------------------------------------------
    @staticmethod
    def phase_r(c):
        return 3.0 / (16 * np.pi) * (1 + c * c)

    def phase_m(self, c, g=None):
        g = self.mie_g if g is None else g
        k = 3.0 / (8 * np.pi) * (1 - g * g) / (2 + g * g)
        return k * (1 + c * c) / np.power(np.maximum(1 + g * g - 2 * g * c, 1e-6), 1.5)

    # -- in-scattering along rays -----------------------------------------------------
    def scatter(self, alt, dirs, dists, sub=3):
        """Integrates single scattering along rays from altitude `alt` in unit
        directions `dirs` (N, 3). Returns in-scattered radiance S and transmittance T at
        every distance in `dists` (K,), plus the sky radiance S_inf (to the top of the
        atmosphere or the ground). Shapes: (N, K, 3), (N, K, 3), (N, 3)."""
        dirs = np.asarray(dirs, np.float64)
        n = dirs.shape[0]
        r0 = R_G + alt
        o = np.array([0.0, r0, 0.0])
        mu = dirs[:, 1]
        disc_t = r0 * r0 * (mu * mu - 1) + R_T * R_T
        t_top = -r0 * mu + np.sqrt(np.maximum(disc_t, 0))
        disc_g = r0 * r0 * (mu * mu - 1) + R_G * R_G
        hit_g = (mu < 0) & (disc_g >= 0)
        t_g = np.where(hit_g, -r0 * mu - np.sqrt(np.maximum(disc_g, 0)), np.inf)
        t_max = np.minimum(t_top, t_g)
        cos_t = dirs @ self.sun
        pr = self.phase_r(cos_t)[:, None]
        pm = self.phase_m(cos_t)[:, None]
        S = np.zeros((n, 3))
        tau = np.zeros((n, 3))
        out_S = np.zeros((n, len(dists), 3), F32)
        out_T = np.zeros((n, len(dists), 3), F32)
        edges = np.concatenate([[0.0], np.asarray(dists, np.float64), [np.inf]])
        sun_e = self.sun_e
        for k in range(len(edges) - 1):
            a = np.minimum(edges[k], t_max)
            b = np.minimum(edges[k + 1], t_max)
            if k == len(edges) - 2:
                b = t_max
                steps = 24
            else:
                steps = sub
            # Steps inside a segment are spread geometrically for the long last one.
            for j in range(steps):
                if k == len(edges) - 2:
                    f0 = (j / steps) ** 2
                    f1 = ((j + 1) / steps) ** 2
                else:
                    f0 = j / steps
                    f1 = (j + 1) / steps
                t0 = a + (b - a) * f0
                t1 = a + (b - a) * f1
                dt = t1 - t0
                tm = 0.5 * (t0 + t1)
                p = o + tm[:, None] * dirs
                r = np.linalg.norm(p, axis=1)
                h = r - R_G
                mu_s = (p @ self.sun) / r
                ext, rr, rm = self._ext(h)
                ts = self.transmittance(h, mu_s).astype(np.float64)
                scat_r = self.beta_r * rr[:, None]
                scat_m = (self.beta_ms * rm)[:, None]
                # Single scattering plus a crude isotropic term for multiple scattering,
                # so twilight skies and shadows are not pitch black.
                ts_soft = self.transmittance(h, mu_s + 0.08).astype(np.float64)
                src = (scat_r * pr + scat_m * pm) * ts * sun_e + (
                    scat_r + scat_m
                ) * ts_soft * sun_e * (self.multi / (4 * np.pi))
                seg_t = np.exp(-ext * dt[:, None])
                trans = np.exp(-tau)
                # Exact integral of a constant source over the step.
                S += trans * src * (1 - seg_t) / np.maximum(ext, 1e-12)
                tau += ext * dt[:, None]
            if k < len(dists):
                out_S[:, k] = S
                out_T[:, k] = np.exp(-tau)
        return out_S, out_T, S.astype(F32)

    def sky_irradiance(self, alt, n=160):
        """Irradiance from the whole sky on a horizontal surface at `alt`, from a
        Fibonacci sampling of the upper hemisphere."""
        i = np.arange(n) + 0.5
        cz = 1 - i / n  # uniform in cos(zenith) over the hemisphere
        phi = i * np.pi * (3 - np.sqrt(5))
        sz = np.sqrt(1 - cz * cz)
        d = np.stack([sz * np.cos(phi), cz, sz * np.sin(phi)], 1)
        _, _, s = self.scatter(alt, d, np.array([1.0]), sub=1)
        # Uniform in cos(zenith): E = 2 pi * mean(L * cos)
        return (2 * np.pi * np.mean(s * cz[:, None], axis=0)).astype(F32)
