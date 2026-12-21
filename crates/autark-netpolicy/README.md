# autark-netpolicy

Per-app outbound firewall that asks on first connect (M6-03). A root daemon, `org.autark.NetPolicy1` on the system bus.

## How it decides

- Each app `launch` starts is in `…/user@<uid>.service/app.slice/app-autark-<id>-<random>.scope`. nft's
  `socket cgroupv2 level N` is the id of a socket's ancestor cgroup at depth N (root = 0): **4** is `app.slice`,
  **5** the scope. `data/autark-app.nft` adds to the table `inet autark` (the base firewall's table too: everything of
  ours is named `app_*`, and the file never deletes or flushes anything else; it can be loaded over its own earlier
  load):
  - `app_slices`: the `app.slice` ids that are looked at (the daemon keeps it: every `Admit`, denied or not, and a
    sweep every 2 s);
  - `app_net`: scope id → verdict (`accept`, or `goto app_lan | app_tailnet | app_block | app_ask_<tag>`);
  - a scope under a watched `app.slice` that is **not** in `app_net` goes to `app_unadmitted`: loopback, then drop.
  Nothing outside a watched `app.slice` is looked at (session, services, a tty or ssh login). `nft list map inet autark
  app_net` shows the admitted scopes.
- Every change is one nft transaction that rewrites the sets whole (`render.rs`); the daemon never reads nft back.
  Only integers and fixed words reach nft; a scope name or app id never does.
- **Admit(scope, pid)** ([`engine.rs`](src/engine.rs)) is checked, not believed: the caller's `/proc/<pid>/exe` is one
  of `autark-launch`, `autark-launcher`, `autark-dock`, `autark-notifyd` in `/usr/bin` (or that path followed by
  ` (deleted)`, which is what a running program reads after an upgrade replaced its file); the scope is spelled the way
  `launch::name_for` spells it; `/proc/<pid>/cgroup` is that scope under `user.slice/user-U.slice/user@U.service/app.slice`
  with U the caller's uid (read twice, to catch a process that moves); the process belongs to U. Only then does the
  name pick the policy. A refusal is `AccessDenied`; the app still runs (the launcher resumes it) and is dropped by
  `app_unadmitted`. A refusal about a process that is in a scope of the caller's own `app.slice` still adds that
  slice to `app_slices` before it answers, so a refused call does not leave a window until the next sweep.
- **Policies**: `/etc/autark/net.d/*.toml`, `[apps] firefox = "allow"` (`allow`, `lan`, `tailnet`, `block`), name order,
  later wins; see `data/net.d/00-example.toml.example`. An app with no valid line is **asked about**. The answers
  are kept in `00-asked.toml`, which is read first, so a line the owner writes in `10-owner.toml` (or any later file) wins
  over an old answer.
- **SetPolicy(s app, s policy)** ([`gate.rs`](src/gate.rs), [`engine.rs`](src/engine.rs)) is the owner's answer from
  Settings › Network › App access. `policy` is `allow`, `lan`, `tailnet` or `block`; `app` is a desktop id (what
  `policy::valid_app` accepts). Anyone on the bus may call it; the daemon asks polkit (`CheckAuthorization`, the caller as a
  `system-bus-name` subject, user interaction allowed) about the action `org.autark.netpolicy.set-policy` (`data/org.autark.netpolicy.policy`:
  `auth_admin_keep` for someone at the machine, `auth_admin` otherwise), and **a check that cannot be made refuses**.
  The arguments are looked at first. The answer is saved in `00-asked.toml` like the answer to a notice (atomically, keeping
  its other answers and keys) and applied to every scope of the app that runs. If a file that sorts after `00-asked.toml` has a line for the app, that
  line would win, so nothing is saved and the call fails, naming the file. Errors: `InvalidArgs` (bad app or policy),
  `AccessDenied` (polkit said no), `Failed` (the check or the saving failed).
- **Ask**: such an app's scope goes to `app_ask_<tag>`: loopback passes, then at most 4 packets/s are logged to nflog group
  41 with the prefix `autark-ask:<tag> `, then dropped (TCP retries, so the connection goes through a moment after
  the answer). The daemon reads the log, and shows a notification on the owner's session bus (Allow / Local only / Block),
  once per app, not again for 60 s after a dismissal. The answer is saved in `00-asked.toml` (atomically) and applies
  to every scope of the app. **A dismissed, expired or closed notice saves nothing**; the app stays dropped and is
  asked again after the cooldown.
- **Foreign scopes** (Flatpak, D-Bus-activated apps, and user services that have no `Slice=` and so land in
  `app.slice`: everything in `app.slice` not named `app-autark-*`) are put in `app_net` as
  `accept` by the sweep (every 2 s; until then they are held), so by default **only `app-autark-*` scopes are ever held to
  the catch-all**. `[defaults] foreign = "block"` holds them too. A scope that says `app-autark-*` and was never admitted
  is never let through by this.
- **What the catch-all can match**: only sockets whose level-4 ancestor is in `app_slices`, and the daemon puts
  nothing in that set unless the path is `user.slice/user-U.slice/user@U.service/app.slice` with the same U twice
  (`cgroup::locate`; the host's listing is checked again by the engine). The base chain accepts. So the session, system
  services, ssh, a tty login and anything else outside a user's `app.slice` can never be dropped by it. (A terminal
  emulator opened from the launcher is itself an `app-autark-*` scope, so what it runs is held like the app: use a tty
  or ssh to recover.)

