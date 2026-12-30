# The Keyboard page on the fake laptop: a backlight, the four-zone controller and a choice made before.
fake() { # <path under FAKE_ROOT> <content>
  mkdir -p "$(dirname "$FAKE_ROOT$1")"
  printf '%s\n' "$2" >"$FAKE_ROOT$1"
}
# Only this file's keyboard, not this laptop's.
for class in /sys/class/leds /sys/class/hidraw; do
  [ ! -e $class ] || echo $class >>"$FAKE_ROOT/.replace"
done
fake /sys/class/leds/platform::kbd_backlight/brightness 2
fake /sys/class/leds/platform::kbd_backlight/max_brightness 3
fake /sys/class/hidraw/hidraw0/device/uevent HID_ID=0003:00001462:00001601
printf 'effect = "breathing"\nspeed = 60\nbrightness = 80\nzones = ["#0088ff", "#6155f5", "#cb30e0", "#ff2d55"]\n' \
  >"$XDG_CONFIG_HOME/autark/keyboard-light.toml"
