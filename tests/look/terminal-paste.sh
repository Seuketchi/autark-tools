#!/bin/sh
# Runs the terminal's clipboard tests (window.rs, the ones named clipboard_*) in a private headless desktop: they copy
# with wl-copy and paste with wl-paste, so the clipboard they set is the private session's, never the desktop's this is
# run from (session.sh unsets its sockets).
#
#   tests/look/terminal-paste.sh [test name filter...]
#
# It builds the tests first (cargo test -p autark-terminal --no-run). Needs wayfire, dbus-daemon, python3 and
# wl-clipboard.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
LK_SOURCE=$0
. "$here/session.sh"

for tool in wl-copy wl-paste timeout; do
  command -v "$tool" >/dev/null || {
    echo "terminal-paste.sh: no $tool (wl-clipboard, coreutils)" >&2
    exit 2
  }
done

# The test binary of the crate's own unit tests, as cargo names it.
bin=$(cd "$LK_REPO" && cargo test -p autark-terminal --no-run --message-format=json 2>/dev/null |
  python3 -I -c '
import json, sys
for line in sys.stdin:
    try:
        message = json.loads(line)
    except ValueError:
        continue
    target = message.get("target") or {}
    if message.get("reason") == "compiler-artifact" and message.get("executable") and target.get("name") == "autark-terminal" and "bin" in target.get("kind", []):
        print(message["executable"])
')
[ -x "$bin" ] || {
  echo "terminal-paste.sh: the tests did not build (cargo test -p autark-terminal --no-run)" >&2
  exit 2
}

trap 'session_stop; [ -z "$LK_LEFT" ] || exit 1' EXIT INT TERM
session_start light
# The same shell on every machine: the owner's may ask questions when it finds an empty HOME.
export SHELL=/bin/bash

[ $# -gt 0 ] || set -- window::tests::clipboard_
"$bin" --ignored --test-threads=1 "$@"
