#!/bin/sh
# Software Updates: a kept check that found four made-up updates, and the security watch's last report.
set -eu

mkdir -p "$HOME/.local/state/autark" "$HOME/.local/state/autark-cve-watch"
printf 'to upgrade: firefox 151.0-1 → 152.0-1, linux 7.2.11-1 → 7.2.13-1, mesa 26.3.1-1 → 26.3.2-1, openssl 4.0.1-1 → 4.0.2-1\n' \
  >"$HOME/.local/state/autark/updates-check"
printf 'autark-cve-watch 28 December 2026\n' >"$HOME/.local/state/autark-cve-watch/report.txt"
