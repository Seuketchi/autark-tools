//! `autark-shot text`: pick an area, read a QR code or the text in it, and put that on the clipboard.
//!
//! QR comes first, because it is quick and exact: `rqrr` decodes it from a grayscale copy of the area. Without one,
//! the text is read by Tesseract. Tesseract is optional: it is run as a program (`tesseract`, from the package of that
//! name) with the area as a PNG on its standard input, so no screen text is written to disk, and when it is missing
//! the answer says so and QR still works. Everything here is plain data in, plain data out; the picking, the
//! clipboard and the notice are in `main.rs`.

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::capture::{Image, Pixels};

/// A QR code is at least 21 modules a side.
const MIN_SIDE: usize = 21;
/// White added around the area before looking for a QR code, so a selection drawn tight around one still has the
/// quiet zone the decoder wants.
const MARGIN: usize = 16;

/// The picture as 8-bit luminance, row after row.
pub struct Gray {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

pub fn gray(image: &Image) -> Gray {
    let (width, height) = (image.width as usize, image.height as usize);
    // Where red, green and blue are in a pixel's four bytes.
    let (r, g, b) = match image.pixels {
        Pixels::Bgrx | Pixels::Bgra => (2, 1, 0),
        Pixels::Rgbx | Pixels::Rgba => (0, 1, 2),
    };
    let mut data = Vec::with_capacity(width * height);
    for y in 0..height {
        let row = &image.data[y * image.stride as usize..][..width * 4];
        data.extend(row.as_chunks::<4>().0.iter().map(|pixel| {
            let luma =
                299 * u32::from(pixel[r]) + 587 * u32::from(pixel[g]) + 114 * u32::from(pixel[b]);
            (luma / 1000) as u8
        }));
    }
    Gray {
        width,
        height,
        data,
    }
}

/// Every QR code in the picture that decodes, once each, in the order found.
pub fn qr_codes(gray: &Gray) -> Vec<String> {
    if gray.width < MIN_SIDE || gray.height < MIN_SIDE {
        return Vec::new();
    }
    let (width, height) = (gray.width + 2 * MARGIN, gray.height + 2 * MARGIN);
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| {
        match (x.checked_sub(MARGIN), y.checked_sub(MARGIN)) {
            (Some(x), Some(y)) if x < gray.width && y < gray.height => {
                gray.data[y * gray.width + x]
            }
            _ => 255,
        }
    });
    let mut found: Vec<String> = Vec::new();
    for grid in prepared.detect_grids() {
        if let Ok((_, content)) = grid.decode()
            && !found.contains(&content)
        {
            found.push(content);
        }
    }
    found
}

/// Why Tesseract gave no text.
#[derive(Debug, PartialEq, Eq)]
pub enum OcrError {
    /// There is no such program.
    Missing,
    /// It ran, but has no data for the language (`eng.traineddata`).
    NoLanguage,
    /// It ran and failed; its first line of complaint.
    Failed(String),
}

/// How long Tesseract may take before it is stopped.
pub const OCR_DEADLINE: Duration = Duration::from_secs(30);
/// The most of its output (or complaints) that is kept.
const OCR_OUTPUT: u64 = 4 << 20;

/// Reads whatever `pipe` gives, on a thread of its own, so a full pipe never holds Tesseract up.
fn drain<R: Read + Send + 'static>(pipe: Option<R>) -> mpsc::Receiver<Vec<u8>> {
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = pipe {
            let _ = pipe.take(OCR_OUTPUT).read_to_end(&mut bytes);
        }
        let _ = send.send(bytes);
    });
    receive
}

