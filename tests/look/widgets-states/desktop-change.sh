# The wallpaper is changed while the widgets show, behind windows that are not there, where the glass shows: from
# the default one to desktop-picture's black and white one. The glass follows.
before='export AUTARK_WIDGETS_BEHIND=1'
after='python3 -I "$here/prep/split.py" "$HOME/split.png" && printf "wallpaper = \"%s\"\n" "$HOME/split.png" >>"$XDG_CONFIG_HOME/autark/theme.toml"; sleep 3'
