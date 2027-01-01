# The Manor doesn't answer: the first of its widgets says why, the others rest (the design's state-offline).
# MANOR=waiting, refused, locked, bad or stale tests/look/widgets.sh manor-states shows the other states, and
# MANOR=unconfigured a desktop with nothing of the Manor on it.
manor=offline
# With no account there is no widget at all, so no surface to wait for.
if [ "${MANOR-}" = unconfigured ]; then surface=''; fi
before='cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
desktop = true
layout = [
  { kind = "manor-coming-up", size = "medium", column = 0, row = 0 },
  { kind = "manor-chores", size = "small", column = 2, row = 0 },
  { kind = "manor-fridge", size = "small", column = 3, row = 0 },
  { kind = "manor-fridge-power", size = "medium", column = 4, row = 0 },
  { kind = "manor-meal", size = "small", column = 6, row = 0 },
  { kind = "manor-groceries", size = "small", column = 7, row = 0 },
]
EOF'
