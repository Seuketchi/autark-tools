#!/bin/sh
# Language & Region: a system set to American English.
set -eu

cat >"$FAKE_BIN/localectl" <<'EOF'
#!/bin/sh
printf '   System Locale: LANG=en_US.UTF-8\n'
EOF
chmod +x "$FAKE_BIN/localectl"
