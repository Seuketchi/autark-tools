# A power.toml with a quote left open on line 3, for Settings' notice over the pane.
mkdir -p "$XDG_CONFIG_HOME/autark"
printf '# mine\n[battery]\nscreen_off = "2\nsleep = 5\n' >"$XDG_CONFIG_HOME/autark/power.toml"
