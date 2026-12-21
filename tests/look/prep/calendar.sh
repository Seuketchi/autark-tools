#!/bin/sh
# The Calendar page with its countdown on: a four hour lead time, so that the fake's lunch (an hour and a half away) is counted to.
mkdir -p "$XDG_CONFIG_HOME/autark"
echo 'countdown_minutes = 240' >"$XDG_CONFIG_HOME/autark/island-calendar.toml"
