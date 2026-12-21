//! Screenshots. The compositor binds Shift+Super+3 to `autark-shot screen`, Shift+Super+4 to `autark-shot area`
//! (Space there picks a window) and Shift+Super+5 to `autark-shot options`, the bar with Save to, Timer and
//! the rest. Pictures go to `~/Pictures/Screenshots` and a thumbnail shows for five seconds. `autark-shot record`
//! records the screen to `~/Videos/Screen Recordings` until it's run again, `record area` an area of it (see `record`);
//! the options bar's Record button records what it has chosen, with the sound as the options menu says.
//! A capture or save that fails says so in a notice (`fail`), since a key binding has no terminal.
//! `autark-shot text` picks an area and copies the QR code or the text in it (see `text`).

mod area;
mod capture;
mod clipboard;
mod options;
mod opus;
mod overlay;
mod pick;
mod record;
mod text;
mod thumb;
mod vpx;
mod webm;
mod windows;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::thread::JoinHandle;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use capture::{Image, Pixels, Shot};
use options::Options;
use overlay::Choice;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Command {
    Screen,
    Area,
    Options,
    Record,
    RecordArea,
    Text,
    Pick,
    Stop,
    Tools,
}

thread_local! {
    /// The thread serving the clipboard, which the process waits for once its windows are gone.
    static CLIPBOARD: RefCell<Option<JoinHandle<()>>> = const { RefCell::new(None) };
    /// The thread recording an area, which the process waits for after its windows are gone.
    static RECORDER: RefCell<Option<JoinHandle<()>>> = const { RefCell::new(None) };
}

const USAGE: &str = "usage: autark-shot screen|area|options [--timer SECONDS]\n       autark-shot record [area]   starts a screen recording, or stops the one going\n       autark-shot stop            stops it\n       autark-shot text            copies the QR code or the text (needs tesseract) in an area\n       autark-shot pick [hex|rgb|hsl]   a magnifier; a click copies the colour under it\n       autark-shot tools [qr|ocr|pick]  says which screen tools work here; with a name, exits 0 if it does";

fn main() -> glib::ExitCode {
    let mut command = None;
    let mut timer = None;
    let mut format = None;
    let mut tool: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            // After `tools`, a tool's name asks about that one: the answer is the exit code.
            word if command == Some(Command::Tools) && matches!(word, "qr" | "ocr" | "pick") => {
                tool = Some(word.to_owned())
            }
            "screen" => command = Some(Command::Screen),
            "area" => {
                command = Some(if command == Some(Command::Record) {
                    Command::RecordArea
                } else {
                    Command::Area
                })
            }
            "record" => command = Some(Command::Record),
            "stop" => command = Some(Command::Stop),
            "options" => command = Some(Command::Options),
            "text" => command = Some(Command::Text),
            "pick" => command = Some(Command::Pick),
            "tools" => command = Some(Command::Tools),
            // A format is a word after `pick`, and nowhere else.
            word if command == Some(Command::Pick) && pick::Format::parse(word).is_some() => {
                format = pick::Format::parse(word)
            }
            "--timer" => match args.next().and_then(|seconds| seconds.parse::<u32>().ok()) {
                Some(seconds) => timer = Some(seconds),
                None => {
                    eprintln!("{USAGE}");
                    return glib::ExitCode::FAILURE;
                }
            },
            "-h" | "--help" => {
                println!("{USAGE}");
                return glib::ExitCode::SUCCESS;
            }
            _ => {
                eprintln!("{USAGE}");
                return glib::ExitCode::FAILURE;
            }
        }
    }
    let Some(command) = command else {
        eprintln!("{USAGE}");
        return glib::ExitCode::FAILURE;
    };
    if command == Command::Tools {
        let ocr = text::ocr_available();
        return match tool.as_deref() {
            None => {
                print!("{}", text::report(ocr));
                glib::ExitCode::SUCCESS
            }
            Some("ocr") if !ocr => glib::ExitCode::FAILURE,
            Some(_) => glib::ExitCode::SUCCESS,
        };
    }
    if matches!(
        command,
        Command::Record | Command::RecordArea | Command::Stop
    ) && record::running()
    {
        return match record::stop() {
            Ok(()) => glib::ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("autark-shot: stopping the recording: {error}");
                glib::ExitCode::FAILURE
            }
        };
    }
    if command == Command::Stop {
        eprintln!("autark-shot: no recording is going on");
        return glib::ExitCode::FAILURE;
    }
    if command == Command::Record {
        autark_common::audio::play(autark_common::audio::Effect::Shutter);
        // Give the sound's start and the key release a moment, so the first frame is of the screen and not of them.
        std::thread::sleep(Duration::from_millis(300));
        let options = Options::load();
        return match record::run(None, None, options.pointer, options.record_audio) {
            Ok(path) => {
                println!("{}", path.display());
                glib::ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("autark-shot: {error}");
                glib::ExitCode::FAILURE
            }
        };
    }
    let app = gtk::Application::builder()
        .application_id("org.autark.Shot")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_startup(|_| load_css());
    app.connect_activate(move |app| {
        start(app, command, timer, format.unwrap_or(pick::Format::Hex))
    });
    let code = app.run_with_args::<&str>(&[]);
    if let Some(recording) = RECORDER.take() {
        let _ = recording.join();
    }
    if let Some(serving) = CLIPBOARD.take() {
        let _ = serving.join();
    }
    code
}

