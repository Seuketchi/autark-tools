# The Timer page reads the clock's state, $XDG_STATE_HOME/autark/clock.toml: this writes one with a timer that has 12 minutes
# and a bit left (as if started a little while ago), which nothing counts down for real (no systemd unit is behind it).
mkdir -p "$XDG_STATE_HOME/autark"
end=$(( $(date +%s) + 12 * 60 + 40 ))
cat > "$XDG_STATE_HOME/autark/clock.toml" <<TOML
[timer]
unit = "autark-timer-shot"
end = $end
total = 900
label = "Tea"
TOML
