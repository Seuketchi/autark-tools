# The polkit agent

`autark-polkit-agent` is the session's polkit authentication agent. When something in the session asks polkitd for an
action its rules say needs a password (Settings connecting a VPN, `org.autark.vpn.connect`, is `auth_admin_keep`),
polkitd asks the session's agent to get it. With no agent, polkitd says no without asking anyone. That is why Settings
said "Connecting a VPN needs an administrator's password." and no prompt came up (PK-1).

## What was wrong (PK-1)

Checked on the laptop on 2026-11-04:

- polkitd 127 was running, and session 37 (Wayland, seat0) was active and local.
- `pkcheck --action-id org.autark.vpn.connect --process $$ -u` printed `polkit.result=auth_admin_keep` and then
  "Authorization requires authentication but no agent is available."
- No agent process was running: nothing in the session had ever registered one.

So `CheckAuthorization` came back with no challenge and not `polkit.dismissed`, autark-vpn-helper answered
`NotAuthorized`, and Settings showed its "needs an administrator's password" sentence.

## How it works

```
Settings ──Connect──▶ autark-vpn-helper ──CheckAuthorization──▶ polkitd
                                                                    │ BeginAuthentication(cookie, identities)
                                                                    ▼
                                              autark-polkit-agent (this) ──▶ the dialog: Cancel / Authenticate
                                                     │ user name on argv; cookie, then password, on stdin
                                                     ▼
                                   /usr/lib/polkit-1/polkit-agent-helper-1 (setuid root): PAM, then
                                   AuthenticationAgentResponse2(cookie) ──▶ polkitd
```

