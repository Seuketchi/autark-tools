# The Accessibility page on the fake laptop: windows snap with the grid keys, and move and resize with Super held.
cat >"$XDG_CONFIG_HOME/wayfire.ini" <<'EOF'
[core]
plugins = blur grid move resize
[grid]
slot_l = <super> KEY_LEFT
slot_r = <super> KEY_RIGHT
slot_t = <super> KEY_KP8
slot_b = <super> KEY_KP2
slot_c = <super> KEY_UP
restore = <super> KEY_DOWN
[move]
activate = <super> BTN_LEFT
[resize]
activate = <super> BTN_RIGHT
EOF
