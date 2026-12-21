# The Timer page in the middle of a Pomodoro run: the second focus session, 17 minutes left (see timer.sh).
mkdir -p "$XDG_STATE_HOME/autark"
end=$(( $(date +%s) + 17 * 60 + 5 ))
cat > "$XDG_STATE_HOME/autark/clock.toml" <<TOML
[timer]
unit = "autark-timer-shot"
end = $end
total = 1500
label = "Focus 2 of 4"

[pomodoro]
focus = 25
short = 5
long = 15
every = 4
total = 4
session = 2
phase = "focus"
TOML
