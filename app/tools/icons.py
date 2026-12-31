#!/usr/bin/env python3
"""Turns drawings of Lucide (ISC) into strokes for the canvas: stage/icons.blood.

    tools/icons.py <folder with the svg files> name [name ...] > stage/icons.blood
"""
import math
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path


def arc(p, rx, ry, turn, large, sweep, q):
    """An elliptic arc as quadratic curves of at most 45 degrees (SVG, F.6.5)."""
    if p == q or not rx or not ry:
        return [line(p, q)]
    c, s = math.cos(math.radians(turn)), math.sin(math.radians(turn))
    dx, dy = (p[0] - q[0]) / 2, (p[1] - q[1]) / 2
    x, y = c * dx + s * dy, -s * dx + c * dy
    grow = max(1, math.sqrt(x * x / rx**2 + y * y / ry**2))
    rx, ry = rx * grow, ry * grow
    left = max(0, rx**2 * ry**2 - rx**2 * y * y - ry**2 * x * x)
    k = math.sqrt(left / (rx**2 * y * y + ry**2 * x * x)) * (1 if large != sweep else -1)
    cx, cy = k * rx * y / ry, -k * ry * x / rx
    mx = c * cx - s * cy + (p[0] + q[0]) / 2
    my = s * cx + c * cy + (p[1] + q[1]) / 2
    a = math.atan2((y - cy) / ry, (x - cx) / rx)
    b = math.atan2((-y - cy) / ry, (-x - cx) / rx) - a
    if sweep and b < 0:
        b += math.tau
    if not sweep and b > 0:
        b -= math.tau
    count = max(1, math.ceil(abs(b) / (math.pi / 4) - 1e-6))

    def at(t, far=1.0):
        u, v = rx * math.cos(t) * far, ry * math.sin(t) * far
        return c * u - s * v + mx, s * u + c * v + my

    step = b / count
    far = 1 / math.cos(step / 2)
    return [(at(a + i * step), at(a + (i + 0.5) * step, far), at(a + (i + 1) * step)) for i in range(count)]


def line(p, q):
    return p, ((p[0] + q[0]) / 2, (p[1] + q[1]) / 2), q


def cubic(p, a, b, q):
    """Two quadratic curves, which is enough for something this small."""
    mid = lambda u, v: ((u[0] + v[0]) / 2, (u[1] + v[1]) / 2)
    pa, ab, bq = mid(p, a), mid(a, b), mid(b, q)
    l, r = mid(pa, ab), mid(ab, bq)
    m = mid(l, r)
    near = lambda s, u, v, e: ((3 * u[0] + 3 * v[0] - s[0] - e[0]) / 4, (3 * u[1] + 3 * v[1] - s[1] - e[1]) / 4)
    return [(p, near(p, pa, l, m), m), (m, near(m, r, bq, q), q)]


def path(d):
    words = re.findall(r"[a-zA-Z]|-?(?:\d+\.\d*|\.\d+|\d+)(?:e-?\d+)?", d)
    # The flags of an arc may stand together, as in `0 01`.
    out, at, start, i, command, last = [], (0.0, 0.0), (0.0, 0.0), 0, "", None

    def number():
        nonlocal i
        i += 1
        return float(words[i - 1])

    def flag():
        nonlocal i
        word = words[i]
        if len(word) > 1:
            words[i] = word[1:]
            return word[0] == "1"
        i += 1
        return word == "1"

    def point():
        x, y = number(), number()
        return (at[0] + x, at[1] + y) if command.islower() else (x, y)

    while i < len(words):
        if words[i].isalpha():
            command = words[i]
            i += 1
        kind, smooth = command.lower(), None
        if kind == "m":
            at = start = point()
            command = "l" if command == "m" else "L"
        elif kind == "z":
            out.append(line(at, start))
            at = start
        elif kind in "lhv":
            x, y = at
            if kind == "l":
                x, y = point()
            elif kind == "h":
                x = number() + (at[0] if command == "h" else 0)
            else:
                y = number() + (at[1] if command == "v" else 0)
            out.append(line(at, (x, y)))
            at = (x, y)
        elif kind == "a":
            rx, ry, turn = number(), number(), number()
            large, sweep = flag(), flag()
            to = point()
            out += arc(at, rx, ry, turn, large, sweep, to)
            at = to
        elif kind in "cs":
            a = point() if kind == "c" else ((2 * at[0] - last[0], 2 * at[1] - last[1]) if last else at)
            smooth, to = point(), point()
            out += cubic(at, a, smooth, to)
            at = to
        else:
            raise SystemExit(f"cannot draw {command!r} in {d!r}")
        last = smooth
    return out


def strokes(svg):
    out = []
    for one in ET.parse(svg).getroot().iter():
        tag = one.tag.split("}")[-1]
        get = lambda name: float(one.get(name, 0))
        if tag == "path":
            out += path(one.get("d"))
        elif tag in ("circle", "ellipse"):
            x, y, rx, ry = get("cx"), get("cy"), get("rx") or get("r"), get("ry") or get("r")
            left, right = (x - rx, y), (x + rx, y)
            out += arc(left, rx, ry, 0, False, True, right) + arc(right, rx, ry, 0, False, True, left)
        elif tag == "line":
            out.append(line((get("x1"), get("y1")), (get("x2"), get("y2"))))
        elif tag == "rect":
            x, y, w, h, r = get("x"), get("y"), get("width"), get("height"), get("rx") or get("ry")
            out += path(
                f"M{x + r} {y}h{w - 2 * r}a{r} {r} 0 0 1 {r} {r}v{h - 2 * r}a{r} {r} 0 0 1 {-r} {r}"
                f"h{-(w - 2 * r)}a{r} {r} 0 0 1 {-r} {-r}v{-(h - 2 * r)}a{r} {r} 0 0 1 {r} {-r}"
            )
        elif tag == "polyline":
            all = [float(number) for number in re.split(r"[ ,]+", one.get("points").strip())]
            points = list(zip(all[::2], all[1::2]))
            out += [line(p, q) for p, q in zip(points, points[1:])]
        elif tag == "polygon":
            raise SystemExit(f"cannot draw <{tag}> in {svg}")
    return [one for one in out if one[0] != one[2]]


folder, names = Path(sys.argv[1]), sys.argv[2:]
print("/// Drawings of Lucide (ISC), written by tools/icons.py. Each stroke is a curve")
print("/// from one point over another to a third, on a field of 24 by 24.")
print("namespace bicuspid.app.icons\n")
print("@derive(Copy, Eq)\npub enum Icon {")
for name in names:
    print(f"    {''.join(word.title() for word in name.split('-'))},")
print("}\n")
total = {name: strokes(folder / f"{name}.svg") for name in names}
print("/// Where the strokes of an icon begin in `STROKES`, and where they end.")
print("pub fn Icon.span(icon: Icon) -> (u64, u64) {\n    match icon {")
at = 0
for name, all in total.items():
    print(f"        .{''.join(word.title() for word in name.split('-'))} => ({at}, {at + len(all)}),")
    at += len(all)
print("    }\n}")
print(f"\npub const STROKES: [[f32; 6]; {at}] = [")
for all in total.values():
    for one in all:
        print("    [" + ", ".join(f"{value:.3f}" for point in one for value in point) + "],")
print("]")