fn load_css() {
    autark_common::app::install(include_str!("shot.css"));
}

fn start(app: &gtk::Application, command: Command, timer: Option<u32>, format: pick::Format) {
    let options = Options::load();
    let hold = app.hold();
    let app = app.clone();
    later(timer.unwrap_or(0), move || {
        // The picker reads the screen's own pixels: the pointer is never put into the picture it reads.
        let shots = match capture::all(options.pointer && command != Command::Pick) {
            Ok(shots) => shots,
            Err(error) => return fail(capture_summary(command), &error),
        };
        if command == Command::Screen {
            for (index, shot) in shots.iter().enumerate() {
                deliver(&app, &shot.image, &options, index == 0);
            }
            drop(hold);
            return;
        }
        let shots = Rc::new(shots);
        if command == Command::RecordArea {
            overlay::choose(
                &app,
                shots.clone(),
                windows::list(),
                options,
                false,
                move |choice, options| {
                    let _hold = hold;
                    record_choice(&shots, &choice, &options, 0);
                },
            );
            return;
        }
        if command == Command::Pick {
            run_pick(&app, shots, format, hold);
            return;
        }
        if command == Command::Text {
            overlay::choose(
                &app,
                shots.clone(),
                windows::list(),
                options,
                false,
                move |choice, _| {
                    let index = match &choice {
                        Choice::Screen(index) | Choice::Area(index, ..) => *index,
                        Choice::Cancel | Choice::Pick => return,
                    };
                    read_text(chosen(&shots[index], &choice), hold);
                },
            );
            return;
        }
        let windows = windows::list();
        let app_for_done = app.clone();
        overlay::choose(
            &app,
            shots.clone(),
            windows,
            options,
            command == Command::Options,
            move |choice, mut options| {
                // The bar's colour button goes on to the picker, over the screens already captured.
                if choice == Choice::Pick {
                    run_pick(&app_for_done, shots.clone(), pick::Format::Hex, hold);
                    return;
                }
                // Its text button reads the chosen area instead of saving it.
                if options.read_text {
                    let index = match &choice {
                        Choice::Screen(index) | Choice::Area(index, ..) => *index,
                        Choice::Cancel | Choice::Pick => return,
                    };
                    read_text(chosen(&shots[index], &choice), hold);
                    return;
                }
                let _hold = hold;
                if let Choice::Area(index, x, y, w, h) = choice {
                    options.area = Some((shots[index].name.clone(), x, y, w, h));
                }
                if choice != Choice::Cancel {
                    options.save();
                }
                // Its Record button records what Capture would have taken, after the timer if there is one.
                if options.record {
                    record_choice(&shots, &choice, &options, options.timer);
                    return;
                }
                // With a timer the picture is taken afresh once it runs out, so menus opened meanwhile are in it.
                if command == Command::Options && options.timer > 0 && choice != Choice::Cancel {
                    let names: Vec<String> = shots.iter().map(|shot| shot.name.clone()).collect();
                    let hold = app_for_done.hold();
                    let app = app_for_done.clone();
                    later(options.timer, move || {
                        let _hold = hold;
                        match capture::all(options.pointer) {
                            Ok(fresh) => {
                                let name = match &choice {
                                    Choice::Screen(index) | Choice::Area(index, ..) => {
                                        &names[*index]
                                    }
                                    Choice::Cancel | Choice::Pick => return,
                                };
                                if let Some(index) =
                                    fresh.iter().position(|shot| shot.name == *name)
                                {
                                    take(&app, &fresh, &choice, index, &options);
                                }
                            }
                            Err(error) => fail(capture_summary(command), &error),
                        }
                    });
                    return;
                }
                match &choice {
                    Choice::Screen(index) | Choice::Area(index, ..) => {
                        take(&app_for_done, &shots, &choice, *index, &options)
                    }
                    Choice::Cancel | Choice::Pick => {}
                }
            },
        );
    });
}