/// Reads the text in a PNG with `tesseract`, a command ready to run apart from the arguments added here. The
/// resolution is given because a screenshot has none and Tesseract then guesses a poor one. The picture, the text
/// and the complaints each move on a thread of their own, so none of them can fill a pipe and stall the others, and
/// Tesseract is stopped when it has not finished in `deadline`.
pub fn ocr(
    mut tesseract: Command,
    languages: Option<&str>,
    png: &[u8],
    deadline: Duration,
) -> Result<String, OcrError> {
    tesseract.args(["stdin", "stdout", "--dpi", "300"]);
    if let Some(languages) = languages {
        tesseract.args(["-l", languages]);
    }
    let mut child = tesseract
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => OcrError::Missing,
            _ => OcrError::Failed(error.to_string()),
        })?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or(OcrError::Failed("no input pipe".to_owned()))?;
    let png = png.to_vec();
    // Ends by itself: when the picture is written, or Tesseract has quit or been stopped (a broken pipe).
    std::thread::spawn(move || {
        let _ = stdin.write_all(&png);
    });
    let text = drain(child.stdout.take());
    let complaint = drain(child.stderr.take());
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => return Err(OcrError::Failed(error.to_string())),
        }
        if start.elapsed() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(OcrError::Failed(format!(
                "it ran longer than {} s and was stopped",
                deadline.as_secs().max(1)
            )));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // The pipes close with the process; a grandchild holding one open is not waited for for long.
    let collect = |receive: mpsc::Receiver<Vec<u8>>| {
        let bytes = receive
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let (text, complaint) = (collect(text), collect(complaint));
    if status.success() {
        return Ok(tidy(&text));
    }
    if complaint.contains("Error opening data file")
        || complaint.contains("Failed loading language")
    {
        return Err(OcrError::NoLanguage);
    }
    let first = complaint
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("it failed");
    Err(OcrError::Failed(first.trim().to_owned()))
}

/// Tesseract's text without the form feed it ends a page with, trailing spaces, or blank lines at either end.
pub fn tidy(text: &str) -> String {
    let cleaned = text.replace('\u{c}', "\n");
    let mut lines: Vec<&str> = cleaned.lines().map(str::trim_end).collect();
    while lines.first().is_some_and(|line| line.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

/// `text` without control characters other than newlines and tabs, for a terminal: text from the screen could carry
/// an escape sequence.
pub fn printable(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))
        .collect()
}

/// The first line of `text` for a notice, cut to `max` characters.
pub fn preview(text: &str, max: usize) -> String {
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim();
    let more = line.chars().count() > max || text.trim().lines().count() > 1;
    let mut shown: String = line.chars().take(max).collect();
    if more {
        shown.push('…');
    }
    shown
}

/// What reading the area came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// What the QR codes say, one per line.
    Qr(String),
    Text(String),
    /// Nothing to copy, and why, to say to the user.
    Nothing(String),
}

/// A QR code if there is one, else the text in the picture. `png` makes the picture a PNG for Tesseract, and is only
/// called when there is no QR code.
pub fn scan(
    image: &Image,
    png: impl FnOnce(&Image) -> Vec<u8>,
    tesseract: Command,
    languages: Option<&str>,
) -> Outcome {
    let codes = qr_codes(&gray(image));
    if !codes.is_empty() {
        return Outcome::Qr(codes.join("\n"));
    }
    match ocr(tesseract, languages, &png(image), OCR_DEADLINE) {
        Ok(text) if text.is_empty() => Outcome::Nothing("No QR code or text found in that area.".to_owned()),
        Ok(text) => Outcome::Text(text),
        Err(OcrError::Missing) => Outcome::Nothing(
            "No QR code found. Reading text needs Tesseract, which isn't installed: add the tesseract package.".to_owned(),
        ),
        Err(OcrError::NoLanguage) => Outcome::Nothing(
            "No QR code found. Tesseract is installed but has no language data (eng.traineddata): add the tessdata files, or set TESSDATA_PREFIX.".to_owned(),
        ),
        Err(OcrError::Failed(why)) => Outcome::Nothing(format!("No QR code found. Tesseract failed: {why}")),
    }
}

/// `AUTARK_OCR_LANG` (like `eng+deu`) when it is set and plain: Tesseract's languages, English by default.
pub fn languages() -> Option<String> {
    let languages = std::env::var("AUTARK_OCR_LANG")
        .ok()
        .filter(|value| !value.is_empty())?;
    let plain = languages
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '+');
    if !plain {
        eprintln!(
            "autark-shot: AUTARK_OCR_LANG is ignored: it takes letters, digits, _ and + only (like eng+deu)"
        );
    }
    plain.then_some(languages)
}

