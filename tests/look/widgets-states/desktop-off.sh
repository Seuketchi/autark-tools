# The widgets are switched off: none of their surfaces is there, the two that measure the room included. (With a
# layout: a file without one is from before the widgets moved to the desktop, and switches them on.)
before='printf "desktop = false\nlayout = [{ kind = \"clock\", size = \"large\", column = 0, row = 0 }]\n" >"$XDG_STATE_HOME/autark/widgets.toml"'
surface=''
after='sleep 2; ! python3 -I "$here/wf.py" views | grep autark-desktop'
