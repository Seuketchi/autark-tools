#!/bin/bash
# Arch's binaries through autark-pkg, for real (APP-8). Run ON Autark, as your user, never as root:
#   bash tests/arch-binary.sh
#
# Builds autark-pkg from this checkout, and gpgme, archlinux-keyring and pacman from the autark repo's recipes into a
# throwaway folder standing in for a system (`--root`). Then it installs ffmpeg from Arch into that folder's private
# root and uses it through its wrapper. It downloads the sources and about 250 Arch packages, and needs about 2 GB.
# Nothing is installed on this system.
#
# AUTARK_RECIPES  the autark repo's scripts/pkg, with pacman.sh (default: /usr/src/autark/scripts/pkg)
# AUTARK_TEST_WORK=<dir>  keeps the builds in <dir> for the next run
# Exits 0 on success, 1 on a failure, 2 when it can't run here (a skip, not a pass).
set -euo pipefail

REPO=$(cd "$(dirname "$0")/.." && pwd)
RECIPES_FROM=${AUTARK_RECIPES:-/usr/src/autark/scripts/pkg}
PACKAGES=(gpgme archlinux-keyring pacman)
JOBS=4   # a full-parallel build froze the reference laptop

fail() { echo "FAIL: $*"; exit 1; }
ok() { echo "ok: $*"; }

for tool in cargo bwrap bsdtar gpg python3 taskset ionice setsid; do
  command -v "$tool" >/dev/null || { echo "skipped: no $tool (this check runs on Autark)"; exit 2; }
done
[ "$(id -u)" != 0 ] || { echo "skipped: run as your user, not root"; exit 2; }
for name in "${PACKAGES[@]}"; do
  [ -f "$RECIPES_FROM/$name.sh" ] || { echo "skipped: no $RECIPES_FROM/$name.sh (set AUTARK_RECIPES)"; exit 2; }
done

if [ -n "${AUTARK_TEST_WORK:-}" ]; then
  mkdir -p "$AUTARK_TEST_WORK"
  WORK=$(cd "$AUTARK_TEST_WORK" && pwd -P)
else
  # Not under /var: autark-arch-run takes that for a system folder, so the tools could not run from the work folder.
  mkdir -p "${TMPDIR:-$HOME/.cache}"
  WORK=$(mktemp -d "${TMPDIR:-$HOME/.cache}/arch-binary.XXXXXX")
  WORK=$(cd "$WORK" && pwd -P)
  remove=yes
fi
server=
cleanup() {
  [ -z "$server" ] || kill "$server" 2>/dev/null || true
  [ -z "${remove:-}" ] || { chmod -R u+rwX "$WORK" && rm -rf "$WORK"; }
}
trap cleanup EXIT
case "${HOME:?}/" in "$WORK"/*) fail "the work folder must not contain your home folder: $WORK" ;; esac

export CARGO_BUILD_JOBS=$JOBS
(cd "$REPO" && nice -n 10 cargo build --locked -p autark-pkg)
BIN=$(cd "$REPO" && cargo metadata --format-version 1 --no-deps | python3 -I -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')/debug

BUILD=$WORK/build ROOT=$WORK/system RECIPES=$WORK/recipes FILES=$WORK/home OTHER=$WORK/other
[ -d "$ROOT" ] && chmod -R u+rwX "$ROOT"
rm -rf "$ROOT" "$RECIPES" "$FILES" "$OTHER"
mkdir -p "$BUILD" "$ROOT"/{usr,etc} "$RECIPES" "$FILES" "$OTHER"
touch "$WORK/started"
# A copy in the work folder: the builds see no home folder, and the wrappers run the autark-arch-run beside autark-pkg.
mkdir -p "$WORK/bin"
cp "$BIN/autark-pkg" "$BIN/autark-arch-run" "$WORK/bin/"
BIN=$WORK/bin

# --- Autark's pacman, built into the folder ----------------------------------------------------------------------
cp "$RECIPES_FROM/lib.sh" "$RECIPES/"
for name in "${PACKAGES[@]}"; do cp "$RECIPES_FROM/$name.sh" "$RECIPES/"; done
cat >>"$RECIPES/lib.sh" <<EOF
export MAKEFLAGS=-j$JOBS
ninja() { command ninja -j$JOBS "\$@"; }
EOF
# The builds see what is already built: pacman builds against this gpgme.
build_box() {
  bwrap --die-with-parent --unshare-pid --ro-bind / / --dev /dev --proc /proc \
    --overlay-src /usr --overlay-src "$ROOT/usr" --ro-overlay /usr \
    --tmpfs /home --tmpfs /tmp --tmpfs /run --ro-bind-try /run/systemd/resolve /run/systemd/resolve \
    --bind "$WORK" "$WORK" --chdir "$WORK" "$@"
}
pkg_build() {
  build_box nice -n 10 ionice -c 3 taskset -c 0-$((JOBS - 1)) "$BIN/autark-pkg" --root "$BUILD" --recipes "$RECIPES" "$@"
}
compgen -G "$BUILD/etc/autark/pkg-keys/*.pub" >/dev/null || pkg_build keygen >/dev/null
for name in "${PACKAGES[@]}"; do
  version=$(sed -n 's/^version=//p' "$RECIPES/$name.sh")
  release=$(sed -n 's/^release=\([0-9]*\).*/\1/p' "$RECIPES/$name.sh")
  file=$BUILD/var/cache/autark/pkgs/$name-$version-$release.tar.zst
  [ -f "$file" ] || pkg_build build "$name" || fail "$name does not build (log: $BUILD/var/log/autark-pkg/$name.log)"
  bsdtar -xpf "$file" -C "$ROOT" --exclude .PKGINFO
