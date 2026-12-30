#!/bin/sh
# Stands in for systemd-run, systemctl and loginctl, by the name it is run as (a link to this file), answering from
# <name>.out, <name>.err and <name>.exit beside the link and noting each call in calls.
dir=$(dirname "$0")
name=$(basename "$0")
echo "$name $*" >>"$dir/calls"
if [ -f "$dir/$name.out" ]; then cat "$dir/$name.out"; fi
if [ -f "$dir/$name.err" ]; then cat "$dir/$name.err" >&2; fi
if [ -f "$dir/$name.exit" ]; then exit "$(cat "$dir/$name.exit")"; fi
