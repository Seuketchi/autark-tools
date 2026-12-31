#!/bin/bash
# Tests install.sh against a throwaway git repository shaped like this one (a few crates with binaries, helpers, units and data), a
# temp HOME, and stand-ins for cargo, systemctl, busctl, systemd-run and su, all in a folder at the front of PATH. Nothing here builds
# anything, touches the real HOME, or runs as root: the root side runs as this user with AUTARK_INSTALL_TEST=1 and
# AUTARK_INSTALL_ROOT=<temp dir> in front of every system path. The real systemd-run sandbox and the real su are not exercised.
# The last group runs install.sh --dry-run on THIS repository and checks that every data file is classified.
# Run: bash tests/install.sh
set -uo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
TMP=$(mktemp -d); trap 'rm -rf "$TMP"' EXIT
fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; fail=1; }
check() { if [ "$2" = "$3" ]; then ok "$1"; else bad "$1: expected [$2], got [$3]"; fi; }
has() { if grep -qF -- "$3" <<< "$2"; then ok "$1"; else bad "$1: no [$3] in: $2"; fi; }
lacks() { if grep -qF -- "$3" <<< "$2"; then bad "$1: unexpected [$3] in: $2"; else ok "$1"; fi; }
exists() { if [ -e "$2" ] || [ -L "$2" ]; then ok "$1"; else bad "$1: $2 is missing"; fi; }
absent() { if [ -e "$2" ] || [ -L "$2" ]; then bad "$1: $2 exists"; else ok "$1"; fi; }

bash -n "$ROOT/install.sh" && ok "install.sh: bash -n is clean" || bad "install.sh: bash -n"
bash -n "${BASH_SOURCE[0]}" && ok "this test: bash -n is clean" || bad "test: bash -n"

