#!/usr/bin/env python3
"""A small Wayfire IPC client for the look harness (standard library only).

  wf.py call METHOD [JSON]           one raw call, printing the reply
  wf.py views                        the views Wayfire has, one "app-id<TAB>title<TAB>type" per line
  wf.py wait-view TEXT [SECONDS]     waits until a view's app-id or title contains TEXT (default 15 s); exit 1 if none
  wf.py move X Y                     moves the pointer to X, Y (needs the stipc plugin)
  wf.py click X Y [BTN_LEFT]         moves there and clicks
  wf.py drag X1 Y1 X2 Y2             presses at X1, Y1, moves to X2, Y2 in steps and lets go
  wf.py view TEXT                    the first view whose app-id or title has TEXT, as JSON (geometry, minimized, ...)
  wf.py place TEXT X Y W H           moves and sizes that view (its whole frame, title bar included)
  wf.py key COMBO...                 presses and releases keys, each a combo such as KEY_T or "<ctrl> KEY_A"
  wf.py type TEXT                    types letters, digits and spaces as key presses

The socket is the one in $XDG_RUNTIME_DIR named for $WAYLAND_DISPLAY, and only a harness session's (a /tmp/lk.* folder).
"""

import glob
import json
import os
import socket
import struct
import sys
import time


def socket_path():
    """Wayfire's IPC socket inside $XDG_RUNTIME_DIR, and nowhere else.

    $WAYFIRE_SOCKET is deliberately not read: a real session exports it, and a harness that followed it would send
    its clicks and keys to the desktop it is run from.
    """
    runtime = os.environ.get("XDG_RUNTIME_DIR", "")
    if not runtime.startswith("/tmp/lk."):
        raise OSError(f"XDG_RUNTIME_DIR is {runtime!r}, not a harness session's (/tmp/lk.*): refusing to touch it")
    wanted = os.environ.get("WAYLAND_DISPLAY", "")
    found = sorted(glob.glob(os.path.join(runtime, "wayfire-*.socket")))
    for path in found:
        if wanted and wanted in os.path.basename(path):
            return path
    if found:
        return found[0]
    raise OSError(f"no Wayfire socket in {runtime!r}")


def call(method, data=None, path=None):
    message = json.dumps({"method": method, "data": data or {}}).encode()
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
        s.settimeout(10)
        s.connect(path or socket_path())
        s.sendall(struct.pack("<I", len(message)) + message)
        header = recv(s, 4)
        (length,) = struct.unpack("<I", header)
        return json.loads(recv(s, length))


def recv(s, n):
    out = b""
    while len(out) < n:
        chunk = s.recv(n - len(out))
        if not chunk:
            raise OSError("Wayfire closed the connection")
        out += chunk
    return out


def checked(reply):
    if isinstance(reply, dict) and "error" in reply:
        raise OSError(f"Wayfire: {reply['error']}")
    return reply


def views():
    reply = checked(call("window-rules/list-views"))
    return reply if isinstance(reply, list) else reply.get("views", [])


def wait_view(text, seconds):
    deadline = time.time() + seconds
    while time.time() < deadline:
        try:
            for view in views():
                if text.lower() in f"{view.get('app-id', '')} {view.get('title', '')}".lower():
                    return True
        except OSError:
            pass
        time.sleep(0.2)
    return False


def find_view(text):
    for view in views():
        if text.lower() in f"{view.get('app-id', '')} {view.get('title', '')}".lower():
            return view
    raise OSError(f"no view with {text!r}")


def move(x, y):
    checked(call("stipc/move_cursor", {"x": x, "y": y}))


def click(x, y, button="BTN_LEFT"):
    move(x, y)
    checked(call("stipc/feed_button", {"combo": button, "mode": "full"}))


def drag(x1, y1, x2, y2, steps=12):
    move(x1, y1)
    checked(call("stipc/feed_button", {"combo": "BTN_LEFT", "mode": "press"}))
    for n in range(1, steps + 1):
        time.sleep(0.05)
        move(x1 + (x2 - x1) * n // steps, y1 + (y2 - y1) * n // steps)
    time.sleep(0.3)
    checked(call("stipc/feed_button", {"combo": "BTN_LEFT", "mode": "release"}))


MODIFIERS = {"<shift>": "KEY_LEFTSHIFT", "<ctrl>": "KEY_LEFTCTRL", "<alt>": "KEY_LEFTALT", "<super>": "KEY_LEFTMETA"}


def key(combo):
    """Presses and releases a combo: modifiers like <shift> first, then the key."""
    words = combo.split()
    held = [MODIFIERS[w] for w in words if w in MODIFIERS]
    keys = [w for w in words if w not in MODIFIERS]
    for k in held:
        checked(call("stipc/feed_key", {"key": k, "state": True}))
    for k in keys:
        checked(call("stipc/feed_key", {"key": k, "state": True}))
        checked(call("stipc/feed_key", {"key": k, "state": False}))
    for k in reversed(held):
        checked(call("stipc/feed_key", {"key": k, "state": False}))


KEYS = {" ": "KEY_SPACE", ".": "KEY_DOT", "-": "KEY_MINUS", "/": "KEY_SLASH", "~": "<shift> KEY_GRAVE"}


def type_text(text):
    for ch in text:
        if ch in KEYS:
            combo = KEYS[ch]
        elif ch.isalpha():
            combo = ("<shift> " if ch.isupper() else "") + "KEY_" + ch.upper()
        elif ch.isdigit():
            combo = "KEY_" + ch
        else:
            raise ValueError(f"cannot type {ch!r}")
        key(combo)
        time.sleep(0.05)


def main(argv):
    if not argv or argv[0] in ("-h", "--help"):
        print(__doc__)
        return 0
    cmd, rest = argv[0], argv[1:]
    if cmd == "call":
        print(json.dumps(call(rest[0], json.loads(rest[1]) if len(rest) > 1 else None)))
    elif cmd == "views":
        for view in views():
            print("\t".join(str(view.get(k, "")) for k in ("app-id", "title", "type")))
    elif cmd == "wait-view":
        return 0 if wait_view(rest[0], float(rest[1]) if len(rest) > 1 else 15) else 1
    elif cmd == "move":
        move(int(rest[0]), int(rest[1]))
    elif cmd == "click":
        click(int(rest[0]), int(rest[1]), rest[2] if len(rest) > 2 else "BTN_LEFT")
    elif cmd == "drag":
        drag(*(int(arg) for arg in rest[:4]))
    elif cmd == "view":
        print(json.dumps(find_view(rest[0])))
    elif cmd == "place":
        x, y, w, h = (int(arg) for arg in rest[1:5])
        data = {"id": find_view(rest[0])["id"], "geometry": {"x": x, "y": y, "width": w, "height": h}}
        checked(call("window-rules/configure-view", data))
    elif cmd == "key":
        for combo in rest:
            key(combo)
    elif cmd == "type":
        type_text(" ".join(rest))
    else:
        print(__doc__, file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except (OSError, ValueError, IndexError, json.JSONDecodeError) as err:
        print(f"wf.py: {err}", file=sys.stderr)
        sys.exit(2)
