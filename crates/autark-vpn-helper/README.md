# autark-vpn-helper

Root helper that connects a user's own OpenVPN profiles for the GUI. `org.autark.Vpn1` on the system bus, started by
D-Bus on demand (`data/autark-vpn-helper.service`); it exits after a minute with no calls and no tunnel up. The client
the GUI uses is [`client.rs`](src/client.rs).

## The bus

- **List** → `a(ssb)`: the caller's profiles, as autark-vpn.sh keeps them (`~/.config/openvpn/<name>/<name>.ovpn`):
  name, state (`disconnected`, `connecting`, `needs-input`, `connected`, `reconnecting`, `disconnecting`), and whether
  a login is saved (`~/.config/openvpn/<name>/auth`, written by `autark-vpn login`).
- **Connect(name)**: after polkit agrees (`org.autark.vpn.connect`: an administrator's password, kept for a few
  minutes for the session at the machine (`auth_admin_keep`); asked every time otherwise).
  Called while the profile waits for an answer, it sends the question again, to the new caller.
- **NeedsInput(name, kind, prompt, fields, echo)**: to the caller of Connect alone. `kind` is `login`, `challenge` or
  `private-key`; `fields` come from `username`, `password` and `code`; `echo` says whether the code may be shown.
  A saved login answers the username and the password itself, so only a 2FA code is asked for.
- **Answer(name, values)**: the values for those fields, in their order.
- **Disconnect(name)**.
- **StateChanged(name, state, detail)**: to the tunnel owner's own bus names (every name that user has called the
  helper from; the GUI calls List when it starts), never to everyone.

Only the user who connected a tunnel can answer for it or stop it. Tunnel names (`vpn-<name>`) are global, so
another user's `vpn-<name>` that is up is refused.

## What root runs

- The profile is read as openvpn reads it ([`profile.rs`](src/profile.rs) follows openvpn's `parse_line`, its
  256-byte line buffer and its inline end tags), and only an allowlist of client directives is kept. Anything that
  runs a program or loads code, opens or writes a path as root, or is the helper's to set is refused by name, and so
  is anything the list doesn't know. A login in the profile (`auth-user-pass <file>`, an inline `<auth-user-pass>` or
  `<http-proxy-user-pass>`) is refused: it comes from the saved login or the prompt. The profile's `script-security`
  and `verb` are left out, as the helper sets its own: script-security 2, which only its dns-updown can use since
  every hook is refused by name whatever the level, and verb 3.
- Files are read from the profile's folder, which must not be a link and must be the caller's, one name at a time,
  never through a link, and only if they are the caller's ([`files.rs`](src/files.rs)). A file may be named by an
  absolute path if it is directly in that folder, by the folder's path or its real one, worked out without following
  anything. They are copied with the
  sanitised config into `/run/autark-vpn/<name>/`, which only root can read, and the folder is removed when the tunnel
  ends.
- `/usr/sbin/openvpn` and the packaged `/usr/libexec/openvpn/dns-updown` (the one script openvpn may run) are each
  run only if they and every folder above them are root's and nobody else can write them
  ([`trust.rs`](src/trust.rs)). There's no fallback.
- openvpn gets `--redirect-private`: a route to the server through the gateway it was reached by, so a pushed route
  that covers the server can't take the tunnel's own packets into it (NetworkManager adds the same route). It adds to
  a redirect-gateway the profile or the server gives and changes nothing else. At `--verb 3` the journal has what the
  server pushed (openvpn takes an auth-token out) and each `ip route add`, with why one failed; `--pull-filter ignore`
  for `verb` and `mute`, ahead of the profile's own filters, keeps the server from changing that. Nothing typed in
  reaches the journal at verb 3 (checked against openvpn 2.7.8): the password and the code show as `[...]`, though the
  username does, in openvpn's echo of the `username` command and base64 in a pushed `auth-token-user`.
- openvpn is driven through its management socket ([`mgmt.rs`](src/mgmt.rs)). Answers go to that socket and nowhere
  else, and nothing logs them; openvpn writes a password to its own log as `[...]`.

## Known limits

- **N3, openvpn stays root.** `user` and `group` in a profile are dropped, so openvpn keeps root, with the unit's
  capabilities, for the whole session. Running it as a dedicated user would need `CAP_SETUID` and `CAP_SETGID` in the
  unit, and a `--user`/`--group` of the helper's own.
- **N5, no systemd-resolved, no DNS.** dns-updown sets DNS through `resolvectl`. On a machine without
  systemd-resolved it would fall back to writing `/etc/resolv.conf`, which `ProtectSystem=strict` forbids, so DNS
  quietly isn't set; openvpn logs "setting DNS failed".
- **N6, homes come from /etc/passwd only.** LDAP or systemd-homed users get "no home folder".
- **Secrets aren't zeroized.** A login or a code is held in an ordinary `String` until it's written to the socket, and
  the saved login for as long as the tunnel lives.
- **The helper's own D-Bus layer is untested.** The tests drive the manager directly ([`tests/e2e.rs`](tests/e2e.rs),
  with [`examples/fake_openvpn.rs`](examples/fake_openvpn.rs) in openvpn's place), and the GUIs' client against
  [`examples/fake_vpn.rs`](examples/fake_vpn.rs), a stand-in for `main.rs` on a private bus
  ([`tests/ui_flow.rs`](tests/ui_flow.rs)). How polkit's answer becomes an error (`client::polkit_verdict`) is tested;
  the real polkit call, the uid from `GetConnectionUnixUser`, and which names get a signal are in `main.rs` alone and
  not run by any test. Neither is a real tunnel as root.
- **The syscall filter is unverified.** `SystemCallFilter=~@privileged` was not added: it was to stay only if openvpn,
  ip and resolvectl still worked under it, and that couldn't be tried. This machine's systemd is built without seccomp
  (`systemd-analyze syscall-filter` says "Not compiled with syscall filters"), so there every `SystemCallFilter=` line
  is ignored, the unit's `@system-service` one included, and so are `MemoryDenyWriteExecute=` and
  `SystemCallArchitectures=`, which systemd also enforces with seccomp.

## Tests

`cargo test -p autark-vpn-helper` (the whole thing: the end-to-end tests need the fakes, which only a full run builds;
`tests/ui_flow.rs` also needs `dbus-daemon`).
