# vpn.sh's profiles and a WireGuard one, "lab", that takes all traffic, stored as autark-settings keeps it: its keys are
# in the keyring, which examples/fake_vpn stands in for (FAKES=vpn, vpn-remote for the "keep it?" question,
# vpn-locked for a locked keyring). The Control Center's tile acts on it.
. "$(dirname "$0")/vpn.sh"
mkdir -p "$HOME/.config/wireguard/lab"
chmod 700 "$HOME/.config/wireguard/lab"
printf '[Interface]\nAddress = 10.0.0.2/32\n[Peer]\nPublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=\nPresharedKey = (keyring)\nAllowedIPs = 0.0.0.0/0\nEndpoint = vpn.example.com:51820\n' >"$HOME/.config/wireguard/lab/lab.conf"
printf 'lab\n' >"$XDG_STATE_HOME/autark/vpn-last"
# A file still to import ("Add profile…", Home, travel.conf), with a made-up key.
printf '[Interface]\nPrivateKey = AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=\nAddress = 10.8.0.2/32\n[Peer]\nPublicKey = xTIBA5rboUvnH4htodjb6e697QjLERt1NAB4mZqp8Dg=\nAllowedIPs = 10.8.0.0/24\nEndpoint = vpn.example.com:51820\n' >"$HOME/travel.conf"
