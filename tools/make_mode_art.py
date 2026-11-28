"""Draws the two pictures of the mode chooser (assets/art/mode_pts.jpg, assets/art/mode_replay.jpg) from code.

    python -I tools/make_mode_art.py

Nothing is taken from AA Classic or any other picture: every shape, glow and spark is drawn here, with a fixed random
seed, so the same files come out every time.

- PTS: the arena. A stone ring in perspective with ember-lit rune circles, the arena wall and its pillars behind, a
  shaft of light, two crossed blades over the centre and the sparks where they meet.
- Replay: a moment played again. A timeline dial with its playhead, the afterimages of one sword swing echoing
  backwards, a grid floor fading into the distance and a timeline with its marked moments.

The window shows them in greyscale and brings one to colour under the mouse (gui/screens/chooser.rs), so each is built
on one strong hue: ember orange for PTS, cold teal for Replay.
"""
import math
import os

import numpy as np
from PIL import Image, ImageDraw, ImageFilter

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "assets", "art")
W, H = 1080, 1260
S = 2  # drawn at twice the size, then made smaller (smooth edges)


def canvas():
    return np.zeros((H * S, W * S, 3), np.float32)


def layer():
    return Image.new("L", (W * S, H * S), 0)


def to_arr(img):
    return np.asarray(img, np.float32) / 255.0


def add(base, mask, color, strength=1.0):
    """Adds light: `mask` (0..1) times `color` (0..255 rgb)."""
    base += mask[..., None] * np.array(color, np.float32)[None, None, :] * strength


def over(base, mask, color):
    """Paints `color` over `base` where `mask` is (0..1)."""
    m = mask[..., None]
    base[:] = base * (1 - m) + np.array(color, np.float32)[None, None, :] * m


def blur(img, r):
    return img.filter(ImageFilter.GaussianBlur(r * S))


def radial(cx, cy, rx, ry):
    y, x = np.mgrid[0 : H * S, 0 : W * S].astype(np.float32)
    return np.sqrt(((x - cx * S) / (rx * S)) ** 2 + ((y - cy * S) / (ry * S)) ** 2)


def finish(base, rng, name, tint):
    # vignette, a little grain, then the smaller size
    v = radial(W / 2, H * 0.48, W * 0.78, H * 0.72)
    base *= np.clip(1.25 - v * 0.75, 0.18, 1.0)[..., None]
    base += rng.normal(0, 3.2, base.shape[:2])[..., None] * np.array(tint, np.float32)[None, None, :]
    # a gentle tone curve: highlights roll off instead of clipping flat
    base = 255.0 * (1.0 - np.exp(-np.clip(base, 0, None) / 210.0)) / (1.0 - math.exp(-255.0 / 210.0))
    img = Image.fromarray(np.clip(base, 0, 255).astype(np.uint8), "RGB").resize((W, H), Image.LANCZOS)
    path = os.path.join(OUT, name)
    img.save(path, quality=90, optimize=True, progressive=True)
    print(name, img.size, os.path.getsize(path))


def ellipse_ring(draw, cx, cy, rx, ry, width):
    draw.ellipse([(cx - rx) * S, (cy - ry) * S, (cx + rx) * S, (cy + ry) * S], outline=255, width=max(1, int(width * S)))


def blade(cx, cy, length, angle_deg, width):
    """A straight sword standing at (cx, cy) (the crossguard), its point `length` away along `angle_deg` (0 = up)."""
    a = math.radians(angle_deg)
    ux, uy = math.sin(a), -math.cos(a)  # towards the point
    px, py = -uy, ux  # across
    def at(t, s):
        return ((cx + ux * t + px * s) * S, (cy + uy * t + py * s) * S)
    w = width
    blade_poly = [at(0, -w * 0.5), at(length * 0.86, -w * 0.42), at(length, 0), at(length * 0.86, w * 0.42), at(0, w * 0.5)]
    fuller = [at(length * 0.04, -w * 0.08), at(length * 0.8, -w * 0.05), at(length * 0.8, w * 0.05), at(length * 0.04, w * 0.08)]
    guard = [at(-w * 0.35, -w * 2.6), at(w * 0.15, -w * 2.9), at(w * 0.35, -w * 2.6), at(w * 0.35, w * 2.6), at(w * 0.15, w * 2.9), at(-w * 0.35, w * 2.6)]
    grip = [at(-w * 0.35, -w * 0.32), at(-length * 0.26, -w * 0.28), at(-length * 0.26, w * 0.28), at(-w * 0.35, w * 0.32)]
    pommel = at(-length * 0.26 - w * 0.55, 0)
    return blade_poly, fuller, guard, grip, pommel, (ux, uy), (px, py)


