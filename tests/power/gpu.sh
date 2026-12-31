#!/bin/sh
# What a blur rule costs the compositor: Wayfire's GPU and CPU time under today's rule and under data/wayfire/blur.ini,
# on the look harness's private desktop (tests/look/session.sh: its own session bus, HOME and XDG_RUNTIME_DIR, and a
# headless Wayfire on the real GPU) at 1920x1080 144 Hz. It never touches the live session.
#
#   tests/power/gpu.sh [--bin DIR] [--secs N] [--runs N] [--out FILE]
#   tests/power/gpu.sh selftest
#
# The GPU time is from /proc/<Wayfire>/fdinfo (i915 and amdgpu count nanoseconds per engine, xe counts cycles), the CPU
# time from /proc/<Wayfire>/stat. Both rules run with blur.ini's other settings. The rules alternate, --runs times
# each (default 2), over --secs seconds per case (default 8), and the load average is printed with every case: run it
# on an idle machine. --out keeps every sample as tab-separated lines. It ends with a table of the means and of the new
# rule's cost over today's.
#
# The cases, each with a window as today's apps draw it (nearly solid) and one of see-through glass (foot under an
# org.autark app id, 60 % solid: the worst case):
#   still     a window with nothing moving
#   printing  a terminal that keeps printing
#   drag      a window dragged in circles (with Super, the move plugin's own binding)
#   video     a 1080p video (30 frames a second) playing behind the window
#   menu      an app menu held open while the pointer goes over its rows
# Today's window is Files (and for printing, foot at 95 %). The see-through menu is Files' menu at 60 %, by a gtk.css
# of the private HOME.
#
# Build first:  cargo build --release -p autark-wallpaper -p autark-bar -p autark-dock -p autark-files
# Needs what the harness needs, foot, and gst-launch-1.0 with videotestsrc, videoconvert and glimagesink.
set -u
HERE=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$HERE/../.." && pwd)
BIN=$ROOT/target/release
SECS=8
RUNS=2
OUT=
# The rule the laptop runs today (docs/design/macos-look.md section 4.1, before blur.ini).
TODAY='(type is "panel") | ((type is "overlay") & !(app_id is "autark-island") & !(app_id is "autark-outside") & !(app_id is "autark-island-outside")) | (app_id is "org.autark.Settings")'

work=$(mktemp -d /tmp/gpu-cost.XXXXXX) || exit 1
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT TERM

# The sampling and the table are Python, run from the temporary folder; wf.py drives the compositor.
cat >"$work/gpu.py" <<'EOF'
import math, os, sys, time, unittest

sys.path.insert(0, sys.argv[1])
import wf


def engines(texts):
    """What one process's fdinfo files say its GPU engines have done: {(client, engine): (busy, total)}. busy is in
    ns with total None (i915, amdgpu), or in cycles with the engine's total cycles (xe). A client with several file
    descriptors is counted once."""
    out = {}
    for text in texts:
        keys = dict(line.split(":", 1) for line in text.splitlines() if ":" in line)
        client = keys.get("drm-client-id", "").strip()
        if not client:
            continue
        client = (keys.get("drm-pdev", "").strip(), client)
        for key, value in keys.items():
            if key.startswith("drm-engine-") and not key.startswith("drm-engine-capacity-"):
                out[client, key[len("drm-engine-") :]] = (int(value.split()[0]), None)
            elif key.startswith("drm-cycles-"):
                engine = key[len("drm-cycles-") :]
                out[client, engine] = (int(value), int(keys["drm-total-cycles-" + engine]))
    return out


def gpu_ms(before, after, seconds):
    """The GPU time between two readings of engines(), in ms."""
    if not after:
        raise ValueError("no GPU counters in the compositor's fdinfo")
    ms = 0.0
    for key, (busy, total) in after.items():
        busy_before, total_before = before.get(key, (0, 0 if total is not None else None))
        if total is None:
            ms += (busy - busy_before) / 1e6
        elif total > total_before:
            ms += (busy - busy_before) / (total - total_before) * seconds * 1000
    return ms


