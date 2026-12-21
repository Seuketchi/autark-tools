#!/bin/sh
# The Reclaim picker (`APP=autark-reclaim ARGS=--pick`): the shipped contract, and in the private HOME what it offers.
# Old thumbnails and a pip cache are safe to remove (AUTO); an old installer in Downloads is asked about (ASK).
contract=$(dirname "$0")/../../../crates/autark-reclaim/data/reclaim.d/00-autark.toml
mkdir -p "$HOME/.config/autark/reclaim.d" "$HOME/.cache/thumbnails/large" "$HOME/.cache/pip/http" "$HOME/Downloads"
cp "$contract" "$HOME/.config/autark/reclaim.d/00-autark.toml"
head -c 12000000 /dev/zero >"$HOME/.cache/thumbnails/large/a.png"
head -c 46000000 /dev/zero >"$HOME/.cache/pip/http/wheel"
head -c 140000000 /dev/zero >"$HOME/Downloads/installer.iso"
# Older than each entry's age: thumbnails 30 days, pip 60, Downloads 60.
for path in "$HOME/.cache/thumbnails" "$HOME/.cache/pip" "$HOME/Downloads/installer.iso"; do
  find "$path" -exec touch -d '-120 days' {} +
done
