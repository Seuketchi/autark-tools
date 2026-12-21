#!/usr/bin/env python3
"""Tests for measure.py. Run: python3 -I tests/look/test_measure.py  (no third-party modules needed)."""

import math
import os
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import measure  # noqa: E402
import wf  # noqa: E402


def rounded_box(width, height, box, radius, fill, bg):
    """An image with an anti-aliased rounded rectangle `box` = (x, y, w, h), by 8x8 supersampling."""
    bx, by, bw, bh = box
    img = measure.Image(width, height, bytearray(width * height * 4))
    for y in range(height):
        for x in range(width):
            hits = 0
            for sy in range(8):
                for sx in range(8):
                    px, py = x + (sx + 0.5) / 8, y + (sy + 0.5) / 8
                    if inside(px, py, bx, by, bw, bh, radius):
                        hits += 1
            cov = hits / 64
            colour = [round(bg[i] * (1 - cov) + fill[i] * cov) for i in range(3)]
            img.set(x, y, (*colour, 255))
    return img


def cover(x, y, box, radius):
    """How much of the pixel x, y a rounded box covers, 0 to 1."""
    hits = sum(
        inside(x + (sx + 0.5) / 8, y + (sy + 0.5) / 8, *box, radius) for sy in range(8) for sx in range(8)
    )
    return hits / 64


def inside(px, py, bx, by, bw, bh, r):
    if not (bx <= px < bx + bw and by <= py < by + bh):
        return False
    cx = min(max(px, bx + r), bx + bw - r)
    cy = min(max(py, by + r), by + bh - r)
    return math.hypot(px - cx, py - cy) <= r


class Png(unittest.TestCase):
    def test_round_trip_and_pixel(self):
        img = measure.Image(5, 3, bytearray(5 * 3 * 4))
        for y in range(3):
            for x in range(5):
                img.set(x, y, (x * 50, y * 100, 7, 255 - x))
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "a.png")
            measure.write_png(path, img)
            back = measure.read_png(path)
        self.assertEqual((back.width, back.height), (5, 3))
        self.assertEqual(back.get(4, 2), (200, 200, 7, 251))
        self.assertEqual(measure.hex_of(back.get(1, 1)), "#326407")

    def test_every_filter_decodes(self):
        # Filtered scanlines of a 3x3 RGB image, one per filter type, written by hand.
        import zlib

        def chunk(kind, data):
            body = kind + data
            return (
                len(data).to_bytes(4, "big")
                + body
                + (zlib.crc32(body) & 0xFFFFFFFF).to_bytes(4, "big")
            )

        rows = [bytes((10 * i + 3 * x + c) % 256 for x in range(3) for c in range(3)) for i in range(5)]
        raw = bytearray()
        prev = bytes(9)
        for kind, row in enumerate(rows):
            raw.append(kind)
            raw += filtered(kind, row, prev, 3)
            prev = row
        data = (
            b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", (3).to_bytes(4, "big") + (5).to_bytes(4, "big") + bytes([8, 2, 0, 0, 0]))
            + chunk(b"IDAT", zlib.compress(bytes(raw)))
            + chunk(b"IEND", b"")
        )
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "f.png")
            with open(path, "wb") as f:
                f.write(data)
            img = measure.read_png(path)
        for y, row in enumerate(rows):
            for x in range(3):
                self.assertEqual(img.get(x, y)[:3], tuple(row[x * 3 : x * 3 + 3]), (x, y))


def filtered(kind, row, prev, bpp):
    out = bytearray()
    for i, value in enumerate(row):
        a = row[i - bpp] if i >= bpp else 0
        b = prev[i]
        c = prev[i - bpp] if i >= bpp else 0
        if kind == 0:
            p = 0
        elif kind == 1:
            p = a
        elif kind == 2:
            p = b
        elif kind == 3:
            p = (a + b) // 2
        else:
            q = a + b - c
            pa, pb, pc = abs(q - a), abs(q - b), abs(q - c)
            p = a if pa <= pb and pa <= pc else b if pb <= pc else c
        out.append((value - p) % 256)
    return bytes(out)


