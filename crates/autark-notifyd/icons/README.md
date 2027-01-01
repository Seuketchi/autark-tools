# The widgets' icons

[Lucide](https://lucide.dev) line icons (ISC; `LICENSE-lucide`), from the same `lucide-static` 1.67.0 package as the
bar's, turned into filled outlines by the same tool. Where from, and how to add one: `crates/autark-bar/icons/README.md`
(give the tool this folder's `lucide/` as its output). `build.rs` compiles them into the binary, and
`src/widgets/frame.rs` adds them to the icon theme as `lucide-<name>-symbolic`.

`headphones`, `laptop`, `mouse` and `smartphone` (the battery's devices, which the bar has no icon for) went through the
same tool from the stroke paths in the desktop widgets' design, not from the package: replace them from the package when
it is at hand.
`keyboard` (a Bluetooth one's battery) is the outline the design itself draws (`src/lucide.json`), to be replaced the same
way.
