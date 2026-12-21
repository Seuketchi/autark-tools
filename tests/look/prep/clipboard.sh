# The Clipboard page reads its history from the launcher (or FAKES=clipboard); this only sets its look: the cards are
# comfortable unless `compact = true` is in island-clipboard.toml. PREP=clipboard with COMPACT=1 makes them one line.
mkdir -p "$XDG_CONFIG_HOME/autark"
if [ "${COMPACT:-}" = 1 ]; then
  echo 'compact = true' >"$XDG_CONFIG_HOME/autark/island-clipboard.toml"
else
  : >"$XDG_CONFIG_HOME/autark/island-clipboard.toml"
fi
