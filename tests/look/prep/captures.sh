# The Recent captures page reads ~/Pictures/Screenshots and ~/Videos/Screen Recordings: this puts in them a few pictures of
# different shapes (written by python3, standard library only, as PNG data under a .jpg name: shoot.sh takes the first *.png in
# that folder as its own screenshot and moves it away, so a .png here would be taken instead; GTK reads a picture by its
# content, and the page counts a .jpg as a screenshot) and two recordings that are only named like one, with changed times
# from a minute to some days ago.
python3 -I - "$HOME" <<'PY'
import os, struct, sys, time, zlib

home = sys.argv[1]
shots = os.path.join(home, "Pictures", "Screenshots")
videos = os.path.join(home, "Videos", "Screen Recordings")
os.makedirs(shots, exist_ok=True)
os.makedirs(videos, exist_ok=True)


def png(path, w, h, seed):
    rows = b"".join(
        b"\0" + b"".join(bytes(((x * 255 // w + seed) % 256, (y * 255 // h) % 256, (seed * 40) % 256)) for x in range(w))
        for y in range(h)
    )

    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    with open(path, "wb") as out:
        out.write(b"\x89PNG\r\n\x1a\n")
        out.write(chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)))
        out.write(chunk(b"IDAT", zlib.compress(rows)))
        out.write(chunk(b"IEND", b""))


now = time.time()
items = [
    (shots, "Screenshot 2026-11-03 at 12.30.01.jpg", 60, 1, (320, 200)),
    (shots, "Screenshot 2026-11-03 at 11.05.44.jpg", 1500, 3, (200, 200)),
    (videos, "Screen Recording 2026-11-03 at 10.12.09.webm", 7200, 0, None),
    (shots, "Screenshot 2026-11-02 at 17.40.30.jpg", 70000, 5, (400, 160)),
    (shots, "Screenshot 2026-10-31 at 09.00.00.jpg", 250000, 7, (240, 180)),
    (videos, "Screen Recording 2026-10-30 at 15.30.00.webm", 330000, 0, None),
]
for folder, name, ago, seed, size in items:
    path = os.path.join(folder, name)
    if size:
        png(path, size[0], size[1], seed)
    else:
        open(path, "wb").close()
    os.utime(path, (now - ago, now - ago))
PY
