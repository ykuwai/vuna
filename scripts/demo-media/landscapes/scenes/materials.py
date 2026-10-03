"""Shared ground materials and vegetation."""

import numpy as np

from ..noise import F32, fbm, ridged, smoothstep


def mix(a, b, t):
    a = np.asarray(a, F32)
    b = np.asarray(b, F32)
    t = np.asarray(t, F32)
    if a.ndim == 1:
        a = a[None, :]
    if b.ndim == 1:
        b = b[None, :]
    return a + (b - a) * t[:, None]


def canopy(n, X, Z, fp, base, top=2000.0, h=14.0, cell=7.0, low=None, density=1.0, mask=None,
           shape=0.9, broad=False):
    """Tree crowns as height bumps on a jittered grid. Conifers are cones; broadleaf
    crowns are domes. Beyond the distance where a tree is smaller than a pixel the
    crowns blend into an average canopy height so they do not shimmer."""
    lod = smoothstep(cell * 0.35, cell * 1.6, fp)
    dens = smoothstep(top, top - 160, base + fbm(n, X / F32(500), Z / F32(500), 3) * F32(120))
    if low is not None:
        dens = dens * smoothstep(low, low + 6, base)
    if mask is not None:
        dens = dens * mask
    dens = dens * F32(density)
    flat = dens * F32(h * 0.55)
    need = lod < 1
    out = flat.copy()
    if np.any(need):
        Xs, Zs = X[need] / F32(cell), Z[need] / F32(cell)
        d, _, _, rid, _ = n.cells(Xs, Zs, jitter=0.9)
        present = rid < dens[need]
        size = F32(0.75) + F32(0.5) * ((rid * F32(7.13)) % 1)
        r = F32(0.62) * size
        if broad:
            # Lumpy domes: a broadleaf crown is a cluster of smaller domes.
            lump = fbm(n, Xs * F32(2.3), Zs * F32(2.3), 3) * F32(0.18)
            k = np.clip(1 - (d / (r * (1 + lump))) ** 2, 0, 1)
            prof = k ** F32(0.85) * (F32(0.85) + lump)
        else:
            prof = np.clip(1 - d / r, 0, 1) ** F32(shape)
        tree = prof * F32(h) * size * present
        out[need] = tree * (1 - lod[need]) + flat[need] * lod[need]
    return out


def rock_detail(n, X, Z, fp, base, steep, layer=36.0, amount=1.0, terraces=0.4):
    """Crags, ledges and fractures for rock faces (`steep` in 0..1 says where). The
    terraces bend the slope into near-flat ledges and steep risers, which is where snow
    sticks on a real face."""
    big = ridged(n, X / F32(320), Z / F32(320), 5, footprint=fp / F32(320)) * F32(40)
    mid = ridged(n, X / F32(70) + 5, Z / F32(70), 5, footprint=fp / F32(70)) * F32(12)
    fine = fbm(n, X / F32(14), Z / F32(14), 4, footprint=fp / F32(14)) * F32(2.0)
    hh = base + fbm(n, X / F32(500) + 3, Z / F32(500), 3) * F32(40) + big * F32(0.5)
    # Beds of uneven thickness, so ledges do not repeat like a ladder.
    t = hh / F32(layer) + fbm(n, X / F32(900) + 9, Z / F32(900) + 1, 3) * F32(1.5)
    t = t + F32(0.35) * np.sin(t * F32(2.3))
    fr = t - np.floor(t)
    terr = (smoothstep(0.72, 1.0, fr) - fr) * F32(layer * terraces)
    terr = terr * smoothstep(layer * 0.6, layer * 0.2, fp)
    return (big + mid + fine + terr) * steep * F32(amount)


def alpine(n, treeline=2150.0, snowline=2600.0, meadow=1830.0, lake=1800.0):
    rock_dark = (0.06, 0.056, 0.052)
    rock_light = (0.33, 0.30, 0.26)
    snow = (0.86, 0.88, 0.92)
    forest = (0.025, 0.042, 0.022)
    grass = (0.10, 0.12, 0.045)
    scree = (0.26, 0.25, 0.23)

    def mat(c):
        h, ny, X, Z = c.h, c.ny, c.X, c.Z
        n1 = fbm(n, X / F32(700), Z / F32(700), 5, footprint=c.fp / F32(700))
        n2 = fbm(n, X / F32(60) + 7, Z / F32(60), 4, footprint=c.fp / F32(60))
        strata = fbm(n, h / F32(14) + X / F32(4000), Z / F32(4000) + 3, 3)
        col = mix(rock_dark, rock_light, np.clip(0.5 + 0.45 * strata + 0.25 * n2, 0, 1))
        sc = smoothstep(0.75, 0.9, ny) * smoothstep(treeline - 100, treeline + 200, h)
        col = mix(col, scree, sc * 0.6)
        g = smoothstep(0.62, 0.8, ny) * smoothstep(treeline + 250, treeline - 50, h + n1 * 150)
        col = mix(col, mix(grass, (0.15, 0.14, 0.06), np.clip(0.5 + n2, 0, 1)), g)
        f = smoothstep(treeline + 40, treeline - 120, h + n1 * 120) * smoothstep(0.5, 0.7, ny)
        f = f * smoothstep(meadow - 10, meadow + 10, h)
        col = mix(col, mix(forest, (0.04, 0.05, 0.025), np.clip(0.5 + n2 * 1.5, 0, 1)), f)
        sa = smoothstep(snowline - 150, snowline + 150, h + n1 * 260 + n2 * 40)
        # Snow on ledges (the detailed normal) and on broad, gentle snowfields.
        ledge = smoothstep(0.5, 0.78, ny + n2 * 0.1)
        field = smoothstep(0.62, 0.8, c.nys + n1 * 0.05)
        s = sa * np.maximum(ledge, field)
        col = mix(col, snow, s)
        c["snow"] = s
        return col

    return mat
