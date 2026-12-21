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
echo "cargo $* (in $(pwd), target ${CARGO_TARGET_DIR:-./target})" >> "$STUB_LOG/cargo.log"
[ -z "${STUB_CARGO_FAIL:-}" ] || { echo "error: could not compile" >&2; exit 101; }
bins=()
args=("$@")
for ((i = 0; i < ${#args[@]}; i++)); do [ "${args[i]}" = --bin ] && bins+=("${args[i + 1]}"); done
[ ${#bins[@]} -gt 0 ] || read -r -a bins <<< "$STUB_BINS"
out=${CARGO_TARGET_DIR:-./target}/release; mkdir -p "$out"
for b in "${bins[@]}"; do
  [ "$b" = "${STUB_SKIP:-}" ] && continue
  printf '\177ELF %s v%s\n' "$b" "${STUB_VER:-1}" > "$out/$b"; chmod +x "$out/$b"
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
else exit 0; fi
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
wd=.
while [ $# -gt 0 ]; do
  case $1 in
    --property=WorkingDirectory=*) wd=${1#--property=WorkingDirectory=}; shift ;;
    --setenv=PATH=* | --setenv=HOME=*) shift ;;   # the stand-ins live on the caller's PATH
    --setenv=*) export "${1#--setenv=}"; shift ;;
    -*) shift ;;
    *) break ;;
  esac
done
export CARGO_TARGET_DIR=$STUB_LOG/sandbox-target CARGO_HOME=$STUB_LOG/sandbox-cargo STATE_DIRECTORY=$AUTARK_INSTALL_ROOT/var/lib/private/autark-tools-build
mkdir -p "$STATE_DIRECTORY"
cd "$wd" && "$@"
EOS
cat > "$S/su" << 'EOS'
#!/bin/bash
# su - -c CMD  (root: never called by the tests but for logging) and  su -s SHELL USER -c CMD  (the owner's bundle)
echo "su $*" >> "$STUB_LOG/su.log"
if [ "$1" = -s ]; then exec bash -c "$5"; fi
exit 0
EOS
chmod +x "$S"/*
export STUB_LOG=$TMP/log; mkdir -p "$STUB_LOG"
export PATH=$S:$PATH
unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_STATE_HOME XDG_CACHE_HOME CARGO_TARGET_DIR AUTARK_INSTALL_ROOT AUTARK_INSTALL_TEST
export STUB_BINS="autark-launcher autark-dock autark-notifyd autark-bar autark-alpha autark-beta autark-beta-helper autark-stats autark-stats-power autark-settings autark-settings-helper autark-fingerprint-sudo autark-hw-helper autark-vpn-helper autark-splash-font autark-netpolicy"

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
  mkcrate autark-alpha; mkcrate autark-beta autark-beta-helper; mkcrate autark-init autark-init-test-payload
  mkcrate autark-hw-helper; mkcrate autark-vpn-helper; mkcrate autark-stats autark-stats-power; mkcrate autark-settings autark-settings-helper autark-fingerprint-sudo
  mkcrate autark-splash-font; mkcrate autark-netpolicy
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
  echo /target > "$R/.gitignore"
  git -C "$R" init -q -b main
  git -C "$R" add -A
  git -C "$R" -c user.name=t -c user.email=t@t commit -q -m "fixture"
}
newhome() { H=$TMP/home.$1; rm -rf "$H"; mkdir -p "$H"; export HOME=$H; }
# inst runs install.sh against a made-up root (FAKEROOT) whose /usr/bin holds the four shell UI files as the Gate wants them, so the
# result does not depend on this machine's /usr/bin. rawinst runs it with no override at all.
FAKEROOT=$TMP/fakeroot
inst() { (cd "$R" && env AUTARK_INSTALL_TEST=1 AUTARK_INSTALL_ROOT="$FAKEROOT" ./install.sh "$@" 2>&1); }
rawinst() { (cd "$R" && ./install.sh "$@" 2>&1); }
mkfakeroot() { # dir: /usr/bin with the four, root's (this user's, in a test) and 0755
  local b; mkdir -p "$1/usr/bin"
  for b in autark-launcher autark-dock autark-notifyd autark-bar; do printf 'system %s\n' "$b" > "$1/usr/bin/$b"; chmod 755 "$1/usr/bin/$b"; done
}
mkfakeroot "$FAKEROOT"
tree_of() { (cd "$1" && find . -mindepth 1 | sort); }

mkrepo "$TMP/repo"
SHA=$(git -C "$R" rev-parse HEAD)
UBIN="autark-alpha autark-beta autark-beta-helper autark-settings autark-stats"
SHELLUI="autark-launcher autark-dock autark-notifyd autark-bar"
NOTBIN="$SHELLUI autark-init autark-init-test-payload autark-hw-helper autark-vpn-helper autark-stats-power autark-settings-helper autark-fingerprint-sudo autark-splash-font autark-netpolicy"

# ---- --dry-run changes nothing ---------------------------------------------------------------------------------------------------
newhome dry
: > "$STUB_LOG/cargo.log"
out=$(inst --dry-run); rc=$?
check "dry-run: exits 0" 0 "$rc"
check "dry-run: HOME stays empty" "" "$(tree_of "$HOME")"
check "dry-run: no cargo ran" "" "$(cat "$STUB_LOG/cargo.log")"
absent "dry-run: no target folder" "$R/target"
has "dry-run: names the commit" "$out" "$SHA"
has "dry-run: says it builds without autark-init" "$out" "cargo build --release --locked --workspace --exclude autark-init"
for b in $UBIN; do has "dry-run: lists $b" "$out" "new      $b"; done
for b in $NOTBIN; do lacks "dry-run: does not list $b as installed" "$(grep -E '^  (new|replace) ' <<< "$out")" " $b"; done
has "dry-run: a unit would be installed" "$out" "install  unit     ~/.config/systemd/user/autark-alpha.service"
has "dry-run: a session D-Bus file would be installed" "$out" "install  dbus     ~/.local/share/dbus-1/services/org.autark.Alpha1.service"
lacks "dry-run: root units are not planned for the user" "$out" "autark-hw-helper.service"
lacks "dry-run: Hardware1 activation is not planned for the user" "$out" "org.autark.Hardware1"
lacks "dry-run: the vpn helper's unit is not planned for the user" "$out" "autark-vpn-helper.service"
lacks "dry-run: Vpn1 activation is not planned for the user" "$out" "org.autark.Vpn1"
lacks "dry-run: netpolicy unit is not planned for the user" "$out" "autark-netpolicy.service"
lacks "dry-run: configs are not planned" "$out" "00-example.toml"
for b in $SHELLUI; do has "dry-run: $b comes from /usr/bin, not ~/.local/bin" "$out" "/usr/bin  $b"; done
has "dry-run: says --root installs them" "$out" "install.sh --root"
has "dry-run: says nothing is enabled" "$out" "enable   nothing (--enable would enable: autark-alpha.service autark-alpha.timer"
has "dry-run: points at --root" "$out" "./install.sh --root"

# ---- the first install -----------------------------------------------------------------------------------------------------------
newhome one
mkdir -p "$HOME/.config/autark" "$HOME/.config/wayfire" "$HOME/.config/systemd/user" "$HOME/.local/bin"
echo 'mine = 1' > "$HOME/.config/autark/bar.toml"; echo 'ai = true' > "$HOME/.config/autark/ai.toml"; echo 'plugins = x' > "$HOME/.config/wayfire.ini"
echo 'old beta' > "$HOME/.local/bin/autark-beta"; chmod +x "$HOME/.local/bin/autark-beta"
echo 'my backup' > "$HOME/.local/bin/autark-beta.bak-before-thing"
printf '[Service]\nExecStart=/my/own/beta\n' > "$HOME/.config/systemd/user/autark-beta.service"
echo 'someone else' > "$HOME/.local/bin/autark-kith"
echo 'dev launcher' > "$HOME/.local/bin/autark-launcher"; chmod +x "$HOME/.local/bin/autark-launcher"
echo 'dev bar' > "$HOME/.local/bin/autark-bar"; chmod +x "$HOME/.local/bin/autark-bar"
cfg_before=$(cd "$HOME" && find .config -type f | sort | xargs sha256sum)
beta_unit_before=$(sha256sum < "$HOME/.config/systemd/user/autark-beta.service")
: > "$STUB_LOG/cargo.log"; : > "$STUB_LOG/systemctl.log"
export STUB_VER=1
out=$(inst); rc=$?
check "install: exits 0" 0 "$rc"
has "install: cargo built the workspace without autark-init, locked, in the checkout" "$(cat "$STUB_LOG/cargo.log")" "cargo build --release --locked --workspace --exclude autark-init (in $R, target"
for b in $UBIN; do
  [ -x "$HOME/.local/bin/$b" ] && ok "install: $b is installed and executable" || bad "install: $b missing"
done
check "install: the new binary replaced the old one" "$(printf '\177ELF autark-beta v1')" "$(cat "$HOME/.local/bin/autark-beta")"
for b in $NOTBIN; do absent "install: $b is not installed" "$HOME/.local/bin/$b"; done
for b in $SHELLUI; do absent "install: $b is not in ~/.local/bin (PATH finds /usr/bin)" "$HOME/.local/bin/$b"; done
has "install: says it moved the launcher copy aside" "$out" "moved     autark-launcher"
has "install: the note says why" "$out" "/usr/bin/autark-launcher"
lacks "install: nothing is said about a dock copy that was never there" "$out" "moved     autark-dock"
check "install: the moved launcher is in the backup" "dev launcher" "$(cat "$HOME/.local/share/autark-tools/backup"/*/bin/autark-launcher)"
has "install: the unit's ExecStart for a shell UI stays at /usr/bin" "$(cat "$HOME/.config/systemd/user/autark-shellui.service")" "ExecStart=/usr/bin/autark-bar --daemon"
check "install: someone else's binary is untouched" "someone else" "$(cat "$HOME/.local/bin/autark-kith")"
check "install: a .bak file of the owner's is untouched" "my backup" "$(cat "$HOME/.local/bin/autark-beta.bak-before-thing")"
cfg_after=$(cd "$HOME" && find .config -type f ! -path '.config/systemd/*' | sort | xargs sha256sum)
check "install: the owner's config files are byte-identical" "$(grep -v systemd <<< "$cfg_before")" "$cfg_after"
check "install: the owner's own unit is not overwritten" "$beta_unit_before" "$(sha256sum < "$HOME/.config/systemd/user/autark-beta.service")"
has "install: says the existing unit was kept" "$out" "kept      ~/.config/systemd/user/autark-beta.service"
u=$HOME/.config/systemd/user/autark-alpha.service
exists "install: the user unit is installed" "$u"
has "install: the unit's ExecStart points at ~/.local/bin" "$(cat "$u")" "ExecStart=$HOME/.local/bin/autark-alpha"
lacks "install: the unit no longer names /usr/bin" "$(cat "$u")" "/usr/bin/"
d=$HOME/.local/share/dbus-1/services/org.autark.Alpha1.service
has "install: the session D-Bus file's Exec points at ~/.local/bin" "$(cat "$d")" "Exec=$HOME/.local/bin/autark-alpha daemon"
exists "install: the timer is installed" "$HOME/.config/systemd/user/autark-alpha.timer"
exists "install: the .desktop file is installed" "$HOME/.local/share/applications/autark-alpha.desktop"
has "install: the .desktop file is verbatim" "$(cat "$HOME/.local/share/applications/autark-alpha.desktop")" "Exec=autark-alpha"
exists "install: the icon is installed" "$HOME/.local/share/icons/hicolor/scalable/apps/autark-alpha.svg"
for f in autark-hw-helper.service autark-vpn-helper.service autark-stats-power.service autark-netpolicy.service; do absent "install: $f is not a user unit" "$HOME/.config/systemd/user/$f"; done
for f in org.autark.Hardware1.service org.autark.Vpn1.service org.autark.StatsPower1.service; do absent "install: $f is not a session D-Bus file" "$HOME/.local/share/dbus-1/services/$f"; done
absent "install: the example config is not installed" "$HOME/.config/autark/reclaim.d"
check "install: daemon-reload ran" "systemctl --user daemon-reload" "$(grep -c . "$STUB_LOG/systemctl.log" > /dev/null; cat "$STUB_LOG/systemctl.log")"
lacks "install: nothing was enabled" "$(cat "$STUB_LOG/systemctl.log")" " enable"
T=$HOME/.local/share/autark-tools
has "installed.toml holds the commit sha" "$(cat "$T/installed.toml")" "commit = \"$SHA\""
has "installed.toml lists a binary with its sha256" "$(cat "$T/installed.toml")" "{ name = \"autark-alpha\", sha256 = \"$(sha256sum < "$HOME/.local/bin/autark-alpha" | cut -d' ' -f1)\" }"
RUN1=$(ls "$T/backup")
check "install: one backup folder" 1 "$(wc -l <<< "$RUN1")"
check "install: the old binary is in the backup" "old beta" "$(cat "$T/backup/$RUN1/bin/autark-beta")"
has "install: the manifest says what was backed up and what is new" "$(cat "$T/backup/$RUN1/manifest")" "bin	autark-beta	"
has "install: the manifest has the commit" "$(cat "$T/backup/$RUN1/manifest")" "commit	$SHA"
check "install: no temp files are left in ~/.local/bin" "" "$(ls -A "$HOME/.local/bin" | grep -E '\.(new|rb)\.' || true)"

# ---- --list --------------------------------------------------------------------------------------------------------------------
out=$(inst --list)
has "list: the commit" "$out" "commit $SHA"
has "list: a binary is still the installed build" "$out" "ok       autark-alpha"
has "list: counts" "$out" "5 in all: 5 still the installed build, 0 changed since, 0 missing"
has "list: the backup is offered" "$out" "$RUN1  1 replaced, 4 new; can be rolled back"
has "list: root pieces are not installed yet" "$out" "root pieces: not installed"

# ---- a second install, a newer build ---------------------------------------------------------------------------------------------
sleep 1
export STUB_VER=2
out=$(inst); rc=$?
check "second install: exits 0" 0 "$rc"
check "second install: binaries are the new build" "$(printf '\177ELF autark-alpha v2')" "$(cat "$HOME/.local/bin/autark-alpha")"
RUN2=$(ls "$T/backup" | sort | tail -n 1)
check "second install: a second backup folder" 2 "$(ls "$T/backup" | wc -l)"
check "second install: the v1 binary is in the backup" "$(printf '\177ELF autark-alpha v1')" "$(cat "$T/backup/$RUN2/bin/autark-alpha")"
has "second install: units that are there are kept" "$out" "kept      ~/.config/systemd/user/autark-alpha.service"
# a run that changes nothing leaves no replaced binaries to back up
sleep 1
out=$(inst)
has "third install (same build): says same" "$out" "same      autark-alpha"
RUN3=$(ls "$T/backup" | sort | tail -n 1)
check "third install: nothing in its backup" "" "$(ls -A "$T/backup/$RUN3/bin")"

# ---- --rollback ----------------------------------------------------------------------------------------------------------------
out=$(inst --rollback --dry-run)
has "rollback --dry-run: says it would do nothing yet" "$out" "nothing is changed"
check "rollback --dry-run: the binary is untouched" "$(printf '\177ELF autark-alpha v2')" "$(cat "$HOME/.local/bin/autark-alpha")"
out=$(inst --rollback); rc=$?
check "rollback of the no-change run: exits 0" 0 "$rc"
has "rollback of the no-change run: names the run" "$out" "rolled back $RUN3"
check "rollback of the no-change run: v2 is still there" "$(printf '\177ELF autark-alpha v2')" "$(cat "$HOME/.local/bin/autark-alpha")"
out=$(inst --rollback); rc=$?
check "rollback (default: newest not rolled back): exits 0" 0 "$rc"
has "rollback: it picks the second run" "$out" "rolled back $RUN2"
check "rollback: the v1 binaries are back" "$(printf '\177ELF autark-alpha v1')" "$(cat "$HOME/.local/bin/autark-alpha")"
out=$(inst --rollback "$RUN2"); rc=$?
check "rollback: a run cannot be rolled back twice" 1 "$rc"
has "rollback: and says so" "$out" "already rolled back"
# the owner edits a binary after the first install: rolling the first install back leaves it alone
echo 'edited by the owner' > "$HOME/.local/bin/autark-stats"
out=$(inst --rollback "$RUN1"); rc=$?
check "rollback of the first run: exits 0" 0 "$rc"
check "rollback: the replaced binary is the owner's old one" "old beta" "$(cat "$HOME/.local/bin/autark-beta")"
check "rollback: the moved launcher is back in ~/.local/bin" "dev launcher" "$(cat "$HOME/.local/bin/autark-launcher")"
check "rollback: and the moved bar" "dev bar" "$(cat "$HOME/.local/bin/autark-bar")"
absent "rollback: a binary that was new is removed" "$HOME/.local/bin/autark-alpha"
check "rollback: a binary the owner changed since is left alone" "edited by the owner" "$(cat "$HOME/.local/bin/autark-stats")"
has "rollback: and says so" "$out" "left alone (changed since): autark-stats"
absent "rollback: the unit it created is removed" "$HOME/.config/systemd/user/autark-alpha.service"
absent "rollback: the D-Bus file it created is removed" "$HOME/.local/share/dbus-1/services/org.autark.Alpha1.service"
absent "rollback: the .desktop file it created is removed" "$HOME/.local/share/applications/autark-alpha.desktop"
check "rollback: the owner's unit is still the owner's" "$beta_unit_before" "$(sha256sum < "$HOME/.config/systemd/user/autark-beta.service")"
check "rollback: the owner's config is still byte-identical" "$(grep -v systemd <<< "$cfg_before")" "$(cd "$HOME" && find .config -type f ! -path '.config/systemd/*' | sort | xargs sha256sum)"
absent "rollback: installed.toml is gone again" "$T/installed.toml"
check "rollback: the owner's other binary is untouched" "someone else" "$(cat "$HOME/.local/bin/autark-kith")"
out=$(inst --rollback); rc=$?
check "rollback with nothing left: refuses" 1 "$rc"
has "rollback with nothing left: says so" "$out" "nothing to roll back"

# a shell UI copy stays where it is until /usr/bin has the root-owned plain file the Gate wants (else the shell would find the old build)
newhome shadow
mkdir -p "$HOME/.local/bin"; echo 'dev dock' > "$HOME/.local/bin/autark-dock"; chmod +x "$HOME/.local/bin/autark-dock"
out=$(FAKEROOT=$TMP/emptyroot inst); rc=$?
check "shadow, nothing in /usr/bin: exits 0" 0 "$rc"
has "shadow, nothing in /usr/bin: warns that /usr/bin has no dock yet" "$out" "no /usr/bin/autark-dock"
has "shadow, nothing in /usr/bin: and says what to run" "$out" "approvals are refused until ./install.sh --root is run, then ./install.sh again"
check "shadow, nothing in /usr/bin: the dock copy stays" "dev dock" "$(cat "$HOME/.local/bin/autark-dock")"
lacks "shadow, nothing in /usr/bin: nothing is moved" "$out" "moved     autark-dock"
out=$(FAKEROOT=$TMP/emptyroot inst --dry-run)
has "shadow: dry-run says it would keep the dock copy" "$out" "would keep        autark-dock"
for kind in writable link; do
  BADROOT=$TMP/badroot.$kind; rm -rf "$BADROOT"; mkfakeroot "$BADROOT"
  case $kind in
    writable) chmod 775 "$BADROOT/usr/bin/autark-dock"; want="writable by others" ;;
    link) rm "$BADROOT/usr/bin/autark-dock"; ln -s autark-bar "$BADROOT/usr/bin/autark-dock"; want="a link" ;;
  esac
  out=$(FAKEROOT=$BADROOT inst)
  has "shadow, /usr/bin copy $kind: warns, with the reason" "$out" "/usr/bin/autark-dock is $want"
  check "shadow, /usr/bin copy $kind: the dock copy stays" "dev dock" "$(cat "$HOME/.local/bin/autark-dock")"