done
ok "built into the folder: ${PACKAGES[*]}"

pkg() { "$BIN/autark-pkg" --root "$ROOT" --recipes "$RECIPES" "$@"; }
ARCH=$ROOT/var/lib/autark/arch
# The wrappers as a person runs them: from their home, with it as HOME.
as_me() { (cd "$FILES" && HOME=$FILES "$@"); }
listing() { find "$ROOT" -path "$ROOT/var" -prune -o -print | sort; }
listing >"$WORK/before"

refused() { # <package> <why>
  ! pkg -y install "$1" >"$WORK/refused.log" 2>&1 || fail "$1 is installed"
  grep -qiE "$2" "$WORK/refused.log" || { cat "$WORK/refused.log"; fail "$1 is refused for another reason"; }
  [ ! -e "$ARCH/root/usr/bin/$1" ] && ! pkg list | grep -q "^$1 " || fail "$1 reached the root"
}

# --- a first install that comes to nothing -----------------------------------------------------------------------
refused earlyoom 'ships a service'
[ ! -e "$ARCH" ] || fail "a refused first install left the private root"
ok "a refused first install leaves no private root"

# --- install ffmpeg and use it -----------------------------------------------------------------------------------
pkg -y install ffmpeg >"$WORK/install.log" 2>&1 || { tail -40 "$WORK/install.log"; fail "install ffmpeg"; }
grep -q 'signed binary' "$WORK/install.log" || fail "install does not say it takes Arch's binary"
[ -x "$ROOT/usr/bin/ffmpeg" ] || fail "no wrapper for ffmpeg"
ok "ffmpeg installs: $(pkg list | tr '\n' ' ')"
python3 -I - "$FILES/in.wav" <<'EOF'
import math, struct, sys, wave
with wave.open(sys.argv[1], "wb") as out:
    out.setparams((1, 2, 44100, 0, "NONE", ""))
    out.writeframes(b"".join(struct.pack("<h", int(20000 * math.sin(i * 440 * 2 * math.pi / 44100))) for i in range(44100)))
EOF
codec() { as_me "$ROOT/usr/bin/ffprobe" -loglevel error -show_entries stream=codec_name -of csv=p=0 "$1"; }
as_me "$ROOT/usr/bin/ffmpeg" -nostdin -loglevel error -i in.wav out.mp3 || fail "ffmpeg does not convert"
[ "$(codec out.mp3)" = mp3 ] || fail "the converted file is not an MP3"
ok "ffmpeg -i in.wav out.mp3 works from \$HOME through its wrapper"
cp "$FILES/in.wav" "$OTHER/"
(cd "$OTHER" && HOME=$FILES "$ROOT/usr/bin/ffmpeg" -nostdin -loglevel error -i in.wav out.mp3) || fail "not from another folder"
[ -s "$OTHER/out.mp3" ] || fail "nothing was written in the working folder"
ok "and from a working folder outside it"
# By name, with the PATH an Autark terminal gets, and the folder's /usr in place of this system's.
login_path=$(sed -n 's/^ENV_PATH[[:space:]]*PATH=//p' /etc/login.defs)
build_box env -i HOME="$FILES" PATH="${login_path:-/usr/bin}" /bin/sh -c \
  'cd && grep -q autark-arch-run "$(command -v ffmpeg)" && ffmpeg -nostdin -loglevel error -i in.wav by-name.mp3' ||
  fail "ffmpeg is not found by name on the login PATH (${login_path:-/usr/bin})"