def pts(rng):
    base = canvas()
    # the air: warm dark, lit from the ring
    r = radial(W / 2, H * 0.62, W * 0.9, H * 0.7)
    add(base, np.clip(1 - r, 0, 1) ** 1.6, (120, 52, 18), 0.9)
    base += np.array((10, 8, 8), np.float32)

    cx, cy, rx, ry = W / 2, H * 0.73, W * 0.66, H * 0.15

    # the arena wall behind the ring: a dark band with pillars, lit from below
    wall = layer()
    d = ImageDraw.Draw(wall)
    top = cy - ry - H * 0.2
    d.rectangle([0, top * S, W * S, (cy - ry * 0.2) * S], fill=255)
    wm = to_arr(wall)
    over(base, wm * 0.9, (22, 15, 12))
    pill = layer()
    d = ImageDraw.Draw(pill)
    for i in range(-6, 7):
        t = i / 6.0
        x = cx + t * rx * 1.05
        pw = 34 * (1 - abs(t) * 0.35)
        ph = H * 0.24 * (1 - abs(t) * 0.25)
        y1 = cy - ry * math.sqrt(max(0.0, 1 - min(1, abs(t)) ** 2)) - 6
        d.rectangle([(x - pw / 2) * S, (y1 - ph) * S, (x + pw / 2) * S, y1 * S], fill=255)
        # arch between pillars
        if i < 6:
            nx = cx + (i + 1) / 6.0 * rx * 1.05
            d.arc([x * S, (y1 - ph - 60) * S, nx * S, (y1 - ph + 60) * S], 180, 360, fill=255, width=10 * S)
    pm = to_arr(pill)
    over(base, pm, (34, 22, 16))
    # light rising on the pillars from the ring
    y, x = np.mgrid[0 : H * S, 0 : W * S].astype(np.float32)
    rise = np.clip((y / S - top) / (cy - top), 0, 1) ** 2.2
    add(base, pm * rise, (200, 90, 30), 0.55)

    # the ring's floor
    floor = layer()
    ImageDraw.Draw(floor).ellipse([(cx - rx) * S, (cy - ry) * S, (cx + rx) * S, (cy + ry) * S], fill=255)
    fm = to_arr(floor)
    fr = radial(cx, cy, rx, ry)
    over(base, fm, (30, 22, 18))
    add(base, fm * np.clip(1 - fr, 0, 1) ** 1.2, (170, 82, 34), 0.8)
    # stone joints: rings and spokes
    joints = layer()
    d = ImageDraw.Draw(joints)
    for k in (0.32, 0.55, 0.78):
        ellipse_ring(d, cx, cy, rx * k, ry * k, 2)
    for i in range(24):
        a = i / 24 * math.tau
        d.line([((cx + math.cos(a) * rx * 0.32) * S, (cy + math.sin(a) * ry * 0.32) * S), ((cx + math.cos(a) * rx) * S, (cy + math.sin(a) * ry) * S)], fill=255, width=2 * S)
    over(base, to_arr(joints) * fm * 0.7, (12, 9, 8))

    # rune circles, glowing ember
    runes = layer()
    d = ImageDraw.Draw(runes)
    ellipse_ring(d, cx, cy, rx * 0.9, ry * 0.9, 3)
    ellipse_ring(d, cx, cy, rx * 0.86, ry * 0.86, 1.5)
    ellipse_ring(d, cx, cy, rx * 0.44, ry * 0.44, 2.5)
    for i in range(48):
        a = i / 48 * math.tau
        r0, r1 = (0.865, 0.9) if i % 4 else (0.84, 0.92)
        d.line([((cx + math.cos(a) * rx * r0) * S, (cy + math.sin(a) * ry * r0) * S), ((cx + math.cos(a) * rx * r1) * S, (cy + math.sin(a) * ry * r1) * S)], fill=255, width=2 * S)
    rm = to_arr(runes)
    add(base, to_arr(blur(runes, 14)), (255, 110, 30), 1.3)
    add(base, to_arr(blur(runes, 4)), (255, 140, 50), 0.9)
    add(base, rm, (255, 210, 150), 0.9)

    # the shaft of light onto the centre
    shaft = layer()
    ImageDraw.Draw(shaft).polygon([((cx - 90) * S, 0), ((cx + 90) * S, 0), ((cx + 260) * S, cy * S), ((cx - 260) * S, cy * S)], fill=255)
    sm = to_arr(blur(shaft, 60)) * np.clip(y / S / cy, 0, 1) ** 0.7
    add(base, sm, (255, 170, 90), 0.33)

    # two crossed blades over the centre
    gx, gy = cx, H * 0.47
    lit = layer()
    dark = layer()
    rim = layer()
    dl, dd, dr = ImageDraw.Draw(lit), ImageDraw.Draw(dark), ImageDraw.Draw(rim)
    for ang in (-33, 33):
        # the blade's crossguard sits low, its point high and outwards
        a = math.radians(ang)
        base_x, base_y = gx - math.sin(a) * 250, gy + math.cos(a) * 250
        bl, fu, gu, gr, po, _, _ = blade(base_x, base_y, 560, ang, 40)
        dd.polygon(bl, fill=255)
        dd.polygon(gu, fill=255)
        dd.polygon(gr, fill=255)
        dd.ellipse([po[0] - 22 * S, po[1] - 22 * S, po[0] + 22 * S, po[1] + 22 * S], fill=255)
        dl.polygon(fu, fill=255)
        dr.polygon(bl, outline=255, width=3 * S)
        dr.polygon(gu, outline=255, width=3 * S)
    over(base, to_arr(dark), (16, 12, 11))
    # steel catching the light: brighter towards the top
    steel = to_arr(dark) * np.clip(1.2 - y / S / H * 1.4, 0, 1)
    add(base, steel, (90, 70, 60), 0.6)
    add(base, to_arr(lit) * to_arr(dark), (255, 200, 140), 0.55)
    add(base, to_arr(blur(rim, 3)), (255, 150, 60), 1.0)
    add(base, to_arr(rim), (255, 220, 170), 0.7)

    # the sparks where the blades cross
    sx, sy = gx, gy - 6
    sparks = layer()
    d = ImageDraw.Draw(sparks)
    for _ in range(140):
        a = rng.uniform(0, math.tau)
        r0 = rng.uniform(8, 40)
        r1 = r0 + rng.uniform(40, 330) * rng.uniform(0.2, 1) ** 1.5
        sag = rng.uniform(0, 40)
        p0 = (sx + math.cos(a) * r0, sy + math.sin(a) * r0)
        p1 = (sx + math.cos(a) * r1, sy + math.sin(a) * r1 + sag)
        d.line([(p0[0] * S, p0[1] * S), (p1[0] * S, p1[1] * S)], fill=int(rng.uniform(120, 255)), width=int(rng.uniform(1, 3) * S))
    add(base, to_arr(blur(sparks, 6)), (255, 120, 30), 1.6)
    add(base, to_arr(sparks), (255, 230, 170), 1.0)
    core = np.clip(1 - radial(sx, sy, 120, 120), 0, 1) ** 2.5
    add(base, core, (255, 210, 140), 1.2)
    add(base, np.clip(1 - radial(sx, sy, 380, 300), 0, 1) ** 2, (255, 120, 40), 0.6)

    # embers rising
    em = layer()
    d = ImageDraw.Draw(em)
    for _ in range(420):
        ex = rng.uniform(0, W)
        ey = rng.uniform(0, H) ** 1.0
        ey = H - (H - ey) * rng.uniform(0.3, 1.0)
        er = rng.uniform(0.8, 3.6) * (0.4 + ey / H)
        d.ellipse([(ex - er) * S, (ey - er) * S, (ex + er) * S, (ey + er) * S], fill=int(rng.uniform(60, 255)))
    add(base, to_arr(blur(em, 3)), (255, 120, 40), 1.2)
    add(base, to_arr(em), (255, 200, 130), 0.8)

    finish(base, rng, "mode_pts.jpg", (1.0, 0.8, 0.7))


