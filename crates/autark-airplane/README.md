# autark-airplane

Airplane mode: every radio soft-blocked through `/dev/rfkill`, and only the ones that were on switched back.

```text
autark-airplane on [--yes] | off | status | keep | forget <radio>
```

- `on` saves which radios are on, arms a revert, then blocks every radio, Bluetooth included.
- `off` switches back the ones that were on. A radio that was off stays off.
- `keep` calls off the revert. Without it the radios come back after two minutes.
- With a session coming in from afar (`SSH_CONNECTION`, an established connection on port 22, or one to a port that
  listens on a Tailscale address) `on` refuses without `--yes`. Connections going out to tailnet peers are only
  mentioned.

## Set up once

```sh
systemctl --user enable autark-airplane.service
loginctl enable-linger
```

`on` blocks nothing until both are done. The revert is a transient timer (`systemd-run --user`), which a reboot forgets
while the radio blocks stay; the login unit then reverts, with no graphical session needed.

## When a radio does not come back

A radio counts as switched only once sysfs says so. One that did not switch, or is not there, stays saved and is tried
again by every later command, and by the revert or the login unit where one is running: 10 s after a radio would not
switch; with only radios that aren't there left, when the radios change, or else every 5 minutes. `status` lists them
and exits 1. For one that is gone for good: `autark-airplane forget <radio>`.

A state file that can't be read switches every radio on, once there is one.

## Limits

- The laptop's airplane key is handled by the kernel (`RFKILL_INPUT`). It switches the radios without going through this
  program, so there is no warning and no revert.
- Only the radios present at `on` are blocked. One plugged in during airplane mode (a USB dongle) can come up on.
- `/dev/rfkill` is writable only while your session is active on seat0. If someone at the machine switches to another
  console, or nobody is logged in there yet, the revert keeps retrying.
- The timer pauses while the laptop sleeps and the countdown does not: after a resume `status` can say "reverts in 0 s"
  for up to two minutes with the radios still off. They do come back.

## Trying it without radios

`AUTARK_AIRPLANE_ROOT=<folder>` points everything at a fake laptop: `sys/class/rfkill/rfkillN/{type,name,soft,hard}`,
`proc/net/tcp`, `proc/uptime`, `proc/sys/kernel/random/boot_id`, an empty file `dev/rfkill` that receives the events, and
`state/`. Events are applied to the fake `soft` files, and the timer is only written to `<folder>/timer`.
