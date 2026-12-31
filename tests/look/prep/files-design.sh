# shellcheck shell=sh
# The made-up person Files is shot and tested with (tests/look/files.sh), on the fake laptop of settings-base.sh: the
# Low Tide tree of the Files design. It runs inside the sandbox, before the private desktop, and writes HOME,
# FAKE_ROOT, FAKE_BIN and FAKE_DRIVE (what the USB stick holds; DISK=small makes it a nearly full one).
# 'files-design.sh bare' writes who the person is and nothing of theirs, for the bench.
#
#   - ~/Documents/Projects/Low Tide, the folder of most frames; Projects/Drafts can't be opened (files.sh shuts it);
#   - Downloads (the Inbox): 23 items, 7 of them older than a week; 14 items in the Trash; recently-used.xbel;
#   - 19 things at the top of home, 8 of them loose, for Tidy Home;
#   - code/tide-tools and its linked worktree code/tide-map, and another repo in Documents/Projects/Winter;
#   - names taken twice: sunset-01.jpg (Low Tide, Low Tide/Photos), Photos (Low Tide, the stick), what is in the Trash.
# Times are days back from today at the design's clock times, so a shot says "Today 14:32" on any day.
set -eu

fake() { # <path under FAKE_ROOT> <content>
  mkdir -p "$(dirname "$FAKE_ROOT$1")"
  printf '%s\n' "$2" >"$FAKE_ROOT$1"
}
# The person's passwd home is not $HOME: prep/files-app.sh, the bench's fixture, won't fill the home passwd names.
fake /etc/passwd "root:x:0:0:root:/root:/bin/bash
alex:x:$(id -u):$(id -g):Alex:/home/alex:/bin/bash"
fake /etc/group "root:x:0:
wheel:x:10:alex
alex:x:$(id -g):"
# The system disk is named after this.
fake /etc/os-release 'NAME="Autark"
PRETTY_NAME="Autark"
ID=autark'

[ "${1:-}" != bare ] || exit 0
: "${FAKE_DRIVE:?}"

# The Inbox counts a file's age from the later of its change time and its status change time, and nothing made a moment
# ago can be a week old by the second. So Files, in a shot, is told a file changed status when it changed.
if command -v gcc >/dev/null; then
  gcc -shared -fPIC -O2 -o "$FAKE_BIN/ctime.so" -x c - <<'C'
#define _GNU_SOURCE
#include <sys/stat.h>
#include <sys/syscall.h>
#include <unistd.h>
int statx(int dir, const char *path, int flags, unsigned mask, struct statx *out) {
  int done = syscall(SYS_statx, dir, path, flags, mask, out);
  if (!done) out->stx_ctime = out->stx_mtime;
  return done;
}
C
else
  echo "files-design.sh: no gcc, so nothing in the Inbox is older than a week" >&2
fi

mkdir -p "$XDG_CONFIG_HOME"
for dir in DESKTOP:Desktop DOWNLOAD:Downloads DOCUMENTS:Documents MUSIC:Music PICTURES:Pictures VIDEOS:Videos \
  TEMPLATES:Templates PUBLICSHARE:Public; do
  printf 'XDG_%s_DIR="$HOME/%s"\n' "${dir%:*}" "${dir#*:}"
  mkdir -p "$HOME/${dir#*:}"
done >"$XDG_CONFIG_HOME/user-dirs.dirs"

# Two repos, the first with a linked worktree beside it.
git_() { GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git -c user.name=Alex -c user.email=alex@example.invalid -c init.defaultBranch=main "$@"; }
for repo in "$HOME/code/tide-tools" "$HOME/Documents/Projects/Winter"; do
  mkdir -p "$repo"
  git_ init -q "$repo"
  echo "# ${repo##*/}" >"$repo/README.md"
  printf 'time,height\n06:12,1.4\n' >"$repo/readings.csv"
  printf 'print("low water")\n' >"$repo/run.py"
  git_ -C "$repo" add .
  GIT_AUTHOR_DATE='2026-01-15T10:00:00' GIT_COMMITTER_DATE='2026-01-15T10:00:00' git_ -C "$repo" commit -q -m "First commit"
