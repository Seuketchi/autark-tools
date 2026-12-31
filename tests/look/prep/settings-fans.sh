#!/bin/sh
# Fans & Automations: a made-up laptop's sensors and fan, all calm. The automations' state is
# fake_settings_fans'.
set -eu

sensor() { # <chip number> <file> <content>
  mkdir -p "$FAKE_ROOT/sys/class/hwmon/hwmon$1"
  printf '%s\n' "$3" >"$FAKE_ROOT/sys/class/hwmon/hwmon$1/$2"
}
sensor 0 name coretemp
sensor 0 temp1_label "Package id 0"
sensor 0 temp1_input 54000
sensor 1 name nvme
sensor 1 temp1_label Composite
sensor 1 temp1_input 41000
sensor 2 name acpitz
sensor 2 temp1_input 47000
sensor 3 name msi_wmi_platform
sensor 3 fan1_input 2150

ec=/sys/devices/platform/msi-ec
mkdir -p "$FAKE_ROOT$ec"
echo "$ec" >>"$FAKE_ROOT/.replace"
echo off >"$FAKE_ROOT$ec/cooler_boost"
