# Fonts

Figtree, for the Manor design (D). `install.sh` copies the files here to `~/.local/share/fonts/autark/` and runs
`fc-cache -f` on that folder. `./install.sh --rollback` removes them again and refreshes the cache.

| File | Upstream | Version | sha256 |
|---|---|---|---|
| `Figtree-Variable.ttf` | `fonts/variable/Figtree[wght].ttf` in github.com/erikdkennedy/figtree, tag `v2.0.3` (2023-04-05) | 2.0.3 | `6d7fb937ffd4ec82f3030857d910846c0d510eb1a0cb5b23f832a980de39c305` |
| `OFL.txt` | `OFL.txt` in the same tag | 2.0.3 | `140d37233e7f3ce7313798befa9600893bcceaf41a55fa0fa5ad52f7f657a268` |

- Licence: SIL Open Font License 1.1 (`OFL.txt`, copyright 2022 The Figtree Project Authors). The font is
  used unmodified and is not sold on its own.
- The variable font covers the weight axis 300 to 900 in one file (default instance 300), so the 400, 500,
  600 and 700 weights need no separate files. The static `ttf/` set upstream was not taken. A client that
  does not apply variable axes gets the default (Light) for every weight; that is why it is a known caveat.
- The file was renamed from `Figtree[wght].ttf` because brackets in a file name are awkward in shell and
  fontconfig. Its contents are the upstream bytes; the sha256 above is of those bytes.

To check the copies here against upstream, run `sha256sum -c` on the table above, or fetch the tag again and compare.

## CSS

Figtree is for the Manor cards and the Island Manor page (design D) only. The shell stays on Geist. Use this stack there:

```css
font-family: "Figtree", "Geist", "Inter", sans-serif;
```

Weights 400 to 700 are available through the one variable file, so `font-weight` can be any value in that range.
