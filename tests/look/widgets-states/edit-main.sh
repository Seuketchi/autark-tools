# shellcheck shell=sh
# Edit mode over the first layout, as the design's edit-main. MANOR=unconfigured WEATHER=nowhere is its edit-no-manor.
edit_widgets() {
  gdbus call --session --dest org.autark.Notifications1 --object-path /org/autark/Notifications \
    --method org.autark.Notifications1.EditWidgets >/dev/null &&
    session_wait_view autark-widgets-edit 10 &&
    sleep 1
}
after=edit_widgets
