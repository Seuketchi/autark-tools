#!/bin/bash
# install.sh: put autark-tools on the owner's Autark laptop, and take it back out again. Every program lives in ONE place,
# /usr/bin, root-owned: that is where a fresh Autark install has them, where the session's systemd (whose PATH has no ~/.local/bin)
# finds them, and where the Gate wants the shell UI. So installing is two steps: --root, then a plain run.
#
#   ./install.sh --root           print ONE `su - -c '…'` command that builds every program (but autark-init) from HEAD and installs
#                                 them in /usr/bin (and the root helpers in /usr/libexec), and exit. It runs nothing as root itself.
#                                 What the command does is under "The root pieces" below.
#   ./install.sh                  as yourself, after that: move the copies of those programs in ~/.local/bin into the backup (a copy
#                                 stays while /usr/bin has no root-owned plain file of that name, so nothing is left without one); install
#                                 the user units, the session D-Bus activation files, the .desktop files and the icons that are not there
#                                 yet, and point the units and D-Bus files an earlier run installed at /usr/bin; then
#                                 `systemctl --user daemon-reload`. It builds nothing and enables nothing.
#   ./install.sh --enable         also `systemctl --user enable` the shipped user units that have an [Install] section
#                                 (not --now: they start at the next login). Rolled back with the rest.
#   ./install.sh --dry-run        say what would happen; build nothing, change nothing, write nothing.
#   ./install.sh --rollback [TS]  undo the run TS (default: the newest one not yet rolled back): the moved copies come back, the
#                                 files that run created go, the ones it pointed at /usr/bin point back, what it enabled is disabled.
#                                 Anything you changed since is left alone. (The root side has its own undo, below.)
#   ./install.sh --list           what the last run installed, the backups there are to roll back to, and the root pieces.
#
# Where things go (everything is under $HOME; XDG_* variables are ignored on purpose):
#   ~/.local/share/autark-tools/backup/<TS>/          what a run moved or changed (bin/, data/), a copy of installed.toml from before,
#                                                     and the manifest rollback reads. TS is UTC, 20261102T101500Z. Old backups are
#                                                     kept until you delete them.
#   ~/.local/share/autark-tools/installed.toml        the commit sha and the files of the last run (--list reads it)
#   ~/.config/systemd/user                            user units (their Exec lines name /usr/bin, as shipped)
#   ~/.local/bin/clipsend                             the script that sends the clipboard to your other machines (data/clipsend; its two
#                                                     units run it from there). An older version is replaced, and so is that
#                                                     of clipsend-watch.service, with the old in the backup; one you
#                                                     changed is left as it is.
#   ~/.config/environment.d                           10-autark-path.conf: ~/.local/bin on the user manager's PATH (so services find it)
#   ~/.config/xdg-desktop-portal                      wayfire-portals.conf: file dialogs of other apps are Autark's (only that; what
#                                                     shares the screen and the rest stay as the system has them). Not written when
#                                                     you have a portals.conf there: it would override yours. The run says so.
#   ~/.local/share/dbus-1/services                    session D-Bus activation files (same)
#   ~/.local/share/applications, ~/.local/share/icons/hicolor/scalable/apps   .desktop files and icons
#   ~/.local/share/fonts/autark                       the fonts in data/fonts (Figtree, and its OFL.txt); then fc-cache -f on that folder
# A unit, activation file, .desktop file or icon that is already there is never overwritten: it may be yours, and it is left as it is.
# The exceptions are clipsend and its watcher's unit (above), and a unit or D-Bus file whose first line says this script installed
# it: its Exec lines that name ~/.local/bin are pointed at /usr/bin, once every program they name is root's there. Such a unit
# that is still byte for byte what the commit on that line has is brought up to date, with the old one in the backup. Never touched:
# ~/.config/autark*, ai.toml, wayfire.ini, or anything else of yours: a copy in ~/.local/bin that one of your units, D-Bus files,
# wayfire.ini or autostart entries still runs by its ~/.local/bin path stays where it is, and the run says which file names it.
#
# If something fails after the first file has been changed, the run rolls itself back. ^C does the same.
#
# The root pieces (--root prints the command; you run it). Root must not install what a user could have written, so the command:
#   1. has YOU (the checkout's owner, git config and replace refs switched off) bundle HEAD; root fetches the bundle into its own bare
#      repository with fsck and refuses unless the commit is the sha printed in the command (you read it there);
#   2. unpacks `git archive` of that commit into a root-owned folder under /var/lib/autark-tools, refusing a tree with .cargo/,
#      rust-toolchain*, or any link;
#   3. runs THAT copy of this script with --root-apply, which builds every program but autark-init from that tree in a systemd-run sandbox
#      (a throwaway user, no capabilities, only /tmp, its output folder and its build folder writable; the network stays on for
#      crates.io, and Cargo.lock with --locked pins every crate by checksum). So that the build cannot freeze the machine, it runs one cargo job for each 3 GB of memory available
#      (at most one per CPU, at least one, and counting no more than 60% of the machine's memory), is killed as a whole if it goes
#      above 70% of RAM, may not swap, and runs at low CPU and disk priority. cargo's home and build folder are on disk and kept
#      for the next install (/var/cache/private/autark-tools-build; delete it to build from nothing, which is also the thing to do
#      if you stop trusting a crate or commit that was ever built there).
#      It then checks that the sandbox's output is ELF, and installs:
#        /usr/libexec/autark-hw-helper, /usr/libexec/autark-vpn-helper, /usr/libexec/autark-stats-power, /usr/libexec/autark/autark-settings-helper
#        /usr/bin/autark-*, every other program         (root:root 0755; a copy with the same bytes but another owner, group or mode,
#                                                       or a link, is replaced; a path that is not a file or a link stops the run)
#        /usr/lib/systemd/system/autark-{hw-helper,vpn-helper,stats-power}.service
#        /usr/lib/systemd/system/autark-hw-helper-revert.service   (ENABLED: at boot it puts back what the helper held when
#                                                       the laptop went off)
#        /usr/share/dbus-1/system-services/org.autark.{Hardware1,Vpn1,StatsPower1}.service   (system D-Bus activation)
#        /usr/share/dbus-1/system.d/org.autark.{Hardware1,Vpn1,StatsPower1}.conf             (D-Bus policy)
#        /usr/share/polkit-1/actions/org.autark.{hardware,vpn}.policy
#        /usr/share/autark/reclaim.d/00-autark.toml        (the rules of "Free up space"; without them the cleaner says so)
#        /usr/lib/udev/rules.d/70-autark-kbd-light.rules   (lets whoever is at the machine set the keyboard's light: USB 1462:1601's
#                                                       hidraw node only; udev then looks at the hidraw devices again)
#        /usr/lib/udev/rules.d/70-autark-iphone-charge.rules  (starts an iPhone or iPad on fast charging; one already plugged in
#                                                       too)
#        autark-netpolicy (the per-app firewall): /usr/bin/autark-netpolicy, /usr/lib/systemd/system/autark-netpolicy.service,
#                                                       its D-Bus policy and org.autark.netpolicy.policy. NOT enabled: it fails
#                                                       closed, so the owner turns it on by hand (systemctl enable --now autark-netpolicy)
#        /usr/share/xdg-desktop-portal/portals/autark.portal, /usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.autark.service,
#        /usr/lib/systemd/user/autark-files-picker.service   (the file chooser for other apps. All three are root's, though they run
#                                                       as you: xdg-desktop-portal reads .portal files only there, and may use one as
#                                                       soon as it is there, so what starts the program has to come and go with it)
#        /usr/lib/wayfire/libautark-decor.so, /usr/share/wayfire/metadata/autark-decor.xml   (Autark's title bars, built with meson
#                                                       in the same sandbox; wayfire.ini picks them with autark-decor in plugins=)
#      Files that already match are left; the others are copied to /var/lib/autark-tools/backup/<TS>/ first, and each is installed by
#      atomic rename. Then `systemctl daemon-reload`, a D-Bus config reload and a udev one. It enables only autark-hw-helper-revert.service, and restarts nothing: a shell UI that
#      is running has the old file's inode, which the Gate does not take, so log out and back in (or restart the four) after it.
#   4. leaves /var/lib/autark-tools/installed-root.toml and /var/lib/autark-tools/rollback.sh; the latter undoes the run:
#        su - -c 'sh /var/lib/autark-tools/rollback.sh [TS]'
# Not installed by either side: autark-fingerprint-sudo and the other configs and examples under crates/*/data.
#
# Test settings (tests/install.sh; AUTARK_INSTALL_TEST=1, refused as root): AUTARK_INSTALL_ROOT=<dir> is put in front of every
# system path that --root-apply writes and of the /proc/meminfo it reads, and the build output folder is under it. Nothing else is configurable.
set -euo pipefail
umask 022

HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
ME=install.sh

say() { printf '%s\n' "$*"; }
warn() { printf '%s: %s\n' "$ME" "$*" >&2; }
die() { warn "$*"; exit 1; }

usage() { sed -n '2,/^set -euo/{/^set -euo/d;s/^# \{0,1\}//;p}' "${BASH_SOURCE[0]}"; }