def replay(rng):
    base = canvas()
    y, x = np.mgrid[0 : H * S, 0 : W * S].astype(np.float32)
    # night air, cold
    add(base, np.clip(1 - radial(W / 2, H * 0.42, W * 0.9, H * 0.65), 0, 1) ** 1.4, (20, 70, 90), 1.0)
    base += np.array((6, 9, 12), np.float32)

    horizon = H * 0.66
    # a grid floor fading into the distance
    grid = layer()
    d = ImageDraw.Draw(grid)
    vx = W / 2
    for i in range(-26, 27):
        d.line([(vx * S, horizon * S), ((vx + i * 120) * S, (H + 300) * S)], fill=255, width=2 * S)
    z = 1.0
    while z < 60:
        yy = horizon + (H - horizon) * 1.25 / z
        d.line([(0, yy * S), (W * S, yy * S)], fill=255, width=2 * S)
        z *= 1.33
    fade = np.clip((y / S - horizon) / (H - horizon), 0, 1) ** 1.4
    gm = to_arr(grid) * fade
    add(base, to_arr(blur(grid, 5)) * fade, (40, 200, 220), 0.5)
    add(base, gm, (120, 230, 240), 0.35)
    # the horizon's glow
    add(base, np.exp(-((y / S - horizon) / 26) ** 2), (60, 200, 220), 0.5)

    cx, cy, R = W / 2, H * 0.4, W * 0.37
    # the dial: ticks around, an inner ring
    dial = layer()
    d = ImageDraw.Draw(dial)
    for i in range(120):
        a = i / 120 * math.tau - math.pi / 2
        r0 = R * (0.9 if i % 10 == 0 else 0.94 if i % 5 == 0 else 0.965)
        d.line([((cx + math.cos(a) * r0) * S, (cy + math.sin(a) * r0) * S), ((cx + math.cos(a) * R) * S, (cy + math.sin(a) * R) * S)], fill=255 if i % 5 == 0 else 150, width=(3 if i % 10 == 0 else 2) * S)
    d.ellipse([(cx - R * 0.82) * S, (cy - R * 0.82) * S, (cx + R * 0.82) * S, (cy + R * 0.82) * S], outline=110, width=2 * S)
    d.ellipse([(cx - R * 1.04) * S, (cy - R * 1.04) * S, (cx + R * 1.04) * S, (cy + R * 1.04) * S], outline=80, width=1 * S)
    add(base, to_arr(blur(dial, 4)), (40, 190, 210), 0.7)
    add(base, to_arr(dial), (170, 235, 240), 0.6)

    # the played part of the moment: a bright arc and its playhead, going backwards (a replay)
    arc = layer()
    d = ImageDraw.Draw(arc)
    a0, a1 = -90, 205
    box = [(cx - R * 0.995) * S, (cy - R * 0.995) * S, (cx + R * 0.995) * S, (cy + R * 0.995) * S]
    d.arc(box, a0, a1, fill=255, width=9 * S)
    add(base, to_arr(blur(arc, 22)), (30, 200, 230), 1.3)
    add(base, to_arr(blur(arc, 5)), (80, 230, 250), 1.0)
    add(base, to_arr(arc), (210, 250, 255), 0.8)
    ha = math.radians(a1)
    hx, hy = cx + math.cos(ha) * R * 0.995, cy + math.sin(ha) * R * 0.995
    add(base, np.clip(1 - radial(hx, hy, 70, 70), 0, 1) ** 2, (120, 240, 255), 1.6)
    add(base, np.clip(1 - radial(hx, hy, 16, 16), 0, 1) ** 0.6, (240, 255, 255), 2.0)

    # one sword swing and its afterimages, each older one fainter and further back along the swing
    for k in range(8, -1, -1):
        swing = layer()
        d = ImageDraw.Draw(swing)
        start = 196 + k * 19
        sweep = 70
        r_out, r_in = R * (0.74 - k * 0.012), R * (0.5 - k * 0.006)
        poly = []
        steps = 48
        for j in range(steps + 1):
            t = j / steps
            a = math.radians(start + sweep * t)
            rr = r_out
            poly.append(((cx + math.cos(a) * rr) * S, (cy + math.sin(a) * rr) * S))
        for j in range(steps, -1, -1):
            t = j / steps
            a = math.radians(start + sweep * t)
            # a crescent: thick in the middle, a point at both ends
            rr = r_out - (r_out - r_in) * math.sin(t * math.pi) ** 0.8
            poly.append(((cx + math.cos(a) * rr) * S, (cy + math.sin(a) * rr) * S))
        d.polygon(poly, fill=255)
        alpha = 1.0 if k == 0 else 0.5 * (1 - k / 9) ** 1.5
        sm = to_arr(blur(swing, 1.2 + k * 0.9))
        add(base, sm, (40, 210, 235), 0.9 * alpha)
        if k == 0:
            add(base, to_arr(blur(swing, 18)), (30, 180, 220), 0.8)
            # the bright cutting edge
            edge = layer()
            ImageDraw.Draw(edge).arc([(cx - r_out) * S, (cy - r_out) * S, (cx + r_out) * S, (cy + r_out) * S], start + 4, start + sweep - 4, fill=255, width=4 * S)
            add(base, to_arr(blur(edge, 3)), (150, 245, 255), 1.4)
            add(base, to_arr(edge), (255, 255, 255), 1.0)

    # the rewind mark in the middle of the dial: two triangles pointing back
    mark = layer()
    d = ImageDraw.Draw(mark)
    s = 62
    for off in (-s * 0.95, s * 0.15):
        x0 = cx + off
        d.polygon([((x0 + s) * S, (cy - s * 0.8) * S), ((x0 + s) * S, (cy + s * 0.8) * S), (x0 * S, cy * S)], fill=255)
    add(base, to_arr(blur(mark, 16)), (30, 190, 220), 0.8)
    add(base, to_arr(mark), (200, 245, 250), 0.85)

    # the timeline: a long bar with its marked moments, low in the picture
    tl = layer()
    d = ImageDraw.Draw(tl)
    ty = H * 0.86
    x0, x1 = W * 0.12, W * 0.88
    d.line([(x0 * S, ty * S), (x1 * S, ty * S)], fill=120, width=3 * S)
    played = x0 + (x1 - x0) * 0.62
    d.line([(x0 * S, ty * S), (played * S, ty * S)], fill=255, width=5 * S)
    for t in (0.14, 0.31, 0.47, 0.71, 0.86):
        mx = x0 + (x1 - x0) * t
        m = 11
        d.polygon([(mx * S, (ty - m) * S), ((mx + m) * S, ty * S), (mx * S, (ty + m) * S), ((mx - m) * S, ty * S)], fill=255 if mx <= played else 150)
    add(base, to_arr(blur(tl, 8)), (30, 200, 230), 1.0)
    add(base, to_arr(tl), (200, 250, 255), 0.8)
    add(base, np.clip(1 - radial(played, ty, 46, 46), 0, 1) ** 2, (140, 245, 255), 1.6)

    # motes drifting in the air
    em = layer()
    d = ImageDraw.Draw(em)
    for _ in range(320):
        ex, ey = rng.uniform(0, W), rng.uniform(0, H * 0.9)
        er = rng.uniform(0.7, 3.0)
        d.ellipse([(ex - er) * S, (ey - er) * S, (ex + er) * S, (ey + er) * S], fill=int(rng.uniform(50, 230)))
    add(base, to_arr(blur(em, 3)), (40, 200, 230), 1.0)
    add(base, to_arr(em), (200, 250, 255), 0.6)

    finish(base, rng, "mode_replay.jpg", (0.7, 0.9, 1.0))


if __name__ == "__main__":
    os.makedirs(OUT, exist_ok=True)
    pts(np.random.default_rng(297))
    replay(np.random.default_rng(35))
