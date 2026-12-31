#!/bin/sh
# The graphics card's switches over Activity's sample laptop (prep/activity.sh): Lantern and Notes switched off, Kiln
# asking for the card by itself, Terminal a terminal, and the apps pinned to the dock. CARD=off has the main switch off,
# CARD=kiln-off Kiln's own.
. "$(dirname "$0")/activity.sh"

sed -i 's/^Exec=true$/Exec=prime-run true/' "$apps/kiln.desktop"
echo 'Categories=TerminalEmulator;' >>"$apps/autark-terminal.desktop"

{
  [ "${CARD:-}" != off ] || echo 'default = "integrated"'
  echo '[apps]'
  [ "${CARD:-}" != kiln-off ] || echo '"kiln.desktop" = false'
  echo '"lantern.desktop" = false'
  echo '"autark-notes.desktop" = false'
} >"$XDG_CONFIG_HOME/autark/graphics.toml"

cat >"$XDG_CONFIG_HOME/autark/dock.toml" <<'EOF'
pinned = ["kiln.desktop", "lantern.desktop", "autark-terminal.desktop", "chorus.desktop", "tideline.desktop", "autark-files.desktop", "autark-notes.desktop"]
EOF
