"""Seeded 2D lattice noise: gradient (Perlin) noise, value noise with derivatives,
fractal sums and cellular (Worley) noise. Everything is vectorised over numpy arrays
and works in float32 to stay light on memory."""

import numpy as np

F32 = np.float32

# Each octave is rotated so lattice artefacts of successive octaves do not line up.
_C, _S = 0.8, 0.6


def _fade(t):
    return t * t * t * (t * (t * F32(6) - F32(15)) + F32(10))


def _dfade(t):
    return F32(30) * t * t * (t * (t - F32(2)) + F32(1))


def smoothstep(e0, e1, x):
    t = np.clip((x - e0) / (e1 - e0), 0, 1)
    return t * t * (3 - 2 * t)


class Noise:
    """A wrapping lattice of random gradients and values, built from one seed."""

    def __init__(self, seed, size=1024):
        rng = np.random.default_rng(seed)
        self.size = size
        self.mask = size - 1
        ang = rng.uniform(0, 2 * np.pi, size * size)
        self.gx = np.cos(ang).astype(F32)
        self.gy = np.sin(ang).astype(F32)
        self.val = rng.uniform(-1, 1, size * size).astype(F32)
        self.jx = rng.uniform(0, 1, size * size).astype(F32)
        self.jy = rng.uniform(0, 1, size * size).astype(F32)
        self.rnd = rng.uniform(0, 1, size * size).astype(F32)

    def _lattice(self, x, y):
        x = np.asarray(x, F32)
        y = np.asarray(y, F32)
        xf = np.floor(x)
        yf = np.floor(y)
        fx = x - xf
        fy = y - yf
        m = self.mask
        xi = xf.astype(np.int32) & m
        yi = yf.astype(np.int32) & m
        xi1 = (xi + 1) & m
        r0 = yi * self.size
        r1 = ((yi + 1) & m) * self.size
        return fx, fy, r0 + xi, r0 + xi1, r1 + xi, r1 + xi1

    def perlin(self, x, y):
        """Gradient noise in roughly [-1, 1]."""
        fx, fy, a, b, c, d = self._lattice(x, y)
        gx, gy = self.gx, self.gy
        fx1 = fx - F32(1)
        fy1 = fy - F32(1)
        n00 = gx.take(a) * fx + gy.take(a) * fy
        n10 = gx.take(b) * fx1 + gy.take(b) * fy
        n01 = gx.take(c) * fx + gy.take(c) * fy1
        n11 = gx.take(d) * fx1 + gy.take(d) * fy1
        u = _fade(fx)
        v = _fade(fy)
        n0 = n00 + u * (n10 - n00)
        n1 = n01 + u * (n11 - n01)
        return (n0 + v * (n1 - n0)) * F32(1.42)

    def value_d(self, x, y):
        """Value noise in [-1, 1] and its analytic derivatives."""
        fx, fy, a, b, c, d = self._lattice(x, y)
        va = self.val.take(a)
        vb = self.val.take(b)
        vc = self.val.take(c)
        vd = self.val.take(d)
        u = _fade(fx)
        v = _fade(fy)
        du = _dfade(fx)
        dv = _dfade(fy)
        k1 = vb - va
        k2 = vc - va
        k4 = va - vb - vc + vd
        n = va + k1 * u + k2 * v + k4 * u * v
        return n, du * (k1 + k4 * v), dv * (k2 + k4 * u)

    def cells(self, x, y, jitter=0.85):
        """Worley noise: distance to the nearest jittered feature point, that point's
        offset from (x, y) and a random value per cell."""
        x = np.asarray(x, F32)
        y = np.asarray(y, F32)
        xf = np.floor(x)
        yf = np.floor(y)
        fx = x - xf
        fy = y - yf
        xi = xf.astype(np.int32)
        yi = yf.astype(np.int32)
        best = np.full(x.shape, 9.0, F32)
        second = np.full(x.shape, 9.0, F32)
        bdx = np.zeros(x.shape, F32)
        bdy = np.zeros(x.shape, F32)
        bid = np.zeros(x.shape, F32)
        m = self.mask
        for oy in (-1, 0, 1):
            for ox in (-1, 0, 1):
                idx = ((yi + oy) & m) * self.size + ((xi + ox) & m)
                px = ox + F32(0.5) + (self.jx.take(idx) - F32(0.5)) * F32(jitter) - fx
                py = oy + F32(0.5) + (self.jy.take(idx) - F32(0.5)) * F32(jitter) - fy
                dist = px * px + py * py
                closer = dist < best
                second = np.where(closer, best, np.minimum(second, dist))
                best = np.where(closer, dist, best)
                bdx = np.where(closer, px, bdx)
                bdy = np.where(closer, py, bdy)
                bid = np.where(closer, self.rnd.take(idx), bid)
        return np.sqrt(best), bdx, bdy, bid, np.sqrt(second)


