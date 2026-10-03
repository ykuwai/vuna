"""Scene description and the per-pixel shading pass that turns a traced depth buffer
into linear HDR radiance."""

import copy
import math
from dataclasses import dataclass, field

import numpy as np
from scipy import ndimage

from .atmosphere import R_G
from .noise import F32, Noise, fbm
from .render import SUN_RADIUS, APLut, Camera, march, unit


@dataclass
class Water:
    level: float
    color: tuple = (0.02, 0.05, 0.06)  # body albedo (what scatters back up)
    f0: float = 0.02
    ripple: object = None  # fn(X, Z, fp) -> (slope_x, slope_z)
    blur: float = 0.0  # extra vertical blur of the reflection in pixels at 1080p
    long_exposure: float = 0.0  # 0..1: smooths the reflection into a milky sheen
    glint: float = 0.0  # strength of direct sun glints
    glint_rough: float = 0.08
    foam: object = None  # fn(X, Z, depth, fp) -> 0..1 white water (surf, long-exposure haze)
    foam_albedo: float = 0.6
    refl_clear: float = 0.0  # ignore ground this close to the camera in reflections (we stand on it)


@dataclass
class Scene:
    name: str
    atm: object
    hfov: float = 60.0
    horizon: float = 0.5
    cam_pos: tuple = (0.0, 2.0, 0.0)
    yaw: float = 0.0
    terrain: object = None
    material: object = None  # fn(ctx) -> albedo (N, 3)
    z_near: float = 5.0
    z_far: float = 60000.0
    steps: int = 2600
    water: Water = None
    clouds: list = field(default_factory=list)
    sky_extra: list = field(default_factory=list)  # fn(scene, cam, px, py, dirs) -> rgb
    fogs: list = field(default_factory=list)
    surface_extra: list = field(default_factory=list)  # fn(scene, ctx, L) -> L
    sun_disc: float = 1.0
    sun_scale: float = 1.0  # multiplies direct sunlight on the ground
    ambient: float = 1.0  # multiplies sky light on the ground
    ambient_tint: tuple = (1.0, 1.0, 1.0)
    exposure: float = 1.0
    grade: dict = field(default_factory=dict)
    hfn_override: object = None  # used for mirrored renders
    sky_override: object = None  # fn(scene, cam, ap, px, py, dirs) -> rgb, replaces the sky
    aspect_safe: bool = True
    cliff_detail: float = 0.7  # relief added on near-vertical faces (see _cliff_normals)
    _e_sky: object = None

    def render(self, W, H, log=print):
        return render_hdr(self, W, H, log=log)

    def e_sky(self):
        if self._e_sky is None:
            self._e_sky = self.atm.sky_irradiance(self.cam_pos[1])
        return self._e_sky


class Ctx(dict):
    __getattr__ = dict.__getitem__


def _height_fn(scene):
    t = scene.terrain
    if scene.hfn_override is not None:
        return scene.hfn_override
    if scene.water is None:
        return t.height
    lvl = F32(scene.water.level)

    def h(X, Z, fp):
        return np.maximum(t.height(X, Z, fp), lvl)

    return h


def render_hdr(scene, W, H, bounds=None, log=print):
    """Renders linear radiance. With `bounds` (list of (z0, z1) ranges along the camera
    axis), returns one RGBA layer per range, the last one with the sky, for parallax
    video. Otherwise returns a single RGB image."""
    cam = Camera(W, H, scene.hfov, scene.horizon, scene.cam_pos, scene.yaw)
    if scene.terrain is not None:
        g = _height_fn(scene)(np.array([cam.pos[0]], F32), np.array([cam.pos[2]], F32), np.array([0.1], F32))[0]
        if g >= cam.pos[1]:
            raise ValueError(f"{scene.name}: camera at {cam.pos[1]:.1f} m is below the ground ({g:.1f} m)")
    ap = APLut(scene.atm, cam, step=max(4, int(round(W / 400))))
    refl = None
    if scene.water is not None and scene.terrain is not None:
        refl = _reflection(scene, cam, log)
    if bounds is None:
        z = march(cam, _height_fn(scene), scene.z_near, scene.z_far, scene.steps) if scene.terrain else np.full((H, W), np.inf, F32)
        img, _ = shade(scene, cam, ap, z, refl, sky=True)
        return img
    layers = []
    for i, (z0, z1) in enumerate(bounds):
        last = i == len(bounds) - 1
        n = max(400, int(scene.steps * math.log(z1 / z0) / math.log(scene.z_far / scene.z_near)))
        z = march(cam, _height_fn(scene), z0, z1, n)
        img, alpha = shade(scene, cam, ap, z, refl, sky=last)
        layers.append((img, alpha, z))
    return layers


