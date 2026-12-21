# Activity: Ports and Quit apps, what the reference does and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a ports view and a quit-apps list in its monitor.
This file is the list, written from the owner's description: **nothing here is its code, its wording or its layout**.

## Ports (a tab in Activity, `autark-monitor --tab ports`)

- **What is listed:** TCP sockets in the listen state and UDP sockets that are bound, from `/proc/net/{tcp,tcp6,udp,udp6}`.
  One row per port and address; the same listener seen on both IP families is one row. Wildcards read `*`, an IPv4 address mapped
  into IPv6 reads as IPv4.
- **The app:** the process that holds the socket, found through the `socket:[inode]` links in `/proc/<pid>/fd`; its name is the
  app's name from `autark-stats` when it belongs to one, else the process name. Only the user's own processes can be read, so a
  port held by another user (sshd, the DNS cache) has no app and its Stop is off.
- **Stop:** asks the process to end with SIGTERM, which it can answer. It never kills, and never stops init or Activity itself.
- **Search** filters by port or app.
- `AUTARK_PROC_ROOT` points the tab at a made-up `/proc` tree; the look harness uses it so a shot never shows (or touches) the
  real machine's ports.

## Quit apps (a button in the header, `autark-monitor --quit-apps`)

- A list of what is running (apps the user started, not the desktop's services nor Activity), a **Quit** on each row, and
  **Quit all** and **Quit all but frontmost**.
- **A polite close comes first:** an app with windows is asked to close each of them over Wayfire's IPC (`window-rules/close-view`,
  as its close button would), so it can ask about unsaved work. An app with no window is sent SIGTERM. Nothing is sent SIGKILL.
- The frontmost app is the one that owns the window Wayfire calls activated, else the window used last.
- A row says **Closing…** for eight seconds after the ask; an app still running after that says **Still open** and its button
  becomes **Force quit** (the same kill as the Force quit dialog), which is a click away and never automatic.

## Where we differ on purpose

- Ports has no IPv6 scope/interface detail, no connection counts and no "open in browser".
- UDP rows are only sockets bound with a port and an owner; the kernel's own (inode 0) are left out.
- No Wayfire (IPC off) means no windows, so every app is asked with SIGTERM; the row says so by the app leaving or going "Still open".
- Ports is read each second only while the tab is showing.
