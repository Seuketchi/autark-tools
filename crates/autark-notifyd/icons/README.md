# The Manor cards' icons

[Lucide](https://lucide.dev) line icons (ISC; `LICENSE-lucide`), from the same `lucide-static` 1.67.0 package as the
bar's, turned into filled outlines by the same tool. Where from, and how to add one: `crates/autark-bar/icons/README.md`
(give the tool this folder's `lucide/` as its output). `build.rs` compiles them into the binary, and
`src/widgets/manor.rs` adds them to the icon theme as `lucide-<name>-symbolic`.
