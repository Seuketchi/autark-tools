# Tonight's meal, small and medium: it has no large size. MANOR=empty tests/look/widgets.sh meal shows none planned.
before='cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
desktop = true
layout = [
  { kind = "manor-meal", size = "small", column = 0, row = 0 },
  { kind = "manor-meal", size = "medium", column = 1, row = 0 },
]
EOF'
