#!/usr/bin/env python3
"""split.py OUT: a 1920 x 1080 picture, black left of x = 224 and white from it on."""

import struct
import sys
import zlib

WIDTH, HEIGHT, EDGE = 1920, 1080, 224


def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))


row = b"\0" + b"\0" * EDGE + b"\xff" * (WIDTH - EDGE)
with open(sys.argv[1], "wb") as out:
    out.write(
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", WIDTH, HEIGHT, 8, 0, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(row * HEIGHT))
        + chunk(b"IEND", b"")
    )
