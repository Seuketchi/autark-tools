# The VPN page on the fake laptop: vpn-wireguard.sh's profiles, and a networkctl that tells of one Wi-Fi link with its
# router. FAKES=vpn (or vpn-connected, with the first profile up) puts examples/fake_vpn in the helper's place.
. "$(dirname "$0")/vpn-wireguard.sh"

cat >"$FAKE_BIN/networkctl" <<'EOF'
#!/bin/sh
case "$*" in
*" list") echo '{"Interfaces":[{"Name":"lo"},{"Name":"wlan0","Type":"wlan","OperationalState":"routable"}]}' ;;
*) echo '{"SSID":"Home 5G","Addresses":[{"Family":2,"AddressString":"192.168.1.24","PrefixLength":24}],"Routes":[{"Family":2,"DestinationPrefixLength":0,"Gateway":[192,168,1,1]}]}' ;;
esac
EOF
chmod +x "$FAKE_BIN/networkctl"