# ---- arguments ---------------------------------------------------------------------------------------------------------------
MODE=install DRY=0 ENABLE=0 ROLLBACK_TS= APPLY_SHA=
while [ $# -gt 0 ]; do
  case $1 in
    --dry-run) DRY=1 ;;
    --enable) ENABLE=1 ;;
    --root) MODE=root ;;
    --list) MODE=list ;;
    --rollback)
      MODE=rollback
      if [ $# -gt 1 ] && [[ $2 != -* ]]; then ROLLBACK_TS=$2; shift; fi ;;
    --root-apply) MODE=root-apply; APPLY_SHA=${2:-}; [ $# -gt 1 ] && shift ;;
    -h | --help) usage; exit 0 ;;
    *) die "unknown option $1 (try --help)" ;;
  esac
  shift
done
if [ "$ENABLE" = 1 ] && [ "$MODE" != install ]; then die "--enable goes with a plain install"; fi
if [ "$DRY" = 1 ] && [ "$MODE" = list ]; then die "--dry-run has no meaning for --list"; fi

TEST=0
if [ -n "${AUTARK_INSTALL_ROOT+x}" ] || [ "${AUTARK_INSTALL_TEST:-}" = 1 ]; then
  [ "$(id -u)" != 0 ] || die "AUTARK_INSTALL_ROOT / AUTARK_INSTALL_TEST are test overrides, refused as root"
  [ "${AUTARK_INSTALL_TEST:-}" = 1 ] || die "AUTARK_INSTALL_ROOT is a test override: it needs AUTARK_INSTALL_TEST=1"
  TEST=1
fi
ROOT_FS=${AUTARK_INSTALL_ROOT:-}
ROOT_UID=0; if [ "$TEST" = 1 ]; then ROOT_UID=$(id -u); fi   # whose files count as root's (only a test is not root)

if [ "$MODE" = root-apply ]; then
  [ "$(id -u)" = 0 ] || [ "$TEST" = 1 ] || die "--root-apply is run by the command that --root prints, as root"
else
  [ "$(id -u)" != 0 ] || die "run it as yourself, not root; --root prints the one command for root"
fi

# ---- what is in the tree -----------------------------------------------------------------------------------------------------
# Binaries only root runs, and a tool for building autark-init: not installed in ~/.local/bin.
ROOT_BINS="autark-hw-helper autark-vpn-helper autark-stats-power autark-settings-helper autark-fingerprint-sudo"
# The shell's UI: root installs these in /usr/bin (the Gate approves only a root-owned copy there), so they stay out of ~/.local/bin.
SHELL_UI="autark-launcher autark-dock autark-notifyd autark-bar"
SKIP_BINS="$ROOT_BINS autark-netpolicy autark-splash-font"
# Data files that belong to root (--root installs them) or that are installed by hand: never put in the user's folders.
SYSTEM_DATA="autark-hw-helper.service autark-vpn-helper.service autark-stats-power.service org.autark.Hardware1.service org.autark.Vpn1.service org.autark.StatsPower1.service autark-netpolicy.service autark-files-picker.service org.freedesktop.impl.portal.desktop.autark.service 70-autark-kbd-light.rules 70-autark-iphone-charge.rules"

# Files of an earlier version that are brought up to date where they are found, as <name>:<sha256>; anything else that is
# there is left as it is. clipsend is the script from before it was in this repository; clipsend-watch started at login
# (default.target), before there was a desktop to watch, and then waited 5 minutes.
SUPERSEDED="clipsend:9df565fd6479e6700c24f86d1535f9f688efaf5eb59f50388b58ce24be1a664e clipsend-watch.service:ed61ccb25e6d64591fdc90bef924c047891dcbad8ec5a6cd4164cf811435ffba"

pkg_name() { # <crate dir>
  local n
  n=$(sed -n '/^\[package\]/,/^\[/{s/^name[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p}' "$1/Cargo.toml" | head -n 1)
  printf '%s\n' "${n:-$(basename "$1")}"
}

crate_dirs() { # every crate but autark-init
  local d
  for d in "$HERE"/crates/*/; do
    d=${d%/}
    if [ -f "$d/Cargo.toml" ] && [ "$(basename "$d")" != autark-init ]; then printf '%s\n' "$d"; fi
  done
}

all_bins() { # the binary names the crates build, one per line
  local d f
  while IFS= read -r d; do
    if [ -f "$d/src/main.rs" ]; then pkg_name "$d"; fi
    for f in "$d"/src/bin/*.rs; do if [ -e "$f" ]; then basename "$f" .rs; fi; done
    for f in "$d"/src/bin/*/main.rs; do if [ -e "$f" ]; then basename "$(dirname "$f")"; fi; done
  done < <(crate_dirs) | sort -u
}

in_list() { case " $2 " in *" $1 "*) return 0 ;; esac; return 1; }

user_bins() { local n; while IFS= read -r n; do if ! in_list "$n" "$SKIP_BINS" && ! in_list "$n" "$SHELL_UI"; then printf '%s\n' "$n"; fi; done < <(all_bins); }