def _reflection(scene, cam, log):
    lvl = F32(scene.water.level)
    mcam = cam.mirror(scene.water.level)
    t = scene.terrain

    cx, cz = F32(cam.pos[0]), F32(cam.pos[2])
    clear = F32(scene.water.refl_clear)

    def h(X, Z, fp):
        v = t.height(X, Z, fp)
        keep = v > lvl
        if clear > 0:
            keep &= np.hypot(X - cx, Z - cz) > clear
        return np.where(keep, v, F32(-1e5))

    ms = copy.copy(scene)
    ms.water = None
    ms.hfn_override = h
    ms.cam_pos = tuple(mcam.pos)
    ms._e_sky = scene.e_sky()
    ms.fogs = [fg.mirrored(scene.water.level) if hasattr(fg, "mirrored") else fg for fg in scene.fogs]
    ap = APLut(scene.atm, mcam, step=max(4, int(round(cam.W / 400))))
    z = march(mcam, h, scene.z_near, scene.z_far, scene.steps)
    img, _ = shade(ms, mcam, ap, z, None, sky=True)
    return img


def shade(scene, cam, ap, zbuf, refl, sky=True, tile=128):
    H, W = zbuf.shape
    out = np.zeros((H, W, 3), F32)
    alpha = np.zeros((H, W), F32)
    dist = np.zeros((H, W), F32)
    for r0 in range(0, H, tile):
        r1 = min(H, r0 + tile)
        py, px = np.mgrid[r0:r1, 0:W].astype(F32)
        py += F32(0.5)
        px += F32(0.5)
        z = zbuf[r0:r1]
        hit = np.isfinite(z)
        L = np.zeros((r1 - r0, W, 3), F32)
        dist_all = np.full(z.shape, np.inf, F32)
        if hit.any():
            Lh, dh = _shade_surface(scene, cam, ap, px[hit], py[hit], z[hit], refl)
            L[hit] = Lh
            dist_all[hit] = dh
        a = hit.astype(F32)
        if sky and (~hit).any():
            m = ~hit
            L[m] = _shade_sky(scene, cam, ap, px[m], py[m])
            a[m] = 1
        out[r0:r1] = L
        alpha[r0:r1] = a
        dist[r0:r1] = np.where(np.isfinite(dist_all), dist_all, F32(2e5))
    if scene.fogs:
        _fog_pass(scene, cam, out, alpha, dist)
    return out, alpha


def _fog_at(scene, cam, px, py, d):
    """Transmittance and in-scattered light of all fog layers along the given rays."""
    dx, dy, dz = cam.ray(px, py)
    ux, uy, uz, _ = unit(dx, dy, dz)
    T = np.ones(d.shape, F32)
    S = np.zeros(d.shape + (3,), F32)
    for fg in scene.fogs:
        t, s = fg.apply(scene, cam, ux, uy, uz, d)
        S = S * t[:, None] + s
        T = T * t
    return T, S


