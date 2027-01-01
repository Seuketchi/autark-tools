# shellcheck shell=sh
# Edit mode over an empty desktop, as the design's edit-nothing-yet: no widget has a card to show, so every preview that
# would need one is made up.
before='printf "desktop = true\nweather = true\nlayout = []\n" >"$XDG_STATE_HOME/autark/widgets.toml"'
# No widget, no surface.
surface=''
edit_widgets() {
  gdbus call --session --dest org.autark.Notifications1 --object-path /org/autark/Notifications \
    --method org.autark.Notifications1.EditWidgets >/dev/null &&
    session_wait_view autark-widgets-edit 10 &&
    sleep 1
}
# No card is given less room than its margins take: GTK says so, and of the small resources' graph it did.
sized() {
  ! grep "sizes must be >= 0" "$LK_TMP/autark-notifyd.log"
}
after='edit_widgets && sleep 3 && sized'