# ---- the stand-ins -------------------------------------------------------------------------------------------------------------
S=$TMP/stubs; mkdir -p "$S"
cat > "$S/cargo" << 'EOS'
#!/bin/bash
# Logs its arguments and where it ran. Builds the --bin names it is given, else $STUB_BINS, into $CARGO_TARGET_DIR/release (default ./target).
echo "cargo $* (in $(pwd), target ${CARGO_TARGET_DIR:-./target}), jobs ${CARGO_BUILD_JOBS:-unset}, home ${CARGO_HOME:-unset}" >> "$STUB_LOG/cargo.log"
[ -z "${STUB_CARGO_FAIL:-}" ] || { echo "error: could not compile" >&2; exit 101; }
# like cargo: build scripts are run from the target folder, which a noexec mount refuses
if [ -n "${STUB_NOEXEC:-}" ] && [[ ${CARGO_TARGET_DIR:-./target}/ == "$STUB_NOEXEC"/* ]]; then
  echo "error: failed to run custom build command: $CARGO_TARGET_DIR/release/build/x/build-script-build (never executed): Permission denied (os error 13)" >&2; exit 101
fi
bins=()
args=("$@")
for ((i = 0; i < ${#args[@]}; i++)); do [ "${args[i]}" = --bin ] && bins+=("${args[i + 1]}"); done
[ ${#bins[@]} -gt 0 ] || read -r -a bins <<< "$STUB_BINS"
out=${CARGO_TARGET_DIR:-./target}/release; mkdir -p "$out/deps"
for b in "${bins[@]}"; do
  [ "$b" = "${STUB_SKIP:-}" ] && continue
  # like cargo: rebuilt only when a source is newer than the last artifact, and copied out to release/ every time
  if [ ! -e "$out/deps/$b" ] || [ -n "$(find . -type f -newer "$out/deps/$b" -print -quit)" ]; then
    printf '\177ELF %s v%s\n' "$b" "${STUB_VER:-1}" > "$out/deps/$b"; chmod +x "$out/deps/$b"
  fi
  cp -p "$out/deps/$b" "$out/$b"
done
EOS
cat > "$S/systemctl" << 'EOS'
#!/bin/bash
echo "systemctl $*" >> "$STUB_LOG/systemctl.log"
mkdir -p "$STUB_LOG/enabled"
if [ "$1" = --user ]; then
  case $2 in
    is-enabled) [ -e "$STUB_LOG/enabled/${4:-$3}" ] ;;
    enable) [ -z "${STUB_ENABLE_FAIL:-}" ] || { echo "Failed to enable $3" >&2; exit 1; }; : > "$STUB_LOG/enabled/$3" ;;
    disable) rm -f "$STUB_LOG/enabled/$3" ;;
    *) exit 0 ;;
  esac
else [ "$1" != enable ] || [ -z "${STUB_ENABLE_FAIL:-}" ] || { echo "Failed to enable $2" >&2; exit 1; }; fi
EOS
cat > "$S/busctl" << 'EOS'
#!/bin/bash
echo "busctl $*" >> "$STUB_LOG/systemctl.log"
EOS
cat > "$S/systemd-run" << 'EOS'
#!/bin/bash
# systemd-run --wait ... --property=K=V --setenv=K=V CMD ARGS: run CMD here, with the setenv values (but a temp CARGO_TARGET_DIR/HOME)
echo "systemd-run $*" >> "$STUB_LOG/systemd-run.log"
[ -z "${STUB_SANDBOX_FAIL:-}" ] || { echo "sandbox failed" >&2; exit 1; }
wd=. dynamic=0 cache= execpaths=
while [ $# -gt 0 ]; do
  case $1 in
    --property=WorkingDirectory=*) wd=${1#--property=WorkingDirectory=}; shift ;;
    --setenv=PATH=* | --setenv=HOME=*) shift ;;   # the stand-ins live on the caller's PATH
    --setenv=*) export "${1#--setenv=}"; shift ;;
    --property=DynamicUser=yes) dynamic=1; shift ;;
    --property=ExecPaths=*) execpaths+=" ${1#--property=ExecPaths=}"; shift ;;
    --property=CacheDirectory=*)   # kept from run to run, under the temp root
      cache=${1#--property=CacheDirectory=}
      export CACHE_DIRECTORY=$AUTARK_INSTALL_ROOT/var/cache/private/$cache; mkdir -p "$CACHE_DIRECTORY"; shift ;;
    -*) shift ;;
    *) break ;;
  esac
done
export CARGO_TARGET_DIR=$STUB_LOG/sandbox-target CARGO_HOME=$STUB_LOG/sandbox-cargo STATE_DIRECTORY=$AUTARK_INSTALL_ROOT/var/lib/private/autark-tools-build
mkdir -p "$STATE_DIRECTORY"
# systemd mounts a DynamicUser's cache folder noexec (it is an ID-mapped mount), unless ExecPaths= names it
if [ "$dynamic" = 1 ] && [ -n "$cache" ] && [[ " $execpaths " != *" /var/cache/$cache "* ]]; then export STUB_NOEXEC=$CACHE_DIRECTORY; fi
cd "$wd" && "$@"
EOS
cat > "$S/meson" << 'EOS'
#!/bin/bash
# meson setup [--options] BUILDDIR SOURCEDIR: logs, and makes the build folder. Like meson, a folder already set up stays as it is.
echo "meson $*" >> "$STUB_LOG/meson.log"
dirs=(); for a in "$@"; do case $a in -* | setup) ;; *) dirs+=("$a") ;; esac; done
[ -e "${dirs[0]}/source" ] || { mkdir -p "${dirs[0]}"; printf '%s\n' "$PWD/${dirs[1]}" > "${dirs[0]}/source"; }
EOS
cat > "$S/ninja" << 'EOS'
#!/bin/bash
# ninja -C BUILDDIR: "builds" the Wayfire plugin there.
echo "ninja $*" >> "$STUB_LOG/meson.log"
[ "$1" = -C ] && [ -d "$(cat "$2/source")" ] || { echo "ninja: error: the source folder is gone" >&2; exit 1; }
printf '\177ELF libautark-decor.so v%s\n' "${STUB_VER:-1}" > "$2/libautark-decor.so"
EOS
cat > "$S/nproc" << 'EOS'
#!/bin/bash
echo "${STUB_NPROC:-12}"
EOS
cat > "$S/su" << 'EOS'
#!/bin/bash
# su - -c CMD  (root: never called by the tests but for logging) and  su -s SHELL USER -c CMD  (the owner's bundle)
echo "su $*" >> "$STUB_LOG/su.log"
if [ "$1" = -s ]; then exec bash -c "$5"; fi
exit 0
EOS
cat > "$S/udevadm" << 'EOS'
#!/bin/bash
echo "udevadm $*" >> "$STUB_LOG/udevadm.log"
EOS
cat > "$S/fc-cache" << 'EOS'
#!/bin/bash
# fc-cache -f DIR: logs its arguments; fails when STUB_FC_FAIL is set
echo "fc-cache $*" >> "$STUB_LOG/fc-cache.log"
[ -z "${STUB_FC_FAIL:-}" ] || { echo "fc-cache: failed" >&2; exit 1; }
EOS
chmod +x "$S"/*
export STUB_LOG=$TMP/log; mkdir -p "$STUB_LOG"
export PATH=$S:$PATH
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME CARGO_TARGET_DIR AUTARK_INSTALL_ROOT AUTARK_INSTALL_TEST WAYFIRE_CONFIG_FILE CARGO_BUILD_JOBS STUB_NPROC CACHE_DIRECTORY
export STUB_BINS="autark-launcher autark-dock autark-notifyd autark-bar autark-alpha autark-beta autark-beta-helper autark-stats autark-stats-power autark-settings autark-settings-helper autark-fingerprint-sudo autark-hw-helper autark-vpn-helper autark-splash-font autark-netpolicy autark-files autark-files-picker"

# ---- the repository ------------------------------------------------------------------------------------------------------------
mkcrate() { # name [bin names under src/bin...]
  local n=$1; shift
  mkdir -p "$R/crates/$n/src/bin" "$R/crates/$n/data"
  printf '[package]\nname = "%s"\nversion = "0.0.0"\n\n[dependencies]\nx = "1"\n' "$n" > "$R/crates/$n/Cargo.toml"
  echo 'fn main() {}' > "$R/crates/$n/src/main.rs"
  local b; for b in "$@"; do echo 'fn main() {}' > "$R/crates/$n/src/bin/$b.rs"; done
}
mkrepo() { # dir
  R=$1; mkdir -p "$R"
  cp "$ROOT/install.sh" "$R/install.sh"
  mkdir -p "$R/data/environment.d"; cp "$ROOT/data/environment.d/10-autark-path.conf" "$R/data/environment.d/"
  mkdir -p "$R/data/xdg-desktop-portal"; cp "$ROOT/data/xdg-desktop-portal/wayfire-portals.conf" "$R/data/xdg-desktop-portal/"
  cp "$ROOT/data/autark.portal" "$R/data/"
  mkdir -p "$R/data/fonts"   # stand-ins of the same names: the real files are checked by sha256 in "this repo" below
  echo 'fake figtree' > "$R/data/fonts/Figtree-Variable.ttf"; echo 'fake licence' > "$R/data/fonts/OFL.txt"; echo 'readme' > "$R/data/fonts/README.md"
  mkcrate autark-alpha; mkcrate autark-beta autark-beta-helper; mkcrate autark-init autark-init-test-payload
  mkcrate autark-hw-helper; mkcrate autark-vpn-helper; mkcrate autark-stats autark-stats-power; mkcrate autark-settings autark-settings-helper autark-fingerprint-sudo
  mkcrate autark-splash-font; mkcrate autark-netpolicy; mkcrate autark-files autark-files-picker
  cp "$ROOT"/crates/autark-files/data/{autark-files-picker.service,org.freedesktop.impl.portal.desktop.autark.service,org.autark.FilePicker.desktop} "$R/crates/autark-files/data/"
  mkcrate autark-launcher; mkcrate autark-dock; mkcrate autark-notifyd; mkcrate autark-bar
  rm -rf "$R"/crates/*/src/bin/.keep
  local a=$R/crates/autark-alpha/data
  printf '[Desktop Entry]\nType=Application\nName=Alpha\nExec=autark-alpha\nIcon=autark-alpha\n' > "$a/autark-alpha.desktop"
  echo '<svg xmlns="http://www.w3.org/2000/svg"/>' > "$a/autark-alpha.svg"
  printf '# For the autark repo: config/systemd/user/autark-alpha.service\n[Unit]\nDescription=Alpha\n\n[Service]\nExecStart=/usr/bin/autark-alpha\n\n[Install]\nWantedBy=graphical-session.target\n' > "$a/autark-alpha.service"
  printf '[Unit]\nDescription=Alpha daily\n\n[Timer]\nOnCalendar=daily\n\n[Install]\nWantedBy=timers.target\n' > "$a/autark-alpha.timer"
  printf '[Unit]\nDescription=shell UI\n\n[Service]\nExecStart=/usr/bin/autark-bar --daemon\n' > "$a/autark-shellui.service"
  printf '# D-Bus activation (session bus): /usr/share/dbus-1/services/\n[D-BUS Service]\nName=org.autark.Alpha1\nExec=/usr/bin/autark-alpha daemon\n' > "$a/org.autark.Alpha1.service"
  printf '[[entry]]\nid = "x"\n' > "$a/00-example.toml"
  printf '[Unit]\nDescription=Beta\n\n[Service]\nType=oneshot\nExecStart=/usr/bin/autark-beta\n' > "$R/crates/autark-beta/data/autark-beta.service"
  local h=$R/crates/autark-hw-helper/data s=$R/crates/autark-stats/data
  mkdir -p "$h/boot"; cp "$ROOT"/crates/autark-hw-helper/data/boot/autark-hw-helper-revert.service "$h/boot/"
  printf '[Unit]\nDescription=hw helper\n[Service]\nType=dbus\nBusName=org.autark.Hardware1\nExecStart=/usr/libexec/autark-hw-helper\nUser=root\n' > "$h/autark-hw-helper.service"
  printf '[D-BUS Service]\nName=org.autark.Hardware1\nExec=/bin/false\nUser=root\nSystemdService=autark-hw-helper.service\n' > "$h/org.autark.Hardware1.service"
  echo '<busconfig/>' > "$h/org.autark.Hardware1.conf"; echo '<policyconfig/>' > "$h/org.autark.hardware.policy"
  local v=$R/crates/autark-vpn-helper/data
  printf '[Unit]\nDescription=vpn helper\n[Service]\nType=dbus\nBusName=org.autark.Vpn1\nExecStart=/usr/libexec/autark-vpn-helper\nUser=root\n' > "$v/autark-vpn-helper.service"
  printf '[D-BUS Service]\nName=org.autark.Vpn1\nExec=/bin/false\nUser=root\nSystemdService=autark-vpn-helper.service\n' > "$v/org.autark.Vpn1.service"
  echo '<busconfig/>' > "$v/org.autark.Vpn1.conf"; echo '<policyconfig/>' > "$v/org.autark.vpn.policy"
  printf '[Unit]\nDescription=stats power\n[Service]\nType=dbus\nBusName=org.autark.StatsPower1\nExecStart=/usr/libexec/autark-stats-power\nUser=root\n' > "$s/autark-stats-power.service"
  printf '[D-BUS Service]\nName=org.autark.StatsPower1\nExec=/bin/false\nUser=root\nSystemdService=autark-stats-power.service\n' > "$s/org.autark.StatsPower1.service"
  echo '<busconfig/>' > "$s/org.autark.StatsPower1.conf"
  printf '#!/bin/sh\necho helper\n' > "$R/crates/autark-settings/data/install-helper.sh"
  printf '[Unit]\nDescription=netpolicy\n[Service]\nExecStart=/usr/bin/autark-netpolicy daemon\n[Install]\nWantedBy=multi-user.target\n' > "$R/crates/autark-netpolicy/data/autark-netpolicy.service"
  echo '<busconfig/>' > "$R/crates/autark-netpolicy/data/org.autark.NetPolicy1.conf"
  mkdir -p "$R/crates/autark-reclaim/data/reclaim.d"
  printf '[[entry]]\nid = "trash"\nkind = "trash"\nauto = true\n' > "$R/crates/autark-reclaim/data/reclaim.d/00-autark.toml"
  echo '<policyconfig/>' > "$R/crates/autark-netpolicy/data/org.autark.netpolicy.policy"
  mkdir -p "$R/crates/autark-hw/data"; cp "$ROOT"/crates/autark-hw/data/*.rules "$R/crates/autark-hw/data/"
  mkdir -p "$R/plugins/autark-decor"
  echo "project('autark-decor', 'cpp')" > "$R/plugins/autark-decor/meson.build"
  echo '<wayfire/>' > "$R/plugins/autark-decor/autark-decor.xml"
  echo /target > "$R/.gitignore"
  git -C "$R" init -q -b main
  git -C "$R" add -A
  git -C "$R" -c user.name=t -c user.email=t@t commit -q -m "fixture"
}
newhome() { H=$TMP/home.$1; rm -rf "$H"; mkdir -p "$H"; export HOME=$H; }
# inst runs install.sh against a made-up root (FAKEROOT) whose /usr/bin holds every program as ./install.sh --root leaves it, so the
# result does not depend on this machine's /usr/bin. rawinst runs it with no override at all.
FAKEROOT=$TMP/fakeroot
inst() { (cd "$R" && env AUTARK_INSTALL_TEST=1 AUTARK_INSTALL_ROOT="$FAKEROOT" ./install.sh "$@" 2>&1); }
rawinst() { (cd "$R" && ./install.sh "$@" 2>&1); }
mkfakeroot() { # dir: /usr/bin with every program, root's (this user's, in a test) and 0755
  local b; mkdir -p "$1/usr/bin"
  mkdir -p "$1/var/lib/autark-tools"
  { echo 'files = ['
    for b in autark-launcher autark-dock autark-notifyd autark-bar autark-alpha autark-beta autark-beta-helper autark-settings autark-stats autark-files autark-files-picker; do
      printf 'system %s\n' "$b" > "$1/usr/bin/$b"; chmod 755 "$1/usr/bin/$b"
      printf '  { path = "/usr/bin/%s", sha256 = "%s" },\n' "$b" "$(sha256sum < "$1/usr/bin/$b" | cut -d' ' -f1)"
    done
    echo ']'; } > "$1/var/lib/autark-tools/installed-root.toml"
}
mkfakeroot "$FAKEROOT"
tree_of() { (cd "$1" && find . -mindepth 1 | sort); }

mkrepo "$TMP/repo"
SHA=$(git -C "$R" rev-parse HEAD)
UBIN="autark-alpha autark-beta autark-beta-helper autark-settings autark-stats autark-files autark-files-picker"
SHELLUI="autark-launcher autark-dock autark-notifyd autark-bar"
NOTBIN="$SHELLUI autark-init autark-init-test-payload autark-hw-helper autark-vpn-helper autark-stats-power autark-settings-helper autark-fingerprint-sudo autark-splash-font autark-netpolicy"

# ---- --dry-run changes nothing ---------------------------------------------------------------------------------------------------
newhome dry
mkdir -p "$HOME/.local/bin"; echo 'old alpha' > "$HOME/.local/bin/autark-alpha"
before=$(tree_of "$HOME")
: > "$STUB_LOG/cargo.log"
out=$(inst --dry-run); rc=$?
check "dry-run: exits 0" 0 "$rc"
check "dry-run: HOME is unchanged" "$before" "$(tree_of "$HOME")"
check "dry-run: no cargo ran" "" "$(cat "$STUB_LOG/cargo.log")"
absent "dry-run: no target folder" "$R/target"
has "dry-run: names the commit" "$out" "$SHA"
for b in $UBIN $SHELLUI; do has "dry-run: $b comes from /usr/bin" "$out" "/usr/bin  $b"; done
listed=$(grep -F '/usr/bin  ' <<< "$out" | awk '{ print "<" $2 ">" }')
for b in $NOTBIN; do in_list_t=" $SHELLUI "; [[ $in_list_t == *" $b "* ]] && continue; lacks "dry-run: $b is not a program it lists" "$listed" "<$b>"; done
has "dry-run: says it would move the old copy aside" "$out" "would move aside  autark-alpha"
has "dry-run: the session PATH file would be installed" "$out" "install  env      ~/.config/environment.d/10-autark-path.conf"
has "dry-run: a unit would be installed" "$out" "install  unit     ~/.config/systemd/user/autark-alpha.service"
has "dry-run: a session D-Bus file would be installed" "$out" "install  dbus     ~/.local/share/dbus-1/services/org.autark.Alpha1.service"
has "dry-run: the portal config would be installed" "$out" "install  portals  ~/.config/xdg-desktop-portal/wayfire-portals.conf"
has "dry-run: and the file chooser's .desktop file" "$out" "install  desktop  ~/.local/share/applications/org.autark.FilePicker.desktop"
lacks "dry-run: the file chooser's unit is --root's" "$out" "autark-files-picker.service"
lacks "dry-run: and so is its D-Bus file" "$out" "org.freedesktop.impl.portal.desktop.autark"
lacks "dry-run: root units are not planned for the user" "$out" "autark-hw-helper.service"
lacks "dry-run: Hardware1 activation is not planned for the user" "$out" "org.autark.Hardware1"
lacks "dry-run: the vpn helper's unit is not planned for the user" "$out" "autark-vpn-helper.service"
lacks "dry-run: Vpn1 activation is not planned for the user" "$out" "org.autark.Vpn1"
lacks "dry-run: netpolicy unit is not planned for the user" "$out" "autark-netpolicy.service"
lacks "dry-run: configs are not planned" "$out" "00-example.toml"
has "dry-run: says nothing is enabled" "$out" "enable   nothing (--enable would enable: autark-alpha.service autark-alpha.timer"
has "dry-run: points at --root" "$out" "./install.sh --root"

# ---- pactl, which the sound balance needs -----------------------------------------------------------------------------------
newhome pactl
# Everything this machine has but pactl, and a folder holding a stand-in for it.
mkdir -p "$TMP/no.pactl" "$TMP/has.pactl"
ln -s /usr/bin/* "$TMP/no.pactl/" 2> /dev/null; rm -f "$TMP/no.pactl/pactl"
printf '#!/bin/sh\n' > "$TMP/has.pactl/pactl"; chmod +x "$TMP/has.pactl/pactl"
for mode in --dry-run ''; do
  name=${mode:-install}
  out=$(PATH=$S:$TMP/no.pactl inst $mode); rc=$?
  check "$name without pactl: still exits 0" 0 "$rc"
  has "$name without pactl: names it and its packages" "$out" "pactl is not installed (package libpulse, on Debian and Ubuntu pulseaudio-utils)"
  out=$(PATH=$TMP/has.pactl:$PATH inst $mode)
  lacks "$name with pactl: says nothing of it" "$out" "pactl is not installed"
done

# ---- the first install -----------------------------------------------------------------------------------------------------------
newhome one
mkdir -p "$HOME/.config/autark" "$HOME/.config/wayfire" "$HOME/.config/systemd/user" "$HOME/.local/bin" "$HOME/.local/share/dbus-1/services"
echo 'mine = 1' > "$HOME/.config/autark/bar.toml"; echo 'ai = true' > "$HOME/.config/autark/ai.toml"; echo 'plugins = x' > "$HOME/.config/wayfire.ini"
echo 'old beta' > "$HOME/.local/bin/autark-beta"; chmod +x "$HOME/.local/bin/autark-beta"
echo 'my backup' > "$HOME/.local/bin/autark-beta.bak-before-thing"
printf '[Service]\nExecStart=/my/own/beta\n' > "$HOME/.config/systemd/user/autark-beta.service"
echo 'someone else' > "$HOME/.local/bin/autark-kith"
echo 'dev launcher' > "$HOME/.local/bin/autark-launcher"; chmod +x "$HOME/.local/bin/autark-launcher"
echo 'dev bar' > "$HOME/.local/bin/autark-bar"; chmod +x "$HOME/.local/bin/autark-bar"
# a D-Bus file an earlier run installed, from when the programs lived in ~/.local/bin
D=$HOME/.local/share/dbus-1/services/org.autark.Alpha1.service
printf '# Installed by autark-tools install.sh (commit old); Exec points at %s.\n[D-BUS Service]\nName=org.autark.Alpha1\nExec=%s/autark-alpha daemon\n' "$HOME/.local/bin" "$HOME/.local/bin" > "$D"
dbus_before=$(cat "$D")
cfg_before=$(cd "$HOME" && find .config -type f | sort | xargs sha256sum)
beta_unit_before=$(sha256sum < "$HOME/.config/systemd/user/autark-beta.service")
: > "$STUB_LOG/cargo.log"; : > "$STUB_LOG/systemctl.log"
out=$(inst); rc=$?
check "install: exits 0" 0 "$rc"
ENVF=$HOME/.config/environment.d/10-autark-path.conf
exists "install: the session PATH file is written" "$ENVF"
has "install: it puts ~/.local/bin first on the user manager's PATH" "$(cat "$ENVF")" 'PATH=$HOME/.local/bin:${PATH}'
has "install: and says the manager reads it at its start" "$out" "log out of every session"
PORTALF=$HOME/.config/xdg-desktop-portal/wayfire-portals.conf
check "install: the portal config is the repo's" "$(cat "$ROOT/data/xdg-desktop-portal/wayfire-portals.conf")" "$(cat "$PORTALF")"
check "install: it says who chooses files, and nothing else" "[preferred] org.freedesktop.impl.portal.FileChooser=autark" "$(grep -v '^#' "$PORTALF" | tr '\n' ' ' | sed 's/ $//')"
has "install: and from when" "$out" "wayfire-portals.conf: other apps' file dialogs are Autark's from the next login"
has "install: the file chooser's .desktop file is not in the menus" "$(cat "$HOME/.local/share/applications/org.autark.FilePicker.desktop")" "NoDisplay=true"
GEN=
for g in /usr/lib/systemd/user-environment-generators/30-systemd-environment-d-generator /lib/systemd/user-environment-generators/30-systemd-environment-d-generator; do
  [ -x "$g" ] && { GEN=$g; break; }
done
if [ -n "$GEN" ]; then
  # what the user manager would start its units with, from a bare environment (its default PATH), with no stopgap file of the owner's
  # and none of this machine's: a file of the same name in ~/.config/environment.d that links to /dev/null masks a system one (Ubuntu
  # sets a PATH in /etc/environment, read as 99-environment.conf). Done in a HOME of its own, so the installed one stays as it is.
  GH=$TMP/home.generator; mkdir -p "$GH/.config/environment.d"
  for f in /etc/environment.d/*.conf /run/environment.d/*.conf /usr/local/lib/environment.d/*.conf /usr/lib/environment.d/*.conf; do
    [ -e "$f" ] || [ -L "$f" ] || continue
    ln -sfn /dev/null "$GH/.config/environment.d/$(basename "$f")"
  done
  rm -f "$GH/.config/environment.d/10-autark-path.conf"; cp "$ENVF" "$GH/.config/environment.d/"
  svc_path=$(env -i HOME="$GH" PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin "$GEN" | sed -n 's/^PATH=//p')
  case $svc_path in "$GH/.local/bin:"*/usr/bin) ok "install: a unit started by the user manager gets PATH=~/.local/bin first" ;;
    *) bad "install: the user manager's PATH is [$svc_path]" ;; esac
