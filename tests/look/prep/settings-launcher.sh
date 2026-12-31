# The Launcher page on the fake laptop: one snippet, and copied links asked about.
cat >"$XDG_CONFIG_HOME/autark/snippets.toml" <<'EOF'
[[snippet]]
name = "Sign-off"
keyword = "sig"
text = "Best,\nMe"
EOF
printf 'clean_url = "ask"\n' >"$XDG_CONFIG_HOME/autark/launcher.toml"
