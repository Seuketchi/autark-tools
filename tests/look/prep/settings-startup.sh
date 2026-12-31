#!/bin/sh
# Startup apps: four made-up apps added here, two on and two off, beside lines of the desktop's own.
set -eu

apps=$XDG_DATA_HOME/applications
mkdir -p "$apps" "$XDG_CONFIG_HOME/autark"

app() {
  printf '[Desktop Entry]\nType=Application\nName=%s\nIcon=%s\nExec=true\n' "$2" "$3" >"$apps/$1.desktop"
}
app org.example.chat Chat autark-files
app org.example.notes Notes autark-notes
app org.example.music Music autark-monitor
app org.example.browser Browser org.gnome.Epiphany

cat >>"$XDG_CONFIG_HOME/wayfire.ini" <<'EOF'
[autostart]
bar = autark-bar
autark_startup_org_example_chat = autark-launch org.example.chat.desktop
autark_startup_org_example_notes = autark-launch org.example.notes.desktop
EOF

cat >"$XDG_CONFIG_HOME/autark/startup.toml" <<'EOF'
apps = ["org.example.chat.desktop", "org.example.notes.desktop", "org.example.music.desktop", "org.example.browser.desktop"]
EOF
