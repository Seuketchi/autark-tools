# Minimising into the dock

Nine frames each, left to right and top to bottom, from a private headless Wayfire 0.11.0 with the animation slowed to
1.2 s. The first frame is the window before it is minimised.

- `before-minimise.png`: the dock before this change, `squeezimize`. Wayfire has no place to aim at: the window slides up
  and is cut off at its own top edge.
- `after-minimise.png`, `after-restore.png`: the dock tells Wayfire where the icon is, `squeezimize`.
- `after-hidden-dock.png`: a window as large as the screen, with a dock that has been hidden since it started.
- `after-left-dock.png`: the dock on the left.
- `zoom-minimise.png`: `zoom` aimed at the same icon. It has faded away before it gets there, so `squeezimize` it is.
