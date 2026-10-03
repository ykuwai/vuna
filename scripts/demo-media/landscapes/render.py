"""Height-field renderer.

The camera never pitches; the horizon is placed with a shifted lens instead (like a
tilt-shift lens). Every image column is then a vertical plane through the camera, so a
height field can be traced column by column: march forward in geometric steps, project
the terrain height to a screen row, and the first step whose running minimum reaches a
row is where that pixel's ray hits the ground. That is exact up to the step size and
costs O(columns x steps) instead of O(pixels x steps).

Shading then works per pixel: normals from the height function (detail octaves are
faded out by the pixel footprint), sunlight coloured by the atmosphere, shadows from a
shadow map baked on the coarse grid, sky ambient, aerial perspective, height fog, and
mirrored reflections for water.
"""

import math

import numpy as np
from scipy import ndimage

from .atmosphere import R_G
from .noise import F32

SUN_RADIUS = math.radians(0.27)


class Camera:
    def __init__(self, W, H, hfov=60.0, horizon=0.5, pos=(0.0, 2.0, 0.0), yaw=0.0, f=None, cy=None):
        self.W, self.H = int(W), int(H)
        self.f = f if f is not None else (W / 2) / math.tan(math.radians(hfov) / 2)
        self.cx = W / 2
        self.cy = horizon * H if cy is None else cy
        self.pos = np.asarray(pos, np.float64)
        self.yaw = math.radians(yaw)
        self.cs = math.cos(self.yaw)
        self.sn = math.sin(self.yaw)

    def ray(self, px, py):
        """Unnormalised world direction whose forward component is 1."""
        a = (np.asarray(px, F32) - F32(self.cx)) / F32(self.f)
        b = (F32(self.cy) - np.asarray(py, F32)) / F32(self.f)
        a, b = np.broadcast_arrays(a, b)
        dx = a * F32(self.cs) + F32(self.sn)
        dz = -a * F32(self.sn) + F32(self.cs)
        return dx, b.astype(F32), dz

    def mirror(self, level):
        """The camera that sees what a flat water surface at `level` reflects. Its image,
        flipped, lines up with the rows below the horizon."""
        hm = int(math.ceil(self.H - self.cy)) + 2
        cam = Camera(self.W, hm, f=self.f, cy=self.H - self.cy)
        cam.pos = self.pos.copy()
        cam.pos[1] = 2 * level - self.pos[1]
        cam.yaw, cam.cs, cam.sn = self.yaw, self.cs, self.sn
        return cam


def unit(dx, dy, dz):
    n = np.sqrt(dx * dx + dy * dy + dz * dz)
    return dx / n, dy / n, dz / n, n


class APLut:
    """Aerial perspective and sky radiance on a coarse grid over the image."""

    def __init__(self, atm, cam, step=8, K=40, dmin=2.0, dmax=600e3):
        self.atm, self.cam, self.step = atm, cam, step
        gx = np.arange(0, cam.W + 2 * step, step, dtype=F32)
        gy = np.arange(0, cam.H + 2 * step, step, dtype=F32)
        dx, dy, dz = cam.ray(gx[None, :], gy[:, None])
        dx, dy, dz, _ = unit(dx, dy, dz)
        dirs = np.stack([dx, dy, dz], -1).reshape(-1, 3)
        self.dists = np.geomspace(dmin, dmax, K)
        self.ldmin, self.ldmax = math.log(dmin), math.log(dmax)
        self.K = K
        S, T, Sinf = atm.scatter(cam.pos[1], dirs, self.dists)
        hg, wg = len(gy), len(gx)
        self.S = [np.ascontiguousarray(S[:, :, c].reshape(hg, wg, K)) for c in range(3)]
        self.T = [np.ascontiguousarray(T[:, :, c].reshape(hg, wg, K)) for c in range(3)]
        self.sky_c = [
            ndimage.spline_filter(Sinf[:, c].reshape(hg, wg), order=3).astype(F32) for c in range(3)
        ]

    def lookup(self, px, py, dist):
        u = np.asarray(py, F32) / F32(self.step)
        v = np.asarray(px, F32) / F32(self.step)
        d = np.maximum(np.asarray(dist, np.float64), 1e-3)
        k = (np.log(d) - self.ldmin) / (self.ldmax - self.ldmin) * (self.K - 1)
        near = np.clip(d / self.dists[0], 0, 1).astype(F32)
        k = np.clip(k, 0, self.K - 1).astype(F32)
        coords = np.stack([u, v, k])
        S = np.stack(
            [ndimage.map_coordinates(c, coords, order=1, mode="nearest") for c in self.S], -1
        )
        T = np.stack(
            [ndimage.map_coordinates(c, coords, order=1, mode="nearest") for c in self.T], -1
        )
        # Below the first sample, haze scales linearly towards nothing.
        S *= near[:, None]
        T = 1 - (1 - T) * near[:, None]
        return S, T

    def sky(self, px, py):
        u = np.asarray(py, F32) / F32(self.step)
        v = np.asarray(px, F32) / F32(self.step)
        coords = np.stack([u, v])
        return np.stack(
            [
                ndimage.map_coordinates(c, coords, order=3, prefilter=False, mode="nearest")
                for c in self.sky_c
            ],
            -1,
        )


