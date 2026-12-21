# The 12-hour clock chosen in Settings, and two alarms for Clock's Alarm page (APP=autark-clock).
mkdir -p "$XDG_CONFIG_HOME/autark" "$XDG_STATE_HOME/autark"
printf 'clock_format = "%%a %%-d %%b  %%-I:%%M %%p"\n' >"$XDG_CONFIG_HOME/autark/bar.toml"
cat >"$XDG_STATE_HOME/autark/clock.toml" <<'EOF'
[[alarms]]
id = 1
hour = 7
minute = 5
days = ["Mon", "Tue", "Wed", "Thu", "Fri"]
label = "Wake up"
enabled = true

[[alarms]]
id = 2
hour = 19
minute = 30
days = []
date = "2030-01-01"
label = "Call home"
enabled = false
EOF