done
# with a good /usr/bin the copy is moved aside, and a dry run only says so
out=$(inst --dry-run)
has "shadow: dry-run says it would move the dock copy" "$out" "would move aside  autark-dock"
check "shadow: dry-run left it" "dev dock" "$(cat "$HOME/.local/bin/autark-dock")"
out=$(inst)
has "shadow: with root's file in /usr/bin the copy is moved aside" "$out" "moved     autark-dock"
absent "shadow: and is gone from ~/.local/bin" "$HOME/.local/bin/autark-dock"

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

# ---- failures leave things as they were ------------------------------------------------------------------------------------------
newhome fail
mkdir -p "$HOME/.local/bin"; echo 'old alpha' > "$HOME/.local/bin/autark-alpha"; chmod +x "$HOME/.local/bin/autark-alpha"
out=$(export STUB_CARGO_FAIL=1; inst); rc=$?
check "failed build: install.sh fails" 1 "$rc"
has "failed build: says nothing was installed" "$out" "the build failed; nothing was installed"
check "failed build: the old binary is untouched" "old alpha" "$(cat "$HOME/.local/bin/autark-alpha")"
absent "failed build: no backup folder" "$HOME/.local/share/autark-tools/backup"
rm -rf "$R/target"
out=$(export STUB_SKIP=autark-stats; inst); rc=$?
check "a binary the build did not make: install.sh fails" 1 "$rc"
has "a missing binary: names it" "$out" "the build did not make: autark-stats"
check "a missing binary: nothing was installed" "old alpha" "$(cat "$HOME/.local/bin/autark-alpha")"
absent "a missing binary: no new binary" "$HOME/.local/bin/autark-beta"
# --enable fails after the files are in place: the run puts everything back by itself
rm -rf "$STUB_LOG/enabled"
out=$(export STUB_ENABLE_FAIL=1; inst --enable); rc=$?
check "failure after the install: install.sh fails" 1 "$rc"
has "failure after the install: rolls back by itself" "$out" "rolling back"
check "failure after the install: the owner's binary is back" "old alpha" "$(cat "$HOME/.local/bin/autark-alpha")"
absent "failure after the install: the new binaries are gone" "$HOME/.local/bin/autark-beta"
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
: > "$STUB_LOG/cargo.log"; : > "$STUB_LOG/systemctl.log"; : > "$STUB_LOG/systemd-run.log"
export STUB_VER=7
out=$(runroot); rc=$?
check "root run: exits 0" 0 "$rc"
if [ "$rc" != 0 ]; then echo "$out" | sed 's/^/     | /' | head -n 30; fi
for p in usr/libexec/autark-hw-helper usr/libexec/autark-stats-power usr/libexec/autark/autark-settings-helper \
  usr/lib/systemd/system/autark-hw-helper.service usr/lib/systemd/system/autark-stats-power.service \
  usr/share/dbus-1/system-services/org.autark.Hardware1.service usr/share/dbus-1/system-services/org.autark.StatsPower1.service \
  usr/share/dbus-1/system.d/org.autark.Hardware1.conf usr/share/dbus-1/system.d/org.autark.StatsPower1.conf \
  usr/share/polkit-1/actions/org.autark.hardware.policy usr/bin/autark-launcher usr/bin/autark-dock usr/bin/autark-notifyd usr/bin/autark-bar \
  usr/libexec/autark-vpn-helper usr/lib/systemd/system/autark-vpn-helper.service usr/share/dbus-1/system-services/org.autark.Vpn1.service \
  usr/share/dbus-1/system.d/org.autark.Vpn1.conf usr/share/polkit-1/actions/org.autark.vpn.policy; do
  exists "root run: installed /$p" "$RFS/$p"
