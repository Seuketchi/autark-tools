# The pinned note in its three sizes. NOTE=plain (no boxes) or none (nothing pinned) tests/look/widgets.sh note shows
# the other states.
before='cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
desktop = true
layout = [
  { kind = "note", size = "small", column = 0, row = 0 },
  { kind = "note", size = "medium", column = 1, row = 0 },
  { kind = "note", size = "large", column = 3, row = 0 },
]
EOF'
