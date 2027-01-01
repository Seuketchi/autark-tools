# A picture as the wallpaper, black left of x = 224 and white from it on (in a 1920 wide screen), behind windows that
# are not there, where the glass shows: its copy of the wallpaper has the edge where the wallpaper has it, inside the
# clock's card (x 48 to 400) as under it.
before='python3 -I "$here/prep/split.py" "$HOME/split.png" && printf "wallpaper = \"%s\"\n" "$HOME/split.png" >>"$XDG_CONFIG_HOME/autark/theme.toml"
export AUTARK_WIDGETS_BEHIND=1'
