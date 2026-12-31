# shellcheck shell=sh
# The made-up person Notes is shot with (tests/look/notes.sh), on the fake laptop of settings-base.sh: the sample notes
# of the Notes design. It runs inside the sandbox, before the private desktop, and writes HOME only.
#   notes-design.sh VARIANT   what notes.sh's VARIANT says
#   notes-design.sh bare      nothing of theirs, for the tests
#
#   - 22 notes and 25 links in ~/Notes, in Garden, Home, Reading, Trips (with an empty Trips/Someday) and the top;
#     five tags; Kitchen garden and House jobs pinned; Kitchen garden the last one written and open;
#   - ~/Documents/copy-notes.sh, the one plain file.
# Every name and word is made up. The design is drawn on 28 December: from then to the year's end the dates are as
# drawn, and before that they are as many days back from today, so the order holds on any day.
set -eu

[ "$1" != bare ] || exit 0

python3 -I - "$HOME" "$1" <<'PY'
import datetime, os, random, sys

HOME, VARIANT = sys.argv[1:]
NOTES = os.path.join(HOME, "Notes")
TODAY = datetime.date.today()


def stamp(when):
    """'20:11' is today then; '27 Dec' is that day at noon; '26 Dec 14:00' that day then."""
    words = when.split()
    hm = words.pop() if ":" in words[-1] else "12:00"
    day = TODAY
    if words:
        month = {"Nov": 11, "Dec": 12}[words[1]]
        day = datetime.date(TODAY.year, month, int(words[0]))
        if not (TODAY.month == 12 and TODAY.day >= 28):
            day = TODAY - (datetime.date(TODAY.year, 12, 28) - day)
    hour, minute = map(int, hm.split(":"))
    return datetime.datetime.combine(day, datetime.time(hour, minute)).timestamp()


def write(path, text, when=None):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as out:
        out.write(text)
    if when is not None:
        os.utime(path, (when, when))


write(
    os.path.join(HOME, "Documents", "copy-notes.sh"),
    """#!/bin/sh
# Copy the notes to the small drive
set -eu

from="$HOME/Notes"
to="/media/small/Notes"

mkdir -p "$to"
cp -a "$from/." "$to/"
date > "$to/last-copy.txt"
echo "Notes copied to $to"
""",
)

if VARIANT == "first-run":
    sys.exit()
os.makedirs(NOTES, exist_ok=True)  # on a disk-full run it is a mount, and there already
if VARIANT == "empty":
    sys.exit()