done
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
absent "root run: netpolicy is not installed" "$RFS/usr/lib/systemd/system/autark-netpolicy.service"
absent "root run: fingerprint-sudo is not installed" "$RFS/usr/libexec/autark/autark-fingerprint-sudo"
cl=$(cat "$STUB_LOG/cargo.log")
has "root run: cargo ran --locked" "$cl" "cargo build --release --locked -p autark-hw-helper -p autark-vpn-helper -p autark-stats -p autark-settings -p autark-launcher -p autark-dock -p autark-notifyd -p autark-bar --bin autark-hw-helper --bin autark-vpn-helper --bin autark-stats-power --bin autark-settings-helper --bin autark-launcher --bin autark-dock --bin autark-notifyd --bin autark-bar"
has "root run: in the unpacked archive, under the temp state folder" "$cl" "(in $RFS/var/lib/autark-tools/src."
sr=$(cat "$STUB_LOG/systemd-run.log")
for prop in DynamicUser=yes NoNewPrivileges=yes ProtectSystem=strict ProtectHome=yes PrivateTmp=yes CapabilityBoundingSet= StateDirectory=autark-tools-build; do
  has "root run: the sandbox has $prop" "$sr" "--property=$prop"
done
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
lacks "root run: nothing enabled or restarted" "$(cat "$STUB_LOG/systemctl.log")" "enable"
lacks "root run: nothing restarted" "$(cat "$STUB_LOG/systemctl.log")" "restart"
out=$(cd "$R" && AUTARK_INSTALL_TEST=1 AUTARK_INSTALL_ROOT=$RFS ./install.sh --list)
has "list: shows the root pieces" "$out" "root pieces: commit $SHA"
has "list: and that they match" "$out" "ok       /usr/libexec/autark/autark-settings-helper"
has "list: the shell UI in /usr/bin is listed" "$out" "ok       /usr/bin/autark-launcher"
# the same run again: nothing differs, nothing is backed up
sleep 1
out=$(runroot); rc=$?
check "second root run: exits 0" 0 "$rc"
has "second root run: files that match are left" "$out" "same     /usr/libexec/autark/autark-settings-helper"
has "second root run: says nothing differs" "$out" "nothing differs"
lacks "second root run: no restart line when nothing was swapped" "$out" "log out and back in"
check "second root run: no new backup folder" 1 "$(ls "$RS/backup" | wc -l)"
# undo the first run: the helper that was there comes back, the new files go
sleep 1
export STUB_VER=8; out=$(runroot)
out=$(AUTARK_INSTALL_TEST=1 sh "$RS/rollback.sh" 2>&1); rc=$?
check "root rollback: exits 0" 0 "$rc"
has "root rollback: names the run" "$out" "rolled back"
check "root rollback.sh (newest run): the v7 helper is back" "$(printf '\177ELF autark-settings-helper v7')" "$(cat "$RFS/usr/libexec/autark/autark-settings-helper")"
echo tampered > "$RFS/usr/lib/systemd/system/autark-stats-power.service"
out=$(AUTARK_INSTALL_TEST=1 sh "$RS/rollback.sh" "$RR" 2>&1); rc=$?
has "root rollback of the first run: restores" "$out" "restored: /usr/libexec/autark-hw-helper"
has "root rollback of the first run: leaves what changed since" "$out" "left alone (changed since): /usr/lib/systemd/system/autark-stats-power.service"
check "root rollback: and it is still the changed file" "tampered" "$(cat "$RFS/usr/lib/systemd/system/autark-stats-power.service")"
absent "root rollback: installed-root.toml goes with the only run left" "$RS/installed-root.toml"
check "root rollback: the old hw helper is back" "OLD hw helper" "$(cat "$RFS/usr/libexec/autark-hw-helper")"
check "root rollback: the old unit is back" "OLD unit" "$(cat "$RFS/usr/lib/systemd/system/autark-hw-helper.service")"
absent "root rollback: a file that was new is removed" "$RFS/usr/share/polkit-1/actions/org.autark.hardware.policy"
out=$(AUTARK_INSTALL_TEST=1 sh "$RS/rollback.sh" "$RR" 2>&1); rc=$?
check "root rollback: a run is undone once" 1 "$rc"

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
out=$(export STUB_SANDBOX_FAIL=1; runroot); rc=$?
check "root run: a failed sandbox build installs nothing" 1 "$rc"
has "root run: and says so" "$out" "nothing was installed"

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
    autark-netpolicy.service | org.autark.NetPolicy1.conf | org.autark.netpolicy.policy | autark-app.nft) continue ;;   # netpolicy: by hand
    install-helper.sh) continue ;;                                                   # run by hand, as root
  esac
  unclassified+=" $base"
done
check "this repo: every data file is installed, on the root list, or a known config" "" "$unclassified"
# what is planned for the user must not look like something root runs
bad_units=
for f in "$ROOT"/crates/*/data/*.service "$ROOT"/crates/*/data/*.timer; do
  [ -f "$f" ] || continue
  grep -qx -- "$(basename "$f")" <<< "$planned" || continue
  if grep -qE '^User=root|/usr/libexec/|^BusName=|^Type=dbus' "$f"; then bad_units+=" $(basename "$f")"; fi
done
check "this repo: no root unit is planned for the user's folders" "" "$bad_units"

echo
if [ "$fail" = 0 ]; then echo "all passed"; else echo "FAILED"; fi
exit "$fail"
