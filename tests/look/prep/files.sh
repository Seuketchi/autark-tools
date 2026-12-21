#!/bin/sh
# The Files page: a shelf of a picture, a PDF, a pinned note, a link, a pile of two files and a file that has gone.
# The shelf is written where the page reads it; the files are in $HOME/Shelf.
state=${XDG_STATE_HOME:-$HOME/.local/state}
dir=$HOME/Shelf
mkdir -p "$state/autark" "$dir"
head -c 860000 /dev/zero >"$dir/Quarterly report.pdf"
head -c 3000 /dev/zero >"$dir/budget.csv"
head -c 5000 /dev/zero >"$dir/slides.odp"
# A picture with a gradient, so the tile has a thumbnail.
python3 - "$dir/sunset.png" <<'PY' 2>/dev/null || cp /dev/null "$dir/sunset.png"
import sys, zlib, struct
w, h = 192, 128
raw = b''.join(b'\0' + bytes(v for x in range(w) for v in (255 - y, 90 + x // 3, 60 + y)) for y in range(h))
def chunk(t, d):
    c = struct.pack('>I', len(d)) + t + d
    return c + struct.pack('>I', zlib.crc32(t + d))
png = b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 2, 0, 0, 0)) + chunk(b'IDAT', zlib.compress(raw)) + chunk(b'IEND', b'')
open(sys.argv[1], 'wb').write(png)
PY
cat >"$state/autark/shelf.json" <<JSON
{"next_id":20,"items":[
 {"id":1,"pinned":true,"added":1,"content":{"kind":"text","text":"Call the dentist before Friday and move the standup"}},
 {"id":2,"pinned":false,"added":2,"content":{"kind":"file","path":"$dir/sunset.png"}},
 {"id":3,"pinned":false,"added":3,"content":{"kind":"file","path":"$dir/Quarterly report.pdf"}},
 {"id":4,"pinned":false,"added":4,"content":{"kind":"link","url":"https://example.com/docs/getting-started"}},
 {"id":5,"pinned":false,"added":5,"content":{"kind":"pile","items":[
   {"id":10,"content":{"kind":"file","path":"$dir/budget.csv"}},
   {"id":11,"content":{"kind":"file","path":"$dir/slides.odp"}}]}},
 {"id":6,"pinned":false,"added":6,"content":{"kind":"file","path":"$dir/old-draft.txt"}}
]}
JSON
