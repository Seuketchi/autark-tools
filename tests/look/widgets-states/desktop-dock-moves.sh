# The dock goes to the right edge and then to the left one, taking the same width of the screen at either: the grid
# moves over from under it. The wallpaper is desktop-picture's, black left of x = 224, so that at x = 100 there is
# black where the grid has moved and a card where it has not (cards from x = 48, or from 130 beside the dock).
before='python3 -I "$here/prep/split.py" "$HOME/split.png" && printf "wallpaper = \"%s\"\n" "$HOME/split.png" >>"$XDG_CONFIG_HOME/autark/theme.toml"'
after='printf "position = \"right\"\n" >"$XDG_CONFIG_HOME/autark/dock.toml" && sleep 3 &&
printf "position = \"left\"\n" >"$XDG_CONFIG_HOME/autark/dock.toml" && sleep 4 &&
take_shot && kill "${LK_PIDS##* }" && rm -f /tmp/home/Pictures/Screenshots/*.png &&
python3 -I "$here/measure.py" pixel /tmp/stage/shot.png $((100 * scale)) $((300 * scale)) --expect "#000000"'
