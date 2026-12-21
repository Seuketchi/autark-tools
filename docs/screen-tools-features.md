# Screen tools in autark-shot: what the reference does, and what we build

Vorssaint (https://github.com/vorssaint/vorssaint-utils, GPL-3.0) can copy text out of an area of the screen, read a QR
code, and pick a colour as HEX, RGB or HSL. The owner wants ours to match it. This file is the list, written in our own
words. **Nothing here is its code, its wording or its assets.**

## What we build

| Tool | How |
| --- | --- |
| Copy text from an area | `autark-shot text`: drag an area; the text in it is read by the `tesseract` program (the picture goes to its standard input, so nothing is written to disk; 30 s at most; English, or `AUTARK_OCR_LANG=eng+deu`) and put on the clipboard, with a notice. |
| Read a QR code | The same command tries QR first, in-process (the `rqrr` crate that autark-shot already had), and only then the text. Every code in the area is read, once each, one to a line. **No `zbarimg` is used or needed.** |
| Colour picker | `autark-shot pick [hex\|rgb\|hsl]`: a magnifier over a frozen copy of every screen; a click or Enter copies the colour under it as `#3366CC`, `rgb(51, 102, 204)` or `hsl(220, 60%, 50%)`; Tab changes the format and the arrows move by one pixel; Escape leaves. Exact 8-bit values as the compositor wrote them (no colour management). |
| The Shift+Super+5 bar | Two buttons after the modes: a text frame (**Copy text**: Capture then reads the area instead of saving it; for that run only) and a dropper (**Pick a colour**: closes the bar and shows the magnifier over the same frozen screens). The Island's Tools page has Text and Colour tiles that run the same commands. |
| Which tools work here | `autark-shot tools` prints `qr yes`, `ocr yes` or `ocr no (add the tesseract package)`, and `pick yes`. `autark-shot tools ocr` (or `qr`, `pick`) prints nothing and exits 0 if it works, 1 if not, for a caller that wants to hide a button. |
| Missing tesseract | The tool still shows: QR works without it. The bar's text button says "reading text needs the tesseract package" in its tip, and `text` answers with the same in its notice when a picture has no QR code. |

## What does not match

- Vorssaint's QR reading goes through the system's own services. Ours reads the code itself; it needs a code at least
  21 modules wide and is exact, not fuzzy: a blurred or very small code is not read.
- No colour history, no "copy another format" from a list, and no colour of the pointer's own cursor image.
- Text is read by the `tesseract` program, so quality is its quality, and the language data
  (`eng.traineddata`) must be installed.
- Hiding: the Island's Tools page is not part of this ticket, so its Text tile still shows when tesseract is missing
  (QR works from it either way). It can ask `autark-shot tools ocr` if it ever wants to hide it.

## What the owner needs installed

- `tesseract` and its English data (Arch: `tesseract tesseract-data-eng`; Debian/Ubuntu: `tesseract-ocr`, which
  includes English). Without them, QR and the colour picker still work.
- Nothing for QR (not `zbarimg`), nothing for the picker.

## How it is tested

- `cargo test -p autark-shot` (44 tests): QR decoding at several sizes and tight selections, many codes once each,
  QR winning over text, `tesseract` replaced by a shell script that prints fixture text, hangs, floods its error pipe,
  or is missing; colour maths and formats; the pointer-to-pixel rule at fractional scales; the tool report, the
  program lookup on a `PATH` and the options bar's one-run text flag (never stored).
- Neither `tesseract` nor `zbarimg` is installed on the build machine, so the OCR tests use fixture output only; a real
  `tesseract` run has not been done here.
- Shot: `NAME=shot-options APP=autark-shot ARGS=options tests/look/shoot.sh app dark` (the bar, with the two new
  buttons).
