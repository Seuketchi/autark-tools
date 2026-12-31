# The Battery & Power page on the fake laptop: the battery of the base prep, and a controller with its modes, a fan and
# a processor that says how hot it is. Every name in it is made up.
fake() { # <path under FAKE_ROOT> <content>
  mkdir -p "$(dirname "$FAKE_ROOT$1")"
  printf '%s\n' "$2" >"$FAKE_ROOT$1"
}
ec=/sys/devices/platform/msi-ec
# Only this file's controller, not this laptop's.
[ ! -e $ec ] || echo $ec >>"$FAKE_ROOT/.replace"
fake $ec/fan_mode auto
fake $ec/available_fan_modes "auto silent advanced"
fake $ec/shift_mode comfort
fake $ec/available_shift_modes "turbo eco comfort"
fake $ec/cooler_boost off
fake /sys/class/hwmon/hwmon0/name coretemp
fake /sys/class/hwmon/hwmon0/temp1_label "Package id 0"
fake /sys/class/hwmon/hwmon0/temp1_input 62000
fake /sys/class/hwmon/hwmon1/name msi_wmi_platform
fake /sys/class/hwmon/hwmon1/fan1_input 3555
