#!/bin/sh
# Storage: a few made-up folders of different sizes (sparse, so they cost nothing), a cache and something in the Trash.
set -eu

folder() { # <folder under HOME> <size>
  mkdir -p "$HOME/$1"
  truncate -s "$2" "$HOME/$1/made-up"
}
folder Videos 96G
folder Projects 48G
folder Pictures 31G
folder Downloads 14G
folder .cache/thumbnails 6G
folder .local/share/Trash/files 1400M
mkdir -p "$HOME/.local/share/Trash/info"
printf '[Trash Info]\nPath=/somewhere/made-up\nDeletionDate=2026-12-21T10:00:00\n' >"$HOME/.local/share/Trash/info/made-up.trashinfo"
