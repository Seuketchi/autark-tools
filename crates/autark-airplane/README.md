# autark-airplane

Airplane mode: every radio soft-blocked through `/dev/rfkill`, and only the ones that were on switched back.

```text
autark-airplane on [--yes] | off | status | keep
```

- `on` saves which radios are on, arms a revert, then blocks every radio, Bluetooth included.
- `off` switches back the ones that were on. A radio that was off stays off.
- `keep` calls off the revert. Without it the radios come back after two minutes.
- From a session that looks remote (`SSH_CONNECTION`, an open TCP connection on port 22, or one to a Tailscale address)
  `on` refuses without `--yes`.

The revert is a transient timer (`systemd-run --user`); if it can't be armed, nothing is blocked. Blocks survive a reboot
and the timer does not, so every command first reverts a trial whose timer can no longer fire, and
`data/autark-airplane.service` runs `status` at login to do so (`systemctl --user enable autark-airplane`).

## Not covered

The laptop's airplane key is handled by the kernel (`RFKILL_INPUT`). It switches the radios without going through this
program, so there is no warning and no revert.

## Trying it without radios

`AUTARK_AIRPLANE_ROOT=<folder>` points everything at a fake laptop: `sys/class/rfkill/rfkillN/{type,name,soft,hard}`,
`proc/net/tcp`, `proc/uptime`, `proc/sys/kernel/random/boot_id`, an empty file `dev/rfkill` that receives the events, and
`state/`. The timer is only written to `<folder>/timer`. The fake `soft` files are not updated by those events.
