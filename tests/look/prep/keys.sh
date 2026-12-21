#!/bin/sh
# Keys: a small wayfire.ini under the private HOME (where the app looks: $HOME/.config/wayfire.ini), so the list shows
# a few named groups instead of the empty state. Run the shot with PREP=keys; without it the app finds no config.
mkdir -p "$HOME/.config"
cat >"$HOME/.config/wayfire.ini" <<'INI'
[core]
close_top_view = <super> KEY_Q | <alt> KEY_F4

[command]
binding_launcher = <super> KEY_SPACE
command_launcher = autark-launcher
binding_terminal = <super> KEY_ENTER
command_terminal = autark-terminal
repeatable_binding_volume_up = KEY_VOLUMEUP
command_volume_up = wpctl set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 5%+
repeatable_binding_volume_down = KEY_VOLUMEDOWN
command_volume_down = wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%-

[expo]
toggle = <super> KEY_TAB
INI
