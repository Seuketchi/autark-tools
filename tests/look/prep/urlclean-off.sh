#!/bin/sh
# Clean URL turned off: a copied link is left as it was.
mkdir -p "$XDG_CONFIG_HOME/autark"
echo 'clean_url = "off"' >"$XDG_CONFIG_HOME/autark/launcher.toml"
