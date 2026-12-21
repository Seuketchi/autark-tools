#!/bin/sh
# Files in the list view at home with names a search for "re" finds, to see that search shows whole names (#70 V1).
# Run by shoot.sh with PREP=files-search and STEPS that type in the search box; it writes only inside HOME.
state=${XDG_STATE_HOME:-$HOME/.local/state}
mkdir -p "$state/autark" "$HOME/Documents/Reports" "$HOME/Projects"
for f in "Documents/Quarterly report.pdf" "Documents/Reports/Annual review 2026.odt" "Projects/README.md" \
  "Projects/release-notes.txt" "Documents/Receipts march.csv" "Projects/refactor plan.md"; do
  echo data >"$HOME/$f"
done
cat >"$state/autark/files.toml" <<EOF
favourites = ["~"]
xdg_migrated = true
list_view = true
EOF