## When the daemon is not running

It fails **closed** for `app-autark-*` scopes in the `app.slice`s it has already seen, and nothing opens the table: the
unit has no `ExecStopPost`.

| Situation | What the apps get |
| --- | --- |
| This boot, not started yet | No table: nothing is looked at. The unit runs `Before=systemd-user-sessions`, so no app starts earlier. |
| Stopped or crashed | The table stays in the kernel. Admitted apps keep their verdict (allow, Local only, Tailnet only, block). An `app-autark-*` scope in a watched `app.slice` that was never admitted, or was waiting for an answer, stays dropped (loopback works) and no one is asked. Foreign scopes already in `app_net` keep their `accept`. |
| Restarted (1 s after a crash) | The rules are loaded again over the table with the apps in `/run/autark-netpolicy/state.toml` that are still the same cgroups (and the ask chains of the last run are deleted). **An app started while it was down was never admitted: it has no network until it is started again.** |
| Stuck, not dead | The table stays as it was; new apps are dropped until it is restarted. |
| **An `app.slice` the daemon has not seen** | **Not held.** `app_slices` has only the slices the daemon has seen (an `Admit` about it, denied or not, or a sweep). A user's `app.slice` that was created while the daemon was down or stuck is not in it, and `launch` runs an app when the gate is absent or does not answer in 2 s: so the apps of that slice run without the firewall until the daemon has seen the slice (the first answered `Admit`, or the next sweep after it is back). |

Only sockets under a user's `app.slice` are looked at, so the owner keeps the session, system services, ssh and a
tty login whatever the daemon does.

**Recovery**, from a tty or ssh, as root:

- `systemctl restart autark-netpolicy` (the normal fix; then start the dropped apps again), or
- `nft flush chain inet autark app_output` to switch the app rules off at once (every app then has the network; the
  daemon loads them again when it starts). **Do not `nft delete table inet autark`**: it is also the base firewall's
  table (input drop, forward drop).

**A cheap static fix for the unseen `app.slice` (not built):** nft cannot match a cgroup by a pattern, only by id, so the
slice's id has to be put into `app_slices` when the slice appears, without the daemon. A drop-in
`user@.service.d/autark-netpolicy.conf` with `ExecStartPost=-+/bin/sh -c 'nft add element inet autark app_slices "{ $(stat
-c %%i /sys/fs/cgroup/user.slice/user-%i.slice/user@%i.service/app.slice) }"'` would do it for every login, with the
table in the kernel from an earlier run and the daemon dead. It needs `app.slice` to exist when `user@` is ready (it
is made when the manager first needs it, so the drop-in would have to start `app.slice` first), and it has to be
tried on the real system.

## Kernel

`CONFIG_NFT_SOCKET`, `CONFIG_NFT_LOG`, `CONFIG_NETFILTER_NETLINK_LOG`, `CONFIG_NFT_LIMIT` (and `NF_TABLES_INET`).
`hardware/generic/kernel.config` (M1.3) has all of them `=m`. **The kernel running on the MSI today (7.2.11) has neither
`NFT_SOCKET` nor `NETFILTER_NETLINK_LOG`**, so the ruleset does not load there and the daemon exits at start (the log
socket is opened before anything is changed); it needs the M1-12 kernel. Check:
`autark-netpolicy ruleset | nft -c -f -`.

## Files

`data/autark-app.nft` (also `autark-netpolicy ruleset`), `data/autark-netpolicy.service`,
`data/org.autark.NetPolicy1.conf`, `data/org.autark.netpolicy.policy`, `data/net.d/00-example.toml.example`. These
are meant for the `autark` repo at `config/nftables/autark-app.nft`, `config/systemd/system/autark-netpolicy.service`,
`config/dbus-1/system.d/org.autark.NetPolicy1.conf` and `config/polkit-1/actions/org.autark.netpolicy.policy`, and
are installed to `/usr/share/polkit-1/actions/org.autark.netpolicy.policy` (the polkit action for `SetPolicy`) and the
others as their own headers say.

## Limits

This is a guard against mistakes and well-behaved apps, **not against hostile code**. Anything that runs as the user
can get around it, for example by:

- moving a process to another cgroup inside the delegated `user@<uid>.service` (the user owns that subtree), or
  starting a unit of its own outside `app.slice` (`systemd-run --user --slice=…`, `session.slice`);
- making a scope with the name of a trusted app, and getting it admitted through a launcher it controls (an
  `LD_PRELOAD`ed or ptraced `autark-launcher`: the check is of the caller's executable, not of its code);
- answering its own notice, if it can own `org.freedesktop.Notifications` on the user's bus before the notification
  server does.

Containing hostile code is `autark-sandbox`'s job (no writes to `/sys/fs/cgroup`, no access to the user bus or to
`systemd-run --user`); this firewall does not try to.

- Per app, not per domain. DNS goes through the resolver's stub on the loopback (allowed for every policy), so a
  blocked app can still make its names resolved. Inbound traffic is the other rules'.
- Policy is per machine, by app id, not per user.
- The answers come over the user's session bus from the notification server; they are as trustworthy as that bus.
- `Admit` is believed only for the executables listed above; a launcher added later has to be added to
  `ALLOWED_CALLERS` (`engine.rs`) or its calls are refused and its apps are dropped.
