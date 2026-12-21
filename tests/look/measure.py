#!/usr/bin/env python3
"""Measures screenshots from shoot.sh. Standard library only (no Pillow, no numpy).

  measure.py pixel FILE X Y [--expect '#RRGGBB'] [--tol 6]
      Prints the colour at X, Y. With --expect, exits 1 unless every channel is within --tol.
  measure.py bar-height FILE [--x X] [--max 120] [--against WALL.png] [--expect H] [--tol 2]
      The height of a bar along the top edge. By default it is the row of the biggest colour step down column X
      (default 8); with --against it is the number of leading rows that differ from the same shot without the bar.
  measure.py corner-radius FILE X Y [--corner tl|tr|bl|br] [--probe 40] [--border 0] [--expect R] [--tol 2]
      The radius of the rounded corner of a box whose outermost corner pixel is X, Y (for tr, X is the box's last
      column; for bl and br, Y is its last row). The area the corner leaves uncovered tells the radius, so it is
      good to a fraction of a pixel. --probe must be bigger than the radius, and the box one colour along its top and
      side edges that far in (it is an error otherwise); what is inside the box is not read. --border N is for a box with an N px border or hairline.
  measure.py diff A.png B.png [--region X,Y,W,H] [--tol 0]
      Counts the pixels that differ by more than --tol on any channel. Exits 1 if there are any.
  measure.py contrast FILE X,Y,W,H [--vs OTHER.png] [--expect-drop 0.8]
      The luma range (brightest minus darkest, 0 to 255) of a region. With --vs, the drop from FILE's to OTHER's;
      with --expect-drop, exits 1 unless the drop is at least that (0.8 is "80 % less contrast").
  measure.py stripes OUT.png [--width 1280] [--height 800] [--period 16]
      A black and white striped picture, for a wallpaper that shows blur.
  measure.py selftest
      Runs test_measure.py.

Colours are '#RRGGBB'. Positions are pixels in the screenshot, counted from its top left.
"""

import argparse
import math
import os
import struct
import sys
import zlib


class Image:
    """RGBA pixels, row by row."""

    def __init__(self, width, height, data):
        self.width = width
        self.height = height
        self.data = data

    def get(self, x, y):
        at = (y * self.width + x) * 4
        return tuple(self.data[at : at + 4])

    def set(self, x, y, rgba):
        at = (y * self.width + x) * 4
        self.data[at : at + 4] = bytes(rgba)


def hex_of(rgba):
    return "#%02X%02X%02X" % tuple(rgba[:3])


def parse_hex(text):
    text = text.lstrip("#")
    if len(text) != 6:
        raise ValueError(f"not a #RRGGBB colour: {text!r}")
    return tuple(int(text[i : i + 2], 16) for i in (0, 2, 4))


def read_png(path):
    with open(path, "rb") as f:
        data = f.read()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"{path} is not a PNG")
    at = 8
    header = None
    palette = []
    alphas = []
    idat = bytearray()
    while at < len(data):
        (length,) = struct.unpack(">I", data[at : at + 4])
        kind = data[at + 4 : at + 8]
        body = data[at + 8 : at + 8 + length]
        at += 12 + length
        if kind == b"IHDR":
            header = struct.unpack(">IIBBBBB", body)
        elif kind == b"PLTE":
            palette = [tuple(body[i : i + 3]) for i in range(0, len(body), 3)]
        elif kind == b"tRNS":
            alphas = list(body)
        elif kind == b"IDAT":
            idat += body
        elif kind == b"IEND":
            break
    width, height, depth, colour, _, _, interlace = header
    if depth != 8 or interlace != 0:
        raise ValueError(f"{path}: only 8-bit, non-interlaced PNGs are read (got depth {depth}, interlace {interlace})")
    channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}[colour]
    raw = zlib.decompress(bytes(idat))
    stride = width * channels
    out = bytearray(width * height * 4)
    prev = bytearray(stride)
    for y in range(height):
        start = y * (stride + 1)
        kind = raw[start]
        row = bytearray(raw[start + 1 : start + 1 + stride])
        unfilter(kind, row, prev, channels)
        prev = row
        for x in range(width):
            p = row[x * channels : (x + 1) * channels]
            if colour == 6:
                px = (p[0], p[1], p[2], p[3])
            elif colour == 2:
                px = (p[0], p[1], p[2], 255)
            elif colour == 0:
                px = (p[0], p[0], p[0], 255)
            elif colour == 4:
                px = (p[0], p[0], p[0], p[1])
            else:
                r, g, b = palette[p[0]]
                px = (r, g, b, alphas[p[0]] if p[0] < len(alphas) else 255)
            at = (y * width + x) * 4
            out[at : at + 4] = bytes(px)
    return Image(width, height, out)


