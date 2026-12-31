#!/bin/sh
# Date & Time: a clock kept by a time server in a made-up zone list.
set -eu

cat >"$FAKE_BIN/timedatectl" <<'EOF'
#!/bin/sh
case ${1-} in
  show) printf 'Timezone=Asia/Manila\nNTP=yes\nNTPSynchronized=yes\n' ;;
  list-timezones) printf '%s\n' Asia/Manila Asia/Tokyo Europe/Berlin UTC ;;
  *) exit 1 ;;
esac
EOF
chmod +x "$FAKE_BIN/timedatectl"
