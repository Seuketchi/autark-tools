# The fridge's power in its three sizes. MANOR=empty tests/look/widgets.sh power shows no reading.
before='cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
desktop = true
layout = [
  { kind = "manor-fridge-power", size = "small", column = 0, row = 0 },
  { kind = "manor-fridge-power", size = "medium", column = 1, row = 0 },
  { kind = "manor-fridge-power", size = "large", column = 3, row = 0 },
]
EOF'