def _octave_weight(footprint, freq):
    """Fades an octave out once its wavelength nears the pixel footprint (cheap LOD
    filtering, so far detail does not alias into sparkle)."""
    if footprint is None:
        return None
    return np.clip(F32(1.6) - footprint * F32(freq) * F32(2.2), 0, 1)


def fbm(noise, x, y, octaves=6, lac=2.0, gain=0.5, footprint=None):
    x = np.asarray(x, F32)
    y = np.asarray(y, F32)
    total = np.zeros(np.broadcast(x, y).shape, F32)
    amp = 1.0
    freq = 1.0
    for i in range(octaves):
        w = _octave_weight(footprint, freq)
        if w is not None and not np.any(w > 0):
            break
        n = noise.perlin(x, y)
        total += n * F32(amp) if w is None else n * (w * F32(amp))
        x, y = (F32(_C) * x - F32(_S) * y) * F32(lac) + F32(19.1 + i * 7.3), (
            F32(_S) * x + F32(_C) * y
        ) * F32(lac) + F32(3.7 + i * 5.1)
        amp *= gain
        freq *= lac
    return total


def ridged(noise, x, y, octaves=8, lac=2.0, gain=0.5, offset=1.0, sharp=2.0, footprint=None):
    """Musgrave ridged multifractal, in roughly [0, 1.8]."""
    x = np.asarray(x, F32)
    y = np.asarray(y, F32)
    total = np.zeros(np.broadcast(x, y).shape, F32)
    weight = np.ones_like(total)
    amp = 1.0
    freq = 1.0
    for i in range(octaves):
        w = _octave_weight(footprint, freq)
        if w is not None and not np.any(w > 0):
            break
        s = F32(offset) - np.abs(noise.perlin(x, y))
        s = s**sharp if sharp != 2.0 else s * s
        s = s * weight
        if w is not None:
            s = s * w
        total += s * F32(amp)
        weight = np.clip(s * F32(2.0), 0, 1)
        x, y = (F32(_C) * x - F32(_S) * y) * F32(lac) + F32(11.3 + i * 3.1), (
            F32(_S) * x + F32(_C) * y
        ) * F32(lac) + F32(29.7 + i * 2.3)
        amp *= gain
        freq *= lac
    return total


def eroded(noise, x, y, octaves=9, lac=2.0, gain=0.5, k=1.0, footprint=None):
    """Value-noise fbm where each octave is damped by the slope accumulated so far
    (after Inigo Quilez): steep slopes stay smooth, flats collect detail, which reads
    as weathered terrain."""
    x = np.asarray(x, F32)
    y = np.asarray(y, F32)
    total = np.zeros(np.broadcast(x, y).shape, F32)
    ddx = np.zeros_like(total)
    ddy = np.zeros_like(total)
    amp = 1.0
    freq = 1.0
    for i in range(octaves):
        w = _octave_weight(footprint, freq)
        n, dx, dy = noise.value_d(x, y)
        ddx += dx * F32(amp * freq)
        ddy += dy * F32(amp * freq)
        term = n / (F32(1) + F32(k) * (ddx * ddx + ddy * ddy))
        total += term * F32(amp) if w is None else term * (w * F32(amp))
        x, y = (F32(_C) * x - F32(_S) * y) * F32(lac) + F32(5.3 + i * 1.7), (
            F32(_S) * x + F32(_C) * y
        ) * F32(lac) + F32(13.9 + i * 4.4)
        amp *= gain
        freq *= lac
    return total


def warp(noise, x, y, amount, scale=1.0, octaves=4):
    """Domain warp: offsets (x, y) by two decorrelated fbm fields."""
    qx = fbm(noise, x * scale + 1.7, y * scale + 9.2, octaves)
    qy = fbm(noise, x * scale + 8.3, y * scale + 2.8, octaves)
    return x + F32(amount) * qx, y + F32(amount) * qy
