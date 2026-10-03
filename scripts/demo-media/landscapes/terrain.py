"""Building height grids: coordinates, blending helpers and a hydraulic erosion pass."""

import numpy as np
from scipy import ndimage

from .noise import F32, smoothstep


def grid(x0, x1, z0, z1, cell):
    nx = int(round((x1 - x0) / cell)) + 1
    nz = int(round((z1 - z0) / cell)) + 1
    xs = (x0 + np.arange(nx) * cell).astype(F32)
    zs = (z0 + np.arange(nz) * cell).astype(F32)
    X, Z = np.meshgrid(xs, zs)
    return X, Z


def smax(a, b, k):
    """Smooth maximum."""
    h = np.clip(0.5 + 0.5 * (a - b) / k, 0, 1)
    return b + (a - b) * h + k * h * (1 - h)


def smin(a, b, k):
    return -smax(-a, -b, k)


def droplets(h, cell, seed, count=None, batch=120000, lifetime=40, inertia=0.08, capacity=6.0,
             min_cap=0.01, erode_rate=0.35, deposit_rate=0.25, evaporate=0.02, gravity=6.0,
             radius=1, mask=None, log=None):
    """Particle hydraulic erosion (after Hans Beyer and Sebastian Lague), run as
    batches of droplets in parallel. Each droplet rolls downhill, picks up sediment
    while it speeds up and drops it where it slows. Valleys become dendritic networks
    of gullies and alluvial fans form at their feet. Heights in metres; the work is
    done in units of cells so the parameters do not depend on the grid spacing."""
    rng = np.random.default_rng(seed)
    hs = (h / cell).astype(np.float64)
    ny, nx = hs.shape
    flat = hs.reshape(-1)
    if count is None:
        count = nx * ny
    done = 0
    # Brush: spread erosion over a small disc so single cells do not get pitted.
    offs = [(oy, ox) for oy in range(-radius, radius + 2) for ox in range(-radius, radius + 2)]
    while done < count:
        n = min(batch, count - done)
        x = rng.uniform(1, nx - 2, n)
        y = rng.uniform(1, ny - 2, n)
        dx = np.zeros(n)
        dy = np.zeros(n)
        v = np.ones(n)
        w = np.ones(n)
        s = np.zeros(n)
        alive = np.ones(n, bool)
        for _ in range(lifetime):
            ix = np.floor(x).astype(np.int64)
            iy = np.floor(y).astype(np.int64)
            fx = x - ix
            fy = y - iy
            i00 = iy * nx + ix
            h00 = flat[i00]
            h10 = flat[i00 + 1]
            h01 = flat[i00 + nx]
            h11 = flat[i00 + nx + 1]
            gx = (h10 - h00) * (1 - fy) + (h11 - h01) * fy
            gy = (h01 - h00) * (1 - fx) + (h11 - h10) * fx
            hc = h00 * (1 - fx) * (1 - fy) + h10 * fx * (1 - fy) + h01 * (1 - fx) * fy + h11 * fx * fy
            dx = dx * inertia - gx * (1 - inertia)
            dy = dy * inertia - gy * (1 - inertia)
            ln = np.hypot(dx, dy)
            still = ln < 1e-9
            dx = np.where(still, rng.uniform(-1, 1, n), dx / np.maximum(ln, 1e-9))
            dy = np.where(still, rng.uniform(-1, 1, n), dy / np.maximum(ln, 1e-9))
            nxp = x + dx
            nyp = y + dy
            alive &= (nxp >= 1) & (nxp < nx - 2) & (nyp >= 1) & (nyp < ny - 2)
            if not alive.any():
                break
            nxp = np.clip(nxp, 1, nx - 2.001)
            nyp = np.clip(nyp, 1, ny - 2.001)
            jx = np.floor(nxp).astype(np.int64)
            jy = np.floor(nyp).astype(np.int64)
            gfx = nxp - jx
            gfy = nyp - jy
            j00 = jy * nx + jx
            hn = (flat[j00] * (1 - gfx) * (1 - gfy) + flat[j00 + 1] * gfx * (1 - gfy)
                  + flat[j00 + nx] * (1 - gfx) * gfy + flat[j00 + nx + 1] * gfx * gfy)
            dh = hn - hc
            cap = np.maximum(-dh * v * w * capacity, min_cap)
            dep_mask = alive & ((s > cap) | (dh > 0))
            amt_dep = np.where(dh > 0, np.minimum(dh, s), (s - cap) * deposit_rate)
            amt_dep = np.where(dep_mask, amt_dep, 0.0)
            ero_mask = alive & ~dep_mask
            amt_ero = np.where(ero_mask, np.minimum((cap - s) * erode_rate, -dh), 0.0)
            amt_ero = np.maximum(amt_ero, 0)
            # Droplets that meet in one cell share its limit instead of each digging the
            # full depth (they run in parallel and see the same stale heights).
            crowd = np.bincount(i00, weights=alive.astype(np.float64), minlength=nx * ny)[i00]
            crowd = np.maximum(crowd, 1)
            amt_ero = np.minimum(amt_ero / crowd, 0.3)
            amt_dep = amt_dep / crowd
            # Deposit on the four corners of the old position.
            wts = ((1 - fx) * (1 - fy), fx * (1 - fy), (1 - fx) * fy, fx * fy)
            for k, o in enumerate((0, 1, nx, nx + 1)):
                np.add.at(flat, i00 + o, amt_dep * wts[k])
            # Erode with a small brush around it.
            bw = []
            for oy, ox in offs:
                ddx = ox - fx
                ddy = oy - fy
                bw.append(np.maximum(0, radius + 0.5 - np.hypot(ddx, ddy)))
            tot = np.maximum(sum(bw), 1e-9)
            for (oy, ox), b in zip(offs, bw):
                idx = np.clip(iy + oy, 0, ny - 1) * nx + np.clip(ix + ox, 0, nx - 1)
                np.add.at(flat, idx, -amt_ero * b / tot)
            s = s + amt_ero - amt_dep
            v = np.minimum(np.sqrt(np.maximum(0, v * v - dh * gravity)), 6.0)
            w = w * (1 - evaporate)
            x = np.where(alive, nxp, x)
            y = np.where(alive, nyp, y)
        done += n
        if log:
            log(f"    droplets {done}/{count}")
    out = (flat.reshape(ny, nx) * cell).astype(F32)
    if mask is not None:
        out = h + (out - h) * mask
    return out