def table(lines):
    """The samples (rule, run, case, window, gpu ms/s, cpu ms/s, MHz, load) as a markdown table of means."""
    samples = {}
    for line in lines:
        rule, _, case, window, *values = line.split("\t")
        samples.setdefault((case, window), {}).setdefault(rule, []).append([float(v) for v in values])

    def ratio(new, today):
        # Under 1 ms in every second the compositor is all but asleep, and a ratio would be of noise.
        return "%.2f" % (new / today) if today >= 1 else "-"

    out = [
        "| case | window | GPU today | GPU new | ratio | CPU today | CPU new | ratio | GPU MHz today / new |",
        "| --- | --- | --- | --- | --- | --- | --- | --- | --- |",
    ]
    for (case, window), rules in samples.items():
        today, new = ([sum(c) / len(c) for c in zip(*rules[rule])] for rule in ("today", "new"))
        out.append(
            "| %s | %s | %.1f | %.1f | %s | %.1f | %.1f | %s | %.0f / %.0f |"
            % (case, window, today[0], new[0], ratio(new[0], today[0]), today[1], new[1], ratio(new[1], today[1]), today[2], new[2])
        )
    return "\n".join(out)


class Tests(unittest.TestCase):
    I915 = "drm-driver:\ti915\ndrm-pdev:\t0000:00:02.0\ndrm-client-id:\t7\ndrm-engine-render:\t%d ns\n" \
        "drm-engine-copy:\t%d ns\ndrm-engine-capacity-video:\t2\n"
    XE = "drm-driver:\txe\ndrm-client-id:\t3\ndrm-cycles-rcs:\t%d\ndrm-total-cycles-rcs:\t%d\n"

    def test_nanoseconds_are_summed_over_engines_and_a_client_counted_once(self):
        before = engines([self.I915 % (1_000_000, 0), self.I915 % (1_000_000, 0), "pos:\t0\n"])
        after = engines([self.I915 % (41_000_000, 2_000_000), self.I915 % (41_000_000, 2_000_000)])
        self.assertAlmostEqual(gpu_ms(before, after, 1.0), 42.0)

    def test_cycles_become_time_by_their_share_of_the_engines_total(self):
        before = engines([self.XE % (100, 1000)])
        after = engines([self.XE % (350, 2000)])
        self.assertAlmostEqual(gpu_ms(before, after, 8.0), 2000.0)

    def test_a_process_with_no_gpu_counters_is_an_error_not_a_zero(self):
        with self.assertRaises(ValueError):
            gpu_ms(engines(["pos:\t0\n"]), engines(["pos:\t0\n"]), 1.0)

    def test_the_table_has_the_mean_of_each_rule_and_the_new_one_over_todays(self):
        lines = [
            "today\t1\tvideo\tglass\t10\t20\t300\t1.0",
            "new\t1\tvideo\tglass\t30\t80\t500\t1.5",
            "today\t2\tvideo\tglass\t20\t20\t300\t1.0",
            "new\t2\tvideo\tglass\t30\t80\t500\t2.5",
        ]
        rows = table(lines).splitlines()
        self.assertIn("| video | glass | 15.0 | 30.0 | 2.00 | 20.0 | 80.0 | 4.00 | 300 / 500 |", rows)

    def test_a_cost_of_next_to_nothing_has_no_ratio(self):
        lines = ["today\t1\tstill\ttoday\t0.0\t0\t300\t1", "new\t1\tstill\ttoday\t0.2\t0\t300\t1"]
        self.assertIn("| still | today | 0.0 | 0.2 | - | 0.0 | 0.0 | - | 300 / 300 |", table(lines).splitlines())


def read_fdinfo(pid):
    texts = []
    for name in os.listdir("/proc/%d/fdinfo" % pid):
        try:
            with open("/proc/%d/fdinfo/%s" % (pid, name)) as f:
                texts.append(f.read())
        except OSError:
            pass
    return texts


def cpu_ms(pid):
    with open("/proc/%d/stat" % pid) as f:
        fields = f.read().rsplit(") ", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) * 1000 / os.sysconf("SC_CLK_TCK")


