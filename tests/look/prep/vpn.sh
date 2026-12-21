# The VPN pane and the Control Center's VPN tile, with examples/fake_vpn in the helper's place (FAKES=vpn, or
# vpn-connected to start with the first profile up, and AUTARK_VPN_BUS=session so Settings and the bar look for it on
# the private bus). Two profiles as autark-vpn.sh keeps them: "office", whose login is saved so only a code is asked,
# and "home", which asks for everything. The keys and logins are made up.
for name in office home; do
  mkdir -p "$HOME/.config/openvpn/$name"
  chmod 700 "$HOME/.config/openvpn/$name"
  printf 'client\nremote vpn.example.com 1194\nca ca.crt\nauth-user-pass\n' >"$HOME/.config/openvpn/$name/$name.ovpn"
  printf 'NOT A REAL CA\n' >"$HOME/.config/openvpn/$name/ca.crt"
done
printf 'static-challenge "Enter the code from your authenticator app" 1\n' >>"$HOME/.config/openvpn/office/office.ovpn"
(umask 077 && printf 'me@example.com\nnot-a-real-password\n' >"$HOME/.config/openvpn/office/auth")
# The Control Center's tile acts on the profile used last.
mkdir -p "$XDG_STATE_HOME/autark"
printf 'office\n' >"$XDG_STATE_HOME/autark/vpn-last"
