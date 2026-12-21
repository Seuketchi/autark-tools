#!/bin/sh
# The Command Bar's launcher: text snippets, and a few files under the private HOME for a search by name to find.
mkdir -p "$XDG_CONFIG_HOME/autark" "$HOME/Documents/Reports" "$HOME/Downloads" "$HOME/Pictures"
cat >"$XDG_CONFIG_HOME/autark/snippets.toml" <<'SNIPPETS'
[[snippet]]
name = "Email sign-off"
keyword = "sig"
text = "Best regards,\nAda"

[[snippet]]
name = "Today's date"
keyword = "date"
text = "{date}"

[[snippet]]
name = "Meeting notes template"
text = "Notes for {date} at {time}\n\nQuoted: {clipboard}"
SNIPPETS
: >"$HOME/Documents/Reports/Quarterly report 2026.pdf"
: >"$HOME/Documents/Reports/report-draft.odt"
: >"$HOME/Downloads/report-final.pdf"
: >"$HOME/Pictures/report cover.png"
# The emoji font lives in the real home here; the private HOME has none, and every emoji would be a box.
real=$(getent passwd "$(id -un)" | cut -d: -f6)
if [ -f "$real/.local/share/fonts/NotoColorEmoji.ttf" ]; then
  mkdir -p "$XDG_DATA_HOME/fonts"
  cp "$real/.local/share/fonts/NotoColorEmoji.ttf" "$XDG_DATA_HOME/fonts/"
fi