def unfilter(kind, row, prev, bpp):
    n = len(row)
    if kind == 0:
        return
    if kind == 1:
        for i in range(bpp, n):
            row[i] = (row[i] + row[i - bpp]) & 255
    elif kind == 2:
        for i in range(n):
            row[i] = (row[i] + prev[i]) & 255
    elif kind == 3:
        for i in range(n):
            a = row[i - bpp] if i >= bpp else 0
            row[i] = (row[i] + ((a + prev[i]) >> 1)) & 255
    elif kind == 4:
        for i in range(n):
            a = row[i - bpp] if i >= bpp else 0
            b = prev[i]
            c = prev[i - bpp] if i >= bpp else 0
            q = a + b - c
            pa, pb, pc = abs(q - a), abs(q - b), abs(q - c)
            p = a if pa <= pb and pa <= pc else b if pb <= pc else c
            row[i] = (row[i] + p) & 255
    else:
        raise ValueError(f"unknown PNG filter {kind}")


def write_png(path, img):
    raw = bytearray()
    stride = img.width * 4
    for y in range(img.height):
        raw.append(0)
        raw += img.data[y * stride : (y + 1) * stride]

    def chunk(kind, body):
        crc = zlib.crc32(kind + body) & 0xFFFFFFFF
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", crc)

    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n")
        f.write(chunk(b"IHDR", struct.pack(">IIBBBBB", img.width, img.height, 8, 6, 0, 0, 0)))
        f.write(chunk(b"IDAT", zlib.compress(bytes(raw), 6)))
        f.write(chunk(b"IEND", b""))


def distance(a, b):
    return max(abs(a[i] - b[i]) for i in range(3))


def bar_height(img, x, limit):
    """The row of the biggest colour step down column x within the first `limit` rows."""
    best, best_y = -1, 0
    for y in range(1, min(limit, img.height)):
        step = distance(img.get(x, y - 1), img.get(x, y))
        if step > best:
            best, best_y = step, y
    return best_y


def bar_height_against(img, wall, x, tol):
    """The number of leading rows of column x that differ from `wall` by more than tol."""
    rows = 0
    for y in range(min(img.height, wall.height)):
        if distance(img.get(x, y), wall.get(x, y)) <= tol:
            break
        rows += 1
    return rows


def corner_radius(img, x, y, corner="tl", probe=40, border=0):
    """The radius of the rounded corner at x, y, from the area the corner leaves uncovered.

    A box with a border of `border` px (a hairline, a 1 px glass edge) is measured by its fill inside the border,
    from the corner that many pixels in, and the border is added back: the ring's own colour is neither the
    background's nor the fill's, and would otherwise count as uncovered.
    """
    dx = -1 if corner in ("tr", "br") else 1
    dy = -1 if corner in ("bl", "br") else 1
    x, y, probe = x + dx * border, y + dy * border, probe - border
    bg = img.get(x, y)
    # The box's colour is read just inside its two straight edges, past the curve, where its content isn't.
    along_top = img.get(x + dx * (probe - 1), y + dy * 2)
    along_side = img.get(x + dx * 2, y + dy * (probe - 1))
    if distance(along_top, along_side) > 12:
        raise ValueError(
            f"the box isn't one colour near its corner ({hex_of(along_top)} along the top, {hex_of(along_side)} "
            "down the side): move the corner or make --probe smaller"
        )
    fill = tuple((along_top[i] + along_side[i]) // 2 for i in range(4))
    axis = [fill[i] - bg[i] for i in range(3)]
    norm = sum(v * v for v in axis)
    if norm == 0:
        raise ValueError("the corner and the inside of the box have the same colour: nothing to measure")
    # Row by row from the outside in, what isn't covered, up to the first pixel that is: anything inside the box
    # (an icon, text) is never reached.
    missing = 0.0
    for j in range(probe):
        for i in range(probe):
            p = img.get(x + dx * i, y + dy * j)
            cover = sum((p[k] - bg[k]) * axis[k] for k in range(3)) / norm
            if cover >= 0.98:
                break
            missing += 1.0 - min(1.0, max(0.0, cover))
    return math.sqrt(missing / (1.0 - math.pi / 4.0)) + border


def luma(p):
    return 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]


def luma_range(img, region):
    x, y, w, h = region
    values = [luma(img.get(i, j)) for j in range(y, y + h) for i in range(x, x + w)]
    return round(max(values) - min(values))


def diff(a, b, region=None, tol=0):
    """(number of pixels that differ by more than tol, the biggest channel difference)."""
    if (a.width, a.height) != (b.width, b.height):
        raise ValueError(f"sizes differ: {a.width}x{a.height} and {b.width}x{b.height}")
    x, y, w, h = region or (0, 0, a.width, a.height)
    count, biggest = 0, 0
    for j in range(y, y + h):
        for i in range(x, x + w):
            d = distance(a.get(i, j), b.get(i, j))
            biggest = max(biggest, d)
            if d > tol:
                count += 1
    return count, biggest


