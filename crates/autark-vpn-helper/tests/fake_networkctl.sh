#!/bin/sh
# Stands in for networkctl in the tests and in examples/fake_vpn. It's run through a symlink in a folder of the test's
# own, and everything it touches is beside that link: units/ (as /run/systemd/network), net/ (as /sys/class/net),
# log (what was asked), answers (if there, every peer has answered) and fail-<verb> (if there, that verb fails).
root=$(dirname "$0")
echo "$*" >> "$root/log"
if [ -e "$root/fail-$1" ]; then
    echo "fake networkctl: $1 failed" >&2
    exit 1
fi
case $1 in
reload)
    for unit in "$root"/units/*.netdev; do
        [ -e "$unit" ] || continue
        statistics="$root/net/$(sed -n 's/^Name=//p' "$unit")/statistics"
        [ -e "$statistics" ] && continue
        mkdir -p "$statistics"
        if [ -e "$root/answers" ]; then echo 148; else echo 0; fi > "$statistics/rx_bytes"
    done
    ;;
delete)
    rm -r "$root/net/$2"
    ;;
esac
