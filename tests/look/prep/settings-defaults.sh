# shellcheck shell=sh
# Apps: made-up mail, picture and music apps beside the real ones, a default for every kind but video, and four
# optional tools installed.
cat >"$FAKE_BIN/autark-pkg" <<'EOF'
#!/bin/sh
[ "${1-}" != list ] || printf '%s\n' 'cups 2.4-1' 'libnotify 0.8-1' 'xdg-utils 1.2-1' 'nvidia-utils 580-1'
EOF
chmod +x "$FAKE_BIN/autark-pkg"

apps=$XDG_DATA_HOME/applications
mkdir -p "$apps" "$XDG_CONFIG_HOME"
app() { # <file> <name> <icon> <kinds>
  printf '[Desktop Entry]\nType=Application\nName=%s\nIcon=%s\nExec=true %%U\nMimeType=%s\n' "$2" "$3" "$4" >"$apps/$1.desktop"
}
app fake-mail Mail foot 'x-scheme-handler/mailto;'
app fake-pictures Pictures autark-monitor 'image/png;image/jpeg;image/gif;image/webp;image/svg+xml;'
app fake-music Music autark-settings 'audio/mpeg;audio/flac;audio/ogg;audio/x-wav;'
{
  printf '[MIME Cache]\n'
  printf '%s=fake-mail.desktop;\n' x-scheme-handler/mailto
  printf '%s=fake-pictures.desktop;\n' image/png image/jpeg image/gif image/webp image/svg+xml
  printf '%s=fake-music.desktop;\n' audio/mpeg audio/flac audio/ogg audio/x-wav
} >"$apps/mimeinfo.cache"
{
  printf '[Default Applications]\n'
  printf '%s=firefox.desktop\n' x-scheme-handler/https x-scheme-handler/http text/html application/pdf
  printf 'x-scheme-handler/mailto=fake-mail.desktop\n'
  printf '%s=autark-files.desktop\n' inode/directory application/zip application/x-tar application/gzip
  printf 'text/plain=autark-notes.desktop\n'
  printf '%s=fake-pictures.desktop\n' image/png image/jpeg
  printf '%s=fake-music.desktop\n' audio/mpeg
} >"$XDG_CONFIG_HOME/mimeapps.list"

# Two apps that open at log in, for what the Startup apps door says.
cat >>"$XDG_CONFIG_HOME/wayfire.ini" <<'EOF'
[autostart]
autark_startup_fake_mail = autark-launch fake-mail.desktop
autark_startup_fake_music = autark-launch fake-music.desktop
EOF
