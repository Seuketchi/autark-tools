# The Network page on the fake laptop: a networkctl that tells of a Wi-Fi link with its router and a port with no cable,
# and a resolvectl that asks Quad9. NET_STATE=degraded is a connection that answers only partly.
cat >"$FAKE_BIN/networkctl" <<EOF
#!/bin/sh
case "\$*" in
*" list") echo '{"Interfaces":[{"Name":"lo"},{"Name":"wlan0","Type":"wlan","OperationalState":"${NET_STATE:-routable}"},{"Name":"enp3s0","Type":"ether","OperationalState":"no-carrier"}]}' ;;
*wlan0) echo '{"SSID":"Home 5G","Addresses":[{"Family":2,"AddressString":"192.168.1.24","PrefixLength":24}],"Routes":[{"Family":2,"DestinationPrefixLength":0,"Gateway":[192,168,1,1]}],"HardwareAddress":[58,145,92,7,226,75]}' ;;
*) echo '{"HardwareAddress":[2,0,0,170,187,204],"Driver":"r8169","Model":"Gigabit adapter"}' ;;
esac
EOF
chmod +x "$FAKE_BIN/networkctl"

cat >"$FAKE_BIN/resolvectl" <<'EOF'
#!/bin/sh
echo '[{"servers":[{"addressString":"9.9.9.9"}]}]'
EOF
chmod +x "$FAKE_BIN/resolvectl"