def number(path):
    try:
        with open(path) as f:
            return float(f.read())
    except (OSError, ValueError):
        return 0.0


def button(mode):
    wf.checked(wf.call("stipc/feed_button", {"combo": "BTN_LEFT", "mode": mode}))


def super_key(down):
    wf.checked(wf.call("stipc/feed_key", {"key": "KEY_LEFTMETA", "state": down}))


def places():
    return [(v["id"], v["geometry"]["x"], v["geometry"]["y"]) for v in wf.views()]


def measure(pid, seconds, freq_file, activity, args):
    """Wayfire's cost over `seconds` while the activity goes on: "gpu_ms/s cpu_ms/s MHz load"."""
    if activity == "drag":
        # Super and the left button, the move plugin's own binding: it takes any window hold of anywhere.
        x, y = args
        wf.move(x, y)
        where = places()
        super_key(True)
        button("press")
    start = time.monotonic()
    before, cpu_before = engines(read_fdinfo(pid)), cpu_ms(pid)
    freqs, step, next_freq = [], 0, start
    while (now := time.monotonic()) - start < seconds:
        if now >= next_freq:
            freqs.append(number(freq_file))
            next_freq += 0.25
        if activity == "drag":
            # A circle of 150 px every two seconds, a step for every frame of the screen.
            turn = (now - start) * math.pi
            wf.move(int(args[0] + 150 * math.sin(turn)), int(args[1] + 150 * (1 - math.cos(turn))))
            step = 1 / 144
        elif activity == "hover":
            # Down and up the menu's rows, ten rows a second.
            x, top, bottom = args
            rows = max(1, (bottom - top) // 28)
            at = int((now - start) * 10) % (2 * rows)
            wf.move(x, top + 28 * (at if at < rows else 2 * rows - at))
            step = 0.1
        else:
            step = 0.25
        time.sleep(step)
    took = time.monotonic() - start
    after, cpu_after = engines(read_fdinfo(pid)), cpu_ms(pid)
    if activity == "drag":
        # Let go away from the start: a window that did not come along would leave us measuring the pointer alone.
        # (Wayfire moves the window's geometry only once it is let go.)
        wf.move(x + 150, y + 150)
        time.sleep(0.1)
        button("release")
        super_key(False)
        time.sleep(0.3)
        if places() == where:
            raise ValueError("no window moved with the pointer")
    return "%.1f\t%.1f\t%.0f\t%.2f" % (
        gpu_ms(before, after, took) / took,
        (cpu_after - cpu_before) / took,
        sum(freqs) / len(freqs),
        os.getloadavg()[0],
    )


if __name__ == "__main__":
    command, rest = sys.argv[2], sys.argv[3:]
    if command == "selftest":
        unittest.main(argv=["gpu.sh selftest"])
    elif command == "measure":
        print(measure(int(rest[0]), float(rest[1]), rest[2], rest[3], [int(v) for v in rest[4:]]))
    elif command == "table":
        with open(rest[0]) as f:
            print(table(f.read().splitlines()))
EOF
py() { python3 -I "$work/gpu.py" "$ROOT/tests/look" "$@"; }

[ "${1:-}" != selftest ] || { py selftest; exit; }
while [ $# -gt 1 ]; do
  case $1 in
    --bin) BIN=$2; shift 2 ;;
    --secs) SECS=$2; shift 2 ;;
    --runs) RUNS=$2; shift 2 ;;
    --out) OUT=$2; shift 2 ;;
    *) break ;;
  esac