def _fog_pass(scene, cam, img, alpha, dist, tile=96):
    """Fog is smooth, so it is integrated at half resolution with more care (and less
    noise) and brought back up with a depth-aware (joint bilateral) upsample, so that
    a near ridge does not pick up the fog of the valley behind it."""
    H, W = dist.shape
    k = 2 if W >= 1400 else 1
    if k == 1:
        for r0 in range(0, H, tile):
            r1 = min(H, r0 + tile)
            py, px = np.mgrid[r0:r1, 0:W].astype(F32) + F32(0.5)
            m = alpha[r0:r1] > 0
            if not m.any():
                continue
            T, S = _fog_at(scene, cam, px[m], py[m], dist[r0:r1][m])
            blk = img[r0:r1]
            blk[m] = blk[m] * T[:, None] + S
        return
    h2, w2 = (H + k - 1) // k, (W + k - 1) // k
    cy_ = np.minimum((np.arange(h2) * k + k // 2), H - 1)
    cx_ = np.minimum((np.arange(w2) * k + k // 2), W - 1)
    dl = dist[np.ix_(cy_, cx_)]
    al = alpha[np.ix_(cy_, cx_)]
    Tl = np.ones((h2, w2), F32)
    Sl = np.zeros((h2, w2, 3), F32)
    for r0 in range(0, h2, tile):
        r1 = min(h2, r0 + tile)
        py = (cy_[r0:r1, None] + F32(0.5)) * np.ones((1, w2), F32)
        px = (cx_[None, :] + F32(0.5)) * np.ones((r1 - r0, 1), F32)
        m = al[r0:r1] > 0
        if not m.any():
            continue
        T, S = _fog_at(scene, cam, px[m], py[m], dl[r0:r1][m])
        tb = Tl[r0:r1]
        sb = Sl[r0:r1]
        tb[m] = T
        sb[m] = S
    # A light blur hides the per-pixel jitter of the integration.
    Tl = ndimage.gaussian_filter(Tl, 0.8)
    Sl = ndimage.gaussian_filter(Sl, (0.8, 0.8, 0))
    ldl = np.log(np.maximum(dl, 1e-3)).astype(F32)
    for r0 in range(0, H, tile * k):
        r1 = min(H, r0 + tile * k)
        fy = (np.arange(r0, r1, dtype=F32) + 0.5) / k - 0.5
        fx = (np.arange(W, dtype=F32) + 0.5) / k - 0.5
        y0 = np.clip(np.floor(fy).astype(int), 0, h2 - 1)
        x0 = np.clip(np.floor(fx).astype(int), 0, w2 - 1)
        y1 = np.minimum(y0 + 1, h2 - 1)
        x1 = np.minimum(x0 + 1, w2 - 1)
        wy = np.clip(fy - y0, 0, 1)[:, None]
        wx = np.clip(fx - x0, 0, 1)[None, :]
        ld = np.log(np.maximum(dist[r0:r1], 1e-3))
        accT = np.zeros(ld.shape, F32)
        accS = np.zeros(ld.shape + (3,), F32)
        wsum = np.zeros(ld.shape, F32)
        for yy, wyy in ((y0, 1 - wy), (y1, wy)):
            for xx, wxx in ((x0, 1 - wx), (x1, wx)):
                sel = np.ix_(yy, xx)
                wd = np.exp(-(((ld - ldl[sel]) / F32(0.12)) ** 2)) + F32(1e-4)
                w = (wyy * wxx) * wd * (al[sel] > 0)
                accT += Tl[sel] * w
                accS += Sl[sel] * w[..., None]
                wsum += w
        ok = wsum > 1e-6
        T = np.where(ok, accT / np.maximum(wsum, 1e-6), 1)
        S = np.where(ok[..., None], accS / np.maximum(wsum, 1e-6)[..., None], 0)
        blk = img[r0:r1]
        m = alpha[r0:r1] > 0
        blk[m] = blk[m] * T[m][:, None] + S[m]


def _shade_sky(scene, cam, ap, px, py):
    dx, dy, dz = cam.ray(px, py)
    ux, uy, uz, _ = unit(dx, dy, dz)
    if scene.sky_override is not None:
        L = scene.sky_override(scene, cam, ap, px, py, (ux, uy, uz))
    else:
        L = ap.sky(px, py)
    atm = scene.atm
    for fn in scene.sky_extra:
        L = L + fn(scene, cam, px, py, (ux, uy, uz))
    if scene.sun_disc > 0:
        s = atm.sun
        c = ux * F32(s[0]) + uy * F32(s[1]) + uz * F32(s[2])
        ang = np.arccos(np.clip(c, -1, 1))
        m = ang < SUN_RADIUS * 1.5
        if m.any():
            r = np.clip(ang[m] / SUN_RADIUS, 0, 1.5)
            limb = np.where(r < 1, 0.4 + 0.6 * np.sqrt(np.clip(1 - r * r, 0, 1)), 0)
            edge = np.clip((1.5 - r) * 2, 0, 1) * (r >= 1) * 0.0
            tr = atm.transmittance(np.full(r.shape, cam.pos[1]), uy[m])
            rad = atm.sun_e / (math.pi * SUN_RADIUS**2)
            L[m] += (tr * rad * (limb + edge)[:, None] * scene.sun_disc).astype(F32)
    for cl in scene.clouds:
        Lc, ac = cl.shade(scene, cam, ap, px, py, (ux, uy, uz))
        L = L * (1 - ac[:, None]) + Lc
    return L


def surface_ctx(scene, cam, px, py, z):
    a = (px - F32(cam.cx)) / F32(cam.f)
    b = (F32(cam.cy) - py) / F32(cam.f)
    dxw = a * F32(cam.cs) + F32(cam.sn)
    dzw = -a * F32(cam.sn) + F32(cam.cs)
    X = F32(cam.pos[0]) + z * dxw
    Z = F32(cam.pos[2]) + z * dzw
    norm = np.sqrt(a * a + b * b + 1)
    dist = z * norm
    fp = dist / F32(cam.f)
    return X, Z, dist, fp, (dxw / norm, b / norm, dzw / norm)


_CLIFF_NOISE = Noise(977)


def _cliff_normals(scene, X, Z, h, fp, nx, ny, nz):
    """A height field cannot vary along a vertical face: every pixel down a cliff sees the
    same point of the map, which shades the face in vertical stripes. On steep faces the
    normal is therefore bent by noise laid out on the face itself (across it and up it),
    giving ledges, cracks and bulges."""
    steep = np.clip((F32(0.55) - ny) / F32(0.35), 0, 1)
    m = steep > 0
    if not m.any():
        return nx, ny, nz
    k = F32(scene.cliff_detail)
    hl = np.sqrt(nx[m] ** 2 + nz[m] ** 2) + F32(1e-6)
    tx, tz = -nz[m] / hl, nx[m] / hl  # horizontal direction along the face
    u = (X[m] * tx + Z[m] * tz)
    v = h[m]
    f = fp[m]
    a = fbm(_CLIFF_NOISE, u / F32(9.0), v / F32(5.0), 5, footprint=f / F32(5.0))
    b = fbm(_CLIFF_NOISE, u / F32(9.0) + 31.0, v / F32(5.0) + 7.0, 5, footprint=f / F32(5.0))
    # Ledges: steps in height bend the normal up and down.
    led = fbm(_CLIFF_NOISE, u / F32(40.0) + 3.0, v / F32(2.2), 3, footprint=f / F32(2.2))
    w = steep[m] * k
    nnx = nx[m] + (tx * a) * w
    nnz = nz[m] + (tz * a) * w
    nny = ny[m] + (b * F32(0.6) + led * F32(0.9)) * w
    ln = np.sqrt(nnx * nnx + nny * nny + nnz * nnz) + F32(1e-6)
    nx = nx.copy()
    ny = ny.copy()
    nz = nz.copy()
    nx[m], ny[m], nz[m] = nnx / ln, nny / ln, nnz / ln
    return nx, ny, nz


def _shade_surface(scene, cam, ap, px, py, z, refl):
    t = scene.terrain
    atm = scene.atm
    X, Z, dist, fp, (vx, vy, vz) = surface_ctx(scene, cam, px, py, z)
    h0 = t.height(X, Z, fp)
    e = np.maximum(fp * F32(0.9), F32(0.006))
    hx = t.height(X + e, Z, fp)
    hz = t.height(X, Z + e, fp)
    nx = -(hx - h0) / e
    nz = -(hz - h0) / e
    nl = np.sqrt(nx * nx + 1 + nz * nz)
    nx, ny, nz = nx / nl, 1 / nl, nz / nl
    del hx, hz
    if scene.cliff_detail > 0:
        nx, ny, nz = _cliff_normals(scene, X, Z, h0, fp, nx, ny, nz)
    s = atm.sun
    water = np.zeros(h0.shape, bool)
    if scene.water is not None:
        water = h0 < F32(scene.water.level)
    ctx = Ctx(
        X=X, Z=Z, h=h0, nx=nx, ny=ny, nz=nz, fp=fp, dist=dist, vx=vx, vy=vy, vz=vz,
        px=px, py=py, water=water, scene=scene,
    )
    shadow = t.sample(t.shadow, X, Z) if t.shadow is not None else np.ones_like(h0)
    ao = t.sample(t.ao, X, Z) if t.ao is not None else np.ones_like(h0)
    ctx["shadow"] = shadow
    ctx["ao"] = ao
    ctx["nys"] = t.sample(t.nys, X, Z) if getattr(t, "nys", None) is not None else ny
    alb = scene.material(ctx).astype(F32)
    # Sunlight at the point (the local vertical tilts with the curved Earth).
    mu_s = F32(s[1]) + (X * F32(s[0]) + Z * F32(s[2])) / F32(R_G)
    hh = np.maximum(h0, F32(scene.water.level) if scene.water is not None else F32(0))
    E = atm.sunlight(hh, mu_s) * F32(scene.sun_scale)
    ndl = np.clip(nx * F32(s[0]) + ny * F32(s[1]) + nz * F32(s[2]), 0, 1)
    if "ndl" in ctx:
        ndl = ctx["ndl"]
    vis = ndl * ctx["shadow"]
    if "sun_vis" in ctx:
        vis = vis * ctx["sun_vis"]
    esky = scene.e_sky() * np.asarray(scene.ambient_tint, F32) * F32(scene.ambient)
    amb = (F32(0.55) + F32(0.45) * ny) * ao
    if "amb_vis" in ctx:
        amb = amb * ctx["amb_vis"]
    L = alb / F32(math.pi) * (E * vis[:, None] + esky[None, :] * amb[:, None])
    ctx["E_sun"] = E
    ctx["E_sky"] = esky
    if "emit" in ctx:
        L = L + ctx["emit"]
    for fn in scene.surface_extra:
        L = fn(scene, ctx, L)
    if water.any() and refl is not None:
        L[water] = _shade_water(scene, cam, ctx, water, refl, E, esky)
    S, T = ap.lookup(px, py, dist)
    return L * T + S, dist


def _shade_water(scene, cam, ctx, m, refl, E, esky):
    w = scene.water
    X, Z, fp = ctx.X[m], ctx.Z[m], ctx.fp[m]
    px, py = ctx.px[m], ctx.py[m]
    vx, vy, vz = ctx.vx[m], ctx.vy[m], ctx.vz[m]
    H = cam.H
    if w.ripple is not None:
        sx, sz = w.ripple(X, Z, fp)
    else:
        sx = np.zeros_like(X)
        sz = np.zeros_like(X)
    # Slope along the view direction tilts the reflected ray up/down (strong); across
    # it, sideways (weak at grazing angles).
    hv = np.sqrt(vx * vx + vz * vz) + F32(1e-6)
    along = (sx * vx + sz * vz) / hv
    across = (sx * vz - sz * vx) / hv
    scale = F32(cam.f)
    dy = F32(2) * along * scale
    dxp = F32(2) * across * scale * np.abs(vy)
    yy = (F32(H) - py) - F32(0.5) + dy
    xx = px - F32(0.5) + dxp
    src = refl
    if w.blur > 0 or w.long_exposure > 0:
        sig_y = w.blur * H / 1080.0
        src = ndimage.gaussian_filter(refl, (max(sig_y, 0.01), max(sig_y * 0.15, 0.01), 0))
        if w.long_exposure > 0:
            soft = ndimage.gaussian_filter(refl, (H * 0.07, H * 0.025, 0))
            src = src * (1 - w.long_exposure) + soft * w.long_exposure
    yy = np.clip(yy, 0, src.shape[0] - 1)
    R = np.stack(
        [ndimage.map_coordinates(src[:, :, c], [yy, xx], order=1, mode="nearest") for c in range(3)], -1
    )
    # Fresnel with the perturbed normal.
    nlen = np.sqrt(sx * sx + 1 + sz * sz)
    cos_i = np.clip((vx * sx - vy + vz * sz) / nlen, 0.02, 1)
    F = F32(w.f0) + F32(1 - w.f0) * (1 - cos_i) ** 5
    body = np.asarray(w.color, F32)[None, :] * (E[m] * F32(max(scene.atm.sun[1], 0.0)) + esky[None, :]) / F32(math.pi)
    L = R * F[:, None] + body * (1 - F[:, None])
    if w.foam is not None:
        depth = F32(w.level) - ctx.h[m]
        fo = w.foam(X, Z, depth, fp)
        lit = (E[m] * F32(max(scene.atm.sun[1], 0.05)) * F32(0.6) + esky[None, :]) / F32(math.pi)
        L = L * (1 - fo[:, None]) + lit * (F32(w.foam_albedo) * fo)[:, None]
    if w.glint > 0:
        s = scene.atm.sun
        # Half vector between the view and the sun, against the ripple normal.
        hx_, hy_, hz_ = -vx + F32(s[0]), -vy + F32(s[1]), -vz + F32(s[2])
        hl = np.sqrt(hx_ * hx_ + hy_ * hy_ + hz_ * hz_)
        nxn, nyn, nzn = -sx / nlen, 1 / nlen, -sz / nlen
        ndh = np.clip((hx_ * nxn + hy_ * nyn + hz_ * nzn) / hl, 1e-4, 1)
        a2 = F32(w.glint_rough**2)
        t2 = (1 - ndh * ndh) / (ndh * ndh)
        D = np.exp(-t2 / a2) / (F32(math.pi) * a2 * ndh**4)
        L = L + E[m] * (D * F * F32(w.glint) / (4 * cos_i))[:, None]
    return L.astype(F32)
