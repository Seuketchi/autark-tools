# The App access page on the fake laptop: a few made-up apps, three of them with an answer.
mkdir -p "$XDG_DATA_HOME/applications" "$FAKE_ROOT/etc/autark/net.d"
app() { # <id> <name> <icon>
  printf '[Desktop Entry]\nType=Application\nName=%s\nIcon=%s\nExec=true\n' "$2" "$3" >"$XDG_DATA_HOME/applications/$1.desktop"
}
app org.fernway.Browser 'Fernway Browser' web-browser
app org.larkspur.Chat 'Larkspur Chat' internet-chat
app org.quill.Monitor 'Quill Monitor' utilities-system-monitor
app org.tideline.Files 'Tideline Files' system-file-manager
printf '[apps]\n"org.fernway.Browser" = "allow"\n"org.larkspur.Chat" = "lan"\n"org.quill.Monitor" = "block"\n' >"$FAKE_ROOT/etc/autark/net.d/10-owner.toml"
