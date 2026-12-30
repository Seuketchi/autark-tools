# shellcheck shell=sh
# The fake laptop every Settings shot and test starts on (tests/look/settings.sh); settings-<pane>.sh adds to it. It runs
# inside the sandbox, before the private desktop, and writes only to three places:
#   HOME            the fake person's files and config (not theme.toml: the run writes that from the mode, LOOK and
#                   THEME_EXTRA)
#   FAKE_ROOT       fake trees under etc, sys, run and var, and nowhere else. Under /etc and /sys a file takes the real
#                   one's place, a folder is merged with the real one, and a folder named in $FAKE_ROOT/.replace shows the
#                   fake's content alone. /run and /var start empty and hold the fake's files only (not /run/user, which
#                   stops the run). A link stays a link, and is followed inside the sandbox
#   FAKE_BIN        stub commands, first on PATH
# It starts no process that stays. Every name in it is made up.
set -eu

fake() { # <path under FAKE_ROOT> <content>: a file of the fake trees
  mkdir -p "$(dirname "$FAKE_ROOT$1")"
  printf '%s\n' "$2" >"$FAKE_ROOT$1"
}

# A folder that shows the fake's content alone: none of this laptop's.
alone() {
  mkdir -p "$FAKE_ROOT$1"
  echo "$1" >>"$FAKE_ROOT/.replace"
}

# What this laptop is, and how it is set up: hidden, but for what is made up below.
for dir in /sys/class/power_supply /sys/class/leds /sys/class/backlight /sys/class/hwmon /sys/class/thermal \
  /sys/class/net /sys/class/rfkill /sys/class/bluetooth /sys/class/video4linux /sys/class/input /etc/autark /etc/iwd /etc/unbound \
  /etc/wireguard /etc/NetworkManager /etc/systemd/network /etc/systemd/resolved.conf.d /etc/systemd/logind.conf.d; do
  # Only what this laptop has needs hiding.
  [ ! -e "$dir" ] || alone "$dir"
done

# A battery, part full and on battery, held at 80 %.
alone /sys/class/power_supply
fake /sys/class/power_supply/AC/type Mains
fake /sys/class/power_supply/AC/online 0
for line in type=Battery present=1 status=Discharging capacity=72 charge_control_end_threshold=80 cycle_count=143 \
  energy_now=39000000 energy_full=54000000 energy_full_design=57000000 power_now=9800000; do
  fake "/sys/class/power_supply/BAT0/${line%%=*}" "${line#*=}"
done

# Its two radios, both on. /dev/rfkill is not there, so switching one fails and says so.
alone /sys/class/rfkill
for radio in "0 wlan phy0" "1 bluetooth hci0"; do
  # shellcheck disable=SC2086 # three words on purpose
  set -- $radio
  fake "/sys/class/rfkill/rfkill$1/type" "$2"
  fake "/sys/class/rfkill/rfkill$1/name" "$3"
  fake "/sys/class/rfkill/rfkill$1/soft" 0
  fake "/sys/class/rfkill/rfkill$1/hard" 0
done

fake /etc/hostname fake-laptop
fake /etc/machine-id 00000000000000000000000000000000
# Ada, with the id the run has, and nobody else.
fake /etc/passwd "root:x:0:0:root:/root:/bin/bash
ada:x:$(id -u):$(id -g):Ada Fernway:/tmp/home:/bin/bash"
fake /etc/group "root:x:0:
wheel:x:10:ada
ada:x:$(id -g):"
fake /etc/shells "/bin/sh
/bin/bash"

mkdir -p "$HOME/Pictures" "$XDG_CONFIG_HOME/autark"
# The fake laptop's own wayfire.ini, which Settings reads; the private desktop has another.
printf '[core]\nplugins = blur\n' >"$XDG_CONFIG_HOME/wayfire.ini"

stub() { # <command> <script>
  mkdir -p "$FAKE_BIN"
  printf '#!/bin/sh\n%s\n' "$2" >"$FAKE_BIN/$1"
  chmod +x "$FAKE_BIN/$1"
}

# No rights: nothing is changed as root.
for name in sudo pkexec; do
  stub $name 'echo "no rights on the fake laptop" >&2; exit 126'
done
# The services these talk to are not there.
for name in networkctl resolvectl wpctl pactl bluetoothctl iwctl rfkill nft wg autark-pkg brightnessctl; do
  stub $name "echo \"$name: not on the fake laptop\" >&2; exit 1"
done
stub systemctl 'case " $* " in *" is-active "* | *" is-enabled "*) echo inactive; exit 3 ;; esac; exit 1'
stub timedatectl 'case " $* " in *" list-timezones "*) printf "Europe/London\nUTC\n" ;; *) printf "Timezone=Europe/London\nNTP=yes\nNTPSynchronized=yes\nLocalRTC=no\n" ;; esac'
stub localectl 'case " $* " in *" list-locales "*) printf "en_GB.UTF-8\nen_US.UTF-8\n" ;; *) printf "System Locale: LANG=en_GB.UTF-8\n    VC Keymap: us\n   X11 Layout: us\n" ;; esac'
# Nothing is opened: an app Settings starts is only noted.
stub autark-launch 'echo "autark-launch $*" >>/tmp/launched.log'