done
git_ -C "$HOME/code/tide-tools" worktree add -q -b map "$HOME/code/tide-map"

python3 -I - "$HOME" "$FAKE_DRIVE" "${DISK:-}" <<'PY'
import datetime, io, os, struct, sys, urllib.parse, zipfile, zlib

HOME, DRIVE, DISK = sys.argv[1:]
TODAY = datetime.date.today()


def stamp(days, hm="12:00"):
    hour, minute = map(int, hm.split(":"))
    return datetime.datetime.combine(TODAY - datetime.timedelta(days), datetime.time(hour, minute))


def date(path, days, hm="12:00"):
    seconds = stamp(days, hm).timestamp()
    os.utime(path, (seconds, seconds), follow_symlinks=False)


# The photographs: a sky, water under it and a light on it, one per name of the design's pictures.
LOOKS = {
    "sunset": ((43, 47, 90), (244, 162, 97), (91, 74, 110), (320, 186, 30), (255, 214, 140)),
    "clouds": ((96, 140, 190), (222, 232, 240), (86, 122, 150), (110, 80, 46), (255, 255, 255)),
    "coast": ((120, 176, 214), (206, 230, 232), (36, 104, 112), (400, 60, 22), (255, 248, 220)),
    "islet": ((150, 186, 210), (236, 226, 208), (52, 96, 120), (240, 222, 40), (58, 86, 62)),
    "trail": ((24, 52, 96), (120, 156, 200), (30, 46, 70), (250, 90, 8), (240, 240, 255)),
    "glow": ((92, 60, 104), (250, 190, 120), (70, 50, 84), (160, 200, 34), (255, 232, 170)),
    "moon": ((10, 16, 34), (38, 52, 84), (14, 22, 40), (350, 80, 28), (232, 236, 244)),
    "bay": ((30, 40, 80), (110, 100, 150), (18, 34, 62), (90, 190, 12), (255, 206, 120)),
}
made = {}


def picture(look):
    if look not in made:
        top, low, water, (cx, cy, r), light = LOOKS[look]
        w, h, horizon, rows = 480, 320, 208, []
        for y in range(h):
            if y < horizon:
                colour = [a + (b - a) * y // horizon for a, b in zip(top, low)]
            else:
                colour = [c - (y - horizon) * c // (2 * h) for c in water]
            row = bytearray(bytes(colour) * w)
            if abs(y - cy) < r:
                half = int((r * r - (y - cy) ** 2) ** 0.5)
                row[3 * (cx - half) : 3 * (cx + half)] = bytes(light) * (2 * half)
            rows.append(b"\0" + bytes(row))

        def chunk(tag, data):
            return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))

        made[look] = (
            b"\x89PNG\r\n\x1a\n"
            + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(b"".join(rows), 6))
            + chunk(b"IEND", b"")
        )
    return made[look]


def pdf(title, size):
    """A page with a title and some lines, padded to size inside the file, so it still opens."""
    body = f"BT /F1 26 Tf 56 760 Td ({title}) Tj ET 0.7 g " + " ".join(f"56 {y} {420 - y % 90} 7 re f" for y in range(440, 730, 24))
    body += " 0.3 0.6 0.5 rg " + " ".join(f"{x} 120 60 {high} re f" for x, high in ((70, 70), (170, 130), (270, 100), (370, 220)))
    objects = [
        b"<</Type/Catalog/Pages 2 0 R>>",
        b"<</Type/Pages/Count 1/Kids[3 0 R]>>",
        b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 595 842]/Contents 4 0 R/Resources<</Font<</F1 5 0 R>>>>>>",
        b"<</Length %d>>stream\n%s\nendstream" % (len(body), body.encode("latin-1")),
        b"<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>",
    ]

    def build(pad):
        out, at = bytearray(b"%PDF-1.4\n"), []
        for number, obj in enumerate(objects + [b"<</Length %d>>stream\n%s\nendstream" % (pad, b" " * pad)], 1):
            at.append(len(out))
            out += b"%d 0 obj\n%s\nendobj\n" % (number, obj)
        start = len(out)
        out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(at) + 1)
        out += b"".join(b"%010d 00000 n \n" % offset for offset in at)
        out += b"trailer\n<</Size %d/Root 1 0 R>>\nstartxref\n%d\n%%%%EOF\n" % (len(at) + 1, start)
        return bytes(out)

    pad = max(size - len(build(0)), 0)
    pad = max(pad - (len(build(pad)) - size), 0)
    return build(pad)