else ok "install: no user environment generator here, so the PATH check is skipped"; fi
check "install: builds nothing (the programs come from --root)" "" "$(cat "$STUB_LOG/cargo.log")"
for b in $UBIN $SHELLUI; do absent "install: $b is not in ~/.local/bin (PATH finds /usr/bin)" "$HOME/.local/bin/$b"; done
has "install: says it moved the old beta aside" "$out" "moved     autark-beta"
has "install: says it moved the launcher copy aside" "$out" "moved     autark-launcher"
has "install: the note says why" "$out" "/usr/bin/autark-launcher"
lacks "install: nothing is said about a dock copy that was never there" "$out" "moved     autark-dock"
T=$HOME/.local/share/autark-tools
RUN1=$(ls "$T/backup")
check "install: one backup folder" 1 "$(wc -l <<< "$RUN1")"
check "install: the old beta is in the backup" "old beta" "$(cat "$T/backup/$RUN1/bin/autark-beta")"
check "install: the moved launcher is in the backup" "dev launcher" "$(cat "$T/backup/$RUN1/bin/autark-launcher")"
check "install: someone else's binary is untouched" "someone else" "$(cat "$HOME/.local/bin/autark-kith")"
check "install: a .bak file of the owner's is untouched" "my backup" "$(cat "$HOME/.local/bin/autark-beta.bak-before-thing")"
cfg_after=$(cd "$HOME" && find .config -type f ! -path '.config/systemd/*' ! -path '.config/environment.d/10-autark-path.conf' ! -path '.config/xdg-desktop-portal/*' | sort | xargs sha256sum)
check "install: the owner's config files are byte-identical" "$(grep -v -e systemd -e 10-autark-path.conf <<< "$cfg_before")" "$cfg_after"
check "install: the owner's own unit is not overwritten" "$beta_unit_before" "$(sha256sum < "$HOME/.config/systemd/user/autark-beta.service")"
has "install: says the existing unit was kept" "$out" "kept      ~/.config/systemd/user/autark-beta.service"
u=$HOME/.config/systemd/user/autark-alpha.service
exists "install: the user unit is installed" "$u"
has "install: the unit's ExecStart names /usr/bin, as shipped" "$(cat "$u")" "ExecStart=/usr/bin/autark-alpha"
lacks "install: the unit names no ~/.local/bin" "$(cat "$u")" ".local/bin"
has "install: the shell UI unit's ExecStart stays at /usr/bin" "$(cat "$HOME/.config/systemd/user/autark-shellui.service")" "ExecStart=/usr/bin/autark-bar --daemon"
has "install: the earlier run's D-Bus file is pointed at /usr/bin" "$out" "pointed   ~/.local/share/dbus-1/services/org.autark.Alpha1.service at /usr/bin"
has "install: its Exec names /usr/bin now" "$(cat "$D")" "Exec=/usr/bin/autark-alpha daemon"
lacks "install: and no ~/.local/bin" "$(cat "$D")" ".local/bin"
has "install: its first line says so" "$(head -n 1 "$D")" "Exec points at /usr/bin."
check "install: how it was is in the backup" "$dbus_before" "$(cat "$T/backup/$RUN1/data/1")"
exists "install: the timer is installed" "$HOME/.config/systemd/user/autark-alpha.timer"
exists "install: the .desktop file is installed" "$HOME/.local/share/applications/autark-alpha.desktop"
has "install: the .desktop file is verbatim" "$(cat "$HOME/.local/share/applications/autark-alpha.desktop")" "Exec=autark-alpha"
exists "install: the icon is installed" "$HOME/.local/share/icons/hicolor/scalable/apps/autark-alpha.svg"
for f in autark-hw-helper.service autark-vpn-helper.service autark-stats-power.service autark-netpolicy.service; do absent "install: $f is not a user unit" "$HOME/.config/systemd/user/$f"; done
for f in org.autark.Hardware1.service org.autark.Vpn1.service org.autark.StatsPower1.service; do absent "install: $f is not a session D-Bus file" "$HOME/.local/share/dbus-1/services/$f"; done
absent "install: the example config is not installed" "$HOME/.config/autark/reclaim.d"
check "install: daemon-reload ran" "systemctl --user daemon-reload" "$(cat "$STUB_LOG/systemctl.log")"
has "installed.toml holds the commit sha" "$(cat "$T/installed.toml")" "commit = \"$SHA\""
has "install: the manifest has the move" "$(cat "$T/backup/$RUN1/manifest")" "shadow	autark-beta	"
has "install: the manifest has the repoint" "$(cat "$T/backup/$RUN1/manifest")" "repoint	$D	"
has "install: the manifest has the commit" "$(cat "$T/backup/$RUN1/manifest")" "commit	$SHA"
check "install: no temp files are left" "" "$(find "$HOME" -name '.*.new.*' -o -name '.*.rb.*')"

# ---- --list --------------------------------------------------------------------------------------------------------------------
out=$(inst --list)
has "list: the commit" "$out" "commit $SHA"
lacks "list: no binaries of its own any more" "$out" "in all:"
has "list: the backup is offered" "$out" "$RUN1  3 moved aside, 1 pointed at /usr/bin; can be rolled back"
has "list: the root pieces are listed" "$out" "ok       /usr/bin/autark-alpha"

# ---- a second install changes nothing ----------------------------------------------------------------------------------------------
sleep 1
out=$(inst); rc=$?
check "second install: exits 0" 0 "$rc"
lacks "second install: moves nothing" "$out" "moved"
lacks "second install: points nothing" "$out" "pointed"
has "second install: units that are there are kept" "$out" "kept      ~/.config/systemd/user/autark-alpha.service"
has "second install: the portal config is there, with nothing to add" "$out" "kept      ~/.config/xdg-desktop-portal/wayfire-portals.conf (already there)"
has "second install: and the D-Bus file it pointed" "$out" "kept      ~/.local/share/dbus-1/services/org.autark.Alpha1.service"
RUN2=$(ls "$T/backup" | sort | tail -n 1)
check "second install: a second backup folder" 2 "$(ls "$T/backup" | wc -l)"

# ---- --rollback ----------------------------------------------------------------------------------------------------------------
out=$(inst --rollback --dry-run)
has "rollback --dry-run: says it changes nothing" "$out" "nothing is changed"
out=$(inst --rollback); rc=$?
check "rollback of the no-change run: exits 0" 0 "$rc"
has "rollback of the no-change run: names the run" "$out" "rolled back $RUN2"
has "rollback of the no-change run: the D-Bus file still names /usr/bin" "$(cat "$D")" "Exec=/usr/bin/autark-alpha daemon"
out=$(inst --rollback "$RUN2"); rc=$?
check "rollback: a run cannot be rolled back twice" 1 "$rc"
has "rollback: and says so" "$out" "already rolled back"
# the owner edits a unit after the first install: rolling the first install back leaves it alone
echo '# mine now' >> "$u"
out=$(inst --rollback "$RUN1"); rc=$?
check "rollback of the first run: exits 0" 0 "$rc"
check "rollback: the old beta is back" "old beta" "$(cat "$HOME/.local/bin/autark-beta")"
check "rollback: the moved launcher is back in ~/.local/bin" "dev launcher" "$(cat "$HOME/.local/bin/autark-launcher")"
check "rollback: and the moved bar" "dev bar" "$(cat "$HOME/.local/bin/autark-bar")"
absent "rollback: the session PATH file the first run wrote is removed" "$ENVF"
absent "rollback: and the portal config" "$PORTALF"
absent "rollback: and the file chooser's .desktop file" "$HOME/.local/share/applications/org.autark.FilePicker.desktop"
check "rollback: the D-Bus file points at ~/.local/bin again" "$dbus_before" "$(cat "$D")"
has "rollback: and says so" "$out" "pointed at ~/.local/bin again"
exists "rollback: a unit the owner changed since is left" "$u"
has "rollback: and it says so" "$out" "left alone (changed since): ~/.config/systemd/user/autark-alpha.service"
absent "rollback: the .desktop file it created is removed" "$HOME/.local/share/applications/autark-alpha.desktop"
check "rollback: the owner's unit is still the owner's" "$beta_unit_before" "$(sha256sum < "$HOME/.config/systemd/user/autark-beta.service")"
check "rollback: the owner's config is still byte-identical" "$(grep -v -e systemd -e 10-autark-path.conf <<< "$cfg_before")" "$(cd "$HOME" && find .config -type f ! -path '.config/systemd/*' ! -path '.config/environment.d/10-autark-path.conf' | sort | xargs sha256sum)"
absent "rollback: installed.toml is gone again" "$T/installed.toml"
check "rollback: the owner's other binary is untouched" "someone else" "$(cat "$HOME/.local/bin/autark-kith")"
out=$(inst --rollback); rc=$?
check "rollback with nothing left: refuses" 1 "$rc"
has "rollback with nothing left: says so" "$out" "nothing to roll back"

# a copy stays where it is until /usr/bin has the root-owned plain file (else the shell would find an older build, or none)
newhome shadow
mkdir -p "$HOME/.local/bin" "$HOME/.local/share/dbus-1/services"
echo 'dev dock' > "$HOME/.local/bin/autark-dock"; chmod +x "$HOME/.local/bin/autark-dock"
echo 'dev alpha' > "$HOME/.local/bin/autark-alpha"; chmod +x "$HOME/.local/bin/autark-alpha"
D=$HOME/.local/share/dbus-1/services/org.autark.Alpha1.service
printf '# Installed by autark-tools install.sh (commit old); Exec points at %s.\n[D-BUS Service]\nName=org.autark.Alpha1\nExec=%s/autark-alpha daemon\n' "$HOME/.local/bin" "$HOME/.local/bin" > "$D"
dbus_before=$(cat "$D")
out=$(FAKEROOT=$TMP/emptyroot inst); rc=$?
check "shadow, nothing in /usr/bin: exits 0" 0 "$rc"
has "shadow, nothing in /usr/bin: says /usr/bin has no dock yet" "$out" "no /usr/bin/autark-dock yet"
has "shadow, nothing in /usr/bin: and says what to run" "$out" "run ./install.sh --root, then ./install.sh again"
check "shadow, nothing in /usr/bin: the dock copy stays" "dev dock" "$(cat "$HOME/.local/bin/autark-dock")"
check "shadow, nothing in /usr/bin: the alpha copy stays" "dev alpha" "$(cat "$HOME/.local/bin/autark-alpha")"
lacks "shadow, nothing in /usr/bin: nothing is moved" "$out" "moved"
check "shadow, nothing in /usr/bin: the D-Bus file still runs the copy" "$dbus_before" "$(cat "$D")"
out=$(FAKEROOT=$TMP/emptyroot inst --dry-run)
has "shadow: dry-run says it would keep the dock copy" "$out" "would keep        autark-dock"
# an older root-owned copy in /usr/bin (from the OS image, say) is not the build --root installed: the copy here stays
OLDROOT=$TMP/oldroot; rm -rf "$OLDROOT"; mkfakeroot "$OLDROOT"; echo 'october dock' > "$OLDROOT/usr/bin/autark-dock"; chmod 755 "$OLDROOT/usr/bin/autark-dock"
out=$(FAKEROOT=$OLDROOT inst --dry-run)
has "shadow, an older /usr/bin copy: says why it keeps the copy" "$out" "would keep        autark-dock in ~/.local/bin (/usr/bin/autark-dock is not the build ./install.sh --root installed)"
check "shadow, an older /usr/bin copy: the dock copy stays" "dev dock" "$(cat "$HOME/.local/bin/autark-dock")"
# with a good /usr/bin a dry run says what it would do, and does nothing
out=$(inst --dry-run)
has "shadow: dry-run says it would move the dock copy" "$out" "would move aside  autark-dock"
has "shadow: dry-run says it would point the D-Bus file" "$out" "point    dbus     ~/.local/share/dbus-1/services/org.autark.Alpha1.service"
check "shadow: dry-run left it" "dev dock" "$(cat "$HOME/.local/bin/autark-dock")"
for kind in writable link; do
  BADROOT=$TMP/badroot.$kind; rm -rf "$BADROOT"; mkfakeroot "$BADROOT"
  case $kind in
    writable) chmod 775 "$BADROOT/usr/bin/autark-dock"; want="writable by others" ;;
    link) rm "$BADROOT/usr/bin/autark-dock"; ln -s autark-bar "$BADROOT/usr/bin/autark-dock"; want="a link" ;;
  esac
  out=$(FAKEROOT=$BADROOT inst)
  has "shadow, /usr/bin copy $kind: says so, with the reason" "$out" "/usr/bin/autark-dock is $want"
  check "shadow, /usr/bin copy $kind: the dock copy stays" "dev dock" "$(cat "$HOME/.local/bin/autark-dock")"
