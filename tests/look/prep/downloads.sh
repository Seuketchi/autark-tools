#!/bin/sh
# The Downloads page: a folder of files of different ages and kinds, and one partial file that keeps growing (every
# 0.3 s, for up to 40 s), so that the card for a download in progress and the closed Island's sign can be shot.
dir=$HOME/Downloads
mkdir -p "$dir"
make() { # name, size in KB, age in minutes
  head -c "$(($2 * 1024))" /dev/zero >"$dir/$1"
  touch -d "$3 minutes ago" "$dir/$1"
}
make "Quarterly report.pdf" 840 3
make "holiday-photos.zip" 48200 95
make "invoice-2026-11.pdf" 120 400
make "notes.txt" 2 1500
make "setup.AppImage" 96400 3000
make "cat.png" 310 6000
make "talk.mp4" 220000 20000
part=$dir/ubuntu-26.04.iso.part
: >"$part"
# The grower stops when the partial is gone (renamed or deleted).
timeout 40 sh -c "while sleep 0.3; do [ -e \"$part\" ] || exit; head -c 300000 /dev/zero >>\"$part\"; done" >/dev/null 2>&1 &
# FINISH=1: after 6 s the browser renames it to its final name; FAIL=1: it is deleted instead.
if [ -n "${FINISH:-}" ]; then (sleep 6; mv "$part" "$dir/ubuntu-26.04.iso") >/dev/null 2>&1 & fi
if [ -n "${FAIL:-}" ]; then (sleep 6; rm -f "$part") >/dev/null 2>&1 & fi
