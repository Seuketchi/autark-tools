#!/bin/sh
# Lock & Privacy: three apps with an answer, the firewall on. The fingerprint service is fake_settings_lock.
set -eu

mkdir -p "$FAKE_ROOT/etc/autark/net.d" "$FAKE_BIN"
printf '[apps]\nmade-up-mail = "allow"\nmade-up-notes = "lan"\nmade-up-game = "block"\n' >"$FAKE_ROOT/etc/autark/net.d/50-made-up.toml"
cat >"$FAKE_BIN/systemctl" <<'EOF'
#!/bin/sh
case " $* " in
*" is-active nftables "*) echo active ;;
*" is-active "* | *" is-enabled "*) echo inactive; exit 3 ;;
*) exit 1 ;;
esac
EOF
chmod +x "$FAKE_BIN/systemctl"