def archive(size):
    """A real zip of one stored file, so Extract Here works on it."""
    name = "samples.bin"
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_STORED) as made_zip:
        made_zip.writestr(name, bytes(size - 98 - 2 * len(name)))
    return out.getvalue()


NOTES = """# Field notes

- [x] Mark the low line at dawn
- [x] Photograph the islet
- [ ] Ask the harbour office for the 2025 table

Wind from the south-west, calm by noon.

## Low line

The mark on the third post stood 1.4 m above the water at 06:12. The rocks
south of the islet were dry until 07:40.

## Next visit

Bring the long tripod, and a second battery for the timelapse.
"""
TEXT = {
    "md": (NOTES, "\n"),
    "py": ('import csv\n\n\ndef low_water(rows):\n    """The lowest mark of the day."""\n    return min(rows, key=lambda row: float(row["height"]))\n\n\n', "# plot the line\n"),
    "csv": ("date,time,height_m,wind\n", "2026-12-28,06:12,1.40,SW 2\n"),
    "log": ("", "06:12:00 sensor 3 ok, 1.40 m\n"),
    "gpx": ('<?xml version="1.0"?>\n<gpx version="1.1">\n', "<!-- track -->\n"),
}
UNITS = {"KB": 1000, "MB": 1000**2, "GB": 1000**3}