/// Records the chosen screen or area on its own thread, which the process waits for once its windows are gone.
/// `delay` seconds go by first, on top of the moment the overlay takes to go and mustn't be in the first frame.
fn record_choice(shots: &[Shot], choice: &Choice, options: &Options, delay: u32) {
    let (output, area) = match choice {
        Choice::Area(index, x, y, w, h) => (shots[*index].name.clone(), Some((*x, *y, *w, *h))),
        Choice::Screen(index) => (shots[*index].name.clone(), None),
        Choice::Cancel | Choice::Pick => return,
    };
    let (pointer, audio) = (options.pointer, options.record_audio);
    RECORDER.set(Some(std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400) + Duration::from_secs(delay.into()));
        // `record::run` says why in a notice when it fails.
        match record::run(Some(&output), area, pointer, audio) {
            Ok(path) => println!("{}", path.display()),
            Err(error) => eprintln!("autark-shot: {error}"),
        }
    })));
}

/// What a failed capture of the screen is called in its notice.
fn capture_summary(command: Command) -> &'static str {
    match command {
        Command::Screen | Command::Area | Command::Options => "Screenshot failed",
        _ => "Couldn't read the screen",
    }
}

/// Says that something failed, in the notice recording already uses and on stderr. A key binding has no terminal to
/// show the error in, so without the notice a failure is a shutter sound, or nothing at all.
pub(crate) fn fail(summary: &str, error: &str) {
    eprintln!("autark-shot: {summary}: {error}");
    record::notify(summary, &glib::markup_escape_text(error));
}

/// What went wrong saving a picture to `folder`, in words for a notice.
fn save_problem(folder: &Path, error: &std::io::Error) -> String {
    let place = record::display(folder);
    match error.kind() {
        std::io::ErrorKind::StorageFull => {
            format!("The disk is full, so nothing was saved to {place}.")
        }
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem => {
            format!("{place} can't be written to.")
        }
        _ => format!("Couldn't save to {place}: {error}"),
    }
}

/// Writes `png` into `folder` (made if it isn't there) under `name`, numbered if that is taken. Says why not, in
/// words for a notice.
fn save_png(folder: &Path, name: &str, png: &[u8]) -> Result<PathBuf, String> {
    std::fs::create_dir_all(folder).map_err(|error| save_problem(folder, &error))?;
    let path = autark_common::files::free_name(folder, name);
    autark_common::files::write_atomically(&path, png)
        .map_err(|error| save_problem(folder, &error))?;
    Ok(path)
}

/// The colour picker over `shots`: a click copies the colour under the pointer, and a notice says so.
fn run_pick(
    app: &gtk::Application,
    shots: Rc<Vec<Shot>>,
    format: pick::Format,
    hold: gio::ApplicationHoldGuard,
) {
    pick::run(app, shots, format, move |picked| {
        let _hold = hold;
        match picked {
            pick::Picked::Colour(colour, format) => {
                let body = copy_text(format.text(colour));
                record::notify("Colour copied", &glib::markup_escape_text(&body));
            }
            pick::Picked::Cancelled => {}
            pick::Picked::NoPixel => {
                eprintln!("autark-shot: no pixel was picked");
                record::notify(
                    "Nothing picked",
                    "Move the pointer over the screen, then click.",
                );
            }
        }
    });
}

/// Runs `then` after `seconds`, or straight away.
fn later(seconds: u32, then: impl FnOnce() + 'static) {
    if seconds == 0 {
        glib::idle_add_local_once(then);
    } else {
        glib::timeout_add_local_once(Duration::from_secs(seconds.into()), then);
    }
}

/// The chosen screen, or the chosen area of it in pixels.
fn chosen(shot: &Shot, choice: &Choice) -> Image {
    match *choice {
        Choice::Area(_, x, y, w, h) => {
            let scale = shot.scale();
            let px = |value: i32| (f64::from(value.max(0)) * scale).round() as u32;
            shot.image.crop(px(x), px(y), px(w), px(h))
        }
        _ => shot.image.clone(),
    }
}

fn take(app: &gtk::Application, shots: &[Shot], choice: &Choice, index: usize, options: &Options) {
    deliver(app, &chosen(&shots[index], choice), options, true);
}