done
# with a good /usr/bin the copies are moved aside, and a dry run only says so
out=$(inst)
has "shadow: with root's file in /usr/bin the copy is moved aside" "$out" "moved     autark-dock"
absent "shadow: and is gone from ~/.local/bin" "$HOME/.local/bin/autark-dock"
has "shadow: the D-Bus file now names /usr/bin" "$(cat "$D")" "Exec=/usr/bin/autark-alpha daemon"

# a copy that a file of the owner's still runs by its ~/.local/bin path stays, and the run says which file
newhome inuse
mkdir -p "$HOME/.local/bin" "$HOME/.local/share/dbus-1/services" "$HOME/.config"
echo 'dev alpha' > "$HOME/.local/bin/autark-alpha"; chmod +x "$HOME/.local/bin/autark-alpha"
echo 'dev beta' > "$HOME/.local/bin/autark-beta"; chmod +x "$HOME/.local/bin/autark-beta"
printf '[D-BUS Service]\nName=org.autark.Mine1\nExec=%s/autark-alpha daemon\n' "$HOME/.local/bin" > "$HOME/.local/share/dbus-1/services/org.autark.Mine1.service"
printf '[command]\ncommand_beta = %s/autark-beta\n' "$HOME/.local/bin" > "$HOME/.config/wayfire.ini"
wf_before=$(cat "$HOME/.config/wayfire.ini")
out=$(inst --dry-run)
has "in use: dry-run says the alpha copy would stay" "$out" "would keep        autark-alpha in ~/.local/bin (~/.local/share/dbus-1/services/org.autark.Mine1.service still runs it from there)"
out=$(inst); rc=$?
check "in use: exits 0" 0 "$rc"
check "in use: the copy a D-Bus file of the owner's runs stays" "dev alpha" "$(cat "$HOME/.local/bin/autark-alpha")"
has "in use: and the run names that file" "$out" "kept      autark-alpha in ~/.local/bin (~/.local/share/dbus-1/services/org.autark.Mine1.service still runs it from there)"
check "in use: the copy wayfire.ini runs stays" "dev beta" "$(cat "$HOME/.local/bin/autark-beta")"
has "in use: and the run names wayfire.ini" "$out" "(~/.config/wayfire.ini still runs it from there)"
check "in use: wayfire.ini is untouched" "$wf_before" "$(cat "$HOME/.config/wayfire.ini")"
has "in use: says what to do" "$out" "point those at /usr/bin/<name>, then run ./install.sh again"
sed -i "s#$HOME/.local/bin/#/usr/bin/#" "$HOME/.config/wayfire.ini" "$HOME/.local/share/dbus-1/services/org.autark.Mine1.service"
out=$(inst)
has "in use, once pointed at /usr/bin: alpha is moved aside" "$out" "moved     autark-alpha"
has "in use, once pointed at /usr/bin: beta too" "$out" "moved     autark-beta"

# ---- a portal config of the owner's is kept, and said ----------------------------------------------------------------------------
newhome portals
P=$HOME/.config/xdg-desktop-portal; mkdir -p "$P"
ADD="for Autark's file dialogs add  org.freedesktop.impl.portal.FileChooser=autark  under its [preferred]"
for f in wayfire-portals.conf portals.conf; do
  rm -f "$P"/*; printf '[preferred]\ndefault=gtk\n#org.freedesktop.impl.portal.FileChooser=autark\n' > "$P/$f"; mine=$(cat "$P/$f")
  out=$(inst --dry-run)
  has "portals, own $f: dry-run keeps it and says what to add" "$out" "keep     portals  ~/.config/xdg-desktop-portal/$f (yours; $ADD)"
  out=$(inst); rc=$?
  check "portals, own $f: exits 0" 0 "$rc"
  has "portals, own $f: says it was kept, and what to add" "$out" "kept      ~/.config/xdg-desktop-portal/$f (already there; $ADD)"
  check "portals, own $f: it is as it was, and alone" "$f:$mine" "$(ls "$P"):$(cat "$P/$f")"
  out=$(inst --rollback)
  check "portals, own $f: a rollback leaves it too" "$f:$mine" "$(ls "$P"):$(cat "$P/$f")"
done
printf '[preferred]\ndefault=gtk\norg.freedesktop.impl.portal.FileChooser = gtk; autark\n' > "$P/portals.conf"
out=$(inst)
has "portals, one that names autark: kept, with nothing to add" "$out" "kept      ~/.config/xdg-desktop-portal/portals.conf (already there)"
rm -f "$P"/*; ln -s /nonexistent/conf "$P/wayfire-portals.conf"
out=$(inst); rc=$?
check "portals, a dangling link: exits 0" 0 "$rc"
check "portals, a dangling link: is left" /nonexistent/conf "$(readlink "$P/wayfire-portals.conf")"

# Who the real xdg-desktop-portal picks with these files, on a bus and in a /usr/share/xdg-desktop-portal of its own, beside Wayfire's
# config and stand-ins for the other backends' .portal files.
XDP=; for x in /usr/libexec/xdg-desktop-portal /usr/lib/xdg-desktop-portal; do [ -x "$x" ] && [ -f "$x" ] && { XDP=$x; break; }; done
picks=
if [ -n "$XDP" ] && command -v bwrap dbus-run-session > /dev/null; then
  W=$TMP/xdp; mkdir -p "$W/sys/portals" "$W/home/.config/xdg-desktop-portal" "$W/run"; chmod 700 "$W/run"
  cp "$ROOT/data/xdg-desktop-portal/wayfire-portals.conf" "$W/home/.config/xdg-desktop-portal/"; cp "$ROOT/data/autark.portal" "$W/sys/portals/"
  I=org.freedesktop.impl.portal
  printf '[preferred]\ndefault=wlr;*\n%s.Inhibit=none\n' "$I" > "$W/sys/wayfire-portals.conf"
  printf '[portal]\nDBusName=%s.desktop.wlr\nInterfaces=%s.Screenshot;%s.ScreenCast;\nUseIn=wlroots;sway;Wayfire;\n' "$I" "$I" "$I" > "$W/sys/portals/wlr.portal"
  printf '[portal]\nDBusName=%s.desktop.gtk\nInterfaces=%s.FileChooser;%s.Notification;%s.Inhibit;\nUseIn=gnome\n' "$I" "$I" "$I" "$I" > "$W/sys/portals/gtk.portal"
  picks=$(env -i PATH=/usr/bin HOME="$W/home" XDG_RUNTIME_DIR="$W/run" XDG_CURRENT_DESKTOP=Wayfire \
    bwrap --dev-bind / / --bind "$W/sys" /usr/share/xdg-desktop-portal dbus-run-session -- timeout 3 "$XDP" -v 2>&1 |
    sed -n 's/.*\(Using\|Choosing\) \([a-z]*\)\.portal for org\.freedesktop\.impl\.portal\.\([A-Za-z]*\).*/\3=\2/p' | sort -u)
fi
if [ -n "$picks" ]; then
  has "portals: the real xdg-desktop-portal gives file dialogs to autark" "$picks" "FileChooser=autark"
  lacks "portals: and to nobody else" "$picks" "FileChooser=gtk"
  has "portals: screen sharing still goes to wlr" "$picks" "ScreenCast=wlr"
  has "portals: and notifications to gtk" "$picks" "Notification=gtk"
  # Ours names no default: from 1.21.1 the frontend goes on to Wayfire's, an older one would stop at ours.
  lacks "portals: and Inhibit to nobody, as Wayfire's says" "$picks" "Inhibit="
else ok "portals: no xdg-desktop-portal that can be run here, so who it picks is not checked"; fi

# ---- --enable, and a rollback that disables ------------------------------------------------------------------------------------
newhome en
: > "$STUB_LOG/systemctl.log"; rm -rf "$STUB_LOG/enabled"
out=$(inst --enable); rc=$?
check "enable: exits 0" 0 "$rc"
has "enable: enables the units that have an [Install] section" "$(cat "$STUB_LOG/systemctl.log")" "systemctl --user enable autark-alpha.service"
has "enable: and the timer" "$(cat "$STUB_LOG/systemctl.log")" "systemctl --user enable autark-alpha.timer"
lacks "enable: not a unit without [Install]" "$(cat "$STUB_LOG/systemctl.log")" "enable autark-beta.service"
lacks "enable: not --now" "$(cat "$STUB_LOG/systemctl.log")" "--now"
out=$(inst --rollback)
has "enable: rollback disables what it enabled" "$(cat "$STUB_LOG/systemctl.log")" "systemctl --user disable autark-alpha.service"
absent "enable: rollback leaves it disabled" "$STUB_LOG/enabled/autark-alpha.service"

# ---- fonts: installed to ~/.local/share/fonts/autark, the cache refreshed, and rolled back with the rest ------------------------------
F=$HOME/.local/share/fonts/autark
newhome font
out=$(inst --dry-run)
has "fonts dry-run: the font would be installed" "$out" "~/.local/share/fonts/autark/Figtree-Variable.ttf"
has "fonts dry-run: the licence would be installed" "$out" "~/.local/share/fonts/autark/OFL.txt"
lacks "fonts dry-run: the README stays in the repository" "$out" "README.md"
absent "fonts dry-run: no font folder" "$HOME/.local/share/fonts/autark"
: > "$STUB_LOG/fc-cache.log"
out=$(inst); rc=$?
check "fonts install: exits 0" 0 "$rc"
F=$HOME/.local/share/fonts/autark
check "fonts install: the font is the repo's file" "$(cat "$R/data/fonts/Figtree-Variable.ttf")" "$(cat "$F/Figtree-Variable.ttf")"
check "fonts install: the licence is the repo's file" "$(cat "$R/data/fonts/OFL.txt")" "$(cat "$F/OFL.txt")"
absent "fonts install: the README is not installed" "$F/README.md"
check "fonts install: fc-cache -f ran on the folder, once" "fc-cache -f $F" "$(cat "$STUB_LOG/fc-cache.log")"
has "fonts install: says the cache was refreshed" "$out" "fc-cache -f ~/.local/share/fonts/autark: done"
RUNF=$(ls "$HOME/.local/share/autark-tools/backup")
has "fonts install: the manifest has the font" "$(cat "$HOME/.local/share/autark-tools/backup/$RUNF/manifest")" "data	$F/Figtree-Variable.ttf	"
out=$(inst)
has "fonts second install: keeps the font that is there" "$out" "kept      ~/.local/share/fonts/autark/Figtree-Variable.ttf"
out=$(inst --rollback "$RUNF"); rc=$?   # the newest run is the second install, which changed nothing: name the one that put the font there
check "fonts rollback: exits 0" 0 "$rc"
has "fonts rollback: removes the font" "$out" "removed    ~/.local/share/fonts/autark/Figtree-Variable.ttf"
absent "fonts rollback: the font is gone" "$F/Figtree-Variable.ttf"
absent "fonts rollback: the licence is gone" "$F/OFL.txt"
absent "fonts rollback: the empty folder is gone" "$F"

newhome fontkeep
F=$HOME/.local/share/fonts/autark
inst > /dev/null
echo 'my own font' > "$F/Mine.ttf"
out=$(inst --rollback) ; rc=$?
check "fonts rollback with the owner's font: exits 0" 0 "$rc"
absent "fonts rollback: the font the run installed is removed" "$F/Figtree-Variable.ttf"
check "fonts rollback: the owner's font is kept" "my own font" "$(cat "$F/Mine.ttf")"
exists "fonts rollback: the folder stays while it holds the owner's font" "$F"

newhome fontfail
out=$(export STUB_FC_FAIL=1; inst); rc=$?
check "fonts: a failing fc-cache is a warning, the install stands" 0 "$rc"
has "fonts: and the warning says how to refresh" "$out" "fc-cache did not refresh ~/.local/share/fonts/autark"
exists "fonts: the font is installed" "$HOME/.local/share/fonts/autark/Figtree-Variable.ttf"

