# The screen goes too small for any card, so the widgets' surface goes, and grows back: they come back.
after='ini=$XDG_RUNTIME_DIR/../wayfire.ini; full=$(grep "^mode = " "$ini")
sed -i "s/^mode = .*/mode = 640x200@60000/" "$ini"; sleep 3
! python3 -I "$here/wf.py" views | grep autark-desktop-widgets &&
sed -i "s/^mode = .*/$full/" "$ini" && sleep 3 && python3 -I "$here/wf.py" views | grep autark-desktop-widgets'