def put(path, size, days, hm="12:00", look=None):
    """A file of 'size' ("2.4 MB"; None: as large as what is in it). What the content doesn't reach is a hole, which
    takes no memory."""
    if size is not None:
        number, unit = size.split()
        size = round(float(number) * UNITS[unit])
    os.makedirs(os.path.dirname(path), exist_ok=True)
    ext = path.rsplit(".", 1)[-1]
    if ext in ("jpg", "png"):
        data = picture(look or "coast")
    elif ext == "pdf":
        data = pdf(os.path.basename(path)[:-4].replace("-", " "), size or 4000)
    elif ext == "zip" and size < 100 * UNITS["MB"]:
        data = archive(size)
    elif ext in TEXT:
        head, line = TEXT[ext]
        data = (head + line * ((size or 2000) // len(line))).encode()
        data = data[: size or len(data)]
    else:
        data = b""
    with open(path, "wb") as out:
        out.write(data)
        if size is not None:
            out.truncate(max(size, len(data)))
    date(path, days, hm)


def home(*parts):
    return os.path.join(HOME, *parts)


LOW = home("Documents", "Projects", "Low Tide")
PICTURES = {
    "clouds-04.jpg": ("3.8 MB", 0, "14:36", "clouds"),
    "coast.jpg": ("3.1 MB", 0, "13:58", "coast"),
    "contrail.jpg": ("3.4 MB", 1, "17:12", "trail"),
    "islet.jpg": ("2.9 MB", 0, "13:51", "islet"),
    "low-sun.jpg": ("1.8 MB", 1, "17:40", "glow"),
    "moon.jpg": ("2.2 MB", 6, "21:10", "moon"),
    "night-bay.jpg": ("3.6 MB", 6, "20:42", "bay"),
    "sunset-01.jpg": ("4.2 MB", 0, "14:32", "sunset"),
}
for name, (size, days, hm, look) in PICTURES.items():
    put(home("Pictures", name), size, days, hm, look)

# Low Tide: the 13 items of the folder frames, and two hidden ones.
for name, size, days, hm in [
    ("Field report.pdf", "2.4 MB", 0, "11:26"),
    ("field-notes.md", "6 KB", 1, "18:20"),
    ("interview-02.wav", "31.5 MB", 7, "10:05"),
    ("plot.py", "4 KB", 0, "09:47"),
    ("raw-data.zip", "12.6 MB", 9, "16:30"),
    ("Talk.odp", "5.1 MB", 1, "16:05"),
    ("tide-table.csv", "18 KB", 0, "10:08"),
    ("timelapse.mp4", "48.0 MB", 1, "09:14"),
]:
    put(os.path.join(LOW, name), size, days, hm)
put(os.path.join(LOW, "islet.jpg"), "2.9 MB", 0, "13:51", "islet")
put(os.path.join(LOW, "sunset-01.jpg"), "4.2 MB", 0, "14:32", "sunset")
for name in ("outline.md", "budget.md", "letter.md"):
    put(os.path.join(LOW, "Drafts", name), "3 KB", 1, "18:20")
for name in ("harbour-master.md", "ferry-crew.md"):
    put(os.path.join(LOW, "Interviews", name), "4 KB", 1, "18:20")
# Photos: 48 items, and a sunset-01.jpg that is older than the one beside the folder.
put(os.path.join(LOW, "Photos", "sunset-01.jpg"), "3.9 MB", 1, "17:44", "glow")
for name, (size, days, hm, look) in PICTURES.items():
    if name != "sunset-01.jpg":
        put(os.path.join(LOW, "Photos", name), size, days, hm, look)
for name, look in (("harbour.jpg", "coast"), ("high-tide.jpg", "islet"), ("night-sky.jpg", "moon"), ("timelapse.mp4", None)):
    put(os.path.join(LOW, "Photos", name), None, 1, "09:14", look)
looks = list(LOOKS)
for number in range(48 - 12):
    put(os.path.join(LOW, "Photos", f"IMG_{number + 1:04d}.jpg"), None, 3, "15:00", looks[number % len(looks)])
for name in (".cache", ".obsidian"):
    os.makedirs(os.path.join(LOW, name))

# The rest of Documents.
put(home("Documents", "Projects", "Drafts", "not-yet.md"), "2 KB", 12)
os.makedirs(home("Documents", "Projects", "Maps"))
os.makedirs(home("Documents", "Areas", "health"))
for name in ("Charts", "Reading", "Templates"):
    os.makedirs(home("Documents", "Resources", name))
os.makedirs(home("Documents", "Archive", "logs"))
put(home("Documents", "Archive", "bundles", "low-tide-2025.zip"), "340.0 MB", 350)
put(home("Documents", "Archive", "tide-poster.pdf"), "7.4 MB", 12)
put(home("Music", "spring-tide.wav"), "12.2 MB", 49)
put(home("Videos", "bay.mp4"), "48.0 MB", 5)
put(home("Videos", "trail.mp4"), "22.0 MB", 24)
put(home("Notes", "ferry-times.md"), "2 KB", 2)
put(home("Notes", "kit-list.md"), "1 KB", 8)

# The loose things at the top of home, and the folders that belong there.
for name in ("Apps", "Public", "Templates"):
    os.makedirs(home(name), exist_ok=True)
put(home("backup.zip"), "1.2 GB", 61)
put(home("coast.jpg"), "3.1 MB", 0, "13:58", "coast")
put(home("harbour-clip.mp4"), "22.0 MB", 24)
put(home("insurance.pdf"), "210 KB", 57)
put(home("lease.pdf"), "340 KB", 107)
put(home("router.log"), "220 KB", 28)
put(home("scan-setup.deb"), "64.2 MB", 21)
put(home("Maps", "bay-chart.jpg"), "900 KB", 40, "10:00", "coast")
put(home("Maps", "walk.gpx"), "40 KB", 40)

# The Inbox: 7 that have waited more than a week, 16 that have not.
for name, size, days, hm, look in [
    ("sensor.log", "220 KB", 28, "12:00", None),
    ("old-map.pdf", "1.1 MB", 26, "12:00", None),
    ("drone-setup.deb", "64.2 MB", 21, "12:00", None),
    ("ferry-receipt.pdf", "84 KB", 18, "12:00", None),
    ("slides-old.odp", "6.0 MB", 14, "12:00", None),
    ("tide-poster.pdf", "7.4 MB", 12, "12:00", None),
    ("high-tide.jpg", "2.9 MB", 10, "12:00", "islet"),
    ("harbour.jpg", "3.0 MB", 0, "09:20", "coast"),
    ("boat-form.pdf", "92 KB", 0, "08:55", None),
    ("tickets.pdf", "120 KB", 1, "21:03", None),
    ("minutes.md", "3 KB", 2, "17:00", None),
    ("crew-list.csv", "12 KB", 2, "11:30", None),
    ("dock-photo.jpg", "1.4 MB", 3, "16:10", "bay"),
    ("permit.pdf", "160 KB", 3, "10:00", None),
    ("weather.csv", "44 KB", 4, "07:00", None),
    ("harbour-map.pdf", "800 KB", 4, "06:40", None),
    ("night-sky.jpg", "2.0 MB", 5, "22:00", "moon"),
    ("buoy-manual.pdf", "2.1 MB", 5, "15:20", None),
    ("gps-track.gpx", "96 KB", 5, "12:00", None),
    ("raw-data.zip", "12.6 MB", 6, "18:00", None),
    ("logger-firmware.zip", "400 KB", 6, "14:00", None),
    ("packing-list.md", "2 KB", 6, "12:00", None),
    ("wind-data.csv", "30 KB", 6, "09:00", None),
]:
    put(home("Downloads", name), size, days, hm, look)

# The Trash: 14 things, newest first as the design lists them.
trash = home(".local", "share", "Trash")
os.makedirs(os.path.join(trash, "files"))
os.makedirs(os.path.join(trash, "info"))
for name, folder, size, days, hm in [
    ("old-map.pdf", "Downloads", "1.1 MB", 0, "14:20"),
    ("ferry-receipt.pdf", "Downloads", "84 KB", 0, "14:20"),
    ("high-tide.jpg", "Pictures", "2.9 MB", 1, "18:31"),
    ("slides-old.odp", "Documents/Projects/Winter", "6.0 MB", 1, "18:30"),
    ("Winter", "Documents/Projects", None, 6, "12:00"),
    ("router.log", "", "220 KB", 8, "12:00"),
    ("drone-setup.deb", "Downloads", "64.2 MB", 9, "12:00"),
    ("notes-old.md", "Documents", "3 KB", 12, "12:00"),
    ("IMG_0412.jpg", "Pictures", "2.6 MB", 13, "12:00"),
    ("budget-2025.ods", "Documents", "48 KB", 16, "12:00"),
    ("test-run.log", "code", "12 KB", 20, "12:00"),
    ("sketch.png", "Desktop", "300 KB", 30, "12:00"),
    ("old-backup.zip", "", "340.0 MB", 40, "12:00"),
    ("form.pdf", "Downloads", "92 KB", 45, "12:00"),
]:
    item = os.path.join(trash, "files", name)
    if size is None:
        put(os.path.join(item, "tides-2025.csv"), "9 KB", days, hm)
        date(item, days, hm)
    else:
        put(item, size, days, hm)
    was = urllib.parse.quote(home(folder, name) if folder else home(name))
    with open(os.path.join(trash, "info", name + ".trashinfo"), "w") as out:
        out.write(f"[Trash Info]\nPath={was}\nDeletionDate={stamp(days, hm):%Y-%m-%dT%H:%M:%S}\n")

# The two apps of the Open With menu, as drawn. GLib drops an entry whose program isn't there (both run `true`), and
# learns which types an app opens from mimeinfo.cache, not from the entry.
os.makedirs(home(".local", "share", "applications"), exist_ok=True)
OPENS = ("text/markdown", "text/plain", "text/csv", "text/x-python", "image/jpeg", "image/png", "application/pdf",
         "inode/directory")
for app in ("Viewer", "Browser"):
    with open(home(".local", "share", "applications", f"org.example.{app}.desktop"), "w") as out:
        out.write(
            f"[Desktop Entry]\nType=Application\nName={app}\nExec=true %u\nIcon=application-x-executable\n"
            f"MimeType={';'.join(OPENS)};\n"
        )
with open(home(".local", "share", "applications", "mimeinfo.cache"), "w") as out:
    out.write("[MIME Cache]\n" + "".join(f"{kind}=org.example.Viewer.desktop;org.example.Browser.desktop;\n" for kind in OPENS))

# Recents: the 15 files the design's Recents and Home show.
MIME = {"jpg": "image/jpeg", "pdf": "application/pdf", "csv": "text/csv", "py": "text/x-python", "md": "text/markdown",
        "odp": "application/vnd.oasis.opendocument.presentation", "mp4": "video/mp4"}
recent = []
for path in [
    "Pictures/clouds-04.jpg", "Documents/Projects/Low Tide/sunset-01.jpg", "Documents/Projects/Low Tide/Field report.pdf",
    "Documents/Projects/Low Tide/tide-table.csv", "Documents/Projects/Low Tide/plot.py", "Downloads/harbour.jpg",
    "Documents/Projects/Low Tide/field-notes.md", "Pictures/low-sun.jpg", "Pictures/contrail.jpg",
    "Documents/Projects/Low Tide/Talk.odp", "Documents/Projects/Low Tide/timelapse.mp4", "Downloads/tickets.pdf",
    "Downloads/weather.csv", "Downloads/night-sky.jpg", "Pictures/moon.jpg",
]:
    used = datetime.datetime.fromtimestamp(os.path.getmtime(home(path)), datetime.timezone.utc)
    when = f"{used:%Y-%m-%dT%H:%M:%SZ}"
    recent.append(
        f'  <bookmark href="file://{urllib.parse.quote(home(path))}" added="{when}" modified="{when}" visited="{when}">\n'
        f'    <info><metadata owner="http://freedesktop.org"><mime:mime-type type="{MIME[path.rsplit(".", 1)[-1]]}"/>\n'
        f'      <bookmark:applications><bookmark:application name="Viewer" exec="&apos;viewer %u&apos;" modified="{when}" count="1"/>'
        "</bookmark:applications>\n    </metadata></info>\n  </bookmark>\n"
    )
with open(home(".local", "share", "recently-used.xbel"), "w") as out:
    out.write(
        '<?xml version="1.0" encoding="UTF-8"?>\n<xbel version="1.0"\n'
        '      xmlns:bookmark="http://www.freedesktop.org/standards/desktop-bookmarks"\n'
        '      xmlns:mime="http://www.freedesktop.org/standards/shared-mime-info">\n' + "".join(recent) + "</xbel>\n"
    )

# The stick.
os.makedirs(DRIVE, exist_ok=True)
if DISK == "small":
    # 40 of its 64 MiB taken, by something that can be thrown away to make room.
    with open(os.path.join(DRIVE, "old-footage.mp4"), "wb") as out:
        out.write(b"\x55" * (40 * 1024 * 1024))
    date(os.path.join(DRIVE, "old-footage.mp4"), 40)
else:
    for name in ("clouds-04.jpg", "coast.jpg", "islet.jpg"):
        put(os.path.join(DRIVE, name), *PICTURES[name])
    put(os.path.join(DRIVE, "field-notes.md"), "6 KB", 1, "18:20")
    put(os.path.join(DRIVE, "interview-02.wav"), "31.5 MB", 7, "10:05")
    put(os.path.join(DRIVE, "raw-data.zip"), "12.6 MB", 9, "16:30")
    put(os.path.join(DRIVE, "timelapse.mp4"), "48.0 MB", 1, "09:14")
    put(os.path.join(DRIVE, "Maps", "bay-chart.jpg"), "900 KB", 40, "10:00", "coast")
    for number in range(32):
        put(os.path.join(DRIVE, "Photos", f"IMG_{number + 1:04d}.jpg"), None, 6, "15:00", looks[number % len(looks)])
    date(os.path.join(DRIVE, "Maps"), 40)
    date(os.path.join(DRIVE, "Photos"), 6, "15:00")

# Folders last, or what was written into them would move their times.
for root, dirs, files in os.walk(HOME, topdown=False):
    for name in dirs:
        date(os.path.join(root, name), 1, "18:20")
date(os.path.join(LOW, "Photos"), 0, "14:36")
date(os.path.join(trash, "files", "Winter"), 6)
PY
