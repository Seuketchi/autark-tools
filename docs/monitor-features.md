# Activity: Ports and quitting apps, what the reference does and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) has a ports view and a quit-apps list in its monitor.
This file is the list, written from the owner's description: **nothing here is its code, its wording or its layout**.

## The window

- **The sidebar** lists the pages: Processor, Memory, Graphics card (only on a laptop with a card), Energy, Disk, Network
  and Ports, each with its figure now. Alt+1 to Alt+7 open them, and Alt+3 does nothing without a card. `--tab NAME` opens
  on a page by its title, or `cpu`.
- **The toolbar** has Quit, Force quit…, Details, the ⋯ menu and the search. Network and Ports don't list apps, so only ⋯
  and the search are there. A right click on a row, or the Menu key, offers Quit, Force quit… and Details.
- **`--cause`** opens the Processor page with the search cleared and Details closed, and picks the app its first line
  names, if it names one. The "Open Activity" button of a processor or temperature alert runs it.
- `--force-quit` opens just the Force quit dialog, and `--quit-apps` just the Quit apps list.

## Which rows are offered

| Row | Quit | Force quit… |
| --- | --- | --- |
| An app started by the launcher | yes | yes |
| One of its processes | no: one process is force quit or left | yes |
| An app started some other way, such as from a terminal or the login session | no | no |
| A part of the desktop, and Activity itself | no | no |
| Background (the group, folded to one row) | no: open the group | no: open the group |

The button's tip says why it is off. Every button that ends something is also off while the figures are old or not there.

## Ports (a page in Activity, `autark-monitor --tab ports`)

- **What is listed:** TCP sockets in the listen state and UDP sockets that are bound, from `/proc/net/{tcp,tcp6,udp,udp6}`.
  One row per port and address; the same listener seen on both IP families is one row. Wildcards read `Any`, an IPv4
  address mapped into IPv6 reads as IPv4.
- **The app:** the process that holds the socket, found through the `socket:[inode]` links in `/proc/<pid>/fd`; its name is
  the app's name from `autark-stats` when it belongs to one, else the process name. Only the user's own processes can be
  read, so a port held by another user (sshd, the DNS cache) has no app.
- **Stop** asks the process to end with SIGTERM, which it can answer. It never kills. It is offered for a launched app, and
  for what is in another scope (a login session, a command run by hand, a container). It is off, with the reason as its tip,
  for a port held by the system or another user, for init and Activity itself, for a part of Autark, and for a background
  service.
- The port is read again at the click: if the process no longer holds it, nothing is signalled. A Stop that could not be
  done says so in a line above the list. A row whose process was asked says **Stopping…**, and **Still listening** if the
  port is still held eight seconds later.
- **Search** filters by port or app.
- `AUTARK_PROC_ROOT` points the page at a made-up `/proc` tree; the look harness uses it so a shot never shows (or touches)
  the real machine's ports.

## Quitting apps

- **Quit** on a picked app, and **Quit all…** and **Quit all but frontmost…** in ⋯, which ask first. The Quit apps list
  (`--quit-apps`) has the same, with a Quit on each row. What is listed there is what the user started, not the desktop's
  services nor Activity.
- **A polite close comes first:** an app with windows is asked to close each of them over Wayfire's IPC
  (`window-rules/close-view`, as its close button would), so it can ask about unsaved work. An app with no window is sent
  SIGTERM. Quit never sends SIGKILL.
- The frontmost app is the one that owns the window Wayfire calls activated, else the window used last.
- A row says **Closing…** for eight seconds after the ask; an app still running after that says **Still open**, and in
  the Quit apps list its button becomes **Force quit** (the same kill as the Force quit dialog), which is a click away and
  never automatic.

## Where we differ on purpose

- Ports has no IPv6 scope/interface detail, no connection counts and no "open in browser".
- UDP rows are only sockets bound with a port and an owner; the kernel's own (inode 0) are left out.
- No Wayfire (IPC off) means no windows, so every app is asked with SIGTERM; the row says so by the app leaving or going
  "Still open".
- The sidebar counts the ports, so they are read while other pages show too: about every second on the Ports page, else
  every ten seconds.
