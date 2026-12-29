#!/bin/sh
# System: the language the door says.
set -eu

cat >"$FAKE_BIN/localectl" <<'EOF'
#!/bin/sh
printf '   System Locale: LANG=en_US.UTF-8\n'
EOF
chmod +x "$FAKE_BIN/localectl"
