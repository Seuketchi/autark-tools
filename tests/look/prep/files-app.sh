#!/bin/sh
# The Files app: a home laid out like the owner's, plus the folders the Files tickets test on.
#   - standard folders, loose projects and files at the top of home, and the dotfiles a real home has;
#   - Documents with plan.md, notes.txt and the PARA folders (Projects, Areas, Resources, Archive);
#   - code/ with two git repos, one with a linked worktree, a target/ and a node_modules/ in them and at the top of home;
#   - Downloads with files ten days old;
#   - Big (20,000 files), Pictures (200 small PNGs), Odd (awkward names, a FIFO, links), WithFifo, Case;
#   - three items in the Trash, deleted zebra, apple, mango in that order.
# Everything at the top of home and in the Trash has a fixed date, so a list shot is the same on any day.
# Run by shoot.sh with PREP=files-app (see README.md); it writes only inside HOME and leaves nothing running.
set -e
# Never the real home: this writes over files that the owner's home has too (autark/README.md, .bashrc…).
real=$(getent passwd "$(id -u)" | cut -d: -f6)
if [ -z "${HOME:-}" ] || [ -z "$real" ] || [ "$(cd "$HOME" && pwd -P)" = "$(cd "$real" && pwd -P)" ]; then
  echo "files-app.sh: refusing to fill $HOME, the real home; run it through tests/look/shoot.sh with PREP=files-app" >&2
  exit 1
fi
H=$HOME
cd "$H"
data=${XDG_DATA_HOME:-$H/.local/share}

mkdir -p Documents Downloads Pictures Videos Applications Apps Notes
for d in actions-runner archive autark autark-icons autark-private autark-release autark-tools compat-results crates-merged \
  ff-bin galley p9-rescue projects remote-setup sdk ubuntu-import work; do
  mkdir -p "$d"
  echo x >"$d/README.md"
done
for f in autark-init-test-bundle.tar claude-setup-bundle.tar.gz cleanup-loose.sh luks-tokens.txt migrate-debug.txt my-room-3d.html \
  my-room-what-to-buy.pdf water-layout.html autark-opensource-checklist.private.md; do
  echo data >"$f"
done
for d in .cache .cargo .config .local .npm .rustup .ssh .docker .gradle .m2 .bun .flutter; do mkdir -p "$d"; done
for f in .bashrc .bash_profile .profile .gitconfig .tmux.conf .npmrc .asoundrc; do echo x >"$f"; done
i=0
while [ $i -lt 12 ]; do
  echo '{}' >".claude.json.tmp.$i.abc"
  i=$((i + 1))
done

# Documents, in the PARA-lite layout.
echo "# Plan" >Documents/plan.md
printf 'line one\nline two\n' >Documents/notes.txt
mkdir -p Documents/Projects/my-room Documents/Areas/health Documents/Resources/recipes Documents/Archive
echo "# My room" >Documents/Projects/my-room/notes.md

# Code: two repos, the first with a linked worktree beside it, and build folders inside.
git_() { GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 git -c user.name=Look -c user.email=look@example.invalid -c init.defaultBranch=main -c advice.detachedHead=false "$@"; }
mkdir -p code
for repo in app site; do
  git_ init -q "code/$repo"
  echo "# $repo" >"code/$repo/README.md"
  git_ -C "code/$repo" add README.md
  GIT_AUTHOR_DATE='2026-01-15T10:00:00' GIT_COMMITTER_DATE='2026-01-15T10:00:00' git_ -C "code/$repo" commit -q -m "First commit"
done
git_ -C code/app worktree add -q -b feature "$H/code/app-feature"
mkdir -p code/app/target/debug code/site/node_modules/left-pad
echo built >code/app/target/debug/app
echo '{}' >code/site/node_modules/left-pad/package.json
# ...and loose ones at the top of home, as a build run there leaves them.
mkdir -p target/release node_modules/.bin

# Downloads: files ten days old, for the Inbox's "older than a week".
for f in invoice-0423.pdf holiday.jpg setup.tar.gz; do echo data >"Downloads/$f"; done
touch -d '10 days ago' Downloads/*

# Big folder: 20000 files.
mkdir -p Big
(cd Big && seq 1 20000 | sed 's/^/file-/;s/$/.txt/' | xargs touch)

# Pictures: 200 small PNGs.
python3 -I - "$H/Pictures" <<'PY'
import sys, zlib, struct, os
def png(path, w, h, seed):
    raw = b''.join(b'\0' + bytes(v for x in range(w) for v in ((x*seed)%256, (y*3+seed)%256, (x+y)%256)) for y in range(h))
    def chunk(t, d):
        c = struct.pack('>I', len(d)) + t + d
        return c + struct.pack('>I', zlib.crc32(t + d))
    open(path,'wb').write(b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', struct.pack('>IIBBBBB', w, h, 8, 2, 0, 0, 0)) + chunk(b'IDAT', zlib.compress(raw)) + chunk(b'IEND', b''))
for i in range(200):
    png(os.path.join(sys.argv[1], f"IMG_{i:04d}.png"), 160, 120, i+1)
PY

# Odd names.
mkdir -p Odd
(
  cd Odd
  touch "name with spaces.txt" "ünïcödé.md" "emoji 🎉 party.txt" -- "-dash-first.txt" "100% done.txt" "quote\"s and 'apos'.txt" \
    "UPPER.TXT" "Report.final.v2.tar.gz" "noext" ".hiddenfile"
  touch "$(printf 'new\nline.txt')"
  touch "$(printf 'bad\377\376bytes.bin')"
  touch "$(python3 -I -c 'print("L"*240 + ".txt")')"
  mkfifo pipe
  ln -s /nowhere broken-link
  ln -s . loop
  mkdir -p "a.folder.with.dots"
)
mkdir -p WithFifo/inner
echo hi >WithFifo/inner/a.txt
mkfifo WithFifo/inner/fifo
mkdir -p Case
echo a >Case/readme.txt

# The Trash: zebra, apple and mango, deleted in that order.
mkdir -p "$data/Trash/files" "$data/Trash/info"
n=1
for name in zebra apple mango; do
  echo "$name" >"$data/Trash/files/$name.txt"
  printf '[Trash Info]\nPath=%s\nDeletionDate=2026-01-15T10:0%s:00\n' "$H/Documents/$name.txt" "$n" >"$data/Trash/info/$name.txt.trashinfo"
  touch -d '2026-01-15 10:00' "$data/Trash/files/$name.txt"
  n=$((n + 1))
done

# Fixed dates at the top of home, last, so nothing made above moves them.
find "$H" -mindepth 1 -maxdepth 1 -exec touch -h -d '2026-01-15 10:00' {} +
