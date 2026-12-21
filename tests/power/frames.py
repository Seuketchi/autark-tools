#!/usr/bin/env python3
"""How smoothly each move ran, from what tests/power/frames.sh wrote: the bar's log (WAYLAND_DEBUG=1 and
GDK_DEBUG=frames) and the steps it took, one `HH:MM:SS.ffffff label` line each in local time.

  frames.py report DIR [--refresh HZ]   a line per kind of step, from DIR/autark-bar.log and DIR/steps.txt
  frames.py cc LOG                      where the Control Center's button is ("x y" on the bar), once it has opened
  frames.py selftest                    its tests
"""
import contextlib
import io
import os
import re
import sys
import tempfile
import unittest

STAMP = re.compile(r"^\[\s*(\d+):(\d+):([0-9.]+)\]")
LAYER = re.compile(r"get_layer_surface\(new id [^,]*, (wl_surface#\d+), [^\"]*\"([^\"]*)\"")
# A move's frames are the commits from its step to the next step, and no later than this: at rest nothing commits.
MOVE_WITHIN_MS = 900
# How long after its commit GDK says how a frame went.
PRESENTED_WITHIN_MS = 30
# The transparent surfaces that catch a click outside an open card: the bar's own, and the shared one.
CATCHERS = ("autark-island-outside", "autark-outside")
XDG_SURFACE = re.compile(r"get_xdg_surface\(new id (xdg_surface#\d+), (wl_surface#\d+)\)")
GET_POPUP = re.compile(r"(xdg_surface#\d+)\.get_popup\(new id [^,]*, [^,]*, (xdg_positioner#\d+)\)")
POSITIONER_SIZE = re.compile(r"(xdg_positioner#\d+)\.set_size\((\d+), \d+\)")
POSITIONER_ANCHOR = re.compile(r"(xdg_positioner#\d+)\.set_anchor_rect\((-?\d+), (-?\d+), (\d+), (\d+)\)")
# The Control Center's panel is 300 px wide (control/mod.rs); its popup is that and the popover's shadow.
CC_MIN_WIDTH = 300
GDK = re.compile(r"^Gdk-Message: (\d+):(\d+):([0-9.]+):.*frame_end=\s*([0-9.]+)")


def stamp_ms(h, m, s):
    return (int(h) * 3600 + int(m) * 60 + float(s)) * 1000


def popup_commits(log_text, min_width):
    """The commit times (ms of the UTC day) of the xdg_popups at least `min_width` wide when they were made: the
    Control Center, and not its button's tooltip."""
    roles, sizes, surfaces, times = {}, {}, set(), []
    for line in log_text.splitlines():
        size = POSITIONER_SIZE.search(line)
        if size:
            sizes[size.group(1)] = int(size.group(2))
        made = XDG_SURFACE.search(line)
        if made:
            roles[made.group(1)] = made.group(2)
        popup = GET_POPUP.search(line)
        if popup and popup.group(1) in roles:
            surface = roles[popup.group(1)]
            if sizes.get(popup.group(2), 0) >= min_width:
                surfaces.add(surface)
            else:
                surfaces.discard(surface)
        stamp = STAMP.match(line)
        if stamp and any(f"-> {s}.commit()" in line for s in surfaces):
            times.append(stamp_ms(*stamp.groups()))
    return times


def surface_commits(log_text, *namespaces):
    """The commit times (ms of the UTC day) of the layer surfaces with any of `namespaces`."""
    surfaces, times = set(), []
    for line in log_text.splitlines():
        made = LAYER.search(line)
        if made and made.group(2) in namespaces:
            surfaces.add(made.group(1))
        stamp = STAMP.match(line)
        if stamp and any(f"-> {s}.commit()" in line for s in surfaces):
            times.append(stamp_ms(*stamp.groups()))
    return times


def utc_offset(steps_text):
    """The local clock's offset from UTC in ms, from the steps file's `# utc-offset +HHMM` line."""
    for line in steps_text.splitlines():
        if line.startswith("# utc-offset"):
            z = line.split()[2]
            return (1 if z[0] == "+" else -1) * (int(z[1:3]) * 60 + int(z[3:5])) * 60_000
    return 0