class Measures(unittest.TestCase):
    def test_corner_radius(self):
        for radius in (6, 12, 18, 24):
            img = rounded_box(80, 80, (10, 10, 60, 60), radius, (240, 240, 240), (20, 40, 90))
            got = measure.corner_radius(img, 10, 10, "tl", 36)
            self.assertAlmostEqual(got, radius, delta=0.6, msg=f"top left, radius {radius}")
            got = measure.corner_radius(img, 69, 69, "br", 36)
            self.assertAlmostEqual(got, radius, delta=0.6, msg=f"bottom right, radius {radius}")

    def test_corner_radius_of_a_box_with_a_border(self):
        # A box with a 1 px border a little darker than the background and the fill, as a card's hairline is, and a
        # dark icon inside it that a whole-block measure would take for missing corner.
        bg, ring, fill = 239, 231, 252
        img = measure.Image(80, 80, bytearray(80 * 80 * 4))
        for y in range(80):
            for x in range(80):
                outer = cover(x, y, (10, 10, 60, 60), 16)
                inner = cover(x, y, (11, 11, 58, 58), 15)
                value = bg * (1 - outer) + ring * (outer - inner) + fill * inner
                img.set(x, y, (round(value),) * 3 + (255,))
        for y in range(50, 56):
            for x in range(50, 56):
                img.set(x, y, (20, 20, 120, 255))
        self.assertAlmostEqual(measure.corner_radius(img, 10, 10, "tl", 45, border=1), 16, delta=0.8)

    def test_bar_height(self):
        img = measure.Image(40, 100, bytearray(40 * 100 * 4))
        for y in range(100):
            for x in range(40):
                img.set(x, y, (200, 200, 200, 255) if y < 24 else (60, 90, 120, 255))
        self.assertEqual(measure.bar_height(img, 5, 80), 24)
        wall = measure.Image(40, 100, bytearray(40 * 100 * 4))
        for y in range(100):
            for x in range(40):
                wall.set(x, y, (60, 90, 120, 255))
        self.assertEqual(measure.bar_height_against(img, wall, 5, 6), 24)

    def test_diff_and_contrast(self):
        a = measure.stripes(40, 20, 4, (0, 0, 0), (255, 255, 255))
        b = measure.stripes(40, 20, 4, (110, 110, 110), (145, 145, 145))
        self.assertEqual(measure.diff(a, a)[0], 0)
        self.assertGreater(measure.diff(a, b)[0], 0)
        self.assertEqual(measure.luma_range(a, (0, 0, 40, 20)), 255)
        self.assertEqual(measure.luma_range(b, (0, 0, 40, 20)), 35)

    def test_command_line_checks(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "box.png")
            measure.write_png(path, rounded_box(60, 60, (4, 4, 52, 52), 18, (236, 103, 101), (0, 0, 0)))
            run = lambda *args: subprocess.run(
                [sys.executable, "-I", os.path.join(HERE, "measure.py"), *args],
                capture_output=True,
                text=True,
            )
            ok = run("pixel", path, "30", "30", "--expect", "#EC6765")
            self.assertEqual((ok.returncode, ok.stdout.strip()), (0, "#EC6765"))
            bad = run("pixel", path, "30", "30", "--expect", "#000000")
            self.assertEqual(bad.returncode, 1)
            ok = run("corner-radius", path, "4", "4", "--expect", "18", "--tol", "2")
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
            bad = run("corner-radius", path, "4", "4", "--expect", "12", "--tol", "2")
            self.assertEqual(bad.returncode, 1)
            stripes = os.path.join(tmp, "s.png")
            self.assertEqual(run("stripes", stripes, "--width", "64", "--height", "32").returncode, 0)
            self.assertEqual(measure.read_png(stripes).get(0, 0)[:3], (0, 0, 0))


class Wayfire(unittest.TestCase):
    """wf.py must never reach the Wayfire of the desktop it is run from."""

    def test_only_a_harness_session_is_reachable(self):
        saved = {k: os.environ.get(k) for k in ("XDG_RUNTIME_DIR", "WAYFIRE_SOCKET", "WAYLAND_DISPLAY")}
        try:
            # A real session's runtime dir and its exported socket: refused, and the variable is not followed.
            os.environ["XDG_RUNTIME_DIR"] = "/run/user/1000"
            os.environ["WAYFIRE_SOCKET"] = "/run/user/1000/wayfire-wayland-1-.socket"
            with self.assertRaises(OSError):
                wf.socket_path()
            # A harness runtime dir: its own socket, and the variable is still ignored.
            with tempfile.TemporaryDirectory(prefix="lk.", dir="/tmp") as run:
                os.environ["XDG_RUNTIME_DIR"] = run
                os.environ["WAYLAND_DISPLAY"] = "wayland-1"
                with self.assertRaises(OSError):
                    wf.socket_path()  # no socket yet
                mine = os.path.join(run, "wayfire-wayland-1-.socket")
                open(mine, "w").close()
                self.assertEqual(wf.socket_path(), mine)
        finally:
            for key, value in saved.items():
                if value is None:
                    os.environ.pop(key, None)
                else:
                    os.environ[key] = value


if __name__ == "__main__":
    unittest.main()
