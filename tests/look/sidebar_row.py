"""Where a row of the Files sidebar is, in a picture of the window.

    sidebar_row.py SHOT first|last [SCALE]

prints the middle of the first row's tile (Recents) or of the last one's (Trash), in logical pixels from the top. A tile
is a run of 14 to 24 logical pixels unlike the sidebar beside it, near the sidebar's left edge: headings and the window
buttons are shorter, a marked row's fill is longer. The column with the most such runs is taken, since a sign's strokes
cut the others. So a row's height and the space between rows can change.
"""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from measure import read_png  # noqa: E402


def runs(img, x, beside, scale):
    found, start = [], None
    for y in range(img.height + 1):
        unlike = y < img.height and max(abs(a - b) for a, b in zip(img.get(x, y)[:3], img.get(beside, y)[:3])) > 40
        if unlike and start is None:
            start = y
        elif not unlike and start is not None:
            if 14 * scale <= y - start <= 24 * scale:
                found.append((start, y))
            start = None
    return found


def main(argv):
    if len(argv) not in (2, 3) or argv[1] not in ("first", "last"):
        print(__doc__, file=sys.stderr)
        return 2
    img = read_png(argv[0])
    scale = int(argv[2]) if len(argv) == 3 else 2
    tiles = max((runs(img, x, 4 * scale, scale) for x in range(10 * scale, 32 * scale)), key=len)
    if not tiles:
        print("sidebar_row.py: no tile in the picture", file=sys.stderr)
        return 1
    top, bottom = tiles[0 if argv[1] == "first" else -1]
    print((top + bottom) // 2 // scale)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
