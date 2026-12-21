#!/bin/sh
# Now Playing with no player running: an app set for music (a desktop entry that does nothing, as the default for audio
# files), so that the page offers a button to open it.
apps=${XDG_DATA_HOME:-$HOME/.local/share}/applications
mkdir -p "$apps" "$XDG_CONFIG_HOME"
cat >"$apps/fake-music.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Fake Music
Exec=true
Categories=AudioVideo;Audio;
MimeType=audio/mpeg;audio/flac;audio/ogg;
DESKTOP
printf '[Default Applications]\naudio/mpeg=fake-music.desktop\naudio/flac=fake-music.desktop\naudio/ogg=fake-music.desktop\n' >"$XDG_CONFIG_HOME/mimeapps.list"