# (folder, name, when, text), newest first as the note list draws them.
SAMPLE = [
    ("Garden", "Kitchen garden", "20:11", """Four raised beds behind the shed, sun from nine to four. #garden

## This week

- [x] Turn the [[Compost]]
- [ ] Stake the [[Tomatoes]]
- [ ] Fix the tap on the [[Rain barrel]]

## Beds

| Bed | Now | Next |
|---|---|---|
| 1 | Tomatoes | Beans |
| 2 | Kale | Onions |

> Water in the **morning**, never at noon.

See https://example.org/soil and the [[Watering plan]]
"""),
    ("Home", "House jobs", "18:40", """- [ ] Paint the hall
- [x] Bleed the radiators
- [ ] Put up the [[Shed shelves]]
- [x] Find the spare key

See [[Paint colours]], the [[Power bill]] and [[Shopping]]. #house
"""),
    ("", "Shopping", "17:05", """- [ ] Twine
- [x] Hose clip
- [ ] Cedar boards
- [ ] Basil seeds

For the [[Kitchen garden]]. #errands
"""),
    ("Garden", "Tomatoes", "27 Dec", """Two seasons of notes. Stake early, pinch out in July.

- Bed 1, by the wall

#garden
"""),
    ("Trips", "Camiguin", "26 Dec 14:00", """Boat at six. Two nights by the old church.

- [x] Book the room
- [ ] Pack the small tent

[[Packing list]] and [[Ferry times]]. #travel
"""),
    ("Trips", "Ferry times", "26 Dec 13:00", "First boat 06:00, last one 17:00.\n\n#travel\n"),
    ("Trips", "Packing list", "25 Dec", """- [ ] Torch
- [ ] Hat
- [x] The small tent
- [ ] Water bottles

The rest is on [[Shopping]]. #travel
"""),
    ("Garden", "Seed swap", "24 Dec", """Swap basil for beans with the neighbours.

- Basil, 2 packets
- Beans, 1 packet

For the [[Kitchen garden]] and the [[Tomatoes]]. #garden
"""),
    ("Reading", "Soil, a short history", "21 Dec", """The part about worms is worth the whole book.

On [[Compost]], the [[Soil test]] and [[On slow tools]]. #books
"""),
    ("", "Tomato soup", "19 Dec", "Roast them first. Basil at the end.\n\nWith our own [[Tomatoes]].\n"),
    ("Garden", "Compost", "18 Dec", "Browns and greens, three to one. Turn it on Mondays.\n"),
    ("Garden", "Rain barrel", "16 Dec", """Holds 200 litres. The tap drips.

- [ ] New washer, 15 mm
- [x] Clean the filter

See the [[Watering plan]]. #garden
"""),
    ("Garden", "Watering plan", "15 Dec", "Mornings, twice a week, more in March.\n"),
    ("Garden", "Beans", "14 Dec", "Climbers on bed 1 after the tomatoes.\n\nIn the [[Kitchen garden]].\n"),
    ("Garden", "Soil test", "12 Dec", "pH 6.4. A little lime before spring.\n\nMore [[Compost]] too.\n"),
    ("Home", "Shed shelves", "11 Dec", "Cedar boards, 90 cm, four brackets.\n\nBy the [[Rain barrel]]. #house\n"),
    ("Home", "Paint colours", "9 Dec", "Hall: a warm white. Door: the old green.\n"),
    ("", "Kimchi", "8 Dec", "Two days out, then the fridge.\n\nGood with [[Tomato soup]].\n"),
    ("Home", "Power bill", "5 Dec", "Lower since the new fridge.\n"),
    ("Reading", "On slow tools", "2 Dec", "A spade teaches you the ground.\n\n#books\n"),
    ("Reading", "Books to borrow", "1 Dec", """Ask the library about the soil one.

[[Soil, a short history]] and [[On slow tools]]. #books
"""),
    ("", "Birthdays", "30 Nov", """#house

## First half

- [x] Ana, 14 March
- [ ] Ben, 2 June

## Second half

- [ ] Mira, 9 September
- [ ] The house, 1 November
"""),
]

for folder, name, when, text in SAMPLE:
    if VARIANT == "no-links":
        text = text.replace("[[", "").replace("]]", "")
    write(os.path.join(NOTES, folder, name + ".md"), text, stamp(when))
os.makedirs(os.path.join(NOTES, "Trips", "Someday"))
write(
    os.path.join(NOTES, ".autark-notes", "state.toml"),
    'pinned = ["Garden/Kitchen garden.md", "Home/House jobs.md"]\nopen = "Garden/Kitchen garden.md"\ntabs = []\n',
)

if VARIANT in ("412", "640"):
    # More notes around a few busy ones, older than the sample's, the same every time. The design's 412 are Garden 96,
    # Home 84, Reading 78, Trips 70 and the rest at the top; 640 keeps those shares.
    total = int(VARIANT)
    hubs = {"Garden": "Kitchen garden", "Home": "House jobs", "Reading": "Soil, a short history", "Trips": "Camiguin", "": "Shopping"}
    have = {folder: sum(1 for note in SAMPLE if note[0] == folder) for folder in hubs}
    want = {folder: count * total // 412 for folder, count in (("Garden", 96), ("Home", 84), ("Reading", 78), ("Trips", 70))}
    want[""] = total - sum(want.values())
    chance = random.Random(total)
    oldest = stamp("30 Nov")
    made = 0
    for folder, hub in hubs.items():
        names = []
        for number in range(1, want[folder] - have[folder] + 1):
            name = f"{folder or 'Loose'} {number:03d}"
            links = [hub]
            if names and number % 5 == 0:
                links.append(chance.choice(names))
            names.append(name)
            made += 1
            text = f"Note {number} of many.\n\n" + " ".join(f"[[{link}]]" for link in links) + "\n"
            write(os.path.join(NOTES, folder, name + ".md"), text, oldest - made * 3600)

if VARIANT == "missing":
    write(os.path.join(HOME, ".config", "autark", "notes.toml"), 'vault = "~/Drive/Notes"\n')
PY