def steps(steps_text):
    """(ms of the UTC day, label) for each step: the steps file is in local time, as GDK's lines are."""
    offset, out = utc_offset(steps_text), []
    for line in steps_text.splitlines():
        if not line.strip() or line.startswith("#"):
            continue
        stamp, label = line.split(" ", 1)
        out.append(((stamp_ms(*stamp.split(":")) - offset) % 86_400_000, label.strip()))
    return out


def client_frames(log_text, offset):
    """(ms of the UTC day, the client's layout and paint time in ms) for each of GDK_DEBUG=frames' lines."""
    out = []
    for line in log_text.splitlines():
        m = GDK.match(line)
        if m:
            out.append(((stamp_ms(*m.groups()[:3]) - offset) % 86_400_000, float(m.group(4))))
    return out


def percentile(values, q):
    values = sorted(values)
    return values[round(q * (len(values) - 1))] if values else 0.0


def move_between(times, t0, t1):
    """The commits of the move its step started at `t0`: up to the next step at `t1`, and MOVE_WITHIN_MS at most."""
    return [t for t in times if t0 <= t < min(t1, t0 + MOVE_WITHIN_MS)]


def control_center(log_text):
    """Where to click to open the Control Center, (x, y) on the bar: the middle of the button a popup as wide as the
    panel (300 px, plus its shadow) was anchored to. None until such a popup has been seen."""
    sizes, found = {}, None
    for line in log_text.splitlines():
        size = POSITIONER_SIZE.search(line)
        if size:
            sizes[size.group(1)] = int(size.group(2))
        anchor = POSITIONER_ANCHOR.search(line)
        if anchor and sizes.get(anchor.group(1), 0) >= CC_MIN_WIDTH:
            x, y, w, h = (int(v) for v in anchor.groups()[1:])
            found = (x + w // 2, y + h // 2)
    return found


def report(log_text, steps_text, refresh_hz):
    """One dict per kind of step, in the order they first come: how many moves, their frame rate and late frames."""
    island = surface_commits(log_text, "autark-island")
    popups = popup_commits(log_text, CC_MIN_WIDTH)
    catcher = surface_commits(log_text, *CATCHERS)
    client = client_frames(log_text, utc_offset(steps_text))
    interval = 1000 / refresh_hz
    kinds = {}
    taken = steps(steps_text)
    for i, (t0, label) in enumerate(taken):
        t1 = taken[i + 1][0] if i + 1 < len(taken) else float("inf")
        move = move_between(popups if label.startswith("cc-") else island, t0, t1)
        gaps = [b - a for a, b in zip(move, move[1:])]
        kind = kinds.setdefault(
            label, {"move": label, "moves": 0, "commits": 0, "frames": 0, "span": 0.0, "gaps": [], "late": 0, "catcher": 0, "client": []}
        )
        if move:
            kind["catcher"] += sum(1 for t in catcher if move[0] - 1 <= t <= move[-1] + 1)
            # A frame's GDK line is written once its presentation is known: a frame or two after its commit.
            kind["client"] += [cpu for t, cpu in client if move[0] <= t <= move[-1] + PRESENTED_WITHIN_MS]
        kind["moves"] += 1
        kind["commits"] += len(move)
        kind["frames"] += max(0, len(move) - 1)
        kind["span"] += move[-1] - move[0] if move else 0
        kind["gaps"] += gaps
        kind["late"] += sum(1 for g in gaps if g > 1.5 * interval)
    lines = []
    for kind in kinds.values():
        lines.append(
            {
                "move": kind["move"],
                "moves": kind["moves"],
                "frames_per_move": kind["commits"] / kind["moves"],
                "fps": kind["frames"] * 1000 / kind["span"] if kind["span"] else 0.0,
                "late": kind["late"],
                "gaps": len(kind["gaps"]),
                "late_percent": round(100 * kind["late"] / len(kind["gaps"])) if kind["gaps"] else 0,
                "catcher_commits_per_move": kind["catcher"] / kind["moves"],
                "client_ms_p50": percentile(kind["client"], 0.5),
                "client_ms_p95": percentile(kind["client"], 0.95),
                "client_ms_max": max(kind["client"], default=0.0),
            }
        )
    return lines


def wl_line(ms, text):
    """A WAYLAND_DEBUG line at `ms` milliseconds of the day."""
    s = ms / 1000
    return f"[{int(s // 3600):02d}:{int(s % 3600 // 60):02d}:{s % 60:09.6f}] {text}"


ISLAND = '{Default Queue}  -> zwlr_layer_shell_v1#20.get_layer_surface(new id zwlr_layer_surface_v1#54, wl_surface#46, nil, 3, "autark-island")'


def commits(surface, start_ms, gap_ms, count):
    return [wl_line(start_ms + i * gap_ms, f"{{mesa egl surface queue}}  -> {surface}.commit()") for i in range(count)]


class Report(unittest.TestCase):
    def test_a_move_at_every_vblank_is_full_rate_with_nothing_late(self):
        t0 = 10 * 3600 * 1000
        log = [wl_line(t0 - 5000, ISLAND)] + commits("wl_surface#46", t0 + 50, 1000 / 144, 41)
        steps = "# utc-offset +0000\n" + "10:00:00.000000 island-open\n"
        (line,) = report("\n".join(log), steps, 144)
        self.assertEqual(line["move"], "island-open")
        self.assertEqual(line["moves"], 1)
        self.assertAlmostEqual(line["fps"], 144, delta=1)
        self.assertEqual(line["late_percent"], 0)

    def test_frames_that_skip_a_vblank_are_late_and_local_step_times_are_put_in_utc(self):
        t0 = 2 * 3600 * 1000
        # Every other vblank for the first move, then a move with one 40 ms hitch among full-rate frames.
        log = [wl_line(t0 - 5000, ISLAND)]
        log += commits("wl_surface#46", t0 + 100, 2000 / 144, 21)
        log += commits("wl_surface#46", t0 + 2000, 1000 / 144, 10)
        log += commits("wl_surface#46", t0 + 2000 + 9 * 1000 / 144 + 40, 1000 / 144, 11)
        steps = "# utc-offset +0800\n10:00:00.000000 island-open\n10:00:02.000000 island-open\n"
        (line,) = report("\n".join(log), steps, 144)
        self.assertEqual(line["moves"], 2)
        # 20 + 20 frames: 20 gaps of 13.9 ms are late, and so is the one 40 ms gap.
        self.assertEqual(line["late_percent"], round(100 * 21 / 40))
        self.assertLess(line["fps"], 110)

    def test_a_move_counts_the_catchers_commits_and_the_clients_frame_times(self):
        t0 = 10 * 3600 * 1000
        catcher = ISLAND.replace("#54", "#74").replace("#46", "#71").replace('"autark-island"', '"autark-island-outside"')
        log = [wl_line(t0 - 5000, ISLAND), wl_line(t0 - 10, catcher)]
        log += commits("wl_surface#46", t0 + 50, 10, 11)
        log += commits("wl_surface#71", t0 + 51, 10, 6)
        # GDK's frame lines are stamped in local time (+0100 here): 11:00 local is 10:00 UTC. One long frame.
        for i, cpu in enumerate([2.0, 3.0, 2.0, 40.0, 2.0]):
            log.append(f"Gdk-Message: 11:00:00.{60 + 10 * i:03d}:    {i}: layout_start=0.1  paint_start=0.2  frame_end={cpu} present=12.0")
        steps = "# utc-offset +0100\n11:00:00.000000 island-open\n"
        (line,) = report("\n".join(log), steps, 144)
        self.assertEqual(line["catcher_commits_per_move"], 6)
        self.assertEqual(line["client_ms_p50"], 2.0)
        self.assertEqual(line["client_ms_max"], 40.0)


    def test_a_cold_open_that_stalls_before_moving_is_one_move_with_its_stall_late(self):
        t0 = 10 * 3600 * 1000
        log = [wl_line(t0 - 5000, ISLAND)]
        log += commits("wl_surface#46", t0 + 50, 1, 1)
        log += commits("wl_surface#46", t0 + 480, 1000 / 144, 30)
        steps = "10:00:00.000000 island-open-cold\n10:00:01.200000 island-close\n"
        line = report("\n".join(log), steps, 144)[0]
        self.assertEqual(line["frames_per_move"], 31)
        self.assertEqual(line["late"], 1)


class ControlCenter(unittest.TestCase):
    def test_the_control_center_is_the_bar_popup_as_wide_as_its_panel(self):
        tooltip = [
            wl_line(1000, "{Default Queue}  -> xdg_positioner#63.set_size(112, 32)"),
            wl_line(1001, "{Default Queue}  -> xdg_positioner#63.set_anchor_rect(1587, 0, 30, 24)"),
        ]
        panel = [
            wl_line(2000, "{Default Queue}  -> xdg_positioner#78.set_size(360, 354)"),
            wl_line(2001, "{Default Queue}  -> xdg_positioner#78.set_anchor_rect(1700, 0, 28, 24)"),
        ]
        self.assertIsNone(control_center("\n".join(tooltip)))
        self.assertEqual(control_center("\n".join(tooltip + panel)), (1714, 12))

    def test_opening_the_control_center_is_measured_on_its_popup(self):
        t0 = 10 * 3600 * 1000
        log = [
            wl_line(t0 - 5000, ISLAND),
            wl_line(t0 + 20, "{Default Queue}  -> xdg_positioner#63.set_size(360, 354)"),
            wl_line(t0 + 20, "{Default Queue}  -> xdg_wm_base#37.get_xdg_surface(new id xdg_surface#79, wl_surface#68)"),
            wl_line(t0 + 20, " -> xdg_surface#79.get_popup(new id xdg_popup#80, nil, xdg_positioner#63)"),
        ]
        # A popup that pops: three commits, nothing between them and the end.
        log += commits("wl_surface#68", t0 + 30, 3, 3)
        # Its button's tooltip comes half a second later: a popup too, but not the Control Center's.
        log += [
            wl_line(t0 + 520, "{Default Queue}  -> xdg_positioner#90.set_size(112, 32)"),
            wl_line(t0 + 520, "{Default Queue}  -> xdg_wm_base#37.get_xdg_surface(new id xdg_surface#91, wl_surface#92)"),
            wl_line(t0 + 520, " -> xdg_surface#91.get_popup(new id xdg_popup#93, nil, xdg_positioner#90)"),
        ]
        log += commits("wl_surface#92", t0 + 525, 3, 2)
        # The Island goes on with something of its own; that is not the Control Center.
        log += commits("wl_surface#46", t0 + 30, 7, 20)
        (line,) = report("\n".join(log), "10:00:00.000000 cc-open\n", 144)
        self.assertEqual(line["frames_per_move"], 3)


class Command(unittest.TestCase):
    def test_report_prints_a_line_per_move_with_its_fps_and_late_frames(self):
        t0 = 10 * 3600 * 1000
        log = [wl_line(t0 - 5000, ISLAND)] + commits("wl_surface#46", t0 + 50, 1000 / 144, 41)
        with tempfile.TemporaryDirectory() as folder:
            with open(os.path.join(folder, "autark-bar.log"), "w") as f:
                f.write("\n".join(log))
            with open(os.path.join(folder, "steps.txt"), "w") as f:
                f.write("# utc-offset +0000\n10:00:00.000000 island-open\n")
            out = io.StringIO()
            with contextlib.redirect_stdout(out):
                code = main(["report", folder, "--refresh", "144"])
        self.assertEqual(code, 0)
        self.assertRegex(out.getvalue(), r"island-open +moves=1 .*fps=14[34]\.\d .*late=0/40 \(0%\)")


def print_report(folder, refresh_hz):
    with open(os.path.join(folder, "autark-bar.log"), errors="replace") as f:
        log_text = f.read()
    with open(os.path.join(folder, "steps.txt")) as f:
        steps_text = f.read()
    for line in report(log_text, steps_text, refresh_hz):
        print(
            f"{line['move']:18} moves={line['moves']} frames/move={line['frames_per_move']:.1f}"
            f" fps={line['fps']:.1f} (panel {refresh_hz:g})"
            f" late={line['late']}/{line['gaps']} ({line['late_percent']}%)"
            f" catcher-commits/move={line['catcher_commits_per_move']:.1f}"
            f" client-ms p50={line['client_ms_p50']:.1f} p95={line['client_ms_p95']:.1f} max={line['client_ms_max']:.1f}"
        )


def main(argv):
    if argv[:1] == ["selftest"]:
        unittest.main(argv=[sys.argv[0]], exit=True)
    if argv[:1] == ["report"] and len(argv) in (2, 4):
        refresh_hz = float(argv[3]) if len(argv) == 4 and argv[2] == "--refresh" else 60.0
        print_report(argv[1], refresh_hz)
        return 0
    if argv[:1] == ["cc"] and len(argv) == 2:
        with open(argv[1], errors="replace") as f:
            found = control_center(f.read())
        if found is None:
            return 1
        print(*found)
        return 0
    print(__doc__, file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
