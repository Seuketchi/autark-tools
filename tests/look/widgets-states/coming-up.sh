# Coming up in its three sizes. MANOR=empty tests/look/widgets.sh coming-up shows a day with nothing on it.
before='cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
desktop = true
layout = [
  { kind = "manor-coming-up", size = "small", column = 0, row = 0 },
  { kind = "manor-coming-up", size = "medium", column = 1, row = 0 },
  { kind = "manor-coming-up", size = "large", column = 3, row = 0 },
]
EOF'