def horn_peaks(n, X, Z, peaks, scale=9000.0, warp=900.0, arete=0.55, rough=70.0):
    """Mountains as warped, rotated cones (horns) with ridged arêtes on their flanks.
    `peaks` is a list of (x, z, height, radius). Returns heights above the base."""
    from .noise import fbm, ridged

    u, v = X / F32(scale), Z / F32(scale)
    qx = X + F32(warp) * fbm(n, u * 2.5 + 1.1, v * 2.5 + 6.6, 4)
    qz = Z + F32(warp) * fbm(n, u * 2.5 + 8.8, v * 2.5 + 2.2, 4)
    out = np.zeros_like(X)
    for i, (px, pz, ph, pr) in enumerate(peaks):
        ang = 0.7 * i
        ca, sa = np.cos(ang), np.sin(ang)
        dx, dz = qx - px, qz - pz
        d = np.hypot(dx * ca + dz * sa, (-dx * sa + dz * ca) * 0.75) / F32(pr)
        out = np.maximum(out, F32(ph) * np.clip(1 - d, 0, 1) ** (1.25 + 0.1 * (i % 4)))
    ar = ridged(n, u * 1.8 + 3.3, v * 1.8 + 8.1, 6, gain=0.5) / F32(1.8)
    out = out * (1 - arete + arete * 1.6 * ar)
    r = ridged(n, u * 6 + 1.7, v * 6 + 4.4, 4) / F32(1.8)
    return out + r * F32(rough) * smoothstep(200, 1200, out)


def resample(h, cell, new_cell, shape):
    """Cubic resampling of a grid onto a finer one that starts at the same corner."""
    mz, mx = shape
    zz = (np.arange(mz, dtype=F32) * F32(new_cell / cell))[:, None]
    xx = (np.arange(mx, dtype=F32) * F32(new_cell / cell))[None, :]
    zz, xx = np.broadcast_arrays(zz, xx)
    return ndimage.map_coordinates(h, [zz, xx], order=3, mode="nearest").astype(F32)


def eroded_terrain(make, coarse, fine, seed, coarse_drops=2.0, fine_drops=0.6, keep_below=None,
                   log=None):
    """Erodes on a coarse grid first (big, well-spaced valleys and couloirs), then
    refines on the fine grid with fewer droplets for the small gullies. Where the
    uneroded ground lies below `keep_below` (a lake bed), sediment is cleared away again
    so the basin keeps its water."""
    orig = make(fine)
    h = make(coarse)
    h = droplets(h, coarse, seed, count=int(h.size * coarse_drops), log=log)
    if fine != coarse:
        h = resample(h, coarse, fine, orig.shape)
        if fine_drops > 0:
            h = droplets(h, fine, seed + 1, count=int(h.size * fine_drops), log=log)
    if keep_below is not None:
        w = np.clip((F32(keep_below) + 4 - orig) / F32(8), 0, 1)
        h = h + (np.minimum(h, orig) - h) * w
    return h.astype(F32)


CACHE_DIR = None


def cached(key, fn, log=print):
    """Heavy grids (erosion) are cached on disk, keyed by scene, version, seed and
    cell size, so re-rendering a scene skips the simulation."""
    import hashlib
    import os

    if CACHE_DIR is None:
        return fn()
    os.makedirs(CACHE_DIR, exist_ok=True)
    path = os.path.join(CACHE_DIR, key + "-" + hashlib.sha1(key.encode()).hexdigest()[:8] + ".npy")
    if os.path.exists(path):
        return np.load(path)
    if log:
        log(f"    building {key}")
    out = fn()
    np.save(path, out)
    return out


