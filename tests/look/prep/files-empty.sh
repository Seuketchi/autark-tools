#!/bin/sh
# Files opening in an empty folder: the saved start folder is ~/Empty, in the list view, so the shot shows what an
# empty folder says (#70 V17, F30). Run by shoot.sh with PREP=files-empty; it writes only inside HOME.
state=${XDG_STATE_HOME:-$HOME/.local/state}
mkdir -p "$state/autark" "$HOME/Empty"
cat >"$state/autark/files.toml" <<EOF
favourites = ["~"]
xdg_migrated = true
list_view = true
start = "~/Empty"
EOF
