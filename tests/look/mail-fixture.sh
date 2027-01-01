#!/bin/sh
# The Mail window with no mail server: pim.sh's shot of its 'before' state, under the name this script has always used.
#
#   tests/look/mail-fixture.sh [light|dark]                # -> tests/look/out/app-light.png (NAME= to rename)
#   STEPS='sleep:2;click:x,y;window:New message' NAME=mail-compose tests/look/mail-fixture.sh dark
set -eu
here=$(cd "$(dirname "$0")" && pwd)
mode=${1:-light}
exec "$here/pim.sh" "${NAME:-app-$mode}" mail before "$mode"
