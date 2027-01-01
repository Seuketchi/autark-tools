# The fridge in its three sizes. MANOR=stale tests/look/widgets.sh fridge says how old it is.
before='cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
desktop = true
layout = [
  { kind = "manor-fridge", size = "small", column = 0, row = 0 },
  { kind = "manor-fridge", size = "medium", column = 1, row = 0 },
  { kind = "manor-fridge", size = "large", column = 3, row = 0 },
]
EOF'
