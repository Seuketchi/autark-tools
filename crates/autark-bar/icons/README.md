# The Island's and the Control Center's icons

One line-icon set for both: [Lucide](https://lucide.dev) (ISC; the icons derived from Feather are MIT). Both licences are in
`LICENSE-lucide`, which is Lucide's own file, unchanged, and it travels with the icons.

- **Where from:** the official `lucide-static` package on npm, version 1.67.0
  (`https://registry.npmjs.org/lucide-static/-/lucide-static-1.67.0.tgz`, sha1 `05a02a7d7dc17fdc4f6725ed17a5169ed5285bea`), the
  files of its `icons/` folder.
- **What was done to them:** GTK recolours a symbolic icon by filling its shapes with the text colour, and ignores strokes,
  while Lucide's icons are strokes. So each icon is turned into the filled outline of its strokes (one `<path>`, the same
  24 x 24 picture, same look) by `stroke-to-fill/` (a small tool, run by hand, that uses `usvg`):
  `tar xzf lucide-static-1.67.0.tgz; cd stroke-to-fill; cargo run --release -- ../package/icons ../lucide moon sun ...`
- **Which:** only the icons the bar uses are in `lucide/`. To use another, run the tool for its name; `build.rs` picks up every
  `*.svg` there.
- **How they are used:** `build.rs` compiles them into the binary as a GResource, `src/icons.rs` adds it to the icon theme, and
  an icon is named `lucide-<file name>-symbolic` (`lucide-moon-symbolic`), so it takes the colour of the text it is in.