/// The first executable called `name` in the directories of `path` (a `PATH` value), if there is one.
pub fn find_program(name: &str, path: &std::ffi::OsStr) -> Option<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    std::env::split_paths(path)
        .map(|dir| dir.join(name))
        .find(|candidate| {
            std::fs::metadata(candidate)
                .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
        })
}

/// Whether `tesseract` is installed, so text can be read. (QR needs nothing installed.)
pub fn ocr_available() -> bool {
    std::env::var_os("PATH").is_some_and(|path| find_program("tesseract", &path).is_some())
}

/// The options bar's tip for the text button.
pub fn text_tip(ocr: bool) -> &'static str {
    if ocr {
        "Copy the QR code or text in the area"
    } else {
        "Copy the QR code in the area (reading text needs the tesseract package)"
    }
}

/// What `autark-shot tools` says: a line for each screen tool, `qr yes`, `ocr no (...)` and `pick yes`. The colour picker
/// and QR reading are built in; text needs `tesseract`, and its line names the package when it is missing.
pub fn report(ocr: bool) -> String {
    let ocr_line = if ocr {
        "ocr yes".to_owned()
    } else {
        "ocr no (add the tesseract package)".to_owned()
    };
    format!("qr yes\n{ocr_line}\npick yes\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn picture(width: u32, height: u32, pixels: Pixels, pixel: [u8; 4]) -> Image {
        Image {
            width,
            height,
            stride: width * 4,
            pixels,
            data: pixel.repeat((width * height) as usize),
        }
    }

    /// A shell script of its own standing in for `tesseract`, run as `sh <script> <args>`.
    struct Fake(std::path::PathBuf);

    impl Fake {
        fn new(body: &str) -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let path = std::env::temp_dir().join(format!(
                "autark-shot-fake-{}-{}.sh",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            Self(path)
        }

        fn command(&self) -> Command {
            let mut command = Command::new("sh");
            command.arg(&self.0);
            command
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    const LONG: Duration = Duration::from_secs(20);

    fn missing() -> Command {
        Command::new("/nonexistent/autark-no-tesseract")
    }

    #[test]
    fn grayscale_follows_each_pixel_order_and_the_stride() {
        // Pure red, in the two orders: bytes are B,G,R,x or R,G,B,x.
        let bgr = picture(2, 1, Pixels::Bgrx, [0, 0, 255, 255]);
        let rgb = picture(2, 1, Pixels::Rgbx, [255, 0, 0, 255]);
        assert_eq!(gray(&bgr).data, [76, 76]);
        assert_eq!(gray(&rgb).data, [76, 76]);
        let white = picture(1, 1, Pixels::Bgra, [255; 4]);
        assert_eq!(gray(&white).data, [255]);
        // Rows padded beyond their pixels are skipped over.
        let padded = Image {
            width: 1,
            height: 2,
            stride: 8,
            pixels: Pixels::Rgbx,
            data: vec![255, 255, 255, 255, 9, 9, 9, 9, 0, 0, 0, 255, 9, 9, 9, 9],
        };
        let g = gray(&padded);
        assert_eq!((g.width, g.height, g.data), (1, 2, vec![255, 0]));
    }

    #[test]
    fn no_qr_code_in_a_blank_or_tiny_picture() {
        assert!(qr_codes(&gray(&picture(200, 200, Pixels::Bgrx, [255; 4]))).is_empty());
        assert!(qr_codes(&gray(&picture(200, 200, Pixels::Bgrx, [0, 0, 0, 255]))).is_empty());
        assert!(qr_codes(&gray(&picture(10, 10, Pixels::Bgrx, [255; 4]))).is_empty());
    }

    #[test]
    fn tesseract_text_is_tidied() {
        assert_eq!(tidy("\n\nHello  \n  world \n\n\u{c}"), "Hello\n  world");
        assert_eq!(tidy("\u{c}"), "");
        assert_eq!(tidy(""), "");
        assert_eq!(tidy("one\n\ntwo\n"), "one\n\ntwo");
    }

    #[test]
    fn ocr_sends_the_picture_and_asks_for_stdin_and_stdout() {
        // Prints what it was asked, and how many bytes of picture came in.
        let fake = Fake::new(
            "printf 'args:%s\\n' \"$*\"; wc -c | tr -d ' ' | sed 's/^/bytes:/'; printf '\\f'",
        );
        let png = vec![7u8; 300_000];
        let text = ocr(fake.command(), None, &png, LONG).unwrap();
        assert_eq!(text, "args:stdin stdout --dpi 300\nbytes:300000");
        let text = ocr(fake.command(), Some("eng+deu"), &png, LONG).unwrap();
        assert!(
            text.starts_with("args:stdin stdout --dpi 300 -l eng+deu\n"),
            "{text}"
        );
    }

    #[test]
    fn ocr_says_why_it_failed() {
        assert_eq!(ocr(missing(), None, b"x", LONG), Err(OcrError::Missing));
        let no_data = Fake::new(
            "cat >/dev/null; echo 'Error opening data file /usr/share/tessdata/eng.traineddata' >&2; exit 1",
        );
        assert_eq!(
            ocr(no_data.command(), None, b"x", LONG),
            Err(OcrError::NoLanguage)
        );
        let broken = Fake::new("cat >/dev/null; echo; echo 'Image too small to scale' >&2; exit 1");
        assert_eq!(
            ocr(broken.command(), None, b"x", LONG),
            Err(OcrError::Failed("Image too small to scale".to_owned()))
        );
        // It quits without reading the picture: the writer must not hang or fail the call.
        let rude = Fake::new("echo fine");
        assert_eq!(
            ocr(rude.command(), None, &vec![0u8; 1 << 20], LONG),
            Ok("fine".to_owned())
        );
    }

    #[test]
    fn a_flood_of_complaints_does_not_stall_it() {
        // More on stderr than a pipe holds, before any text: reading one pipe after the other would hang.
        let chatty =
            Fake::new("cat >/dev/null; head -c 1000000 /dev/zero | tr '\\0' x >&2; echo done");
        assert_eq!(
            ocr(chatty.command(), None, b"x", LONG),
            Ok("done".to_owned())
        );
    }

    #[test]
    fn a_tesseract_that_never_finishes_is_stopped() {
        let stuck = Fake::new("exec sleep 60");
        let start = Instant::now();
        let result = ocr(stuck.command(), None, b"x", Duration::from_millis(300));
        assert!(
            matches!(&result, Err(OcrError::Failed(why)) if why.contains("stopped")),
            "{result:?}"
        );
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn the_picture_is_only_encoded_when_there_is_no_qr_code() {
        let calls = std::cell::Cell::new(0);
        let code = qr_picture("https://autark.example", 4, 4, Pixels::Bgrx);
        let outcome = scan(
            &code,
            |_| {
                calls.set(calls.get() + 1);
                b"png".to_vec()
            },
            missing(),
            None,
        );
        assert!(matches!(outcome, Outcome::Qr(_)));
        assert_eq!(calls.get(), 0);
        let blank = picture(60, 60, Pixels::Bgrx, [255; 4]);
        let fake = Fake::new("cat >/dev/null; echo hi");
        let outcome = scan(
            &blank,
            |_| {
                calls.set(calls.get() + 1);
                b"png".to_vec()
            },
            fake.command(),
            None,
        );
        assert_eq!(outcome, Outcome::Text("hi".to_owned()));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn control_characters_are_stripped_for_the_terminal() {
        assert_eq!(printable("plain\ttext\nline two"), "plain\ttext\nline two");
        assert_eq!(printable("\u{1b}[31mred\u{1b}[0m\u{7}\r"), "[31mred[0m");
        assert_eq!(printable("ünï ✓"), "ünï ✓");
    }

    #[test]
    fn text_comes_from_tesseract_when_there_is_no_qr_code() {
        let area = picture(120, 40, Pixels::Bgrx, [255; 4]);
        let fake = Fake::new("cat >/dev/null; printf 'Total: 42\\n\\f'");
        assert_eq!(
            scan(&area, |_| b"png".to_vec(), fake.command(), None),
            Outcome::Text("Total: 42".to_owned())
        );
        let blank = Fake::new("cat >/dev/null; printf '\\n\\f'");
        assert_eq!(
            scan(&area, |_| b"png".to_vec(), blank.command(), None),
            Outcome::Nothing("No QR code or text found in that area.".to_owned())
        );
    }

    #[test]
    fn a_missing_tesseract_is_said_plainly() {
        let area = picture(120, 40, Pixels::Bgrx, [255; 4]);
        let Outcome::Nothing(why) = scan(&area, |_| b"png".to_vec(), missing(), None) else {
            panic!("no text without tesseract");
        };
        assert!(
            why.contains("Tesseract") && why.contains("isn't installed"),
            "{why}"
        );
        let no_data = Fake::new("cat >/dev/null; echo 'Error opening data file x' >&2; exit 1");
        let Outcome::Nothing(why) = scan(&area, |_| b"png".to_vec(), no_data.command(), None)
        else {
            panic!("no text without language data");
        };
        assert!(why.contains("language data"), "{why}");
    }

    #[test]
    fn the_language_setting_must_be_plain() {
        // Set in a child process, so the other tests' environment is left alone.
        let run = |value: &str| {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "text::tests::language_probe", "--nocapture"])
                .env("AUTARK_OCR_LANG", value)
                .output()
                .unwrap();
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        assert!(run("eng+deu").contains("languages=Some(\"eng+deu\")"));
        assert!(run("eng; rm -rf /").contains("languages=None"));
        // A value that is ignored is said so, once, on stderr; one that is fine, or unset, is not.
        let noise = |value: &str| {
            let output = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "text::tests::language_probe", "--nocapture"])
                .env("AUTARK_OCR_LANG", value)
                .output()
                .unwrap();
            String::from_utf8_lossy(&output.stderr)
                .matches("AUTARK_OCR_LANG")
                .count()
        };
        assert_eq!(noise("eng; rm -rf /"), 1);
        assert_eq!(noise("eng+deu"), 0);
        assert_eq!(noise(""), 0);
        assert!(run("").contains("languages=None"));
    }

    #[test]
    fn language_probe() {
        println!("languages={:?}", languages());
    }

    /// A QR code of `text`: `module` pixels a module, `quiet` modules of white around it.
    fn qr_picture(text: &str, module: u32, quiet: u32, pixels: Pixels) -> Image {
        let code = qrcode::QrCode::new(text.as_bytes()).unwrap();
        let side = code.width() as u32;
        let colors = code.to_colors();
        let size = (side + 2 * quiet) * module;
        let mut data = Vec::new();
        for y in 0..size {
            for x in 0..size {
                let (mx, my) = (
                    (x / module).checked_sub(quiet),
                    (y / module).checked_sub(quiet),
                );
                let dark = matches!((mx, my), (Some(mx), Some(my))
                    if mx < side && my < side && colors[(my * side + mx) as usize] == qrcode::Color::Dark);
                let level = if dark { 0 } else { 255 };
                data.extend_from_slice(&[level, level, level, 255]);
            }
        }
        Image {
            width: size,
            height: size,
            stride: size * 4,
            pixels,
            data,
        }
    }

    #[test]
    fn a_qr_code_is_decoded() {
        for text in ["https://autark.example/a?b=c", "Wi-Fi: x", "ünïcode ✓"] {
            let found = qr_codes(&gray(&qr_picture(text, 4, 4, Pixels::Bgrx)));
            assert_eq!(found, [text]);
        }
    }

    #[test]
    fn a_qr_code_is_found_in_a_tight_selection_and_at_other_sizes() {
        // No quiet zone at all, as when the area is dragged right up to the code.
        assert_eq!(
            qr_codes(&gray(&qr_picture("tight", 5, 0, Pixels::Rgbx))),
            ["tight"]
        );
        for module in [2, 3, 7] {
            assert_eq!(
                qr_codes(&gray(&qr_picture("sizes", module, 2, Pixels::Rgba))),
                ["sizes"],
                "{module}"
            );
        }
    }

    #[test]
    fn several_qr_codes_are_all_read_and_none_twice() {
        let (a, b) = (
            qr_picture("first", 4, 3, Pixels::Bgrx),
            qr_picture("second", 4, 3, Pixels::Bgrx),
        );
        let (ga, gb) = (gray(&a), gray(&b));
        let height = ga.height.max(gb.height);
        let width = ga.width + gb.width;
        let mut data = vec![255u8; width * height];
        for (offset, part) in [(0, &ga), (ga.width, &gb)] {
            for y in 0..part.height {
                data[y * width + offset..][..part.width]
                    .copy_from_slice(&part.data[y * part.width..][..part.width]);
            }
        }
        let mut found = qr_codes(&Gray {
            width,
            height,
            data,
        });
        found.sort();
        assert_eq!(found, ["first", "second"]);
        let twice = Gray {
            width,
            height,
            data: vec![255; width * height],
        };
        assert!(qr_codes(&twice).is_empty());
    }

    #[test]
    fn a_qr_code_wins_over_text_and_tesseract_is_not_run() {
        let code = qr_picture("https://autark.example", 4, 4, Pixels::Bgrx);
        // A tesseract that would leave a mark if it ran.
        let mark = std::env::temp_dir().join(format!("autark-shot-ran-{}", std::process::id()));
        let fake = Fake::new(&format!("touch {}; echo words", mark.display()));
        let outcome = scan(&code, |_| b"png".to_vec(), fake.command(), None);
        assert_eq!(outcome, Outcome::Qr("https://autark.example".to_owned()));
        assert!(!mark.exists());
        // And with Tesseract missing altogether, QR still works.
        assert_eq!(
            scan(&code, |_| b"png".to_vec(), missing(), None),
            Outcome::Qr("https://autark.example".to_owned())
        );
    }

    #[test]
    fn a_program_is_found_only_when_it_is_executable_in_a_listed_folder() {
        let base = std::env::temp_dir().join(format!("autark-shot-path-{}", std::process::id()));
        let (first, second) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        // Present but not executable, in the first folder; executable in the second.
        std::fs::write(first.join("tesseract"), "").unwrap();
        std::fs::write(second.join("tesseract"), "").unwrap();
        std::fs::set_permissions(
            second.join("tesseract"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        let path = std::env::join_paths([&first, &second]).unwrap();
        assert_eq!(
            find_program("tesseract", &path),
            Some(second.join("tesseract"))
        );
        assert_eq!(find_program("zbarimg", &path), None);
        assert_eq!(
            find_program("tesseract", &std::ffi::OsString::from(&first)),
            None
        );
        // A folder of that name is not a program.
        std::fs::create_dir_all(first.join("dir")).unwrap();
        std::fs::set_permissions(first.join("dir"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        assert_eq!(find_program("dir", &std::ffi::OsString::from(&first)), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_tools_report_names_what_is_missing_and_the_tip_follows_it() {
        assert_eq!(report(true), "qr yes\nocr yes\npick yes\n");
        assert_eq!(
            report(false),
            "qr yes\nocr no (add the tesseract package)\npick yes\n"
        );
        assert!(text_tip(true).contains("text"));
        assert!(text_tip(false).contains("tesseract") && text_tip(false).contains("QR"));
    }

    #[test]
    fn notices_show_one_short_line() {
        assert_eq!(preview("https://example.org", 80), "https://example.org");
        assert_eq!(preview("first\nsecond", 80), "first…");
        assert_eq!(preview("\n  abcdefghij", 4), "abcd…");
    }
}
