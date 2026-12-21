# The Island's Camera page: what the reference does, and what we build

Vorssaint has a camera mirror in its island: a rounded live picture of you, mirrored, that can be turned on and off. This is
the list from the owner's description (plan `island-modules-plan.md`, T15). Nothing here is its code, wording or assets.

## 1. What the reference page is

- A **mirror**: the camera's picture, flipped left to right, in a rounded box.
- It **starts when asked** and stops when you leave, so the camera's light is on only while you look.
- It says what is wrong when the camera cannot be used.

## 2. How we build it: GStreamer is not in the bar

| Piece | Where |
|---|---|
| The camera pipeline (`v4l2src ! decodebin ! videoscale ! videoconvert ! videoflip ! videorate ! appsink`, or `videotestsrc`) | `crates/autark-camera` (a new crate: `csrc/camera_shim.c` over GStreamer, `src/main.rs`), run as the program `autark-camera` |
| The pictures: a 12-byte header (`ACAM`, width, height) and `width * height * 4` bytes of RGBA, on the helper's standard output | `autark_common::frames` (both sides use it, so the bar links nothing of GStreamer) |
| Why it stopped: `denied`, `busy`, `none` or `failed: <text>`, one line on its standard error | the same module (`Failure`) |
| The page: the list of cameras, a start/stop button, the texture of each picture | `island/pages/camera.rs` and `.css` |

A pipe of RGBA pictures is the simplest thing that is smooth at 30 fps: a 480 px wide picture is about 0.5 MB, so about
15 MB/s, and the reader drops a picture the page has not taken up yet (a bounded channel of two), so the mirror shows the
newest and never falls behind. The helper scales to 480 px wide itself, caps at 30 fps and does the mirroring.

The bar's `Cargo.toml` is unchanged. The new crate adds only itself to `Cargo.lock`: `cc` and `pkg-config` were there
already (autark-player), and so are the GStreamer development files.

## 3. Interactions

- **Opening the page starts nothing.** It reads the list of cameras (the first node of each device in
  `/sys/class/video4linux` whose `/dev/videoN` exists; the other nodes of a device are metadata) and shows "Turn on".
- **Turn on** starts `autark-camera --device /dev/videoN`. The camera's light comes on when GStreamer opens it. The first
  picture changes "Starting…" to the mirror.
- **Turn off**, **leaving the page**, **closing the Island** or **choosing another camera** ends the helper (it is
  killed, and the kernel closes the device), so the light goes off. If the bar itself dies, the helper's next write fails
  and it exits.
- **More than one camera:** a menu names them; the choice is kept in `island-camera.toml` (`device = "/dev/video2"`) and
  used the next time. A camera that is on moves to the one chosen.
- **The picture** is fitted to its own shape inside a 320 x 200 box that never changes size, so a 16:9 camera fills the
  width and a 4:3 one the height, and the card does not move.
- **States:** off (a camera is there), starting, live, **not allowed** (`EACCES`: "Not allowed to use the camera", with
  "the video group" as the hint), **in use** (another program has it), **no camera**, and failed (GStreamer's words).
- **Free when idle:** no timer, no watch and no helper while the page is not open on a camera that is on.

## 4. Where we differ on purpose

- **No frame rate or resolution choice, and no recording.** It is a mirror.
- **The list is read when the page opens**, not watched: a camera plugged in is seen the next time.
- **A test pattern for the look tests:** with `AUTARK_CAMERA_SOURCE=test` in the environment, the page lists one
  "Test pattern" and the helper plays a moving ball (`videotestsrc`) instead of opening a device.
- **The helper is found** beside the bar's program, then on `PATH`. Without it the page says so.
- **Access:** `/dev/video0` is reachable through a uaccess ACL on a logind seat, or with membership of the `video` group.
