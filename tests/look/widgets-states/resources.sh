# Resources in its three sizes. The graphs are the last minute, so the shot waits for one.
# STATS=off SETTLE=2 tests/look/widgets.sh resources shows the card without the service.
before='cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
desktop = true
layout = [
  { kind = "resources", size = "small", column = 0, row = 0 },
  { kind = "resources", size = "medium", column = 1, row = 0 },
  { kind = "resources", size = "large", column = 3, row = 0 },
]
EOF'
SETTLE=${SETTLE:-60}
