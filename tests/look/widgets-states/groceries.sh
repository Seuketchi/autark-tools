# Groceries in its three sizes. MANOR=empty tests/look/widgets.sh groceries shows nothing to buy.
before='cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
desktop = true
layout = [
  { kind = "manor-groceries", size = "small", column = 0, row = 0 },
  { kind = "manor-groceries", size = "medium", column = 1, row = 0 },
  { kind = "manor-groceries", size = "large", column = 3, row = 0 },
]
EOF'
