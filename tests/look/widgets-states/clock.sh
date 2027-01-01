# Clock and calendar in its three sizes, the day's events on its line as Coming up is not on the desktop.
# WEATHER=nowhere tests/look/widgets.sh clock: no location, so the sun is up from six to six.
before='cat >"$XDG_STATE_HOME/autark/widgets.toml" <<EOF
desktop = true
weather = $([ "$weather" = off ] && echo false || echo true)
layout = [
  { kind = "clock", size = "small", column = 0, row = 0 },
  { kind = "clock", size = "medium", column = 1, row = 0 },
  { kind = "clock", size = "large", column = 3, row = 0 },
]
EOF'
