# Battery in its three sizes: the laptop's and two devices, one of them low.
# BATTERY=charging (or full, low, none, off) tests/look/widgets.sh battery shows the other states.
before='cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
desktop = true
layout = [
  { kind = "battery", size = "small", column = 0, row = 0 },
  { kind = "battery", size = "medium", column = 1, row = 0 },
  { kind = "battery", size = "large", column = 3, row = 0 },
]
EOF'