# kind<TAB>source<TAB>destination, for the data files that go in the user's folders
data_plan() {
  local d f base
  while IFS= read -r d; do
    for f in "$d"/data/*; do
      [ -f "$f" ] || continue
      base=$(basename "$f")
      in_list "$base" "$SYSTEM_DATA" && continue
      case $base in
        *.desktop) printf 'desktop\t%s\t%s\n' "$f" "$APP_DIR/$base" ;;
        *.svg) printf 'icon\t%s\t%s\n' "$f" "$ICON_DIR/$base" ;;
        *.thumbnailer) printf 'thumb\t%s\t%s\n' "$f" "$THUMBNAILER_DIR/$base" ;;
        *.service | *.timer)
          if grep -q '^\[D-BUS Service\]' "$f"; then printf 'dbus\t%s\t%s\n' "$f" "$DBUS_DIR/$base"
          else printf 'unit\t%s\t%s\n' "$f" "$UNIT_DIR/$base"; fi ;;
      esac
    done
  done < <(crate_dirs)
  # clipsend, the one script that lives in ~/.local/bin, and its units
  for f in "$HERE"/data/clipsend/*; do
    [ -f "$f" ] || continue
    base=$(basename "$f")
    case $base in
      clipsend) printf 'script\t%s\t%s\n' "$f" "$BIN_DIR/$base" ;;
      *.service) printf 'unit\t%s\t%s\n' "$f" "$UNIT_DIR/$base" ;;
    esac
  done
  # the user manager's environment: data/environment.d/*.conf go to ~/.config/environment.d
  for f in "$HERE"/data/environment.d/*.conf; do
    [ -f "$f" ] || continue
    printf 'env\t%s\t%s\n' "$f" "$ENV_DIR/$(basename "$f")"
  done
  # which program answers the portal's requests: data/xdg-desktop-portal/*.conf go to ~/.config/xdg-desktop-portal
  for f in "$HERE"/data/xdg-desktop-portal/*.conf; do
    [ -f "$f" ] || continue
    printf 'portals\t%s\t%s\n' "$f" "$PORTALS_DIR/$(basename "$f")"
  done
  # the fonts: data/fonts/*.ttf and the licence next to them (README.md stays in the repository)
  for f in "$HERE"/data/fonts/*.ttf "$HERE"/data/fonts/OFL.txt; do
    [ -f "$f" ] || continue
    printf 'font\t%s\t%s\n' "$f" "$FONT_DIR/$(basename "$f")"
  done
}

sha_of() { sha256sum "$1" | cut -d' ' -f1; }
# What is at a path, without ever reading through a link (a link to a FIFO would hang root): - (nothing, a dangling link is a link),
# link:<sha of its target text>, special (a directory, FIFO, device...), or the sha256 of a regular file.
path_state() {
  if [ -L "$1" ]; then printf 'link:%s\n' "$(readlink "$1" | sha256sum | cut -d' ' -f1)"
  elif [ -f "$1" ]; then sha_of "$1"
  elif [ -e "$1" ]; then echo special
  else echo -; fi
}
tilde() { printf '%s\n' "${1/#"$HOME"/\~}"; }

git_info() { # sets COMMIT BRANCH DIRTY
  COMMIT=unknown BRANCH=unknown DIRTY=false
  if command -v git > /dev/null && git -C "$HERE" rev-parse --git-dir > /dev/null 2>&1; then
    COMMIT=$(git -C "$HERE" rev-parse HEAD 2> /dev/null || echo unknown)
    BRANCH=$(git -C "$HERE" rev-parse --abbrev-ref HEAD 2> /dev/null || echo unknown)
    if [ -n "$(git -C "$HERE" status --porcelain 2> /dev/null)" ]; then DIRTY=true; fi
  fi
}

# ---- the root side -----------------------------------------------------------------------------------------------------------
STATE_ROOT=$ROOT_FS/var/lib/autark-tools
BUILD_OUT=$ROOT_FS/var/lib/private/autark-tools-build
# kind:source (a binary name, or a path in the tree):destination
ROOT_FILES="
bin:autark-hw-helper:/usr/libexec/autark-hw-helper
bin:autark-vpn-helper:/usr/libexec/autark-vpn-helper
bin:autark-stats-power:/usr/libexec/autark-stats-power
bin:autark-settings-helper:/usr/libexec/autark/autark-settings-helper
bin:autark-launcher:/usr/bin/autark-launcher
bin:autark-dock:/usr/bin/autark-dock
bin:autark-notifyd:/usr/bin/autark-notifyd
bin:autark-bar:/usr/bin/autark-bar
lib:libautark-decor.so:/usr/lib/wayfire/libautark-decor.so
data:plugins/autark-decor/autark-decor.xml:/usr/share/wayfire/metadata/autark-decor.xml
data:crates/autark-hw-helper/data/autark-hw-helper.service:/usr/lib/systemd/system/autark-hw-helper.service
data:crates/autark-hw-helper/data/boot/autark-hw-helper-revert.service:/usr/lib/systemd/system/autark-hw-helper-revert.service
data:crates/autark-vpn-helper/data/autark-vpn-helper.service:/usr/lib/systemd/system/autark-vpn-helper.service
data:crates/autark-stats/data/autark-stats-power.service:/usr/lib/systemd/system/autark-stats-power.service
data:crates/autark-hw-helper/data/org.autark.Hardware1.service:/usr/share/dbus-1/system-services/org.autark.Hardware1.service
data:crates/autark-vpn-helper/data/org.autark.Vpn1.service:/usr/share/dbus-1/system-services/org.autark.Vpn1.service
data:crates/autark-stats/data/org.autark.StatsPower1.service:/usr/share/dbus-1/system-services/org.autark.StatsPower1.service
data:crates/autark-hw-helper/data/org.autark.Hardware1.conf:/usr/share/dbus-1/system.d/org.autark.Hardware1.conf
data:crates/autark-vpn-helper/data/org.autark.Vpn1.conf:/usr/share/dbus-1/system.d/org.autark.Vpn1.conf
data:crates/autark-stats/data/org.autark.StatsPower1.conf:/usr/share/dbus-1/system.d/org.autark.StatsPower1.conf
data:crates/autark-hw-helper/data/org.autark.hardware.policy:/usr/share/polkit-1/actions/org.autark.hardware.policy
data:crates/autark-vpn-helper/data/org.autark.vpn.policy:/usr/share/polkit-1/actions/org.autark.vpn.policy
data:crates/autark-reclaim/data/reclaim.d/00-autark.toml:/usr/share/autark/reclaim.d/00-autark.toml
data:crates/autark-hw/data/70-autark-kbd-light.rules:/usr/lib/udev/rules.d/70-autark-kbd-light.rules
data:crates/autark-hw/data/70-autark-iphone-charge.rules:/usr/lib/udev/rules.d/70-autark-iphone-charge.rules
bin:autark-netpolicy:/usr/bin/autark-netpolicy
data:crates/autark-netpolicy/data/autark-netpolicy.service:/usr/lib/systemd/system/autark-netpolicy.service
data:crates/autark-netpolicy/data/org.autark.NetPolicy1.conf:/usr/share/dbus-1/system.d/org.autark.NetPolicy1.conf
data:crates/autark-netpolicy/data/org.autark.netpolicy.policy:/usr/share/polkit-1/actions/org.autark.netpolicy.policy
"

# Installed after every program: these start one of them, the .portal last, since xdg-desktop-portal may use it as soon as it is there.
ROOT_FILES_LAST="
data:crates/autark-files/data/autark-files-picker.service:/usr/lib/systemd/user/autark-files-picker.service
data:crates/autark-files/data/org.freedesktop.impl.portal.desktop.autark.service:/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.autark.service
data:data/autark.portal:/usr/share/xdg-desktop-portal/portals/autark.portal
"

UI_NAMES="autark-launcher, autark-dock, autark-notifyd and autark-bar"

reload_system() {
  systemctl daemon-reload || warn "systemctl daemon-reload failed"
  systemctl reload dbus.service 2> /dev/null ||
    busctl --system call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus ReloadConfig > /dev/null 2>&1 ||
    warn "could not reload the D-Bus configuration; the new policy applies after a reboot"
  # The keyboard is built in and can't be plugged in again, so udev is asked to look at it now. So is an iPhone that
  # is plugged in already: its rule acts when the power supply is added.
  { udevadm control --reload && udevadm trigger --subsystem-match=hidraw &&
    udevadm trigger --action=add --subsystem-match=power_supply --sysname-match='apple_mfi_fastcharge*'; } ||
    warn "could not reload udev; the keyboard light and iPhone fast charging work after a reboot"
}

# Every other program goes to /usr/bin too: one install place, the one the session's systemd PATH and a fresh Autark install use.
root_files() {
  local line n
  while IFS= read -r line; do if [ -n "$line" ]; then printf '%s\n' "$line"; fi; done <<< "$ROOT_FILES"
  while IFS= read -r n; do printf 'bin:%s:/usr/bin/%s\n' "$n" "$n"; done < <(user_bins)
  while IFS= read -r line; do if [ -n "$line" ]; then printf '%s\n' "$line"; fi; done <<< "$ROOT_FILES_LAST"
}
root_bins() { root_files | awk -F: '$1 == "bin" { print $2 }' | tr '\n' ' '; }

# --root: print the one command.
do_root() {
  local sha owner repo line kind src dest state cmd
  command -v git > /dev/null || die "git is needed"
  git -C "$HERE" rev-parse --git-dir > /dev/null 2>&1 || die "$HERE is not a git checkout: the root pieces are built from a commit"
  sha=$(git -C "$HERE" rev-parse HEAD)
  owner=$(id -un)
  repo=$HERE
  [[ $repo =~ ^/[A-Za-z0-9_./+-]+$ ]] || die "the checkout path ($repo) has characters that cannot go into the root command safely"
  [[ $owner =~ ^[a-z_][a-z0-9_-]*$ ]] || die "the user name ($owner) has characters that cannot go into the root command safely"
  [[ $sha =~ ^[0-9a-f]{40}$ ]] || die "HEAD is not a commit"
  git_info
  say "Root pieces, built from commit $sha"
  say "  $(git -C "$HERE" log -1 --format=%s HEAD)"
  say "  (branch $BRANCH; the command builds exactly that commit, not your working files)"
  if [ "$DIRTY" = true ]; then say "  WARNING: your tree has uncommitted changes, so these are NOT the sources of the binaries in ~/.local/bin."; fi
  say
  say "As root, the command below will:"
  say "  - bundle HEAD as $owner, fetch it with fsck into its own repository, and stop unless it is $sha;"
  say "  - unpack git archive of it under /var/lib/autark-tools, and build every program but autark-init there in a systemd-run"
  say "    sandbox (throwaway user, no capabilities; network for crates.io, --locked). cargo's downloads and build folder are kept in"
  say "    /var/cache/private/autark-tools-build: delete it if you stop trusting a crate or commit that was built there;"
  say "  - install these (the programs root:root 0755 in /usr/bin, the one place they live; the Gate wants the UI there), copying any that differ"
  say "    to /var/lib/autark-tools/backup/<ts>/ first (atomic rename; nothing restarted):"
  while IFS= read -r line; do
    kind=${line%%:*} src=${line#*:} dest=${src#*:}
    if [ -e "$dest" ]; then state=replace; else state=new; fi
    say "      $state  $dest"
  done < <(root_files)
  say "  - systemctl enable autark-hw-helper-revert.service (at a boot it puts back what the helper still held when the laptop went off);"
  say "  - run systemctl daemon-reload, reload D-Bus and udev; write /var/lib/autark-tools/installed-root.toml and rollback.sh."
  say "  Afterwards log out and back in (or restart $UI_NAMES): a shell UI that is already running has the old file's inode,"
  say "  and the Gate approves nothing from it until it is restarted."
  say
  say "Run this (one line):"
  say
  cmd='set -eu; umask 022; install -d -m 0755 /var/lib/autark-tools; d=$(mktemp -d /var/lib/autark-tools/src.XXXXXX); trap "rm -rf $d" EXIT; chmod 0755 $d'
  cmd+="; su -s /bin/sh $owner -c \"GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null GIT_NO_REPLACE_OBJECTS=1 git -C $repo bundle create - HEAD\" > \$d/src.bundle"
  cmd+='; git init -q --bare $d/src.git; git -C $d/src.git -c transfer.fsckObjects=1 fetch -q --no-tags $d/src.bundle HEAD:refs/heads/c'
  cmd+="; [ \"\$(git -C \$d/src.git rev-parse refs/heads/c)\" = $sha ] || { echo \"HEAD of $repo is no longer $sha: run install.sh --root again\" >&2; exit 1; }"
  cmd+="; mkdir \$d/tree; git -C \$d/src.git archive $sha | tar -x --no-same-owner -C \$d/tree; bash \$d/tree/install.sh --root-apply $sha"
  say "su - -c '$cmd'"
  say
  say "Undo it:  su - -c 'sh /var/lib/autark-tools/rollback.sh'   (a run's own undo: rollback.sh <ts>)"
}

# The static undo script that root-apply leaves behind. Root writes it; it is run as root, so it never comes from the checkout.
write_root_rollback() {
  {
    printf '#!/bin/sh\nROOT_FS=%s\n' "'$ROOT_FS'"
    cat << 'EOS'
# Undo one run of `install.sh --root` (written by that run). Usage: rollback.sh [TS]   (default: the newest not rolled back)
set -eu
STATE=$ROOT_FS/var/lib/autark-tools
[ "$(id -u)" = 0 ] || [ -n "$ROOT_FS" ] || { echo "rollback.sh: run it as root: su - -c 'sh $0'" >&2; exit 1; }
ts=${1:-}
if [ -z "$ts" ]; then
  for d in $(ls -1 "$STATE/backup" 2> /dev/null | sort -r); do
    if [ -f "$STATE/backup/$d/manifest" ] && [ ! -f "$STATE/backup/$d/rolled-back" ]; then ts=$d; break; fi
  done
fi
[ -n "$ts" ] || { echo "rollback.sh: no root run to undo" >&2; exit 1; }
dir=$STATE/backup/$ts
[ -f "$dir/manifest" ] || { echo "rollback.sh: no manifest for $ts" >&2; exit 1; }
[ ! -f "$dir/rolled-back" ] || { echo "rollback.sh: $ts is already rolled back" >&2; exit 1; }
sha() { sha256sum "$1" | cut -d' ' -f1; }
# never read through a link: a link to a FIFO would hang root (same as install.sh's path_state)
state() {
  if [ -L "$1" ]; then printf 'link:%s\n' "$(readlink "$1" | sha256sum | cut -d' ' -f1)"
  elif [ -f "$1" ]; then sha "$1"
  elif [ -e "$1" ]; then echo special
  else echo -; fi
}
tab=$(printf '\t')
udev=
while IFS="$tab" read -r kind dest newsha oldsha idx meta; do
  [ "$kind" = file ] || continue
  path=$ROOT_FS$dest
  cur=$(state "$path")
  if [ -n "${meta:-}" ]; then   # the old file had the same bytes: only its owner or mode was put right, and root's file stays
    if [ "$cur" = "$newsha" ]; then
      old=${meta#meta:}; mode=${old%%:*}; own=${old#*:}
      echo "kept root's file, not restored (same bytes as before; the old one had mode $mode, owner $own): $dest"
    else echo "left alone (changed since): $dest"; fi
    continue
  fi
  if [ "$oldsha" != - ] && [ "$cur" = "$oldsha" ]; then echo "already as before: $dest"; continue; fi
  if [ "$cur" != "$newsha" ] && [ "$cur" != - ]; then echo "left alone (changed since): $dest"; continue; fi
  if [ "$oldsha" = - ]; then
    # disabled while the unit is still there to say what enabling it made
    if [ "$dest" = /usr/lib/systemd/system/autark-hw-helper-revert.service ]; then
      systemctl disable autark-hw-helper-revert.service || echo "rollback.sh: could not disable autark-hw-helper-revert.service" >&2
    fi
    rm -f "$path"; echo "removed: $dest"
  else
    tmp=$(dirname "$path")/.rollback.$$.$(basename "$path")
    cp -a "$dir/files/$idx" "$tmp" && mv -f "$tmp" "$path"; echo "restored: $dest"
  fi
  case $dest in /usr/lib/udev/rules.d/*) udev=1 ;; esac
done < "$dir/manifest"
if grep -q "^backup = \"$ts\"" "$STATE/installed-root.toml" 2> /dev/null; then
  if [ -f "$dir/installed-root.toml.before" ]; then cp -a "$dir/installed-root.toml.before" "$STATE/installed-root.toml"; else rm -f "$STATE/installed-root.toml"; fi
fi
: > "$dir/rolled-back"
systemctl daemon-reload || echo "rollback.sh: systemctl daemon-reload failed" >&2
systemctl reload dbus.service 2> /dev/null || busctl --system call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus ReloadConfig > /dev/null 2>&1 || true
if [ -n "$udev" ]; then
  { udevadm control --reload && udevadm trigger --subsystem-match=hidraw; } || echo "rollback.sh: could not reload udev" >&2
  echo "access a removed udev rule had already given (the keyboard light's controller) lasts until a reboot"
  echo "an iPhone that is plugged in keeps charging fast until it is unplugged"
fi
echo "rolled back $ts. A helper that is running keeps the binary it started with until it exits; log out and back in (or restart the shell UI: autark-launcher, autark-dock, autark-notifyd and autark-bar) if /usr/bin's changed."
EOS
  } > "$1"
}

mem_kb() { sed -n "s/^$1:[[:space:]]*\([0-9]*\).*/\1/p" "$ROOT_FS/proc/meminfo" 2> /dev/null; } # <a /proc/meminfo key>

# How many cargo jobs: one for each 3 GB of memory now available, no more than the CPUs, at least 1. With fat LTO and one codegen
# unit (Cargo.toml) a job can take that much, and one per CPU has filled a 23 GB laptop and frozen it. No more than 60% of the
# machine's memory counts: the build is killed above 70% of it.
build_jobs() {
  local kb total n cpus
  kb=$(mem_kb MemAvailable) || kb=
  total=$(mem_kb MemTotal) || total=
  total=$((${total:-0} * 6 / 10))
  [ "${kb:-0}" -le "$total" ] || kb=$total
  cpus=$(nproc)
  n=$((${kb:-0} / (3 * 1024 * 1024)))
  [ "$n" -le "$cpus" ] || n=$cpus
  [ "$n" -ge 1 ] || n=1
  printf '%s\n' "$n"
}

do_root_apply() {
  local sha=$APPLY_SHA line kind src dest f p ts dir n idx tmp new old built path mode ui_swapped=0 bin_swapped=0
  [[ $sha =~ ^[0-9a-f]{40}$ ]] || die "--root-apply needs the commit sha"
  if [ "$TEST" != 1 ]; then
    PATH=/usr/sbin:/usr/bin; export PATH
    [ "$(stat -c %u "$HERE")" = 0 ] || die "$HERE is not root's: --root-apply runs only from the folder the --root command unpacked"
    for f in cargo rustc meson ninja c++; do
      p=$(command -v "$f") || die "$f is not installed in /usr/bin: a root build needs a root-owned toolchain"
      p=$(readlink -f "$p")
      [ "$(stat -c %u "$p")" = 0 ] && [ $(( 0$(stat -c %a "$p") & 022 )) = 0 ] || die "$p is not root's, or others can write it"
    done
  fi
  if [ -n "$(find "$HERE" \( -name .cargo -o -name 'rust-toolchain*' \) -print -quit)" ]; then
    die "the archive has .cargo/ or rust-toolchain: it could change what cargo runs, so it is refused"
  fi
  [ -z "$(find "$HERE" -type l -print -quit)" ] || die "the archive holds a link: refused"

  # Build in a sandbox. Its output folder (the unit's StateDirectory) is the only thing root reads back.
  rm -rf "$BUILD_OUT"
  local bins jobs; bins=$(root_bins); jobs=$(build_jobs)
  say "building every program but autark-init from $sha in a sandbox (this takes a while)"
  say "building with CARGO_BUILD_JOBS=$jobs; the sandbox is held to 70% of RAM with no swap, and runs at low CPU and disk priority"
  chmod -R go+rX "$HERE" 2> /dev/null || true
  # The build folder is kept between installs, and cargo rebuilds only what is newer than it. git archive dates every file with the
  # commit, which can be older than the last build (another branch, an older commit), so the tree is dated now.
  find "$HERE" -exec touch {} +
  # ExecPaths: systemd mounts a DynamicUser's cache folder noexec (it is an ID-mapped mount), and cargo and meson run programs they
  # compile there (build scripts, proc macros). The output folder stays noexec.
  systemd-run --wait --pipe --quiet \
    --property=DynamicUser=yes --property=StateDirectory=autark-tools-build --property=StateDirectoryMode=0755 \
    --property=PrivateTmp=yes --property=NoNewPrivileges=yes --property=ProtectSystem=strict --property=ProtectHome=yes \
    --property=CacheDirectory=autark-tools-build --property=ExecPaths=/var/cache/autark-tools-build \
    --property=PrivateDevices=yes --property=CapabilityBoundingSet= --property=AmbientCapabilities= \
    --property=RestrictSUIDSGID=yes --property=WorkingDirectory="$HERE" \
    --property=MemoryMax=70% --property=MemorySwapMax=0 --property=OOMPolicy=kill --property=Nice=10 --property=IOSchedulingClass=idle \
    --setenv=CARGO_BUILD_JOBS="$jobs" \
    --setenv=PATH=/usr/bin:/usr/sbin --setenv=HOME=/tmp \
    --setenv=AUTARK_BINS="$bins" \
    /bin/sh -c 'set -eu; export CARGO_TARGET_DIR="$CACHE_DIRECTORY/target"   # on disk and kept (/tmp is memory)
      export CARGO_HOME="$CACHE_DIRECTORY/cargo-home"
      rm -f "$CARGO_HOME/config" "$CARGO_HOME/config.toml"   # nothing an earlier build left may change what cargo runs
      for b in $AUTARK_BINS; do rm -f "$CARGO_TARGET_DIR/release/$b"; done   # never hand back a program an earlier run built
      cargo build --release --locked --workspace --exclude autark-init; for b in $AUTARK_BINS; do cp "$CARGO_TARGET_DIR/release/$b" "$STATE_DIRECTORY/$b"; done
      rm -rf "$CARGO_TARGET_DIR/autark-decor"   # meson remembers the source folder, and each run unpacks a new one
      meson setup --buildtype=release "$CARGO_TARGET_DIR/autark-decor" plugins/autark-decor >/dev/null; ninja -C "$CARGO_TARGET_DIR/autark-decor" >/dev/null
      cp "$CARGO_TARGET_DIR/autark-decor/libautark-decor.so" "$STATE_DIRECTORY/libautark-decor.so"' ||
    die "the sandboxed build failed; nothing was installed. It may have run out of memory: it ran $jobs cargo job(s), and is killed above 70% of RAM, without swap (journalctl -k tells)"
  for n in $bins libautark-decor.so; do
    f=$BUILD_OUT/$n
    [ -f "$f" ] && [ ! -L "$f" ] && [ -s "$f" ] && head -c 4 "$f" | cmp -s - <(printf '\177ELF') || die "the build left no ELF file for $n; nothing was installed"
  done

  ts=$(date -u +%Y%m%dT%H%M%SZ); dir=$STATE_ROOT/backup/$ts
  install -d -m 0755 "$STATE_ROOT" "$STATE_ROOT/backup"
  n=0; while ! mkdir -m 0755 "$dir" 2> /dev/null; do n=$((n + 1)); dir=$STATE_ROOT/backup/$ts-$n; done
  ts=$(basename "$dir"); mkdir -m 0755 "$dir/files"
  : > "$dir/manifest"
  if [ -f "$STATE_ROOT/installed-root.toml" ]; then cp -a "$STATE_ROOT/installed-root.toml" "$dir/installed-root.toml.before"; fi
  write_root_rollback "$STATE_ROOT/rollback.sh"; chmod 0700 "$STATE_ROOT/rollback.sh"   # before the first change: a half-done run can be undone
  idx=0; built=
  while IFS= read -r line; do
    kind=${line%%:*} src=${line#*:} dest=${src#*:} src=${src%%:*}
    if [ "$kind" = bin ] || [ "$kind" = lib ]; then f=$BUILD_OUT/$src; else f=$HERE/$src; fi
    [ -f "$f" ] || die "$f is missing from the build"
    new=$(sha_of "$f")
    path=$ROOT_FS$dest
    if [ "$kind" = bin ] || [ "$kind" = lib ]; then mode=755; else mode=644; fi
    old=$(path_state "$path") meta=
    [ "$old" != special ] || die "$dest is not a regular file or a link: it is not touched, and nothing more is installed. Move it away and run again"
    if [ "$old" = "$new" ]; then
      # Same bytes are not enough: the Gate wants /usr/bin's UI files owned by root and writable by no one else. Compare the whole state.
      if [ "$(stat -c %u:%g:%a "$path")" = "$(id -u):$(id -g):$mode" ]; then
        say "same     $dest"; built+="  { path = \"$dest\", sha256 = \"$new\" },"$'\n'; continue
      fi
      meta=meta:$(stat -c %a:%u:%g "$path")   # rollback.sh keeps root's file and says what the old one was
    fi
    idx=$((idx + 1))
    if [ "$old" != - ]; then cp -a "$path" "$dir/files/$idx"; fi
    printf 'file\t%s\t%s\t%s\t%s\t%s\n' "$dest" "$new" "$old" "$idx" "$meta" >> "$dir/manifest"   # before the rename: rollback copes with a half-done run
    install -d -m 0755 "$(dirname "$path")"
    tmp=$(dirname "$path")/.install.$$.$(basename "$path")
    rm -f "$tmp"
    install -m "0$mode" "$f" "$tmp"
    mv -f "$tmp" "$path"
    if in_list "${dest##*/}" "$SHELL_UI" && [ "${dest%/*}" = /usr/bin ]; then ui_swapped=1; fi
    if [ "${dest%/*}" = /usr/bin ]; then bin_swapped=1; fi
    if [ "$old" = - ]; then say "new      $dest"; else say "replaced $dest"; fi
    built+="  { path = \"$dest\", sha256 = \"$new\" },"$'\n'
  done < <(root_files)
  rm -rf "$BUILD_OUT"
  # Every run, and before the one that finds nothing to install ends: an enable that failed last time is tried again.
  systemctl enable autark-hw-helper-revert.service || warn "could not enable autark-hw-helper-revert.service: what the helper holds when the laptop goes off is not put back at the next boot"
  if [ "$idx" = 0 ]; then
    rm -rf "$dir"; ts=-
    say "nothing differs: no backup was made and nothing was changed"
    if [ -f "$STATE_ROOT/installed-root.toml" ]; then exit 0; fi
  fi
  {
    printf '# Written by install.sh --root; the root pieces of autark-tools.\ncommit = "%s"\ninstalled_at = "%s"\nbackup = "%s"\nfiles = [\n%s]\n' \
      "$sha" "$ts" "$ts" "$built"
  } > "$STATE_ROOT/installed-root.toml.new"
  mv -f "$STATE_ROOT/installed-root.toml.new" "$STATE_ROOT/installed-root.toml"; chmod 0644 "$STATE_ROOT/installed-root.toml"
  if [ "$ts" != - ]; then reload_system; fi
  say
  say "root pieces installed (run $ts). Nothing was restarted, and only autark-hw-helper-revert was enabled: a helper that is running keeps its old binary until it exits"
  say "(\`systemctl restart autark-hw-helper\` if one is). Undo: su - -c 'sh /var/lib/autark-tools/rollback.sh'"
  say "The per-app firewall (autark-netpolicy) is installed but off; it fails closed, so turn it on by hand:"
  say "  systemctl enable --now autark-netpolicy"
  if [ "$bin_swapped" = 1 ]; then
    say
    say "Then, as yourself: ./install.sh. It moves the older copies in ~/.local/bin aside, so /usr/bin is the only place left."
  fi
  if [ "$ui_swapped" = 1 ]; then
    say
    say "NOW: log out and back in (or restart $UI_NAMES). A running one still has the old file, which the Gate does not accept,"
    say "so it cannot approve anything until it is restarted."
  fi
}

# ---- the user side -----------------------------------------------------------------------------------------------------------
if [ "$MODE" != root-apply ] && [ "$MODE" != root ]; then
  [[ ${HOME:-} =~ ^/[A-Za-z0-9_./+-]+$ ]] || die "HOME (${HOME:-unset}) must be an absolute path without spaces or special characters"
fi
BIN_DIR=${HOME:-/nonexistent}/.local/bin
STATE=${HOME:-/nonexistent}/.local/share/autark-tools
BACKUPS=$STATE/backup
INSTALLED=$STATE/installed.toml
UNIT_DIR=${HOME:-/nonexistent}/.config/systemd/user
ENV_DIR=${HOME:-/nonexistent}/.config/environment.d
PORTALS_DIR=${HOME:-/nonexistent}/.config/xdg-desktop-portal
DBUS_DIR=${HOME:-/nonexistent}/.local/share/dbus-1/services
APP_DIR=${HOME:-/nonexistent}/.local/share/applications
ICON_DIR=${HOME:-/nonexistent}/.local/share/icons/hicolor/scalable/apps
THUMBNAILER_DIR=${HOME:-/nonexistent}/.local/share/thumbnailers
FONT_DIR=${HOME:-/nonexistent}/.local/share/fonts/autark

enable_units() { # user units shipped here that have an [Install] section
  local kind src dest
  while IFS=$'\t' read -r kind src dest; do
    if [ "$kind" = unit ] && grep -q '^\[Install\]' "$src"; then basename "$dest"; fi
  done < <(data_plan)
}

# The owner's file that already says who answers the portal's requests, if any: <dest> itself, or a portals.conf beside it, which
# xdg-desktop-portal reads after <dest> and so would lose to it.
portals_kept() { # <dest>
  local f
  for f in "$1" "$PORTALS_DIR/portals.conf"; do
    if [ -e "$f" ] || [ -L "$f" ]; then printf '%s\n' "$f"; return 0; fi
  done
  return 1
}
# What to say about it: nothing more when it names Autark's file chooser already.
portals_hint() { # <file>
  if ! grep -qsE '^[[:space:]]*org\.freedesktop\.impl\.portal\.FileChooser[[:space:]]*=(.*;)?[[:space:]]*autark[[:space:]]*(;|$)' "$1"; then
    printf '; for Autark'"'"'s file dialogs add  org.freedesktop.impl.portal.FileChooser=autark  under its [preferred]'
  fi
}

do_dry_run() {
  local n kind src dest state units caller kept
  git_info
  say "install.sh --dry-run: nothing is built, written or changed."
  say
  say "commit   $COMMIT ($BRANCH, $([ "$DIRTY" = true ] && echo 'uncommitted changes' || echo clean))"
  say "backup   what would be moved or changed goes to $(tilde "$BACKUPS")/<ts>/, with a manifest"
  say
  say "the programs come from /usr/bin only (./install.sh --root builds them and installs them there, root-owned);"
  say "a copy in $(tilde "$BIN_DIR") is moved into the backup once root's is there:"
  while IFS= read -r n; do
    printf '  %-9s %s   (./install.sh --root installs it)\n' "/usr/bin" "$n"
    if [ -e "$BIN_DIR/$n" ] || [ -L "$BIN_DIR/$n" ]; then
      state=$(sysbin_state "$n")
      if [ "$state" = ok ] && caller=$(still_run_by "$n"); then say "  would keep        $n in $(tilde "$BIN_DIR") ($(tilde "$caller") still runs it from there)"
      elif [ "$state" = ok ]; then say "  would move aside  $n"
      else say "  would keep        $n in $(tilde "$BIN_DIR") ($(sysbin_why "$n" "$state")) until ./install.sh --root is run, then ./install.sh again"; fi
    fi
  done < <(all_user_side_bins)
  say "  not installed: autark-init, autark-splash-font; autark-netpolicy is --root's (not enabled); the root helpers go to /usr/libexec"
  say
  say "files, only if absent (an existing file is left as it is, but one this script installed is pointed at /usr/bin, and an"
  say "older clipsend, or an older unit that nobody changed, is moved into the backup):"
  while IFS=$'\t' read -r kind src dest; do
    if [ "$kind" = portals ] && kept=$(portals_kept "$dest"); then
      printf '  %-8s %-8s %s (yours%s)\n' keep "$kind" "$(tilde "$kept")" "$(portals_hint "$kept")"
      continue
    fi
    kept=''
    if [ -e "$dest" ] || [ -L "$dest" ]; then
      if { [ "$kind" = unit ] || [ "$kind" = dbus ]; } && repointable "$dest"; then state=point
      elif [ "$kind" = unit ] && { superseded "$dest" || outdated "$src" "$dest"; }; then state=update
      elif [ "$kind" = script ] && replaceable "$src" "$dest"; then state=replace
      else
        state=keep
        if [ "$kind" = unit ] && ! same_unit "$src" "$dest"; then kept=' (yours, and not the one here)'; fi
      fi
    else state=install; fi
    printf '  %-8s %-8s %s%s\n' "$state" "$kind" "$(tilde "$dest")" "$kept"
  done < <(data_plan)
  say
  say "then    systemctl --user daemon-reload"
  say "then    fc-cache -f $(tilde "$FONT_DIR") (if fc-cache is here)"
  units=$(enable_units | tr '\n' ' ')
  if [ "$ENABLE" = 1 ]; then say "enable   systemctl --user enable ${units:-nothing} (those not already enabled)"
  else say "enable   nothing (--enable would enable: ${units:-nothing})"; fi
  say
  say "The programs are separate: ./install.sh --root prints the one command."
}

# Is $ROOT_FS/usr/bin/<name> the root-owned plain file the Gate wants (not a link, root's, writable by no one else), and the very
# build ./install.sh --root put there (its sha256 is in installed-root.toml)? An older copy, say from the OS image, is not.
sysbin_state() { # <name>: ok, or why not
  local p=$ROOT_FS/usr/bin/$1
  if [ -L "$p" ]; then echo "a link"
  elif [ ! -e "$p" ]; then echo missing
  elif [ ! -f "$p" ]; then echo "not a plain file"
  elif [ "$(stat -c %u "$p")" != "$ROOT_UID" ]; then echo "not owned by root"
  elif [ $(( 0$(stat -c %a "$p") & 022 )) != 0 ]; then echo "writable by others"
  elif ! grep -qxF "  { path = \"/usr/bin/$1\", sha256 = \"$(sha_of "$p")\" }," "$STATE_ROOT/installed-root.toml" 2> /dev/null; then
    echo "not the build ./install.sh --root installed"   # an older one, from the OS image or by hand: keep the copy here
  else echo ok; fi
}
sysbin_why() { # <name> <state>
  if [ "$2" = missing ]; then printf 'no /usr/bin/%s yet' "$1"; else printf '/usr/bin/%s is %s' "$1" "$2"; fi
}

# A file this script installed earlier and that still says so on its first line.
ours() { local first; [ -f "$1" ] && [ ! -L "$1" ] && IFS= read -r first < "$1" && [[ $first == "# Installed by autark-tools install.sh"* ]]; }
# The programs an Exec line in <file> runs from ~/.local/bin, one per line.
local_execs() { sed -n "s|^Exec[A-Za-z]*=$BIN_DIR/\([^[:space:]]*\).*|\1|p" "$1" | sort -u; }
# Can <file> be pointed at /usr/bin? Only when it is ours and every program it runs from ~/.local/bin is root's in /usr/bin.
repointable() {
  local n any=0
  ours "$1" || return 1
  while IFS= read -r n; do any=1; [ "$(sysbin_state "$n")" = ok ] || return 1; done < <(local_execs "$1")
  [ "$any" = 1 ]
}
# Writes <file> with its Exec lines pointed from ~/.local/bin to /usr/bin, to stdout.
repointed() {
  sed -e "1s|Exec points at .*|Exec points at /usr/bin.|" -e "s|^\(Exec[A-Za-z]*=\)$BIN_DIR/|\1/usr/bin/|" "$1"
}
# Is <file> as an earlier version had it (a unit under our first line or not), which this one replaces?
superseded() {
  local sha
  [ -f "$1" ] && [ ! -L "$1" ] || return 1
  sha=$(body "$1" | sha256sum | cut -d' ' -f1)
  in_list "$(basename "$1"):$sha" "$SUPERSEDED"
}
# The unit <file> as it was put there: without our first line, if it has one.
body() { if ours "$1"; then tail -n +2 "$1"; else cat "$1"; fi; }
# Is the unit <dest> the one the tree has in <src>?
same_unit() { [ -f "$2" ] && cmp -s "$1" <(body "$2"); }
# Is <dest> a unit of ours from an earlier commit that nobody changed: not the tree's <src>, and under our first line byte for byte
# what the commit that line names has? Not when this clone lacks the commit, or the unit was built from uncommitted changes.
outdated() { # <src> <dest>
  local first at
  ours "$2" && ! same_unit "$1" "$2" || return 1
  IFS= read -r first < "$2"
  [[ $first =~ \(commit\ ([0-9a-f]{7,64})\) ]] || return 1
  at=${BASH_REMATCH[1]}:${1#"$HERE"/}
  git -C "$HERE" cat-file -e "$at" 2> /dev/null && cmp -s <(git -C "$HERE" show "$at") <(body "$2")
}
# A unit or D-Bus file from the tree, under a first line that says who installed it, to stdout.
with_header() { # <src>
  local at=
  if grep -q '^Exec[A-Za-z]*=/usr/bin/' "$1"; then at='; Exec points at /usr/bin'; fi   # (clipsend's units run it from ~/.local/bin)
  printf '# Installed by autark-tools install.sh (commit %s)%s.\n' "$COMMIT" "$at"
  cat "$1"
}
# Is <dest> another version of the script <src>, and not one of the owner's making: the known old one, or one that a run of
# this put there?
replaceable() {
  local sha
  [ -f "$2" ] && [ ! -L "$2" ] || return 1
  sha=$(sha_of "$2")
  [ "$sha" != "$(sha_of "$1")" ] || return 1
  superseded "$2" || grep -qsF "$(printf 'bin\t%s\t%s\t' "$(basename "$2")" "$sha")" "$BACKUPS"/*/manifest
}
# Files of yours that may start a program by its ~/.local/bin path: the user units, the session D-Bus files, the compositor's
# config and the autostart entries. (Units and D-Bus files this script installed are pointed at /usr/bin instead; see repointable.)
callers() {
  local f
  for f in "$UNIT_DIR"/* "$DBUS_DIR"/* "${WAYFIRE_CONFIG_FILE:-$HOME/.config/wayfire.ini}" "$HOME"/.config/autostart/*; do
    [ -f "$f" ] && [ ! -L "$f" ] || continue
    repointable "$f" && continue
    printf '%s\n' "$f"
  done
}
# The first file of yours that still runs <name> from ~/.local/bin, if any.
still_run_by() {
  local f
  while IFS= read -r f; do
    if grep -qE "$BIN_DIR/$1([[:space:]\"']|\$)" "$f"; then printf '%s\n' "$f"; return 0; fi
  done < <(callers)
  return 1
}
# Every program, the four shell UI ones included: each lives in /usr/bin only, so a copy here is moved aside once root's is there.
all_user_side_bins() { user_bins; tr ' ' '\n' <<< "$SHELL_UI"; }

# journal lines go to the manifest before the thing they describe happens, so a rollback copes with a half-done run
do_install() {
  local ts dir kind src dest n new cur tmp u rc st k kept
  git_info
  mkdir -p "$STATE"
  exec 9> "$STATE/.lock"
  if command -v flock > /dev/null; then flock -n 9 || die "another install.sh is running"; fi

  ts=$(date -u +%Y%m%dT%H%M%SZ); dir=$BACKUPS/$ts
  mkdir -p "$BACKUPS"
  n=0; while ! mkdir "$dir" 2> /dev/null; do n=$((n + 1)); dir=$BACKUPS/$ts-$n; done
  ts=$(basename "$dir"); mkdir "$dir/bin" "$dir/data"
  if [ -f "$INSTALLED" ]; then cp -a "$INSTALLED" "$dir/installed.toml.before"; fi
  printf '# install.sh manifest\ncommit\t%s\n' "$COMMIT" > "$dir/manifest"

  set +e
  trap ':' INT TERM   # the parent outlives a ^C (a handled signal is reset to default in the subshell, which dies and is rolled back)
  (
    set -e
    FILELINES='' waiting=0 inuse=0 caller='' reenable=''
    # The programs are root's, in /usr/bin (./install.sh --root). A copy here comes first on PATH and would hide it: move it aside,
    # but only once root's is there, or the shell would be left with an older build, or none.
    while IFS= read -r n; do
      dest=$BIN_DIR/$n
      [ -e "$dest" ] || [ -L "$dest" ] || continue
      st=$(sysbin_state "$n")
      if [ "$st" != ok ]; then
        waiting=1
        say "kept      $n in ~/.local/bin ($(sysbin_why "$n" "$st"))"
        continue
      fi
      if caller=$(still_run_by "$n"); then
        inuse=1
        say "kept      $n in ~/.local/bin ($(tilde "$caller") still runs it from there)"
        continue
      fi
      cur=$(sha_of "$dest" 2> /dev/null || echo -)
      printf 'shadow\t%s\t%s\n' "$n" "$cur" >> "$dir/manifest"
      mv -f "$dest" "$dir/bin/$n"
      printf 'moved     %s (to the backup: PATH finds /usr/bin/%s, which ./install.sh --root installs)\n' "$n" "$n"
    done < <(all_user_side_bins)
    if [ "$inuse" = 1 ]; then
      warn "some copies in ~/.local/bin are still named by files of yours (above): point those at /usr/bin/<name>, then run ./install.sh again"
    fi
    if [ "$waiting" = 1 ]; then
      warn "some programs are not root's in /usr/bin yet, so their copies in ~/.local/bin stay (and the shell UI approves nothing): run ./install.sh --root, then ./install.sh again"
    fi

    k=0
    while IFS=$'\t' read -r kind src dest; do
      if [ "$kind" = script ] && { replaceable "$src" "$dest" || { [ ! -e "$dest" ] && [ ! -L "$dest" ]; }; }; then
        n=$(basename "$dest"); new=$(sha_of "$src"); cur=none
        mkdir -p "$BIN_DIR"
        if [ -e "$dest" ]; then cp -a "$dest" "$dir/bin/$n"; cur=backup; fi
        tmp=$BIN_DIR/.$n.new.$$
        cp "$src" "$tmp"; chmod 0755 "$tmp"
        printf 'bin\t%s\t%s\t%s\n' "$n" "$new" "$cur" >> "$dir/manifest"
        mv -f "$tmp" "$dest"
        FILELINES+="  { path = \"$dest\", sha256 = \"$new\" },"$'\n'
        if [ "$cur" = backup ]; then say "replaced  $(tilde "$dest") (yours is in $(tilde "$dir")/bin)"
        else say "installed $(tilde "$dest")"; fi
        continue
      fi
      if [ "$kind" = portals ] && kept=$(portals_kept "$dest"); then
        say "kept      $(tilde "$kept") (already there$(portals_hint "$kept"))"
        continue
      fi
      if [ -e "$dest" ] || [ -L "$dest" ]; then
        if { [ "$kind" = unit ] || [ "$kind" = dbus ]; } && repointable "$dest"; then
          k=$((k + 1))
          tmp=$(dirname "$dest")/.$(basename "$dest").new.$$
          repointed "$dest" > "$tmp"; chmod 0644 "$tmp"
          new=$(sha_of "$tmp")
          cp -a "$dest" "$dir/data/$k"
          printf 'repoint\t%s\t%s\t%s\n' "$dest" "$new" "$k" >> "$dir/manifest"
          mv -f "$tmp" "$dest"
          FILELINES+="  { path = \"$dest\", sha256 = \"$new\" },"$'\n'
          say "pointed   $(tilde "$dest") at /usr/bin"
        elif [ "$kind" = unit ] && { superseded "$dest" || outdated "$src" "$dest"; }; then
          k=$((k + 1)); u=$(basename "$dest")
          if systemctl --user is-enabled -q "$u" 2> /dev/null; then reenable+=" $u"; fi
          tmp=$(dirname "$dest")/.$u.new.$$
          with_header "$src" > "$tmp"; chmod 0644 "$tmp"
          new=$(sha_of "$tmp")
          cp -a "$dest" "$dir/data/$k"
          printf 'update\t%s\t%s\t%s\n' "$dest" "$new" "$k" >> "$dir/manifest"
          mv -f "$tmp" "$dest"
          FILELINES+="  { path = \"$dest\", sha256 = \"$new\" },"$'\n'
          say "updated   $(tilde "$dest") (yours is in $(tilde "$dir")/data/$k)"
        else
          kept='already there'
          if { [ "$kind" = script ] && [ "$(sha_of "$src")" != "$(sha_of "$dest" 2> /dev/null)" ]; } ||
            { [ "$kind" = unit ] && ! same_unit "$src" "$dest"; }; then
            kept="yours, and not the one here: move it away and run ./install.sh again to get that"
          fi
          say "kept      $(tilde "$dest") ($kept)"
        fi
        continue
      fi
      mkdir -p "$(dirname "$dest")"
      tmp=$(dirname "$dest")/.$(basename "$dest").new.$$
      if [ "$kind" = unit ] || [ "$kind" = dbus ]; then
        with_header "$src" > "$tmp"
      else
        cp "$src" "$tmp"
      fi
      chmod 0644 "$tmp"
      new=$(sha_of "$tmp")
      printf 'data\t%s\t%s\n' "$dest" "$new" >> "$dir/manifest"
      mv -f "$tmp" "$dest"
      FILELINES+="  { path = \"$dest\", sha256 = \"$new\" },"$'\n'
      if [ "$kind" = env ]; then say "installed $(tilde "$dest"): the user manager reads it when it starts, so log out of every session (or reboot) for it to apply"
      elif [ "$kind" = portals ]; then say "installed $(tilde "$dest"): other apps' file dialogs are Autark's from the next login"
      else say "installed $(tilde "$dest")"; fi
    done < <(data_plan)

    {
      printf '# Written by install.sh; --list reads it. Do not edit.\ncommit = "%s"\nbranch = "%s"\ndirty = %s\ninstalled_at = "%s"\nbackup = "%s"\n' \
        "$COMMIT" "$BRANCH" "$DIRTY" "$ts" "$ts"
      printf 'binaries = [\n]\nfiles = [\n%s]\n' "$FILELINES"
    } > "$STATE/installed.toml.new"
    mv -f "$STATE/installed.toml.new" "$INSTALLED"

    if systemctl --user daemon-reload; then say "systemctl --user daemon-reload: done"
    else warn "systemctl --user daemon-reload failed (no user session bus here?). Run it yourself."; fi

    # An updated unit may be started by another target than the old one: what enabled it is made anew.
    for u in $reenable; do
      printf 'reenabled\t%s\n' "$u" >> "$dir/manifest"
      systemctl --user reenable "$u" 2>&1 | sed 's/^/          /'
      say "enabled   $u anew: it starts as the updated unit says from the next login"
    done

    if [ -d "$FONT_DIR" ]; then
      if command -v fc-cache > /dev/null 2>&1 && fc-cache -f "$FONT_DIR" > /dev/null 2>&1; then say "fc-cache -f $(tilde "$FONT_DIR"): done"
      else warn "fc-cache did not refresh $(tilde "$FONT_DIR") (is fontconfig installed?). Run: fc-cache -f $(tilde "$FONT_DIR")"; fi
    fi

    if [ "$ENABLE" = 1 ]; then
      for u in $(enable_units); do
        if systemctl --user is-enabled -q "$u" 2> /dev/null; then say "enabled   $u (already)"; continue; fi
        printf 'enabled\t%s\n' "$u" >> "$dir/manifest"
        systemctl --user enable "$u" 2>&1 | sed 's/^/          /'
      done
    fi
  )
  rc=$?
  set -e
  if [ "$rc" != 0 ]; then
    warn "failed (status $rc) part-way; rolling back $ts"
    do_rollback "$ts" || warn "the rollback did not finish either: ./install.sh --rollback $ts"
    exit 1
  fi
  say
  say "done: $ts, commit $COMMIT. Programs that are running keep the file they started with: log out and in to use /usr/bin's."
  if [ "$ENABLE" != 1 ]; then say "Nothing was enabled (./install.sh --enable does that). Undo: ./install.sh --rollback"; else say "Undo: ./install.sh --rollback"; fi
  say "The programs themselves come from ./install.sh --root, which builds them and installs them in /usr/bin."
}

latest_run() { # newest backup dir with a manifest and no rolled-back marker
  local d
  for d in $(ls -1 "$BACKUPS" 2> /dev/null | sort -r); do
    if [ -f "$BACKUPS/$d/manifest" ] && [ ! -f "$BACKUPS/$d/rolled-back" ]; then printf '%s\n' "$d"; return 0; fi
  done
  return 1
}

do_rollback() {
  local ts=${1:-} dir kind a b c cur backup_sha tmp path
  if [ -z "$ts" ]; then ts=$(latest_run) || die "nothing to roll back (see ./install.sh --list)"; fi
  [[ $ts =~ ^[0-9A-Za-z-]+$ ]] || die "not a run name: $ts"
  dir=$BACKUPS/$ts
  [ -f "$dir/manifest" ] || die "no manifest for $ts (see ./install.sh --list)"
  [ ! -f "$dir/rolled-back" ] || die "$ts is already rolled back"
  [ "$DRY" = 1 ] && say "install.sh --rollback --dry-run $ts: nothing is changed."
  act() { if [ "$DRY" = 1 ]; then say "would: $*"; else "$@"; fi; }
  while IFS=$'\t' read -r kind a b c; do
    case $kind in
      bin)  # name newsha backup|none
        path=$BIN_DIR/$a
        cur=-; if [ -e "$path" ] || [ -L "$path" ]; then cur=$(sha_of "$path" 2> /dev/null || echo -); fi
        if [ "$c" = backup ]; then
          backup_sha=$(sha_of "$dir/bin/$a" 2> /dev/null || echo -)
          if [ "$cur" = "$backup_sha" ]; then say "as before  $a"
          elif [ "$cur" = "$b" ] || [ "$cur" = - ]; then
            tmp=$BIN_DIR/.$a.rb.$$
            act cp -a "$dir/bin/$a" "$tmp"; act mv -f "$tmp" "$path"; say "restored   $a"
          else say "left alone (changed since): $a"; fi
        else
          if [ "$cur" = - ]; then say "gone       $a"
          elif [ "$cur" = "$b" ]; then act rm -f "$path"; say "removed    $a"
          else say "left alone (changed since): $a"; fi
        fi ;;
      shadow)  # name sha: a shell UI copy this run moved into the backup
        path=$BIN_DIR/$a
        if [ -e "$path" ] || [ -L "$path" ]; then say "left alone (there again): $a"
        else
          tmp=$BIN_DIR/.$a.rb.$$
          act cp -a "$dir/bin/$a" "$tmp"; act mv -f "$tmp" "$path"; say "restored   $a (the copy this run moved aside)"
        fi ;;
      repoint)  # path newsha k: a file of ours pointed at /usr/bin; data/k is how it was
        if [ "$(sha_of "$a" 2> /dev/null || echo -)" = "$b" ]; then
          tmp=$(dirname "$a")/.$(basename "$a").rb.$$
          act cp -a "$dir/data/$c" "$tmp"; act mv -f "$tmp" "$a"; say "restored   $(tilde "$a") (pointed at ~/.local/bin again)"
        else say "left alone (changed since): $(tilde "$a")"; fi ;;
      update)  # path newsha k: a unit of an earlier version that this run replaced; data/k is how it was
        if [ "$(sha_of "$a" 2> /dev/null || echo -)" = "$b" ]; then
          tmp=$(dirname "$a")/.$(basename "$a").rb.$$
          act cp -a "$dir/data/$c" "$tmp"; act mv -f "$tmp" "$a"; say "restored   $(tilde "$a")"
        else say "left alone (changed since): $(tilde "$a")"; fi ;;
      reenabled)  # a unit whose old version is back: what enabled it is made anew once more
        if systemctl --user is-enabled -q "$a" 2> /dev/null; then act systemctl --user reenable "$a" > /dev/null 2>&1 || warn "systemctl --user reenable $a failed; run it yourself"; fi ;;
      data)  # path newsha
        if [ ! -e "$a" ] && [ ! -L "$a" ]; then say "gone       $(tilde "$a")"
        elif [ "$(sha_of "$a" 2> /dev/null || echo -)" = "$b" ]; then act rm -f "$a"; say "removed    $(tilde "$a")"
        else say "left alone (changed since): $(tilde "$a")"; fi ;;
      enabled)
        if systemctl --user is-enabled -q "$a" 2> /dev/null; then act systemctl --user disable "$a" > /dev/null 2>&1 || true; say "disabled   $a"; fi ;;
    esac
  done < "$dir/manifest"
  if [ "$DRY" != 1 ]; then
    if [ -f "$dir/installed.toml.before" ]; then
      if grep -q "^backup = \"$ts\"" "$INSTALLED" 2> /dev/null || [ ! -e "$INSTALLED" ]; then cp -a "$dir/installed.toml.before" "$INSTALLED"; fi
    elif grep -q "^backup = \"$ts\"" "$INSTALLED" 2> /dev/null; then
      rm -f "$INSTALLED"
    fi
    : > "$dir/rolled-back"
    systemctl --user daemon-reload 2> /dev/null || warn "systemctl --user daemon-reload failed; run it yourself"
    if [ -d "$FONT_DIR" ]; then
      rmdir "$FONT_DIR" 2> /dev/null || true   # empty now, unless the owner put fonts there: then it stays
      if [ -d "$FONT_DIR" ] && command -v fc-cache > /dev/null 2>&1; then fc-cache -f "$FONT_DIR" > /dev/null 2>&1 || warn "fc-cache did not refresh $(tilde "$FONT_DIR")"; fi
    fi
    say "rolled back $ts. Running programs keep their binary until restarted."
    if [ -r "$STATE_ROOT/installed-root.toml" ]; then say "The root pieces are separate: su - -c 'sh /var/lib/autark-tools/rollback.sh'"; fi
  fi
}

toml_value() { sed -n "s/^$2 = \"\\{0,1\\}\\([^\"]*\\)\"\\{0,1\\}\$/\\1/p" "$1" | head -n 1; }

do_list() {
  local name sha cur ok=0 changed=0 gone=0 total=0 d runs=0 mark kind a b c nb nn nm np
  if [ ! -f "$INSTALLED" ]; then
    say "install.sh has not installed anything for $USER (no $(tilde "$INSTALLED"))."
  else
    say "installed by install.sh: commit $(toml_value "$INSTALLED" commit)"
    say "  branch $(toml_value "$INSTALLED" branch), uncommitted changes: $(toml_value "$INSTALLED" dirty), run $(toml_value "$INSTALLED" installed_at)"
    if grep -q '^  { name = ' "$INSTALLED"; then say "binaries in $(tilde "$BIN_DIR") (from before the programs moved to /usr/bin):"; fi
    while IFS=' ' read -r name sha; do
      total=$((total + 1))
      if [ ! -e "$BIN_DIR/$name" ]; then cur=missing; gone=$((gone + 1))
      elif [ "$(sha_of "$BIN_DIR/$name")" = "$sha" ]; then cur=ok; ok=$((ok + 1))
      else cur=changed; changed=$((changed + 1)); fi
      printf '  %-8s %s  %s\n' "$cur" "$name" "${sha:0:12}"
    done < <(sed -n 's/^  { name = "\([^"]*\)", sha256 = "\([^"]*\)" },$/\1 \2/p' "$INSTALLED")
    if [ "$total" != 0 ]; then say "  $total in all: $ok still the installed build, $changed changed since, $gone missing"; fi
    say "files this run created:"
    sed -n 's/^  { path = "\([^"]*\)", sha256 = "\([^"]*\)" },$/\1/p' "$INSTALLED" | while IFS= read -r a; do
      if [ -e "$a" ]; then cur=present; else cur=missing; fi
      printf '  %-8s %s\n' "$cur" "$(tilde "$a")"
    done
  fi
  if [ -d "$BACKUPS" ]; then
    say "backups in $(tilde "$BACKUPS") (./install.sh --rollback TS):"
    for d in $(ls -1 "$BACKUPS" | sort -r); do
      [ -f "$BACKUPS/$d/manifest" ] || continue
      runs=$((runs + 1))
      nb=$(awk -F'\t' '($1 == "bin" && $4 == "backup") || $1 == "update"' "$BACKUPS/$d/manifest" | wc -l)
      nn=$(awk -F'\t' '$1 == "bin" && $4 == "none"' "$BACKUPS/$d/manifest" | wc -l)
      nm=$(awk -F'\t' '$1 == "shadow"' "$BACKUPS/$d/manifest" | wc -l)
      np=$(awk -F'\t' '$1 == "repoint"' "$BACKUPS/$d/manifest" | wc -l)
      if [ -f "$BACKUPS/$d/rolled-back" ]; then mark="rolled back"; else mark="can be rolled back"; fi
      if [ "$nb" != 0 ] || [ "$nn" != 0 ]; then np="$np pointed at /usr/bin, $nb replaced, $nn new"; else np="$np pointed at /usr/bin"; fi
      printf '  %s  %s moved aside, %s; %s\n' "$d" "$nm" "$np" "$mark"
    done
    [ "$runs" != 0 ] || say "  none"
  fi
  if [ -r "$STATE_ROOT/installed-root.toml" ]; then
    say "root pieces: commit $(toml_value "$STATE_ROOT/installed-root.toml" commit), run $(toml_value "$STATE_ROOT/installed-root.toml" installed_at)"
    sed -n 's/^  { path = "\([^"]*\)", sha256 = "\([^"]*\)" },$/\1 \2/p' "$STATE_ROOT/installed-root.toml" | while IFS=' ' read -r a b; do
      if [ ! -e "$ROOT_FS$a" ]; then cur=missing; elif [ "$(sha_of "$ROOT_FS$a")" = "$b" ]; then cur=ok; else cur=changed; fi
      printf '  %-8s %s\n' "$cur" "$a"
    done
    say "  undo: su - -c 'sh /var/lib/autark-tools/rollback.sh'"
  else
    say "root pieces: not installed by install.sh (./install.sh --root prints the command)"
  fi
}

# Programs the tools run that a system may lack: each missing one is named, with its package. The install goes on.
check_deps() {
  command -v pactl > /dev/null 2>&1 ||
    warn "pactl is not installed (package libpulse, on Debian and Ubuntu pulseaudio-utils): without it the sound balance cannot be set or kept"
}

case $MODE in
  install) if [ "$DRY" = 1 ]; then do_dry_run; else do_install; fi; check_deps ;;
  root) do_root ;;
  root-apply) do_root_apply ;;
  rollback) do_rollback "$ROLLBACK_TS" ;;
  list) do_list ;;
esac
