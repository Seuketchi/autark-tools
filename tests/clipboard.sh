#!/bin/bash
# The clipboard, end to end, in a hidden session (tests/look/session.sh): a headless Wayfire, a private bus and HOME, never
# the desktop this is run from. Run: bash tests/clipboard.sh   (after: cargo build -p autark-launcher)
#
#   a  text copied in an app is still there once the app has closed, be it right after the copy
#   b  a launcher that restarts puts back what it was offering, text or picture
#   c  neither an app that never reads its paste nor one that never answers holds up the launcher, clipsend or the next copy
#   d  a secret is never kept: not one that is marked, nor one from a password manager, nor one that is cleared; clipsend
#      sends none that is marked
#   e  what a peer sent is cleared when its time is up, and stays cleared
#
# It takes about five minutes: the launcher forgets a copy that is cleared in its first minute, so what must not come back
# after that has to be older.
#
# clipsend is the repository's (CLIPSEND=<file> for another), with stand-ins for tailscale and systemd in the session's HOME.
# Needs wayfire, foot, wl-clipboard, dbus-daemon, gdbus and python3.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
CLIPSEND=${CLIPSEND:-$ROOT/data/clipsend/clipsend}
for need in wayfire foot wl-copy wl-paste dbus-daemon gdbus python3; do
  command -v "$need" > /dev/null || { echo "clipboard.sh: $need is not installed" >&2; exit 2; }
done
LK_SOURCE=$ROOT/tests/look/session.sh
. "$LK_SOURCE"
[ -x "$AUTARK_BIN/autark-launcher" ] || { echo "clipboard.sh: no $AUTARK_BIN/autark-launcher: cargo build -p autark-launcher" >&2; exit 2; }

fail=0
check() { # what, wanted, got
  if [ "$2" = "$3" ]; then echo "ok   $1"; else echo "FAIL $1: wanted [$2], got [$3]"; fail=1; fi
}
paste() { timeout 3 wl-paste --no-newline "$@" 2> /dev/null | tr -d '\0'; }
sum() { sha256sum | cut -c1-64; }
until_is() { # wanted, command...: runs it for up to 5 s until it prints that; prints the last answer
  local wanted=$1 got i; shift
  for i in $(seq 25); do got=$("$@"); [ "$got" = "$wanted" ] && break; sleep 0.2; done
  printf '%s' "$got"
}
clipboard() { gdbus call --session --dest org.autark.Clipboard1 --object-path /org/autark/Clipboard --method "org.autark.Clipboard1.$1" "${@:2}"; }
newest() { clipboard List | grep -o '"id":"[0-9a-f]*"' | head -n 1 | cut -d'"' -f4; }
history_has() { if grep -qsF -- "$1" "$XDG_STATE_HOME/autark/clipboard/history.json"; then echo yes; else echo no; fi; }
launcher() { session_run autark-launcher --daemon; LAUNCHER=$!; until_is up launcher_up > /dev/null; sleep 0.5; }
launcher_up() { if clipboard Paused > /dev/null 2>&1; then echo up; fi; }
stop_launcher() { kill "$LAUNCHER"; wait "$LAUNCHER" 2> /dev/null; }
sent() { cat "$HOME/sent" 2> /dev/null; }
hung() { pgrep -f "^(bash )?$HOME/.local/bin/clipsend --on-change|^bash $HOME/.local/bin/clipsend --on-change" | wc -l; }
app_copies() { # app-id, text: a window in which the text is copied; its pid is in APP
  printf '%s' "$2" | base64 -w0 > "$HOME/copy"
  foot --app-id "$1" sh -c 'read -r _; printf "\033]52;c;%s\a" "$(cat "$HOME/copy")"; exec sleep 100' 2> /dev/null &
  APP=$!
  session_wait_view "$1" > /dev/null
  sleep 0.5
  python3 -I "$LK_HERE/wf.py" key KEY_ENTER > /dev/null
  check "   ($1 copied)" "$2" "$(until_is "$2" paste)"
  sleep 0.5
}

trap session_stop EXIT
trap 'exit 1' INT TERM
BLUR=0 session_start light || exit 1