done
[ $# -eq 0 ] || { sed -n '2,26p' "$0" >&2; exit 2; }
for f in autark-wallpaper autark-bar autark-dock autark-files; do
  [ -x "$BIN/$f" ] || { echo "gpu.sh: no $BIN/$f (build it first)" >&2; exit 2; }
done
for f in foot gst-launch-1.0; do
  command -v $f >/dev/null || { echo "gpu.sh: no $f" >&2; exit 2; }
done
NEW=$(sed -n 's/^blur_by_default *= *//p' "$ROOT/data/wayfire/blur.ini")
[ -n "$NEW" ] || { echo "gpu.sh: no blur_by_default in data/wayfire/blur.ini" >&2; exit 2; }

AUTARK_BIN=$BIN
LK_SOURCE=$ROOT/tests/look/session.sh
LOOK=frost
export AUTARK_BIN LK_SOURCE LOOK
# shellcheck source=../look/session.sh
. "$ROOT/tests/look/session.sh"
trap 'session_stop; rm -rf "$work"; [ -z "$LK_LEFT" ] || { echo "gpu.sh: left running: $LK_LEFT" >&2; exit 1; }' EXIT

fail() {
  echo "gpu.sh: $*" >&2
  exit 1
}
wf() { python3 -I "$ROOT/tests/look/wf.py" "$@"; }

# "x y width height" of the first view whose app-id has TEXT, or with "popup", of the popup that is open.
geometry() {
  wf call window-rules/list-views | python3 -I -c 'import json, sys
want = sys.argv[1]
for v in json.load(sys.stdin):
    if (v["type"] == "unmanaged") if want == "popup" else (want in v["app-id"]):
        print(*(int(v["geometry"][k]) for k in ("x", "y", "width", "height")))
        break
else:
    sys.exit("gpu.sh: no %s is up" % want)' "$1"
}

# What one case starts is ended with it.
CASE_PIDS=
started() {
  CASE_PIDS="$CASE_PIDS $!"
}
end_case() {
  # shellcheck disable=SC2086
  kill $CASE_PIDS 2>/dev/null
  # shellcheck disable=SC2086
  wait $CASE_PIDS 2>/dev/null
  CASE_PIDS=
  rm -f "$XDG_CONFIG_HOME/gtk-4.0/gtk.css"
  sleep 1
}

mock() { # ALPHA COMMAND...
  alpha=$1
  shift
  foot --app-id org.autark.Mock -o colors-dark.alpha="$alpha" -o colors-light.alpha="$alpha" -w 1200x712 "$@" >"$LK_TMP/foot.log" 2>&1 &
  started
  LK_PIDS="$LK_PIDS $!"
  session_wait_view org.autark.Mock || fail "no mock window (see $LK_TMP/foot.log)"
}
files() {
  session_run autark-files
  started
  session_wait_view org.autark.Files || fail "no Files window"
}
# The video covers the screen: a window opened after it is on top. (glimagesink, as waylandsink crashes when a second
# window opens.)
video() {
  gst-launch-1.0 -q videotestsrc is-live=true pattern=ball ! video/x-raw,width=1920,height=1080,framerate=30/1 ! \
    videoconvert ! glimagesink >"$LK_TMP/video.log" 2>&1 &
  started
  LK_PIDS="$LK_PIDS $!"
  session_wait_view gst || fail "no video (see $LK_TMP/video.log)"
  sleep 1
  wf place gst 0 0 1920 1080
}
window() { # today's|glass, for the cases that do not print
  if [ "$1" = glass ]; then mock 0.6 sleep 600; else files; fi
}

sample() { # CASE WINDOW ACTIVITY [ARGS...]
  case_name=$1 kind=$2
  shift 2
  sleep 2
  values=$(py measure "$LK_WAYFIRE" "$SECS" "$freq" "$@") || fail "$case_name, $kind: not measured"
  line=$(printf '%s\t%s\t%s\t%s\t%s' "$rule" "$run" "$case_name" "$kind" "$values")
  # Anything but a still window keeps the GPU busy: a zero is a case that did not happen (a video that died, say).
  [ "$case_name" = still ] || [ "$(printf '%s' "$values" | cut -f1)" != 0.0 ] ||
    fail "$case_name, $kind: nothing was drawn"
  echo "$line" >>"$work/samples.tsv"
  [ -z "$OUT" ] || echo "$line" >>"$OUT"
  echo "$line" | awk -F '\t' '{ printf "%-5s run %s  %-8s %-7s  GPU %7.1f ms/s  CPU %6.1f ms/s  %4.0f MHz  load %s\n", $1, $2, $3, $4, $5, $6, $7, $8 }'
}

# Right-clicks in the Files window until its menu is up, and leaves the menu's geometry in MENU ("x y width height"). A busy machine can
# take a while over either, so this asks rather than waits a set time.
open_menu() {
  sleep 1
  at=$(geometry org.autark.Files) || fail "no Files window"
  tries=0
  set -- $at
  until popup=$(geometry popup 2>/dev/null); do
    tries=$((tries + 1))
    [ $tries -le 10 ] || fail "the Files menu never opened"
    wf click $(($1 + 700)) $(($2 + 200)) BTN_RIGHT
    sleep 1
  done
  MENU=$popup
}

# The middle of a view: "x y".
middle() { # APP_ID
  set -- $(geometry "$1")
  echo "$(($1 + $3 / 2)) $(($2 + $4 / 2))"
}

cases() {
  for kind in "today's" glass; do
    window $kind
    sample still $kind none
    app=org.autark.Files
    [ $kind != glass ] || app=org.autark.Mock
    # shellcheck disable=SC2046 # x and y
    sample drag $kind drag $(middle $app)
    end_case

    alpha=0.95
    [ $kind != glass ] || alpha=0.6
    # shellcheck disable=SC2016 # expanded by the shell in the window
    mock $alpha sh -c 'i=0; while :; do i=$((i + 1)); echo "$i the quick brown fox jumps over the lazy dog $i"; sleep 0.02; done'
    sample printing $kind none
    end_case

    video
    window $kind
    sample video $kind none
    end_case

    if [ $kind = glass ]; then
      mkdir -p "$XDG_CONFIG_HOME/gtk-4.0"
      echo 'popover > contents { background: rgba(255, 255, 255, 0.6); }' >"$XDG_CONFIG_HOME/gtk-4.0/gtk.css"
    fi
    files
    open_menu
    # shellcheck disable=SC2086 # x, y, width and height
    set -- $MENU
    sample menu $kind hover $(($1 + $3 / 2)) $(($2 + 50)) $(($2 + $4 - 70))
    end_case
  done
}

session() { # today|new, with the run's number in $run
  rule=$1
  blur_rule=$TODAY
  [ $rule = today ] || blur_rule=$NEW
  {
    cat <<EOF
[core]
plugins = place ipc ipc-rules stipc animate session-lock foreign-toplevel move blur
preferred_decoration_mode = client

[output:HEADLESS-1]
mode = 1920x1080@144000
position = 0,0

EOF
    # blur.ini is one section: its rule is left out and this run's goes at its end.
    grep -v '^blur_by_default' "$ROOT/data/wayfire/blur.ini"
    printf 'blur_by_default = %s\n' "$blur_rule"
  } >"$work/wayfire.ini"
  WAYFIRE_INI=$work/wayfire.ini
  export WAYFIRE_INI
  session_start light || exit 1
  freq=
  for f in "/sys/class/drm/${WLR_RENDER_DRM_DEVICE##*/}"/device/drm/card*/gt_cur_freq_mhz; do freq=$f; done
  for app in autark-wallpaper autark-bar autark-dock; do
    session_run $app
    session_wait_view $app || fail "no $app"
  done
  cases
  session_stop
  [ -z "$LK_LEFT" ] || exit 1
}

: >"$work/samples.tsv"
[ -z "$OUT" ] || : >"$OUT" || exit 2
printf 'machine: %s, %s threads, Linux %s\n' "$(sed -n 's/^model name[^:]*: //p' /proc/cpuinfo | head -n 1)" "$(nproc)" "$(uname -r)"
node=${WLR_RENDER_DRM_DEVICE:-$(lk_render_node)}
printf 'render node: %s (%s); output 1920x1080 @ 144 Hz; %s s a case, %s runs of each rule\n' \
  "$node" "$(basename "$(readlink -f "/sys/class/drm/${node##*/}/device/driver")")" "$SECS" "$RUNS"
run=1
while [ $run -le "$RUNS" ]; do
  session today
  session new
  run=$((run + 1))
done
echo
py table "$work/samples.tsv"
