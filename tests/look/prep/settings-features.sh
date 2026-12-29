# shellcheck shell=sh
# Optional tools: four of them installed. The recipes are the real ones; only what is installed is made up.
cat >"$FAKE_BIN/autark-pkg" <<'EOF'
#!/bin/sh
[ "${1-}" != list ] || printf '%s\n' 'cups 2.4-1' 'libnotify 0.8-1' 'xdg-utils 1.2-1' 'nvidia-utils 580-1'
EOF
chmod +x "$FAKE_BIN/autark-pkg"
