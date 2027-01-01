# Weather in its three sizes, from the made-up reply. WEATHER=off (or nowhere) tests/look/widgets.sh weather shows
# the three cards that say it is off.
before='cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
desktop = true
weather = $([ "$weather" = off ] && echo false || echo true)
layout = [
  { kind = "weather", size = "small", column = 0, row = 0 },
  { kind = "weather", size = "medium", column = 1, row = 0 },
  { kind = "weather", size = "large", column = 3, row = 0 },
]
EOF'