[ "$(codec by-name.mp3)" = mp3 ] || fail "ffmpeg by name did not convert"
ok "and by name, with the login PATH (${login_path:-/usr/bin})"

(cd "$FILES" && exec python3 -I -u -c 'import functools, http.server
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(http.server.SimpleHTTPRequestHandler, directory="."))
print(server.server_port, flush=True)
server.serve_forever()' >"$WORK/port" 2>/dev/null) &
server=$!
for _ in $(seq 50); do [ -s "$WORK/port" ] && break; sleep 0.1; done
[ "$(codec "http://127.0.0.1:$(cat "$WORK/port")/in.wav")" = pcm_s16le ] || fail "the tool has no network"
ok "the tool reaches the network"

# Ctrl-C reaches the whole group: ffmpeg, not bubblewrap, ends the run, and finishes its file.
HOME=$FILES setsid bash -c 'cd "$HOME" && exec "$0" -nostdin -loglevel error -re -f lavfi -i sine=duration=60 long.wav' \
  "$ROOT/usr/bin/ffmpeg" &
group=$!
sleep 4
kill -INT -- "-$group"
wait "$group" || true
duration() { as_me "$ROOT/usr/bin/ffprobe" -loglevel error -show_entries format=duration -of csv=p=0 "$1"; }
between() { python3 -I -c 'import sys; sys.exit(not float(sys.argv[1]) < float(sys.argv[2] or 0) < float(sys.argv[3]))' "$@"; }
seconds=$(duration long.wav)
between 1 "$seconds" 30 || fail "after Ctrl-C the file is not a finished one (${seconds:-no} seconds)"
ok "Ctrl-C lets ffmpeg finish its file (${seconds}s)"

# kill, or a service manager, signals the wrapper's process alone.
HOME=$FILES setsid bash -c 'cd "$HOME" && exec "$0" -nostdin -loglevel error -re -f lavfi -i sine=duration=60 term.wav' \
  "$ROOT/usr/bin/ffmpeg" &
wrapper=$!
sleep 4
kill -TERM "$wrapper"
wait "$wrapper" || true
seconds=$(duration term.wav)
between 1 "$seconds" 30 || fail "after kill the file is not a finished one (${seconds:-no} seconds)"
ok "kill on the wrapper's process stops ffmpeg, which finishes its file (${seconds}s)"

# Under nohup, the hang-up of a closing terminal reaches the whole group and ends nothing.
HOME=$FILES setsid bash -c 'cd "$HOME" && exec nohup "$0" -nostdin -loglevel error -re -f lavfi -i sine=duration=10 hup.wav' \
  "$ROOT/usr/bin/ffmpeg" </dev/null >"$WORK/nohup.log" 2>&1 &
group=$!
sleep 4
kill -HUP -- "-$group"
wait "$group" || { cat "$WORK/nohup.log"; fail "a hang-up ends ffmpeg under nohup"; }
seconds=$(duration hup.wav)
between 9 "$seconds" 11 || fail "under nohup the conversion was cut short (${seconds:-no} seconds)"
ok "under nohup a closing terminal does not stop it (${seconds}s)"

# The tool cannot change what it runs from.
if as_me "$ROOT/usr/bin/ffmpeg" -nostdin -loglevel error -i in.wav -y /usr/bin/ffprobe -f wav 2>/dev/null; then
  fail "a tool can write into the private root"
fi
# (systemd makes folders nobody may open: nothing in them can be run.)
[ -z "$(find "$ARCH" -path "$ARCH/gnupg" -prune -o ! -type l -perm /6022 -print -quit 2>/dev/null)" ] ||
  fail "setuid or others-writable files are in the private root"
[ "$(stat -c %a "$ARCH")" = 755 ] || fail "the private root was left closed"
ok "no setuid file is left in the private root, and a tool cannot write into it"

# --- what is refused ---------------------------------------------------------------------------------------------
refused earlyoom 'ships a service'
refused opendoas 'ships a set(u|g)id program'
ok "a package with a service, and one with a setuid program, are refused"
refused feh 'desktop app'
ok "a desktop app is not taken as a binary"
mkdir -p "$ROOT/usr/bin"   # the built gpgme has programs there already
echo mine >"$ROOT/usr/bin/jq"
refused jq 'already exists'
[ "$(cat "$ROOT/usr/bin/jq")" = mine ] || fail "the existing jq was replaced"
rm "$ROOT/usr/bin/jq"
ok "a wrapper does not replace an existing command"
# Arch's jq as downloaded, then changed, under Arch's own signature.
jq=$(bsdtar -xOf "$ARCH/db/sync/extra.db" 'jq-[0-9]*/desc' | sed -n '/^%FILENAME%$/{n;p;}')
for file in "$jq" "$jq.sig"; do
  curl -fsSL -o "$ARCH/cache/$file" "https://geo.mirror.pkgbuild.com/extra/os/x86_64/$file" || fail "can't fetch $file"
done
echo tampered >>"$ARCH/cache/$jq"
refused jq 'corrupted|signature|checksum|invalid'
ok "a tampered package is refused"

# --- upgrade and remove ------------------------------------------------------------------------------------------
# A change while a tool runs: the tool keeps the root it was started from.
HOME=$FILES setsid bash -c 'cd "$HOME" && exec "$0" -nostdin -loglevel error -re -f lavfi -i sine=duration=600 during.wav' \
  "$ROOT/usr/bin/ffmpeg" &
group=$!
sleep 4
pkg -y install htop >"$WORK/htop.log" 2>&1 || { tail -20 "$WORK/htop.log"; fail "install htop (its desktop file says Terminal=true)"; }
[ -d "$ARCH-held-1" ] || fail "the old root was not kept for the running tool"
kill -0 "$group" || fail "ffmpeg ended during the install"
kill -INT -- "-$group"
wait "$group" || true
seconds=$(duration during.wav)
between 1 "$seconds" 600 || fail "the tool that ran through the install did not finish its file (${seconds:-no} seconds)"
ok "a tool running through an install keeps its root (${seconds}s written)"
as_me "$ROOT/usr/bin/htop" --version >/dev/null || fail "htop does not run"
before=$(stat -c %i "$ARCH")
pkg upgrade >"$WORK/upgrade.log" 2>&1 || { tail -30 "$WORK/upgrade.log"; fail "upgrade"; }
grep -q 'full system upgrade' "$WORK/upgrade.log" || { cat "$WORK/upgrade.log"; fail "upgrade is not of the whole root"; }
ok "upgrade brings the whole private root up to date"
# Right after an install there is nothing outdated, unless Arch released something meanwhile.
if grep -q 'there is nothing to do' "$WORK/upgrade.log"; then
  [ "$(stat -c %i "$ARCH")" = "$before" ] || fail "an upgrade with nothing to do copied the private root"
  ok "and copies nothing when nothing is outdated"
fi
[ ! -e "$ARCH-next" ] && [ ! -e "$ARCH-held-1" ] || fail "a copy or an old private root was left behind"
pkg remove htop >"$WORK/remove.log" 2>&1 || { tail -20 "$WORK/remove.log"; fail "remove htop"; }
[ ! -e "$ROOT/usr/bin/htop" ] && [ ! -e "$ARCH/root/usr/bin/htop" ] || fail "htop is still there"
[ -z "$(compgen -G "$ARCH/cache/htop-*")" ] || fail "htop's download stayed"
as_me "$ROOT/usr/bin/ffprobe" -version >/dev/null || fail "ffmpeg broke when htop went"
pkg remove ffmpeg >"$WORK/remove.log" 2>&1 || { tail -20 "$WORK/remove.log"; fail "remove ffmpeg"; }
[ -z "$(pkg list)" ] || fail "the database still lists: $(pkg list)"
[ ! -e "$ARCH" ] || fail "the private root stayed"
listing | diff "$WORK/before" - || fail "remove leaves files behind"
ok "remove leaves no record, no wrapper and no private root"

changed=$(find /usr -xdev -cnewer "$WORK/started" -print -quit)
[ -z "$changed" ] || fail "/usr changed during the test (by it, or by an install of yours meanwhile): $changed"
ok "nothing in this system's /usr changed"
echo PASS