def stripes(width, height, period, a, b):
    """Vertical stripes, `period` wide in all, starting with colour a."""
    img = Image(width, height, bytearray(width * height * 4))
    for x in range(width):
        colour = a if (x % period) < period / 2 else b
        for y in range(height):
            img.set(x, y, (*colour, 255))
    return img


def region_of(text):
    parts = [int(v) for v in text.split(",")]
    if len(parts) != 4:
        raise ValueError("a region is X,Y,W,H")
    return tuple(parts)


def main(argv):
    parser = argparse.ArgumentParser(prog="measure.py", description="Measures screenshots from shoot.sh.")
    sub = parser.add_subparsers(dest="command", required=True)

    p = sub.add_parser("pixel")
    p.add_argument("file")
    p.add_argument("x", type=int)
    p.add_argument("y", type=int)
    p.add_argument("--expect")
    p.add_argument("--tol", type=int, default=6)

    p = sub.add_parser("bar-height")
    p.add_argument("file")
    p.add_argument("--x", type=int, default=8)
    p.add_argument("--max", type=int, default=120)
    p.add_argument("--against")
    p.add_argument("--expect", type=int)
    p.add_argument("--tol", type=int, default=2)

    p = sub.add_parser("corner-radius")
    p.add_argument("file")
    p.add_argument("x", type=int)
    p.add_argument("y", type=int)
    p.add_argument("--corner", choices=["tl", "tr", "bl", "br"], default="tl")
    p.add_argument("--probe", type=int, default=40)
    p.add_argument("--border", type=int, default=0)
    p.add_argument("--expect", type=float)
    p.add_argument("--tol", type=float, default=2)

    p = sub.add_parser("diff")
    p.add_argument("a")
    p.add_argument("b")
    p.add_argument("--region")
    p.add_argument("--tol", type=int, default=0)

    p = sub.add_parser("contrast")
    p.add_argument("file")
    p.add_argument("region")
    p.add_argument("--vs")
    p.add_argument("--expect-drop", type=float)

    p = sub.add_parser("stripes")
    p.add_argument("out")
    p.add_argument("--width", type=int, default=1280)
    p.add_argument("--height", type=int, default=800)
    p.add_argument("--period", type=int, default=16)

    sub.add_parser("selftest")

    args = parser.parse_args(argv)

    if args.command == "selftest":
        import unittest

        sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
        import test_measure

        result = unittest.TextTestRunner().run(unittest.defaultTestLoader.loadTestsFromModule(test_measure))
        return 0 if result.wasSuccessful() else 1

    if args.command == "stripes":
        write_png(args.out, stripes(args.width, args.height, args.period, (0, 0, 0), (255, 255, 255)))
        return 0

    if args.command == "pixel":
        got = read_png(args.file).get(args.x, args.y)
        print(hex_of(got))
        if args.expect:
            want = parse_hex(args.expect)
            if distance(got, want) > args.tol:
                print(f"expected {args.expect} within {args.tol} per channel", file=sys.stderr)
                return 1
        return 0

    if args.command == "bar-height":
        img = read_png(args.file)
        if args.against:
            got = bar_height_against(img, read_png(args.against), args.x, 6)
        else:
            got = bar_height(img, args.x, args.max)
        print(got)
        if args.expect is not None and abs(got - args.expect) > args.tol:
            print(f"expected {args.expect} within {args.tol} px", file=sys.stderr)
            return 1
        return 0

    if args.command == "corner-radius":
        got = corner_radius(read_png(args.file), args.x, args.y, args.corner, args.probe, args.border)
        print(f"{got:.2f}")
        if args.expect is not None and abs(got - args.expect) > args.tol:
            print(f"expected {args.expect} within {args.tol} px", file=sys.stderr)
            return 1
        return 0

    if args.command == "diff":
        count, biggest = diff(
            read_png(args.a),
            read_png(args.b),
            region_of(args.region) if args.region else None,
            args.tol,
        )
        print(f"differing={count} max={biggest}")
        return 1 if count else 0

    if args.command == "contrast":
        region = region_of(args.region)
        first = luma_range(read_png(args.file), region)
        if not args.vs:
            print(first)
            return 0
        second = luma_range(read_png(args.vs), region)
        drop = 1 - second / first if first else 0.0
        print(f"range={first} vs={second} drop={drop:.2f}")
        if args.expect_drop is not None and drop < args.expect_drop:
            print(f"expected a drop of at least {args.expect_drop}", file=sys.stderr)
            return 1
        return 0
    return 2


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except (ValueError, OSError, KeyError, IndexError) as err:
        print(f"measure.py: {err}", file=sys.stderr)
        sys.exit(2)