1. At start it finds its logind session and calls polkitd's `RegisterAuthenticationAgent` with
   `("unix-session", {"session-id": …})` and the object path `/org/freedesktop/PolicyKit1/AuthenticationAgent`.
   - As a systemd user service it is in no session of its own (logind's `GetSessionByPID` fails for it). It then
     registers for the user's display session (`org.freedesktop.login1.User.Display`). The graphical apps are in that
     session, and polkitd counts a process outside any session as being in it, so polkitd accepts the registration.
   - Started from inside the session instead (Wayfire's autostart), it registers for its own session.
   - polkitd forgets every agent when it restarts. The agent watches for polkitd's name to come back and registers
     again.
2. polkitd calls `BeginAuthentication`. The agent refuses a call from anyone but the owner of
   `org.freedesktop.PolicyKit1` (the system bus's policy already allows only the `polkitd` user). It picks whose
   password to ask for: the person's own user if polkitd lists it, otherwise the first user polkitd lists. The dialog
   then shows the action's message and id and whose password it wants.
3. For each try it runs `polkit-agent-helper-1 <user>`, with the environment cleared except the locale. The cookie goes
   on the helper's stdin and never on argv. The helper's `PAM_PROMPT_ECHO_OFF`/`_ON` lines become the question in the
   dialog. `PAM_ERROR_MSG` and `PAM_TEXT_INFO` are shown under the field. The answer goes back on stdin.
4. If the helper says `SUCCESS`, it has already told polkitd. The agent answers `BeginAuthentication` with an empty
   reply and the dialog closes. If it says `FAILURE` (a wrong password), the dialog says "That password didn't work. Try
   again." and a new helper is started for the same cookie.
   An answer the helper would misread is never sent: one with a line break, a carriage return or a NUL in it, or one
   of 512 bytes or more. The dialog says "That can't be sent: …" and asks again.
5. Cancel (or Escape) answers `org.freedesktop.PolicyKit1.Error.Cancelled`. polkitd marks the check `polkit.dismissed`,
   the VPN helper answers `Dismissed`, and Settings puts the switch back without a message. If polkitd sends
   `CancelAuthentication` (the program that asked went away), the helper is ended and the dialog closes.

The agent never checks a password itself and could not fake a success: polkitd only takes the helper's word, for a
cookie it handed out.

Requests are shown one at a time. While one is open, the others wait their turn. The agent has no idle timer. It stays
up as long as the session does.

## The password

- It is read from the field with `gtk_editable_get_text` straight into a `Zeroizing<String>` that has room for all of
  it before the copy, so it is never reallocated. The field is emptied at once. `gtk::Editable::text()` is not used
  because its GString copy would be freed without being zeroed. GtkPasswordEntry keeps its own text in memory that GTK
  zeroes.
- It is written to the helper's stdin pipe with no buffer of the agent's in between. The `Zeroizing` buffer is zeroed
  when the try ends.
- An answer containing a line break, a carriage return or a NUL, or of 512 bytes or more, is never sent: the helper
  would read it as more than one answer, cut it short or read it in pieces. That try ends and the dialog asks again,
  saying why.
- PAM's text from the helper is escaped with `g_strescape` (octal `\NNN` for bytes 0x01-0x1f and 0x7f-0xff). The agent
  decodes it back into bytes and reads those as UTF-8, so "Contraseña:" shows as itself.
- It is never logged, never on argv and never in the environment. The agent's own output (stderr, to the journal) only
  says which session it registered for and why an authentication failed.

## The dialog

It is a layer-shell surface on the overlay layer, centred, namespace `autark-polkit-agent`, with exclusive keyboard
focus while it is up, so what is typed goes nowhere else. Frost draws it on `@glass_thick` with the inner edge, like
the key HUD. Linen draws it as a surface card. `autark-polkit-agent preview [--error]` shows it for a made-up VPN request,
with nothing behind it:

```sh
cargo build -p autark-polkit-agent -p autark-shot -p autark-wallpaper
NAME=polkit-agent-dark  APP=autark-polkit-agent ARGS=preview tests/look/shoot.sh app dark
NAME=polkit-agent-light APP=autark-polkit-agent ARGS=preview tests/look/shoot.sh app light
NAME=polkit-agent-error-dark APP=autark-polkit-agent ARGS='preview --error' tests/look/shoot.sh app dark
LOOK=frost NAME=polkit-agent-frost-light APP=autark-polkit-agent ARGS=preview tests/look/shoot.sh app light
```

The harness keeps the real system bus. With `ARGS=` (no `preview`), the agent registers with the real polkitd for
the display session and draws on the harness's headless display, not on the desktop. Running
`pkcheck --action-id org.autark.vpn.connect --process $$ -u` while it is up brings up the dialog for real. With
`STEPS='sleep:1;key:KEY_ESC'`, pkcheck then says "Authentication request was dismissed." (`polkit.dismissed=true`)
instead of "no agent is available". This is a real check: a password typed there goes to PAM like any
other.

## Starting it with the session

`crates/autark-polkit-agent/data/autark-polkit-agent.service` is a user unit, `WantedBy=graphical-session.target`, like
autark-agentd and autark-portal. `install.sh` installs it with the other units, and `install.sh --enable` enables it.
After that, Wayfire's `0_env` autostart line, which starts `autark-session.target`, starts it at every login. No
`wayfire.ini` line is needed. To start it now without logging in again:

```sh
systemctl --user enable --now autark-polkit-agent.service
```

The unit has no sandboxing options except `MemoryMax=`, on purpose. In a user unit, `NoNewPrivileges=` and every
seccomp option (`RestrictAddressFamilies=`, `SystemCallFilter=` and the rest) set no_new_privs. The mount options
(`ProtectSystem=`, `PrivateTmp=` and the rest) put the process in a user namespace where root isn't mapped. With either
one, the setuid helper runs without root and every password fails.

Only one agent can be registered for a session. If another one (polkit-gnome, lxpolkit and the like) already holds the
session, polkitd refuses the registration ("An authentication agent already exists for the given subject"). The agent
then says so on stderr and exits 0, so `Restart=on-failure` leaves it alone. Any other failure to start exits 1 and is
restarted after 10 s: no display yet, logind with no display session yet at login, or polkitd not running. After five
failed starts within five minutes (`StartLimitIntervalSec=300`, `StartLimitBurst=5`), systemd gives up until the next
login or a manual `systemctl --user restart autark-polkit-agent`.

## Tests

`cargo test -p autark-polkit-agent`:

- `tests/auth.rs` drives an authentication against `examples/fake_polkit_helper`, which speaks the helper's protocol
  without PAM or root. It checks that argv holds the user name alone and that stdin isn't a terminal, that the cookie
  and the password arrive on stdin, a wrong password then the right one, Cancel, polkitd cancelling while a question is
  open and while the helper is busy (the helper is ended, not waited out), a helper that gives up without asking (a
  failure, not a loop), output outside the protocol, a missing helper, answers it would misread (a line break, a
  carriage return, a NUL, 512 bytes or more; 511 is sent), and that the helper's environment holds nothing but the
  locale and the fake's own `FAKE_HELPER_*` settings (the fake logs its variables' names).
- `tests/agent.rs` runs the agent on a private `dbus-daemon` with a fake polkitd and a fake logind. It checks the
  registration (subject, session, path), success, wrong-then-cancel answering `Error.Cancelled`, `CancelAuthentication`,
  a call from a connection that isn't polkitd being refused, registering again when polkitd comes back, a session
  that already has an agent being told apart from other failures, and which session it picks, inside a session and
  outside one.