# ---- clipsend: a script in ~/.local/bin and its two units; a copy that differs is replaced, and is in the backup -------------------------
R0=$R; mkrepo "$TMP/repo.clip"; mkdir "$R/data/clipsend"; cp "$ROOT"/data/clipsend/* "$R/data/clipsend/"
newhome clip; C=$HOME/.local/bin/clipsend; T=$HOME/.local/share/autark-tools
out=$(inst --dry-run)
has "clipsend: dry-run plans the script" "$out" "install  script   ~/.local/bin/clipsend"
has "clipsend: and its units" "$out" "install  unit     ~/.config/systemd/user/clipsend-watch.service"
has "clipsend: --enable would enable them" "$out" "clipsend-receive.service clipsend-watch.service"
out=$(inst); rc=$?
check "clipsend: exits 0" 0 "$rc"
check "clipsend: the script is the repo's" "$(sha256sum < "$ROOT/data/clipsend/clipsend")" "$(sha256sum < "$C")"
check "clipsend: and can be run" 755 "$(stat -c %a "$C")"
for u in clipsend-watch.service clipsend-receive.service; do
  check "clipsend: $u is the repo's, under a line that says who installed it" "$(cat "$ROOT/data/clipsend/$u")" "$(tail -n +2 "$HOME/.config/systemd/user/$u")"
  check "clipsend: $u does not claim to run from /usr/bin" "# Installed by autark-tools install.sh (commit $(git -C "$R" rev-parse HEAD))." "$(head -n 1 "$HOME/.config/systemd/user/$u")"
done
out=$(inst --rollback)
absent "clipsend: rollback removes the script it created" "$C"
absent "clipsend: and the units" "$HOME/.config/systemd/user/clipsend-watch.service"
# the watcher needs the desktop: it starts with it, not at login before there is one, and stops with it
W=$ROOT/data/clipsend/clipsend-watch.service
for line in After=graphical-session.target PartOf=graphical-session.target WantedBy=graphical-session.target; do
  check "clipsend: the watcher's unit has $line" 1 "$(grep -cx "$line" "$W")"
done
lacks "clipsend: and nothing starts it at login" "$(cat "$W")" "default.target"
# --enable turns them on for everyone who has this script: each does nothing where there is nothing for it to do
check "clipsend: the watcher only runs with machines to send to" 1 "$(grep -cx 'ConditionPathExists=%h/.config/clipsend/peers' "$W")"
cond=$(sed -n "s/^ExecCondition=\/bin\/sh -c '\(.*\)'$/\1/p" "$ROOT/data/clipsend/clipsend-receive.service")
mkdir -p "$TMP/has.tailscale" "$TMP/no.tailscale"; printf '#!/bin/sh\n' > "$TMP/has.tailscale/tailscale"; chmod 755 "$TMP/has.tailscale/tailscale"
check "clipsend: the receiver runs with Tailscale" 0 "$([ -n "$cond" ] && PATH=$TMP/has.tailscale /bin/sh -c "$cond"; echo $?)"
r=$([ -n "$cond" ] && PATH=$TMP/no.tailscale /bin/sh -c "$cond"; echo $?)
check "clipsend: and is skipped, not failed, without (exit 1 to 254)" yes "$([ "$r" -ge 1 ] && [ "$r" -le 254 ] && echo yes || echo no)"
SD=; for f in /usr/lib/systemd/systemd /lib/systemd/systemd; do [ -x "$f" ] && { SD=$f; break; }; done
# what a user manager would start for <target>, from a HOME and a runtime folder of its own (--test starts nothing, and needs no bus)
starts() { env -i PATH=/usr/bin:/bin HOME="$UH" XDG_CONFIG_HOME="$UH/.config" XDG_RUNTIME_DIR="$UH/run" timeout 20 "$SD" --user --test --unit="$1" 2> /dev/null | tr -d '\0'; }
UH=$TMP/home.manager; mkdir -p "$UH/.config/systemd/user/graphical-session.target.wants" "$UH/run"; chmod 700 "$UH/run"
cp "$W" "$UH/.config/systemd/user/"; ln -s ../clipsend-watch.service "$UH/.config/systemd/user/graphical-session.target.wants/"
if [ -n "$SD" ] && desktop=$(starts graphical-session.target) && grep -q "Action: graphical-session.target -> start" <<< "$desktop"; then
  has "clipsend: systemd starts the watcher with the desktop" "$desktop" "Action: clipsend-watch.service -> start"
  has "clipsend: after it" "$(awk '/ Unit [^ ]*:$/ { mine = / clipsend-watch.service:$/ } mine' <<< "$desktop")" "After: graphical-session.target"
  lacks "clipsend: and not at login" "$(starts default.target)" "Action: clipsend-watch.service"
else ok "clipsend: no systemd user manager to ask here, so what it would start is not checked"; fi
# the owner's units from before that: the watcher's is updated, and what enabled it moves with it
OLDW=$TMP/old-watch.service
printf '%s\n' '[Unit]' 'Description=clipsend: Universal Clipboard, every copy also goes to your online peers' 'After=graphical-session.target' '' \
  '[Service]' 'ExecStart=%h/.local/bin/clipsend --watch' 'Restart=always' 'RestartSec=30' '' '[Install]' 'WantedBy=default.target' > "$OLDW"
for by in owner install.sh; do   # as the owner wrote it, and as an earlier install.sh put it there
  newhome "clip.$by"; U=$HOME/.config/systemd/user/clipsend-watch.service; mkdir -p "$(dirname "$U")"
  if [ "$by" = owner ]; then cp "$OLDW" "$U"; else { echo "# Installed by autark-tools install.sh (commit old)."; cat "$OLDW"; } > "$U"; fi
  was=$(cat "$U")
  mkdir -p "$STUB_LOG/enabled"; : > "$STUB_LOG/enabled/clipsend-watch.service"; : > "$STUB_LOG/systemctl.log"
  has "clipsend: dry-run says the old unit ($by's) would be updated" "$(inst --dry-run)" "update   unit     ~/.config/systemd/user/clipsend-watch.service"
  out=$(inst)
  has "clipsend: the old unit ($by's) is updated, and it says so" "$out" "updated   ~/.config/systemd/user/clipsend-watch.service"
  check "clipsend: it is the repo's now ($by's)" "$(cat "$W")" "$(tail -n +2 "$U")"
  has "clipsend: enabled, it is enabled anew: with the desktop, not at login ($by's)" "$(cat "$STUB_LOG/systemctl.log")" "systemctl --user reenable clipsend-watch.service"
  : > "$STUB_LOG/systemctl.log"
  inst --rollback > /dev/null
  check "clipsend: rollback brings the old unit back ($by's)" "$was" "$(cat "$U")"
  has "clipsend: and enables that one as it was ($by's)" "$(cat "$STUB_LOG/systemctl.log")" "systemctl --user reenable clipsend-watch.service"
  rm -f "$STUB_LOG/enabled/clipsend-watch.service"; : > "$STUB_LOG/systemctl.log"
  out=$(inst)
  lacks "clipsend: a watcher that was not enabled stays so ($by's)" "$(cat "$STUB_LOG/systemctl.log")" "enable clipsend-watch.service"
done
# the owner's copy from before it was in the repository, and a unit they changed
newhome clip2; C=$HOME/.local/bin/clipsend; T=$HOME/.local/share/autark-tools
mkdir -p "$HOME/.local/bin" "$HOME/.config/systemd/user"
# a stand-in for the old script, which the copy of install.sh here is told to know; the real one's sha256 is in install.sh
echo 'old clipsend' > "$C"; chmod 755 "$C"
sed -i "s/^SUPERSEDED=\"/&clipsend:$(sha256sum < "$C" | cut -d' ' -f1) /" "$R/install.sh"
echo 'my unit' > "$HOME/.config/systemd/user/clipsend-watch.service"
has "clipsend: dry-run says it would replace the owner's" "$(inst --dry-run)" "replace  script   ~/.local/bin/clipsend"
out=$(inst); rc=$?
check "clipsend: exits 0 over the owner's copy" 0 "$rc"
has "clipsend: says the owner's copy was replaced, and where it is" "$out" "replaced  ~/.local/bin/clipsend (yours is in ~/.local/share/autark-tools/backup/"
check "clipsend: the owner's copy is in the backup" "old clipsend" "$(cat "$T"/backup/*/bin/clipsend)"
check "clipsend: the script is the repo's now" "$(sha256sum < "$ROOT/data/clipsend/clipsend")" "$(sha256sum < "$C")"
check "clipsend: the owner's unit is kept" "my unit" "$(cat "$HOME/.config/systemd/user/clipsend-watch.service")"
has "clipsend: list counts it" "$(inst --list)" "0 moved aside, 0 pointed at /usr/bin, 1 replaced, 0 new; can be rolled back"
sleep 1
out=$(inst)
has "clipsend: a second install leaves it" "$out" "kept      ~/.local/bin/clipsend (already there)"
inst --rollback > /dev/null
# a later version of ours replaces ours; one the owner changed stays
echo '# next version' >> "$R/data/clipsend/clipsend"; sleep 1
out=$(inst)
has "clipsend: a later version replaces the one a run put there" "$out" "replaced  ~/.local/bin/clipsend"
check "clipsend: with the new one" "$(sha256sum < "$R/data/clipsend/clipsend")" "$(sha256sum < "$C")"
inst --rollback > /dev/null; sleep 1
echo '# my change' >> "$C"; mine=$(sha256sum < "$C")
has "clipsend: dry-run would keep one the owner changed" "$(inst --dry-run)" "keep     script   ~/.local/bin/clipsend"
out=$(inst)
check "clipsend: one the owner changed is left alone" "$mine" "$(sha256sum < "$C")"
has "clipsend: and it says how to get this one" "$out" "kept      ~/.local/bin/clipsend (yours, and not the one here: move it away"
inst --rollback > /dev/null
cp "$ROOT/data/clipsend/clipsend" "$R/data/clipsend/clipsend"; cp "$ROOT/data/clipsend/clipsend" "$C"
check "clipsend: undoing the second install changes nothing" "$(sha256sum < "$ROOT/data/clipsend/clipsend")" "$(sha256sum < "$C")"
inst --rollback > /dev/null
check "clipsend: undoing the first brings the owner's back" "old clipsend" "$(cat "$C")"
check "clipsend: and it can still be run" 755 "$(stat -c %a "$C")"
R=$R0

# ---- a unit an earlier run put there, and nobody changed, is brought up to date ---------------------------------------------------------
R0=$R; mkrepo "$TMP/repo.units"
W=$R/crates/autark-alpha/data/autark-alpha.service
commit() { git -C "$R" -c user.name=t -c user.email=t@t commit -q -am "$1"; }
# a home with the units of the commit before the last one: newer <name> <what the last commit adds to alpha's unit>
newer() {
  git -C "$R" reset -q --hard "$(git -C "$R" rev-list --max-parents=0 HEAD)"
  newhome "unit.$1"; U=$HOME/.config/systemd/user/autark-alpha.service
  inst > /dev/null
  echo "$2" >> "$W"; commit next
  mkdir -p "$STUB_LOG/enabled"; rm -f "$STUB_LOG/enabled/autark-alpha.service"; : > "$STUB_LOG/systemctl.log"
}
newer same '# next version'; was=$(cat "$U"); : > "$STUB_LOG/enabled/autark-alpha.service"
has "unit, untouched: dry-run says it would be updated" "$(inst --dry-run)" "update   unit     ~/.config/systemd/user/autark-alpha.service"
out=$(inst); rc=$?
check "unit, untouched: exits 0" 0 "$rc"
has "unit, untouched: it is updated, and it says so" "$out" "updated   ~/.config/systemd/user/autark-alpha.service"
check "unit, untouched: it is the tree's now" "$(cat "$W")" "$(tail -n +2 "$U")"
has "unit, untouched: and names the new commit" "$(head -n 1 "$U")" "(commit $(git -C "$R" rev-parse HEAD))"
has "unit, untouched: enabled, it is enabled anew" "$(cat "$STUB_LOG/systemctl.log")" "systemctl --user reenable autark-alpha.service"
: > "$STUB_LOG/systemctl.log"
inst --rollback > /dev/null
check "unit, untouched: rollback brings the old one back" "$was" "$(cat "$U")"
has "unit, untouched: and enables that one as it was" "$(cat "$STUB_LOG/systemctl.log")" "systemctl --user reenable autark-alpha.service"
# its header may name the commit in short
newer short '# next version'
sed -i "1s/(commit \([0-9a-f]\{7\}\)[0-9a-f]*)/(commit \1)/" "$U"
has "unit, short commit: it is updated" "$(inst)" "updated   ~/.config/systemd/user/autark-alpha.service"
lacks "unit, short commit: one that was not enabled stays so" "$(cat "$STUB_LOG/systemctl.log")" "enable autark-alpha.service"
# one that differs and is not as a commit had it is kept, and says that it differs
differs="~/.config/systemd/user/autark-alpha.service (yours, and not the one here"
kept_unit() { # <what>
  local was dry out; was=$(cat "$U")
  dry=$(inst --dry-run); out=$(inst)
  has "unit, $1: dry-run says it would be kept, and differs" "$dry" "keep     unit     $differs"
  has "unit, $1: it is kept, and says it differs" "$out" "kept      $differs"
  check "unit, $1: and is as it was" "$was" "$(cat "$U")"
}
newer edited '# next version'; echo '# mine' >> "$U"; kept_unit "a line added"
newer unknown '# next version'; sed -i "1s/(commit [0-9a-f]*)/(commit $(printf '%040d' 0))/" "$U"; kept_unit "an unknown commit"
newer nocommit '# next version'; sed -i "1s/(commit [0-9a-f]*)/(commit unknown)/" "$U"; kept_unit "no commit"
newer owner '# next version'; sed -i 1d "$U"; kept_unit "without our first line"
# built from changes that were never committed: no commit has it
newer dirty '# next version'; rm "$U"; echo '# not committed' >> "$W"; inst > /dev/null; git -C "$R" checkout -q -- .
kept_unit "from uncommitted changes"
# the same as the tree's under an older commit's line: nothing to do
newer current '# next version'; inst > /dev/null; echo '# other' >> "$R/crates/autark-beta/src/main.rs"; commit other
has "unit, as the tree's: it is left" "$(inst)" "kept      ~/.config/systemd/user/autark-alpha.service (already there)"
rm -f "$STUB_LOG/enabled/autark-alpha.service"
R=$R0