/// Reads a QR code or text in `image` away from the main loop (Tesseract can take a few seconds), puts it on the
/// clipboard, and says what happened in a notice, since a key binding has no terminal to say it in.
fn read_text(image: Image, hold: gio::ApplicationHoldGuard) {
    glib::spawn_future_local(async move {
        let _hold = hold;
        let outcome = gio::spawn_blocking(move || {
            text::scan(
                &image,
                |image| texture(image).save_to_png_bytes().to_vec(),
                std::process::Command::new("tesseract"),
                text::languages().as_deref(),
            )
        })
        .await;
        let (summary, body) = match outcome {
            Ok(text::Outcome::Qr(text)) => ("QR code copied", copy_text(text)),
            Ok(text::Outcome::Text(text)) => ("Text copied", copy_text(text)),
            Ok(text::Outcome::Nothing(why)) => {
                eprintln!("autark-shot: {why}");
                ("Nothing to copy", why)
            }
            Err(_) => ("Nothing to copy", "Reading the area failed.".to_owned()),
        };
        // Notices take a little markup, and the text is from the screen: it must not be taken for any.
        record::notify(summary, &glib::markup_escape_text(&body));
    });
}

/// Prints `text`, serves it on the clipboard, and gives the line a notice can show of it.
fn copy_text(text: String) -> String {
    println!("{}", text::printable(&text));
    let shown = text::preview(&text, 80);
    match clipboard::serve_text(text) {
        Ok(serving) => CLIPBOARD.set(Some(serving)),
        Err(error) => eprintln!("autark-shot: copying: {error}"),
    }
    shown
}

pub fn texture(image: &Image) -> gdk::MemoryTexture {
    let format = match image.pixels {
        Pixels::Bgrx => gdk::MemoryFormat::B8g8r8x8,
        Pixels::Bgra => gdk::MemoryFormat::B8g8r8a8Premultiplied,
        Pixels::Rgbx => gdk::MemoryFormat::R8g8b8x8,
        Pixels::Rgba => gdk::MemoryFormat::R8g8b8a8Premultiplied,
    };
    gdk::MemoryTexture::new(
        image.width as i32,
        image.height as i32,
        format,
        &glib::Bytes::from(&image.data),
        image.stride as usize,
    )
}

/// Saves, copies and shows one picture as the options say. Only the first of several goes on the clipboard.
fn deliver(app: &gtk::Application, image: &Image, options: &Options, first: bool) {
    if first {
        autark_common::audio::play(autark_common::audio::Effect::Shutter);
    }
    let texture = texture(image);
    let png = texture.save_to_png_bytes().to_vec();
    let mut saved: Option<PathBuf> = None;
    if options.save_to.folder() {
        let name = glib::DateTime::now_local()
            .map(|now| options::file_name(&now))
            .unwrap_or_else(|_| "Screenshot.png".to_owned());
        match save_png(&options::folder(), &name, &png) {
            Ok(path) => saved = Some(path),
            Err(why) => fail("Screenshot not saved", &why),
        }
    }
    if first && options.save_to.clipboard() {
        match clipboard::serve(png) {
            Ok(serving) => CLIPBOARD.set(Some(serving)),
            Err(error) => fail("Screenshot not copied", &error.to_string()),
        }
    }
    if options.thumbnail && (saved.is_some() || options.save_to.clipboard()) {
        thumb::show(app, &texture, saved);
    } else if let Some(path) = saved {
        println!("{}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Error, ErrorKind};

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("autark-shot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_picture_is_saved_and_a_second_in_the_same_second_is_numbered() {
        let dir = scratch("saved");
        let folder = dir.join("Screenshots");
        let first = save_png(&folder, "Screenshot.png", b"one").unwrap();
        let second = save_png(&folder, "Screenshot.png", b"two").unwrap();
        assert_eq!(first, folder.join("Screenshot.png"));
        assert_eq!(second, folder.join("Screenshot 2.png"));
        assert_eq!(std::fs::read(&first).unwrap(), b"one");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_that_cannot_be_made_says_so_for_the_notice() {
        let dir = scratch("blocked");
        // A file where the folder should be: nothing can be saved under it, whoever runs this.
        let file = dir.join("Screenshots");
        std::fs::write(&file, b"in the way").unwrap();
        let why = save_png(&file.join("more"), "Screenshot.png", b"x").unwrap_err();
        assert!(why.contains("Couldn't save to"), "{why}");
        assert!(why.contains("Screenshots/more"), "{why}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_full_disk_and_a_folder_that_cannot_be_written_are_told_apart() {
        let folder = Path::new("/nowhere/Pictures/Screenshots");
        let full = save_problem(folder, &Error::from(ErrorKind::StorageFull));
        assert!(full.starts_with("The disk is full"), "{full}");
        let denied = save_problem(folder, &Error::from(ErrorKind::PermissionDenied));
        assert!(denied.ends_with("can't be written to."), "{denied}");
        let readonly = save_problem(folder, &Error::from(ErrorKind::ReadOnlyFilesystem));
        assert_eq!(readonly, denied);
    }
}
