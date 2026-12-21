# Parts only public main had

Main now holds the tree the laptop is installed from (#43). These parts were
built on public main after the two lines split and are not in it yet. Each
needs a decision; the recommendation is a starting point, not the decision.

| Part | What it is | On the laptop today | Recommendation |
|---|---|---|---|
| `autark-switcher` (+ Alt+` and the Settings names, #14 #19 #21) | Alt+Tab as a still row of app icons | Yes: an Oct 23 build in ~/.local/bin, bound in wayfire.ini | Bring back first; port onto the current autark-common |
| `autark-butler` (#36 #39 #40 #41) | Window onto the self-hosted Alfred | Yes: a Nov 15 build in ~/.local/bin | Bring back |
| `autark-hub` (Software) | Install, update and remove packages | No | Decide; its root helper needs the #61 hardening first |
| `autark-cursors` | Draws the cursor theme | No | Decide |
| Looks gallery (`data/looks`, `data/wallpapers`, `autark-common/src/looks.rs`) | Named bundles of colour, accent, wallpaper and font | No; the Frost look replaced it | Decide whether Looks sit on top of Frost |
| `data/session` | Session script and default wayfire.ini | No | Fold into one install place (G45) |
| Kith supervisor cut (#37) and Kith removal | Public main cut Kith down | Laptop still has the full Kith code, switched off | Covered by #44 |
| `docs/reference.md` | Reference of every program | No | Rewrite against this tree (G45) |