# ---- failures leave things as they were ------------------------------------------------------------------------------------------
newhome fail
mkdir -p "$HOME/.local/bin"; echo 'old alpha' > "$HOME/.local/bin/autark-alpha"; chmod +x "$HOME/.local/bin/autark-alpha"
# --enable fails after the files are in place: the run puts everything back by itself
rm -rf "$STUB_LOG/enabled"
out=$(export STUB_ENABLE_FAIL=1; inst --enable); rc=$?
check "failure after the install: install.sh fails" 1 "$rc"
has "failure after the install: rolls back by itself" "$out" "rolling back"
check "failure after the install: the moved copy is back" "old alpha" "$(cat "$HOME/.local/bin/autark-alpha")"
absent "failure after the install: the unit is gone" "$HOME/.config/systemd/user/autark-alpha.service"

# ---- guards --------------------------------------------------------------------------------------------------------------------
out=$(AUTARK_INSTALL_ROOT=$TMP/x rawinst --root-apply "$SHA"); rc=$?
check "an override without AUTARK_INSTALL_TEST is refused" 1 "$rc"
out=$(rawinst --root-apply "$SHA"); rc=$?
check "--root-apply by a user is refused" 1 "$rc"
out=$(inst --enable --list); rc=$?
check "--enable with --list is refused" 1 "$rc"
out=$(inst --bogus); rc=$?
check "an unknown option is refused" 1 "$rc"
out=$(export HOME='/home/with space'; inst --dry-run); rc=$?
check "a HOME with a space is refused" 1 "$rc"

