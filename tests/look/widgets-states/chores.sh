# Chores in its three sizes. MANOR=empty tests/look/widgets.sh chores shows a day with none.
before='cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
desktop = true
layout = [
  { kind = "manor-chores", size = "small", column = 0, row = 0 },
  { kind = "manor-chores", size = "medium", column = 1, row = 0 },
  { kind = "manor-chores", size = "large", column = 3, row = 0 },
]
EOF'
