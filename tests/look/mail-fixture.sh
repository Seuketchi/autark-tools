#!/bin/sh
# A shot of the Mail app with mail in it, though there is no mail server to ask: it runs examples/fake_mail (the app's
# own window and compose window over a stand-in backend) in place of autark-mail.
#
#   cargo build -p autark-mail --examples && cargo build -p autark-shot -p autark-wallpaper
#   tests/look/mail-fixture.sh light                       # -> tests/look/out/app-light.png (NAME= to rename)
#   STEPS='sleep:2;move:x,y;sleep:0.5;click:x,y;sleep:1' NAME=mail-compose tests/look/mail-fixture.sh dark
#
# It takes shoot.sh's own arguments and variables, and runs its `app` surface. AUTARK_BIN is the usual one
# (default target/debug).

set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here" && git rev-parse --show-toplevel)
bin=${AUTARK_BIN:-$repo/target/debug}
[ -x "$bin/examples/fake_mail" ] || {
  echo "mail-fixture.sh: no $bin/examples/fake_mail (cargo build -p autark-mail --examples)" >&2
  exit 2
}
# A folder of the other binaries, with the fixture standing in as autark-mail. The folder is this script's own.
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
for tool in "$bin"/autark-*; do
  [ -f "$tool" ] && [ -x "$tool" ] && ln -s "$tool" "$dir/${tool##*/}"
done
ln -sf "$bin/examples/fake_mail" "$dir/autark-mail"
AUTARK_BIN=$dir APP=autark-mail "$here/shoot.sh" app "$@"