class Terrain:
    """A coarse height grid (smoothed with a cubic B-spline) plus procedural detail."""

    def __init__(self, grid, x0, z0, cell, detail=None):
        self.grid = grid.astype(F32)
        self.coef = ndimage.spline_filter(self.grid, order=3).astype(F32)
        self.x0, self.z0, self.cell = x0, z0, cell
        self.detail = detail
        self.shadow = None
        self.ao = None
        self.extra = {}

    def gcoords(self, X, Z):
        return np.stack(
            [(np.asarray(Z, F32) - F32(self.z0)) / F32(self.cell), (np.asarray(X, F32) - F32(self.x0)) / F32(self.cell)]
        )

    def base(self, X, Z):
        return ndimage.map_coordinates(self.coef, self.gcoords(X, Z), order=3, prefilter=False, mode="nearest")

    def sample(self, field, X, Z, order=1):
        return ndimage.map_coordinates(field, self.gcoords(X, Z), order=order, mode="nearest")

    def height(self, X, Z, fp):
        h = self.base(X, Z)
        if self.detail is not None:
            h = h + self.detail(X, Z, fp, h)
        return h

    def bake_shadow(self, sun, max_dist=20000.0, steps=72, soft=0.02):
        """Soft shadow map on the grid: for each cell, the highest angle of the terrain
        towards the sun, compared with the sun's elevation."""
        g = self.grid
        sx, sy, sz = sun
        hl = math.hypot(sx, sz)
        if hl < 1e-6:
            self.shadow = np.ones_like(g)
            return
        ux, uz = sx / hl, sz / hl
        tan_sun = sy / hl
        ny, nx = g.shape
        yy, xx = np.mgrid[0:ny, 0:nx].astype(F32)
        best = np.full(g.shape, -10.0, F32)
        ds = np.geomspace(self.cell * 0.7, max_dist, steps)
        for d in ds:
            c = [yy + F32(uz * d / self.cell), xx + F32(ux * d / self.cell)]
            h = ndimage.map_coordinates(g, c, order=1, mode="nearest")
            # Earth curvature lowers far occluders.
            ang = (h - g - F32(d * d / (2 * R_G))) / F32(d)
            np.maximum(best, ang, out=best)
        self.shadow = np.clip((F32(tan_sun) - best) / F32(soft) + 0.5, 0, 1).astype(F32)

    def bake_ao(self, radii=(30.0, 120.0, 500.0), strength=(1.0, 0.8, 0.6)):
        g = self.grid
        ao = np.ones_like(g)
        for r, s in zip(radii, strength):
            sig = max(r / self.cell, 0.7)
            b = ndimage.gaussian_filter(g, sig)
            ao *= np.clip(1 - F32(s) * (b - g) / F32(r * 1.2), 0.25, 1.0)
        self.ao = ao.astype(F32)
        # Up-component of the normal of a smoothed surface: snow and forests follow the
        # broad slope, not every gully.
        gs = ndimage.gaussian_filter(g, max(60.0 / self.cell, 0.7))
        gz, gx = np.gradient(gs, self.cell)
        self.nys = (1 / np.sqrt(1 + gx * gx + gz * gz)).astype(F32)


def march(cam, hfn, z0, z1, nsteps, band=160):
    """Distance along the camera axis to the first terrain hit for every pixel
    (inf where the ray reaches z1 without hitting anything)."""
    W, H = cam.W, cam.H
    zs = np.geomspace(z0, z1, nsteps).astype(F32)
    out = np.full((H, W), np.inf, F32)
    rows = np.arange(H, dtype=F32) + F32(0.5)
    neg_rows = -rows
    cx, cy, f = cam.cx, cam.cy, cam.f
    camx, camy, camz = cam.pos
    for c0 in range(0, W, band):
        c1 = min(W, c0 + band)
        cols = np.arange(c0, c1, dtype=F32) + F32(0.5)
        a = (cols - F32(cx)) / F32(f)
        dxw = a * F32(cam.cs) + F32(cam.sn)
        dzw = -a * F32(cam.sn) + F32(cam.cs)
        X = F32(camx) + zs[:, None] * dxw[None, :]
        Z = F32(camz) + zs[:, None] * dzw[None, :]
        hl = zs[:, None] * np.sqrt(dxw * dxw + dzw * dzw)[None, :]
        fp = hl / F32(f)
        h = hfn(X, Z, fp) - hl * hl / F32(2 * R_G)
        del X, Z, fp
        y = F32(cy) - F32(f) * (h - F32(camy)) / zs[:, None]
        del h
        ymin = np.minimum.accumulate(y, axis=0)
        nb = c1 - c0
        idx = np.empty((H, nb), np.int64)
        negm = -ymin
        for j in range(nb):
            idx[:, j] = np.searchsorted(negm[:, j], neg_rows, side="left")
        n = len(zs)
        jj = np.broadcast_to(np.arange(nb)[None, :], idx.shape)
        i1 = np.minimum(idx, n - 1)
        i0 = np.maximum(idx - 1, 0)
        yp = y[i0, jj]
        yc = y[i1, jj]
        t = np.clip((yp - rows[:, None]) / np.maximum(yp - yc, F32(1e-6)), 0, 1)
        z = zs[i0] + t * (zs[i1] - zs[i0])
        z = np.where(idx == 0, zs[0], z)
        z = np.where(idx >= n, np.inf, z)
        out[:, c0:c1] = z
    return out