# ---- --root prints one command and runs nothing -----------------------------------------------------------------------------------
newhome root
: > "$STUB_LOG/su.log"; : > "$STUB_LOG/systemctl.log"
out=$(inst --root); rc=$?
check "root: exits 0" 0 "$rc"
check "root: runs nothing as root" "" "$(cat "$STUB_LOG/su.log")"
check "root: and nothing else (no systemctl)" "" "$(cat "$STUB_LOG/systemctl.log")"
check "root: and writes nothing in HOME" "" "$(tree_of "$HOME")"
check "root: exactly one su - -c line" 1 "$(grep -c "^su - -c '" <<< "$out")"
cmd=$(grep "^su - -c '" <<< "$out")
has "root: the command carries the commit sha" "$cmd" "$SHA"
has "root: it runs the owner's git as the owner" "$cmd" "su -s /bin/sh $(id -un) -c"
has "root: it switches git config and replace refs off" "$cmd" "GIT_NO_REPLACE_OBJECTS=1"
has "root: it fscks the bundle" "$cmd" "transfer.fsckObjects=1"
has "root: it hands over to --root-apply" "$cmd" "install.sh --root-apply $SHA"
inner=${cmd#"su - -c '"}; inner=${inner%\'}
check "root: the quoted part holds no single quote" 0 "$(grep -c "'" <<< "$inner")"
bash -n <<< "$inner" && ok "root: the command parses as bash" || bad "root: the command does not parse as bash"
sh -n <<< "$inner" && ok "root: the command parses as sh" || bad "root: the command does not parse as sh"
has "root: the list says which files are replaced or new" "$out" "/usr/libexec/autark/autark-settings-helper"
has "root: the undo is printed" "$out" "su - -c 'sh /var/lib/autark-tools/rollback.sh'"
has "root: says where the build cache is" "$out" "/var/cache/private/autark-tools-build"
has "root: and when to delete it" "$out" "stop trusting a crate or commit"
has "help: says when to delete the build cache too" "$(cd "$R" && ./install.sh --help | tr '\n' ' ' | tr -s ' ')" "stop trusting a crate or commit"
for b in $SHELLUI; do has "root: the file list has /usr/bin/$b" "$out" "  /usr/bin/$b"; done
has "root: it says the UI must be restarted after an upgrade" "$out" "log out and back in"
lacks "root: the file list names nothing in ~/.local/bin" "$(grep -E '^      (new|replace) ' <<< "$out")" ".local"

# ---- the root side, run for real as this user in a temp root ---------------------------------------------------------------------------
RFS=$TMP/rootfs; rm -rf "$RFS"; mkdir -p "$RFS/usr/libexec/autark" "$RFS/usr/lib/systemd/system"
printf 'OLD hw helper' > "$RFS/usr/libexec/autark-hw-helper"; chmod 755 "$RFS/usr/libexec/autark-hw-helper"
printf 'OLD unit' > "$RFS/usr/lib/systemd/system/autark-hw-helper.service"
runroot() { # a --root command, with the real system folders moved into $RFS and the stand-ins for su and systemd-run
  local c i
  c=$(cd "$R" && ./install.sh --root | grep "^su - -c '")
  i=${c#"su - -c '"}; i=${i%\'}
  i=${i//\/var\/lib\/autark-tools/$RFS/var/lib/autark-tools}
  AUTARK_INSTALL_TEST=1 AUTARK_INSTALL_ROOT=$RFS timeout 120 bash -c "$i" 2>&1
}
: > "$STUB_LOG/cargo.log"; : > "$STUB_LOG/systemctl.log"; : > "$STUB_LOG/systemd-run.log"; : > "$STUB_LOG/udevadm.log"
mkdir -p "$RFS/var/cache/private/autark-tools-build/cargo-home"; echo '[build]' > "$RFS/var/cache/private/autark-tools-build/cargo-home/config.toml"
export STUB_VER=7
out=$(runroot); rc=$?
check "root run: exits 0" 0 "$rc"
if [ "$rc" != 0 ]; then echo "$out" | sed 's/^/     | /' | head -n 30; fi
for p in usr/libexec/autark-hw-helper usr/libexec/autark-stats-power usr/libexec/autark/autark-settings-helper \
  usr/lib/systemd/system/autark-hw-helper.service usr/lib/systemd/system/autark-stats-power.service \
  usr/lib/systemd/system/autark-hw-helper-revert.service \
  usr/share/dbus-1/system-services/org.autark.Hardware1.service usr/share/dbus-1/system-services/org.autark.StatsPower1.service \
  usr/share/dbus-1/system.d/org.autark.Hardware1.conf usr/share/dbus-1/system.d/org.autark.StatsPower1.conf \
  usr/share/polkit-1/actions/org.autark.hardware.policy usr/bin/autark-launcher usr/bin/autark-dock usr/bin/autark-notifyd usr/bin/autark-bar \
  usr/libexec/autark-vpn-helper usr/lib/systemd/system/autark-vpn-helper.service usr/share/dbus-1/system-services/org.autark.Vpn1.service \
  usr/share/dbus-1/system.d/org.autark.Vpn1.conf usr/share/polkit-1/actions/org.autark.vpn.policy \
  usr/bin/autark-files-picker usr/share/xdg-desktop-portal/portals/autark.portal usr/lib/systemd/user/autark-files-picker.service \
  usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.autark.service; do
  exists "root run: installed /$p" "$RFS/$p"
done
order=$(grep -nE '(new|replaced) +/usr/(bin/autark-files-picker|lib/systemd/user/autark-files-picker\.service|share/dbus-1/services/org\.freedesktop\.impl\.portal\.desktop\.autark\.service|share/xdg-desktop-portal/portals/autark\.portal)$' <<< "$out" | sed 's#.*/##' | tr '\n' ' ')
check "root run: the file chooser's program goes in before what starts it, the .portal last" \
  "autark-files-picker autark-files-picker.service org.freedesktop.impl.portal.desktop.autark.service autark.portal " "$order"
for b in $SHELLUI; do
  check "root run: /usr/bin/$b is the sandbox's build" "$(printf '\177ELF %s v7' "$b")" "$(cat "$RFS/usr/bin/$b")"
  check "root run: /usr/bin/$b is mode 755" 755 "$(stat -c %a "$RFS/usr/bin/$b")"
  check "root run: /usr/bin/$b is owned by the installing user (root, when it is root)" "$(id -u):$(id -g)" "$(stat -c %u:%g "$RFS/usr/bin/$b")"
done
check "root run: no temp files left in /usr/bin" "" "$(ls -A "$RFS/usr/bin" | grep -E '^\.install\.' || true)"
has "root run: tells the owner to log out and in or restart the four" "$out" "log out and back in"
has "root run: and names them" "$out" "autark-launcher, autark-dock, autark-notifyd and autark-bar"
check "root run: a helper is the sandbox's build" "$(printf '\177ELF autark-settings-helper v7')" "$(cat "$RFS/usr/libexec/autark/autark-settings-helper")"
check "root run: helpers are mode 755" 755 "$(stat -c %a "$RFS/usr/libexec/autark/autark-settings-helper")"
check "root run: data files are mode 644" 644 "$(stat -c %a "$RFS/usr/share/polkit-1/actions/org.autark.hardware.policy")"
check "root run: the unit is the commit's" "$(git -C "$R" show HEAD:crates/autark-hw-helper/data/autark-hw-helper.service)" "$(cat "$RFS/usr/lib/systemd/system/autark-hw-helper.service")"
check "root run: the cleaner's rules are the commit's" "$(git -C "$R" show HEAD:crates/autark-reclaim/data/reclaim.d/00-autark.toml)" "$(cat "$RFS/usr/share/autark/reclaim.d/00-autark.toml" 2> /dev/null)"
check "root run: the cleaner's rules are mode 644" 644 "$(stat -c %a "$RFS/usr/share/autark/reclaim.d/00-autark.toml" 2> /dev/null)"
for p in usr/bin/autark-netpolicy usr/lib/systemd/system/autark-netpolicy.service usr/share/dbus-1/system.d/org.autark.NetPolicy1.conf \
  usr/share/polkit-1/actions/org.autark.netpolicy.policy; do
  exists "root run: netpolicy installed /$p" "$RFS/$p"
done
check "root run: netpolicy is the sandbox's build" "$(printf '\177ELF autark-netpolicy v7')" "$(cat "$RFS/usr/bin/autark-netpolicy")"
absent "root run: netpolicy is installed but not enabled" "$RFS/etc/systemd/system/multi-user.target.wants/autark-netpolicy.service"
absent "root run: fingerprint-sudo is not installed" "$RFS/usr/libexec/autark/autark-fingerprint-sudo"
cl=$(cat "$STUB_LOG/cargo.log")
has "root run: cargo ran --locked, every program but autark-init" "$cl" "cargo build --release --locked --workspace --exclude autark-init"
check "root run: the Wayfire title-bar plugin is the sandbox's build" "$(printf '\177ELF libautark-decor.so v7')" "$(cat "$RFS/usr/lib/wayfire/libautark-decor.so")"
check "root run: the plugin is mode 755" 755 "$(stat -c %a "$RFS/usr/lib/wayfire/libautark-decor.so")"
check "root run: its options file is the commit's" "<wayfire/>" "$(cat "$RFS/usr/share/wayfire/metadata/autark-decor.xml")"
for b in $UBIN; do
  check "root run: /usr/bin/$b is the sandbox's build" "$(printf '\177ELF %s v7' "$b")" "$(cat "$RFS/usr/bin/$b")"
  check "root run: /usr/bin/$b is mode 755" 755 "$(stat -c %a "$RFS/usr/bin/$b")"
done
has "root run: says to run ./install.sh next" "$out" "Then, as yourself: ./install.sh"
for b in autark-hw-helper autark-vpn-helper autark-stats-power autark-settings-helper autark-fingerprint-sudo autark-splash-font autark-init autark-init-test-payload; do
  absent "root run: $b is not put in /usr/bin" "$RFS/usr/bin/$b"
done
has "root run: in the unpacked archive, under the temp state folder" "$cl" "(in $RFS/var/lib/autark-tools/src."
sr=$(cat "$STUB_LOG/systemd-run.log")
for prop in DynamicUser=yes NoNewPrivileges=yes ProtectSystem=strict ProtectHome=yes PrivateTmp=yes CapabilityBoundingSet= StateDirectory=autark-tools-build; do
  has "root run: the sandbox has $prop" "$sr" "--property=$prop"
done
# the build can't eat the machine: it is capped, and runs behind everything else
for prop in MemoryMax=70% MemorySwapMax=0 OOMPolicy=kill Nice=10 IOSchedulingClass=idle CacheDirectory=autark-tools-build; do
  has "root run: the build unit has $prop" "$sr" "--property=$prop"
done
# cargo runs the build scripts it compiles from the cache folder, which systemd mounts noexec for a DynamicUser
has "root run: programs in the cache folder can run" "$sr" "--property=ExecPaths=/var/cache/autark-tools-build "
# past MemoryHigh a build with no swap is only slowed, for good: it must be killed instead
lacks "root run: the build unit is never only throttled" "$sr" "MemoryHigh"
has "root run: cargo's home is in the cache folder too" "$cl" ", home $RFS/var/cache/private/autark-tools-build/cargo-home"
lacks "root run: nothing of cargo's is under /tmp" "$sr" "/tmp/cargo-home"
absent "root run: a config left in cargo's kept home is not obeyed" "$RFS/var/cache/private/autark-tools-build/cargo-home/config.toml"
# cargo's build folder is on disk, not in the sandbox's /tmp (that is memory), and is kept for the next install
has "root run: cargo builds in the cache folder" "$cl" "target $RFS/var/cache/private/autark-tools-build/target)"
lacks "root run: nothing is built under /tmp/target" "$sr" "/tmp/target"
exists "root run: the build folder is kept" "$RFS/var/cache/private/autark-tools-build/target/release"
check "root run: the unpacked source is cleaned up" "" "$(ls -d "$RFS"/var/lib/autark-tools/src.* 2> /dev/null)"
absent "root run: the build output is cleaned up" "$RFS/var/lib/private/autark-tools-build"
RS=$RFS/var/lib/autark-tools
has "root run: installed-root.toml has the commit" "$(cat "$RS/installed-root.toml")" "commit = \"$SHA\""
exists "root run: rollback.sh is left" "$RS/rollback.sh"
check "root run: rollback.sh is mode 700" 700 "$(stat -c %a "$RS/rollback.sh")"
RR=$(ls "$RS/backup")
check "root run: the replaced helper is in the backup" "OLD hw helper" "$(cat "$RS/backup/$RR/files/1")"
has "root run: daemon-reload and D-Bus reload ran" "$(cat "$STUB_LOG/systemctl.log")" "systemctl daemon-reload"
has "root run: " "$(cat "$STUB_LOG/systemctl.log")" "systemctl reload dbus.service"
check "root run: the unit that puts holds back at boot is enabled, and nothing else is" "systemctl enable autark-hw-helper-revert.service" "$(grep enable "$STUB_LOG/systemctl.log")"
lacks "root run: nothing restarted" "$(cat "$STUB_LOG/systemctl.log")" "restart"
KBD=$RFS/usr/lib/udev/rules.d/70-autark-kbd-light.rules
check "root run: the keyboard light's udev rule is the commit's" "$(git -C "$R" show HEAD:crates/autark-hw/data/70-autark-kbd-light.rules)" "$(cat "$KBD" 2> /dev/null)"
check "root run: the udev rule is mode 644" 644 "$(stat -c %a "$KBD" 2> /dev/null)"
PHONE=$RFS/usr/lib/udev/rules.d/70-autark-iphone-charge.rules
check "root run: the iPhone charging udev rule is the commit's" "$(git -C "$R" show HEAD:crates/autark-hw/data/70-autark-iphone-charge.rules)" "$(cat "$PHONE" 2> /dev/null)"
check "root run: the charging rule is mode 644" 644 "$(stat -c %a "$PHONE" 2> /dev/null)"
# the keyboard is built in and cannot be plugged in again, and a phone may already be plugged in: udev is told to look now
check "root run: udev reads the rules, looks at the hidraw devices again and adds a plugged-in iPhone's supply again" \
  "udevadm control --reload"$'\n'"udevadm trigger --subsystem-match=hidraw"$'\n'"udevadm trigger --action=add --subsystem-match=power_supply --sysname-match=apple_mfi_fastcharge*" \
  "$(cat "$STUB_LOG/udevadm.log")"
out=$(cd "$R" && AUTARK_INSTALL_TEST=1 AUTARK_INSTALL_ROOT=$RFS ./install.sh --list)
has "list: shows the root pieces" "$out" "root pieces: commit $SHA"
has "list: and that they match" "$out" "ok       /usr/libexec/autark/autark-settings-helper"
has "list: the shell UI in /usr/bin is listed" "$out" "ok       /usr/bin/autark-launcher"
# the same run again: nothing differs, nothing is backed up
sleep 1
: > "$STUB_LOG/systemctl.log"
out=$(runroot); rc=$?
check "second root run: exits 0" 0 "$rc"
has "second root run: the boot unit is enabled again, in case that failed before" "$(cat "$STUB_LOG/systemctl.log")" "systemctl enable autark-hw-helper-revert.service"
out=$(export STUB_ENABLE_FAIL=1; runroot); rc=$?
check "root run: an enable that fails does not stop it" 0 "$rc"
has "root run: and says the boot unit is not on" "$out" "could not enable autark-hw-helper-revert.service"
has "second root run: files that match are left" "$out" "same     /usr/libexec/autark/autark-settings-helper"
has "second root run: says nothing differs" "$out" "nothing differs"
lacks "second root run: no restart line when nothing was swapped" "$out" "log out and back in"
check "second root run: no new backup folder" 1 "$(ls "$RS/backup" | wc -l)"
# undo the first run: the helper that was there comes back, the new files go
sleep 1
export STUB_VER=8; out=$(runroot); rc=$?
: > "$STUB_LOG/systemctl.log"
# over the kept build folder: the tree is dated anew (git archive dates it with the commit, older than the last build)
check "root run over the kept build folder: exits 0" 0 "$rc"
check "root run over the kept build folder: installs this build, not the last one" "$(printf '\177ELF autark-settings-helper v8')" "$(cat "$RFS/usr/libexec/autark/autark-settings-helper")"
check "root run over the kept build folder: the plugin too" "$(printf '\177ELF libautark-decor.so v8')" "$(cat "$RFS/usr/lib/wayfire/libautark-decor.so")"
: > "$STUB_LOG/udevadm.log"
out=$(AUTARK_INSTALL_TEST=1 sh "$RS/rollback.sh" 2>&1); rc=$?
check "root rollback: exits 0" 0 "$rc"
has "root rollback: names the run" "$out" "rolled back"
check "root rollback: a run that changed no udev rule leaves udev alone" "" "$(cat "$STUB_LOG/udevadm.log")"
check "root rollback.sh (newest run): the v7 helper is back" "$(printf '\177ELF autark-settings-helper v7')" "$(cat "$RFS/usr/libexec/autark/autark-settings-helper")"
echo tampered > "$RFS/usr/lib/systemd/system/autark-stats-power.service"
lacks "root rollback: a unit that was there before the run stays enabled" "$(cat "$STUB_LOG/systemctl.log")" "disable"
: > "$STUB_LOG/udevadm.log"
out=$(AUTARK_INSTALL_TEST=1 sh "$RS/rollback.sh" "$RR" 2>&1); rc=$?
has "root rollback: the boot unit that the run added is disabled" "$(cat "$STUB_LOG/systemctl.log")" "systemctl disable autark-hw-helper-revert.service"
absent "root rollback: and removed" "$RFS/usr/lib/systemd/system/autark-hw-helper-revert.service"
check "root rollback: with the udev rule gone, udev reads the rules and looks at the hidraw devices again" \
  "udevadm control --reload"$'\n'"udevadm trigger --subsystem-match=hidraw" "$(cat "$STUB_LOG/udevadm.log")"
has "root rollback: and says the access already given stays for now" "$out" "lasts until a reboot"
has "root rollback: and that a plugged-in iPhone keeps charging fast for now" "$out" "until it is unplugged"
has "root rollback of the first run: restores" "$out" "restored: /usr/libexec/autark-hw-helper"
has "root rollback of the first run: leaves what changed since" "$out" "left alone (changed since): /usr/lib/systemd/system/autark-stats-power.service"
check "root rollback: and it is still the changed file" "tampered" "$(cat "$RFS/usr/lib/systemd/system/autark-stats-power.service")"
absent "root rollback: installed-root.toml goes with the only run left" "$RS/installed-root.toml"
check "root rollback: the old hw helper is back" "OLD hw helper" "$(cat "$RFS/usr/libexec/autark-hw-helper")"
check "root rollback: the old unit is back" "OLD unit" "$(cat "$RFS/usr/lib/systemd/system/autark-hw-helper.service")"
absent "root rollback: a file that was new is removed" "$RFS/usr/share/polkit-1/actions/org.autark.hardware.policy"
absent "root rollback: and the keyboard light's udev rule" "$RFS/usr/lib/udev/rules.d/70-autark-kbd-light.rules"
absent "root rollback: and the iPhone charging rule" "$RFS/usr/lib/udev/rules.d/70-autark-iphone-charge.rules"
for p in usr/share/xdg-desktop-portal/portals/autark.portal usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.autark.service \
  usr/lib/systemd/user/autark-files-picker.service usr/bin/autark-files-picker; do
  absent "root rollback: the file chooser goes whole: /$p" "$RFS/$p"
done
out=$(AUTARK_INSTALL_TEST=1 sh "$RS/rollback.sh" "$RR" 2>&1); rc=$?
check "root rollback: a run is undone once" 1 "$rc"

# cargo's jobs: min(CPUs, min(MemAvailable, 60% of MemTotal) / 3 GB), at least 1. meminfo "-" is a system where it cannot be read.
jobs_case() { # <cpus> <MemAvailable kB | -> <jobs> <what> [MemTotal kB]
  rm -rf "$RFS"; mkdir -p "$RFS/proc"
  [ "$2" = - ] || printf 'MemTotal:       %s kB\nMemFree:        1 kB\nMemAvailable:   %s kB\n' "${5:-99999999}" "$2" > "$RFS/proc/meminfo"
  : > "$STUB_LOG/cargo.log"; : > "$STUB_LOG/systemd-run.log"
  out=$(export STUB_NPROC=$1; runroot); rc=$?
  check "jobs ($4): the root run exits 0" 0 "$rc"
  has "jobs ($4): cargo gets $3" "$(cat "$STUB_LOG/cargo.log")" ", jobs $3"
  has "jobs ($4): the systemd-run line sets it" "$(cat "$STUB_LOG/systemd-run.log")" "--setenv=CARGO_BUILD_JOBS=$3 "
  has "jobs ($4): and it is printed" "$out" "building with CARGO_BUILD_JOBS=$3"
}
RFS=$TMP/rootfs-jobs
jobs_case 12 12421428 3 "memory is the limit"
jobs_case 12 9437184 3 "exactly 9 GB"
jobs_case 12 9437183 2 "just under 9 GB"
jobs_case 4 67108864 4 "CPUs are the limit"
jobs_case 12 2097152 1 "less than 3 GB"
jobs_case 12 - 1 "no meminfo"
jobs_case 12 23000000 4 "60% of a 23 GB laptop is the limit" 24297940
jobs_case 12 23000000 3 "60% of the machine is exactly 9 GB" 15728640
jobs_case 12 23000000 2 "60% of the machine is just under 9 GB" 15728630

# /usr/bin: a copy that a user could write is replaced even when its bytes match, an old build is backed up and comes back on rollback
RFS=$TMP/rootfs2; rm -rf "$RFS"; mkdir -p "$RFS/usr/bin"
RS=$RFS/var/lib/autark-tools
printf 'OLD launcher' > "$RFS/usr/bin/autark-launcher"; chmod 777 "$RFS/usr/bin/autark-launcher"
out=$(runroot); rc=$?
check "root run (old launcher): exits 0" 0 "$rc"
check "root run (old launcher): the user-writable old build is replaced" "$(printf '\177ELF autark-launcher v8')" "$(cat "$RFS/usr/bin/autark-launcher")"
check "root run (old launcher): and is mode 755" 755 "$(stat -c %a "$RFS/usr/bin/autark-launcher")"
has "root run (old launcher): says it replaced it" "$out" "replaced /usr/bin/autark-launcher"
RR=$(ls "$RS/backup")
check "root run (old launcher): the old build is in the backup" "OLD launcher" "$(cat "$RS/backup/$RR"/files/*)"
out=$(AUTARK_INSTALL_TEST=1 sh "$RS/rollback.sh" 2>&1); rc=$?
check "root rollback (old launcher): exits 0" 0 "$rc"
has "root rollback (old launcher): restores it" "$out" "restored: /usr/bin/autark-launcher"
check "root rollback (old launcher): the OLD launcher is back" "OLD launcher" "$(cat "$RFS/usr/bin/autark-launcher")"
check "root rollback (old launcher): with its old mode" 777 "$(stat -c %a "$RFS/usr/bin/autark-launcher")"
absent "root rollback (old launcher): the other UI files that were new are gone" "$RFS/usr/bin/autark-bar"
sleep 1
out=$(runroot); rc=$?
check "root run (after the rollback): exits 0" 0 "$rc"
check "root run (after the rollback): the launcher is the new build again" 755 "$(stat -c %a "$RFS/usr/bin/autark-launcher")"

# B1: same bytes, but the mode is wrong, in each way: the state is compared as a whole
for m in 775 700 4755 0644; do
  chmod "$m" "$RFS/usr/bin/autark-bar"
  sleep 1
  out=$(runroot); rc=$?
  check "root run (bar at $m, same bytes): exits 0" 0 "$rc"
  check "root run (bar at $m, same bytes): the mode is put right" 755 "$(stat -c %a "$RFS/usr/bin/autark-bar")"
  has "root run (bar at $m, same bytes): and the swap is announced" "$out" "replaced /usr/bin/autark-bar"
  has "root run (bar at $m, same bytes): with the restart line" "$out" "log out and back in"
  lacks "root run (bar at $m, same bytes): the others are left" "$out" "replaced /usr/bin/autark-dock"
done
sleep 1
out=$(runroot)
has "root run (all as root wants): the bar is the same" "$out" "same     /usr/bin/autark-bar"
# S1: undoing such a fix-up keeps root's file and says what the old one was
chmod 700 "$RFS/usr/bin/autark-bar"; sleep 1; out=$(runroot)
out=$(AUTARK_INSTALL_TEST=1 sh "$RS/rollback.sh" 2>&1); rc=$?
check "root rollback of a mode fix-up: exits 0" 0 "$rc"
has "root rollback of a mode fix-up: says it kept root's file and the old mode" "$out" "kept root's file, not restored (same bytes as before; the old one had mode 700, owner $(id -u):$(id -g)): /usr/bin/autark-bar"
lacks "root rollback of a mode fix-up: does not claim it is as before" "$out" "already as before: /usr/bin/autark-bar"
check "root rollback of a mode fix-up: the bar stays root's 755 file" 755 "$(stat -c %a "$RFS/usr/bin/autark-bar")"

# B2: a link is never read through; it is replaced (a dangling one too), and a path that is no file stops the run without hanging
cp -p "$RFS/usr/bin/autark-dock" "$RFS/usr/bin/.dock-real"; rm -f "$RFS/usr/bin/autark-dock"; ln -s .dock-real "$RFS/usr/bin/autark-dock"
sleep 1
out=$(runroot); rc=$?
check "root run (a link in /usr/bin): exits 0" 0 "$rc"
check "root run (a link in /usr/bin): the link is replaced by a file" "file" "$([ -L "$RFS/usr/bin/autark-dock" ] && echo link || echo file)"
rm -f "$RFS/usr/bin/autark-dock"; ln -s /nonexistent/target "$RFS/usr/bin/autark-dock"
sleep 1
out=$(runroot); rc=$?
check "root run (a dangling link in /usr/bin): exits 0" 0 "$rc"
if [ "$rc" != 0 ]; then echo "$out" | sed 's/^/     | /' | head -n 10; fi
check "root run (a dangling link in /usr/bin): replaced by a file" "file" "$([ -L "$RFS/usr/bin/autark-dock" ] && echo link || echo file)"
check "root run (a dangling link in /usr/bin): with the new build" "$(printf '\177ELF autark-dock v8')" "$(cat "$RFS/usr/bin/autark-dock")"
rm -f "$RFS/usr/bin/autark-notifyd"; mkfifo "$RFS/usr/bin/autark-notifyd"
sleep 1
out=$(runroot); rc=$?
check "root run (a FIFO in /usr/bin): stops, and does not hang" 1 "$rc"
has "root run (a FIFO in /usr/bin): says why" "$out" "/usr/bin/autark-notifyd is not a regular file or a link"
check "root run (a FIFO in /usr/bin): the FIFO is untouched" "yes" "$([ -p "$RFS/usr/bin/autark-notifyd" ] && echo yes || echo no)"
# the run that stopped left rollback.sh and a manifest: it can be undone
exists "root run (stopped): rollback.sh was already written" "$RS/rollback.sh"
out=$(AUTARK_INSTALL_TEST=1 timeout 60 sh "$RS/rollback.sh" 2>&1); rc=$?
check "root rollback of the stopped run: exits 0, without hanging" 0 "$rc"
check "root rollback of the stopped run: the FIFO is still there" "yes" "$([ -p "$RFS/usr/bin/autark-notifyd" ] && echo yes || echo no)"
rm -f "$RFS/usr/bin/autark-notifyd"
RFS=$TMP/rootfs

# the bootstrap refuses what it should
corrupt() { # an archive/bundle problem the command must stop on
  runroot
}
cmdfile=$TMP/cmd; (cd "$R" && ./install.sh --root | grep "^su - -c '") > "$cmdfile"
c=$(cat "$cmdfile"); i=${c#"su - -c '"}; i=${i%\'}; i=${i//\/var\/lib\/autark-tools/$RFS/var/lib/autark-tools}
other=$(printf '%040d' 1)
bad_i=${i//$SHA/$other}
out=$(AUTARK_INSTALL_TEST=1 AUTARK_INSTALL_ROOT=$RFS bash -c "$bad_i" 2>&1); rc=$?
check "root bootstrap: a sha that is not HEAD is refused" 1 "$rc"
has "root bootstrap: and says to run --root again" "$out" "run install.sh --root again"
# a tree with .cargo, with a link
R_SAVE=$R
R2=$TMP/repo-cargo; mkrepo "$R2"; mkdir -p "$R2/.cargo"; echo '[build]' > "$R2/.cargo/config.toml"
git -C "$R2" add -A; git -C "$R2" -c user.name=t -c user.email=t@t commit -q -m cargo
R=$R2
out=$(runroot); rc=$?
check "root run: a .cargo folder in the archive is refused" 1 "$rc"
has "root run: and says why" "$out" "has .cargo/ or rust-toolchain"
R3=$TMP/repo-link; mkrepo "$R3"; ln -s /etc/passwd "$R3/crates/autark-alpha/data/link"
git -C "$R3" add -A; git -C "$R3" -c user.name=t -c user.email=t@t commit -q -m link
R=$R3
out=$(runroot); rc=$?
check "root run: a link in the archive is refused" 1 "$rc"
has "root run: and says so" "$out" "holds a link"
R=$R_SAVE
out=$(export STUB_SKIP=autark-beta; runroot); rc=$?
check "root run: a program this build did not make is not taken from the last one" 1 "$rc"
has "root run: and nothing is installed" "$out" "nothing was installed"
out=$(export STUB_SANDBOX_FAIL=1; runroot); rc=$?
check "root run: a failed sandbox build installs nothing" 1 "$rc"
has "root run: and says so" "$out" "nothing was installed"
why=$(grep 'nothing was installed' <<< "$out")
has "root run: the failure names memory" "$why" "out of memory"
has "root run: and how many jobs ran" "$why" "cargo job(s)"

# ---- this repository --------------------------------------------------------------------------------------------------------------
newhome real
out=$(cd "$ROOT" && ./install.sh --dry-run 2>&1); rc=$?
check "this repo: --dry-run exits 0" 0 "$rc"
check "this repo: --dry-run changes nothing" "" "$(tree_of "$HOME")"
lacks "this repo: autark-init is not a binary to install" "$(grep -E '^  (new|replace) ' <<< "$out")" "autark-init"
for b in autark-hw-helper autark-vpn-helper autark-stats-power autark-settings-helper autark-fingerprint-sudo autark-netpolicy; do
  lacks "this repo: $b stays out of ~/.local/bin" "$(grep -E '^  (new|replace) ' <<< "$out")" " $b"
done
has "this repo: a known binary is planned" "$out" " autark-files"
has "this repo: the automations daemon is a user unit" "$out" "~/.config/systemd/user/autark-automations.service"
has "this repo: the font is planned for the user" "$out" "~/.local/share/fonts/autark/Figtree-Variable.ttf"
has "this repo: its licence is planned too" "$out" "~/.local/share/fonts/autark/OFL.txt"
lacks "this repo: the font README is not planned" "$out" "fonts/autark/README.md"
recorded=$(grep -o '`[0-9a-f]\{64\}`' "$ROOT/data/fonts/README.md" | tr -d '`')
check "this repo: the font's sha256 is the one data/fonts/README records" "$(sed -n 1p <<< "$recorded")" "$(sha256sum < "$ROOT/data/fonts/Figtree-Variable.ttf" | cut -d' ' -f1)"
check "this repo: the licence's sha256 is the one data/fonts/README records" "$(sed -n 2p <<< "$recorded")" "$(sha256sum < "$ROOT/data/fonts/OFL.txt" | cut -d' ' -f1)"
has "this repo: the manor service is a program to install" "$(grep -v org.autark <<< "$out")" " autark-manor"
has "this repo: and D-Bus starts it" "$out" "~/.local/share/dbus-1/services/org.autark.Manor1.service"
for b in autark-launcher autark-dock autark-notifyd autark-bar; do
  lacks "this repo: $b stays out of ~/.local/bin (root installs it in /usr/bin)" "$(grep -E '^  (new|replace) ' <<< "$out")" " $b"
  has "this repo: $b is listed as coming from /usr/bin" "$out" "/usr/bin  $b"
done
# every file under crates/*/data is planned for the user, is on the root list, or is a known config/example/script
planned=$(grep -E '^  (install|keep) ' <<< "$out" | awk '{ n = split($3, p, "/"); print p[n] }' | sort -u)
unclassified=
for f in "$ROOT"/crates/*/data/*; do
  [ -f "$f" ] || continue
  base=$(basename "$f")
  grep -qx -- "$base" <<< "$planned" && continue
  # built into its crate's binary (include_str!/include_bytes! of ../data/<it>): nothing to install
  grep -rqsF -e "include_str!(\"../data/$base\")" -e "include_bytes!(\"../data/$base\")" "$(dirname "$(dirname "$f")")/src" && continue
  case $base in
    autark-hw-helper.service | autark-stats-power.service | org.autark.Hardware1.service | org.autark.StatsPower1.service | org.autark.Hardware1.conf \
      | org.autark.StatsPower1.conf | org.autark.hardware.policy | autark-vpn-helper.service | org.autark.Vpn1.service \
      | org.autark.Vpn1.conf | org.autark.vpn.policy) continue ;;                    # --root installs these
    autark-netpolicy.service | org.autark.NetPolicy1.conf | org.autark.netpolicy.policy | autark-app.nft) continue ;;   # netpolicy: --root (not enabled)
    autark-files-picker.service | org.freedesktop.impl.portal.desktop.autark.service) continue ;;   # the file chooser: --root, with its .portal
    70-autark-kbd-light.rules | 70-autark-iphone-charge.rules) continue ;;           # the udev rules: --root
    install-helper.sh) continue ;;                                                   # run by hand, as root
  esac
  unclassified+=" $base"
done
check "this repo: every data file is installed, on the root list, or a known config" "" "$unclassified"
# the keyboard light's udev rule: one line, for that one USB device, numbered before 73-seat-late.rules, which is what acts on uaccess
check "this repo: the udev rule lets the seat's user reach the MS-1565 and nothing else" \
  'SUBSYSTEM=="hidraw", ATTRS{idVendor}=="1462", ATTRS{idProduct}=="1601", TAG+="uaccess"' \
  "$(grep -hv -e '^#' -e '^$' "$ROOT"/crates/autark-hw/data/70-autark-kbd-light.rules 2> /dev/null)"
check "this repo: the udev rule starts an iPhone on fast charging, and does nothing else" \
  'SUBSYSTEM=="power_supply", KERNEL=="apple_mfi_fastcharge*", ACTION=="add", ATTR{charge_type}="Fast"' \
  "$(grep -hv -e '^#' -e '^$' "$ROOT"/crates/autark-hw/data/70-autark-iphone-charge.rules 2> /dev/null)"
# what is planned for the user must not look like something root runs
bad_units=
for f in "$ROOT"/crates/*/data/*.service "$ROOT"/crates/*/data/*.timer; do
  [ -f "$f" ] || continue
  grep -qx -- "$(basename "$f")" <<< "$planned" || continue
  if grep -qE '^User=root|/usr/libexec/|^BusName=|^Type=dbus' "$f"; then bad_units+=" $(basename "$f")"; fi
done
# the file chooser's names agree: the .portal's bus name is the one D-Bus starts and the unit owns, and the program runs from /usr/bin
fc=$ROOT/crates/autark-files/data; name=$(sed -n 's/^DBusName=//p' "$ROOT/data/autark.portal")
check "this repo: the D-Bus file starts the .portal's name" "$name" "$(sed -n 's/^Name=//p' "$fc/$name.service")"
check "this repo: the unit owns it" "$name" "$(sed -n 's/^BusName=//p' "$fc/autark-files-picker.service")"
has "this repo: the unit never kills a dialog that is still open" "$(cat "$fc/autark-files-picker.service")" "TimeoutStopSec=infinity"
check "this repo: the D-Bus file names the unit" autark-files-picker.service "$(sed -n 's/^SystemdService=//p' "$fc/$name.service")"
has "this repo: and the program serves it" "$(cat "$ROOT/crates/autark-files/src/picker/service.rs")" "\"$name\""
has "this repo: the .desktop file is named for the dialogs' app id" "$(cat "$ROOT/crates/autark-files/src/picker/service.rs")" "\"org.autark.FilePicker\""
check "this repo: no root unit is planned for the user's folders" "" "$bad_units"
has "this repo: clipsend is planned for the user" "$out" "~/.local/bin/clipsend"

echo
if [ "$fail" = 0 ]; then echo "all passed"; else echo "FAILED"; fi
exit "$fail"