mkdir -p "$HOME/.local/bin" "$HOME/.config/clipsend"
echo peerbox > "$HOME/.config/clipsend/peers"
cat > "$HOME/.local/bin/tailscale" << 'EOS'
#!/bin/sh
case $1 in
  status) echo "100.0.0.1 peerbox me linux -" ;;
  file)
    if [ "$2" = get ]; then   # waits for what a peer sends: a file in ~/peer
      for inbox; do :; done
      until [ -n "$(ls "$HOME/peer" 2> /dev/null)" ]; do sleep 0.2; done
      mv "$HOME"/peer/* "$inbox/"
    else sha256sum < "$3" | cut -c1-64 >> "$HOME/sent"; fi ;;
esac
EOS
printf '#!/bin/sh\nexit 0\n' > "$HOME/.local/bin/notify-send"
# clipsend serves what it received from a transient unit, clipsend-serve: here a process whose pid is in ~/serve
cat > "$HOME/.local/bin/systemd-run" << 'EOS'
#!/bin/sh
while :; do case $1 in -E) shift 2 ;; -*) shift ;; *) break ;; esac; done
"$@" > /dev/null 2>&1 &
echo $! > "$HOME/serve"
EOS
cat > "$HOME/.local/bin/systemctl" << 'EOS'
#!/bin/sh
pid=$(cat "$HOME/serve" 2> /dev/null) || exit 3
case $2 in
  is-active) kill -0 "$pid" 2> /dev/null || exit 3 ;;
  stop) kill "$pid" 2> /dev/null; while kill -0 "$pid" 2> /dev/null; do sleep 0.02; done ;;
esac
EOS
cp "$CLIPSEND" "$HOME/.local/bin/clipsend"
# clipsend asks the launcher where there is one
ln -s "$AUTARK_BIN/autark-launcher" "$HOME/.local/bin/autark-launcher"
chmod +x "$HOME"/.local/bin/*
# more than the 64 KB a pipe holds; and more than the pipes and buffers between an app and one that reads it for it hold
python3 -c 'import os, sys; sys.stdout.buffer.write(b"\x89PNG\r\n\x1a\n" + os.urandom(300000))' > "$HOME/big.png"
BIG=$(sum < "$HOME/big.png")
python3 -c 'import os, sys; sys.stdout.buffer.write(b"\x89PNG\r\n\x1a\n" + os.urandom(6 << 20))' > "$HOME/huge.png"
HUGE=$(sum < "$HOME/huge.png")

launcher
# its stdout a pipe, as under systemd: wl-paste guesses the type from the name of a file
"$HOME/.local/bin/clipsend" --watch 2>&1 | cat > "$LK_TMP/watch.log" &
sleep 1

echo "a. the app closes"
app_copies notes "a line from notes"
kill "$APP"
sleep 1
check "a: the text is there after the app closed" "a line from notes" "$(until_is "a line from notes" paste)"
check "a: and still in the history" yes "$(history_has "a line from notes")"
check "a: clipsend sent it once, not again when it came back" 1 "$(sent | grep -c "$(printf 'a line from notes' | sum)")"

echo "b. the launcher restarts"
stop_launcher
launcher
check "b: the text is there after the restart" "a line from notes" "$(until_is "a line from notes" paste)"
wl-copy --type image/png < "$HOME/big.png"
sleep 1
picture=$(newest)
echo "something else" | wl-copy
sleep 1
clipboard Copy "$picture" > /dev/null
sleep 1
stop_launcher
launcher
check "b: a picture is, too" "$BIG" "$(until_is "$BIG" eval 'timeout 3 wl-paste --type image/png 2> /dev/null | sum')"

wl-copy "from an app that stays open"
sleep 1
stop_launcher
wl-copy --clear
launcher
sleep 1
check "b: what was cleared while the launcher was down does not come back" "" "$(paste)"

echo "c. nothing holds up the clipboard"
: > "$HOME/sent"
echo "in between" | wl-copy
sleep 1
clipboard Copy "$picture" > /dev/null
check "c: a picture the launcher offers is sent (clipsend does not block itself)" "$BIG" "$(until_is "$BIG" eval 'sent | tail -n 1')"
# an app that asks for a picture and never reads it
wl-copy --type image/png < "$HOME/huge.png"
sleep 1.5
huge=$(newest)
wl-copy "in between again"
sleep 1
clipboard Copy "$huge" > /dev/null
sleep 0.5
wl-paste --type image/png 2> /dev/null | sleep 60 &
sleep 0.5
check "c: another app pastes the picture meanwhile" "$HUGE" "$(timeout 5 wl-paste --type image/png 2> /dev/null | sum)"
# an app that owns the clipboard and never answers
printf 'never comes' > "$HOME/frozen"
wl-copy --foreground < "$HOME/frozen" &
FROZEN=$!
for i in $(seq 50); do [ "$(wl-paste --list-types 2> /dev/null | grep -c text/plain)" != 0 ] && break; sleep 0.02; done
kill -STOP "$FROZEN"
# the watcher may have been quicker than the freeze: run what it runs again
"$HOME/.local/bin/clipsend" --on-change < /dev/null &
ONCHANGE=$!
sleep 0.5
check "c: the launcher answers meanwhile" up "$(launcher_up)"
start=$SECONDS
"$HOME/.local/bin/clipsend" peerbox < /dev/null > /dev/null 2> "$HOME/said"
check "c: clipsend by hand gives up" yes "$([ $((SECONDS - start)) -le 14 ] && echo yes || echo no)"
check "c: and says why" 1 "$(grep -c "did not answer" "$HOME/said")"
wait "$ONCHANGE"
check "c: so does the one the watcher runs" yes "$([ $((SECONDS - start)) -le 14 ] && echo yes || echo no)"
echo -n "the next copy" | wl-copy
check "c: the next copy pastes" "the next copy" "$(until_is "the next copy" paste)"
check "c: and is sent" "$(printf 'the next copy' | sum)" "$(until_is "$(printf 'the next copy' | sum)" eval 'sent | tail -n 1')"
check "c: and is in the history" yes "$(until_is yes history_has "the next copy")"
check "c: no clipsend is left hanging" 0 "$(until_is 0 hung)"
kill -KILL "$FROZEN"

echo "d. secrets"
: > "$HOME/sent"
app_copies bitwarden "correct horse battery staple"
check "d: a password manager's copy is not kept" no "$(history_has "correct horse")"
sleep 1
check "d: nor sent, though nothing marks it" 0 "$(sent | grep -c "$(printf 'correct horse battery staple' | sum)")"
sleep 61
kill "$APP"
sleep 2
check "d: and goes with it, however old" "" "$(paste)"
app_copies bitwarden2 "a secret from before the restart"
foot --app-id other sleep 100 2> /dev/null &
OTHER=$!
session_wait_view other > /dev/null
sleep 1.5
stop_launcher
launcher
sleep 1
check "d: a password manager's copy is not kept by a launcher that starts later" no "$(history_has "a secret from before")"
"$HOME/.local/bin/clipsend" --on-change < /dev/null
check "d: nor sent" 0 "$(sent | grep -c "$(printf 'a secret from before the restart' | sum)")"
kill "$APP"
sleep 2
check "d: nor put back when the password manager closes" "" "$(paste)"
echo -n "ordinary again" | wl-copy
check "d: the next copy is kept as ever" yes "$(until_is yes history_has "ordinary again")"
stop_launcher
app_copies bitwarden3 "a secret nobody saw being copied"
foot --app-id another sleep 100 2> /dev/null &
ANOTHER=$!
session_wait_view another > /dev/null
sleep 1.5
launcher
sleep 1
check "d: nor is one that was copied while no launcher ran" no "$(history_has "a secret nobody saw")"
"$HOME/.local/bin/clipsend" --on-change < /dev/null
check "d: nor is that sent" 0 "$(sent | grep -c "$(printf 'a secret nobody saw being copied' | sum)")"
echo -n "ordinary once more" | wl-copy
check "d: the next copy is kept, though the password manager is still open" yes "$(until_is yes history_has "ordinary once more")"
kill "$APP" "$ANOTHER" "$OTHER"
wl-copy --foreground --type x-autark-secret <<< "marked secret" & MARKED=$!
sleep 1
kill "$MARKED"
sleep 1
check "d: a marked secret does not come back" "" "$(paste --type x-autark-secret)"
check "d: and was never kept" no "$(history_has "marked secret")"
check "d: nor sent" 0 "$(sent | grep -c "$(echo "marked secret" | sum)")"
stop_launcher
launcher
sleep 1
check "d: a restart brings back nothing from before the secret" "" "$(paste)"
app_copies vault "a passphrase with spaces"
wl-copy --clear
sleep 2
check "d: what an open app copied and cleared does not come back" "" "$(paste)"
check "d: and is not kept" no "$(history_has "a passphrase")"
kill "$APP"
app_copies vault2 "cleared after a while"
sleep 61
wl-copy --clear
sleep 2
check "d: nor does it when it is cleared later" "" "$(paste)"
kill "$APP"
# clipsend's own rule. wl-copy offers one type at a time, so what a marked copy looks like comes from a stand-in for wl-paste.
marks=$HOME/marks
mkdir -p "$marks/.local/bin" "$marks/.config/clipsend"
cp "$HOME/.local/bin/clipsend" "$HOME/.local/bin/tailscale" "$marks/.local/bin/"
echo peerbox > "$marks/.config/clipsend/peers"
cat > "$marks/.local/bin/wl-paste" << 'EOS'
#!/bin/sh
case $1 in --list-types) printf 'text/plain\n%s\n' "$MARK"; [ ! -e "$HOME/read" ] || [ -z "$LATER" ] || echo "$LATER" ;; *) : > "$HOME/read"; printf 'some text' ;; esac
EOS
chmod +x "$marks/.local/bin/wl-paste"
marked() { # type, one more type once the copy has been read: how many copies clipsend sent
  rm -f "$marks/sent" "$marks/read"
  HOME=$marks MARK=$1 LATER=${2:-} "$marks/.local/bin/clipsend" --on-change < /dev/null
  if [ -e "$marks/sent" ]; then wc -l < "$marks/sent"; else echo 0; fi
}
check "d: clipsend sends a copy that is not marked" 1 "$(marked text/html)"
for type in x-kde-passwordManagerHint text/x-kde-passwordManagerHint x-autark-secret org.nspasteboard.ConcealedType org.nspasteboard.TransientType; do
  check "d: clipsend does not send a copy marked $type" 0 "$(marked "$type")"
done
check "d: nor one that was replaced while it was read" 0 "$(marked text/html x-autark-secret)"
# a PATH that has everything but autark-launcher
mkdir "$HOME/without"
ln -s /usr/bin/* "$(dirname "$(command -v wl-copy)")"/wl-* "$HOME/without/" 2> /dev/null
rm -f "$HOME/without/autark-launcher"
app_copies bitwarden4 "a secret and a short PATH"
check "d: a launcher that answers is believed, also when it is not on the PATH" 0 "$(PATH=$HOME/without marked text/html)"
kill "$APP"
# 2: replace the owner of the name; 4: do not wait for it. The answer 3 is that it has an owner, which keeps it.
check "d: no other program can answer in the launcher's place" "(uint32 3,)" "$(gdbus call --session --dest org.freedesktop.DBus \
  --object-path /org/freedesktop/DBus --method org.freedesktop.DBus.RequestName org.autark.Clipboard1 6)"
stop_launcher
check "d: nor any that the launcher cannot be asked about" 0 "$(marked text/html)"
check "d: and says so in its log" 1 "$(tail -n 1 "$marks/.cache/clipsend.log" | grep -c "did not say")"
check "d: with no launcher installed, clipsend goes by the marks alone" 1 "$(PATH=$HOME/without marked text/html)"
check "d: which still hold" 0 "$(PATH=$HOME/without marked x-autark-secret)"
launcher

echo "e. what a peer sent"
peer_sends() { mkdir -p "$HOME/peer"; printf '%s' "$1" > "$HOME/peer.new"; mv "$HOME/peer.new" "$HOME/peer/clip-peerbox-20261222-$2.txt"; }
receive() { CLIPSEND_EXPIRE_SECS=$1 "$HOME/.local/bin/clipsend" --receive > /dev/null 2>&1 & RECEIVER=$!; }
receive 3
peer_sends "seen for three seconds" 100000
check "e: it is on the clipboard" "seen for three seconds" "$(until_is "seen for three seconds" paste)"
echo -n "copied here since" | wl-copy
sleep 5
check "e: a copy made here since is left alone" "copied here since" "$(paste)"
pkill -P "$RECEIVER" -f "tailscale file get"; kill "$RECEIVER"   # or the one left waiting takes the next file
receive 64
peer_sends "the first from a peer" 100001
check "e: the first is on the clipboard" "the first from a peer" "$(until_is "the first from a peer" paste)"
sleep 61
peer_sends "the second from a peer" 100002
check "e: the second takes its place" "the second from a peer" "$(until_is "the second from a peer" paste)"
sleep 2
check "e: and the launcher does not put the first back over it" "the second from a peer" "$(paste)"
sleep 65
check "e: its time is up: the clipboard is empty" "" "$(paste)"
check "e: and offers nothing" 0 "$(wl-paste --list-types 2> /dev/null | wc -l)"
stop_launcher
launcher
sleep 1
check "e: a restarted launcher does not put it back" "" "$(paste)"

echo
if [ "$fail" = 0 ]; then echo "all passed"; else echo "FAILED"; grep -v -e Gdk-WARNING -e '^$' "$LK_TMP/autark-launcher.log"; fi
exit "$fail"
