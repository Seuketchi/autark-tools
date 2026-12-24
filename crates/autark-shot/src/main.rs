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
            // Several outputs fail for the same reason, as a full disk: one notice says it, not one for each.
            let mut problems = Vec::new();
            for (index, shot) in shots.iter().enumerate() {
                problems.extend(deliver(&app, &shot.image, &options, index == 0));
            }
            report(&problems);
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
            pick::Picked::Colour(colour, format) => match copy_text(format.text(colour)) {
                Ok(body) => record::notify("Colour copied", &glib::markup_escape_text(&body)),
                Err(error) => fail("Colour not copied", &error),
            },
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
    report(&deliver(app, &chosen(&shots[index], choice), options, true));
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
            Ok(text::Outcome::Qr(text)) => {
                copied("QR code copied", "QR code not copied", copy_text(text))
            }
            Ok(text::Outcome::Text(text)) => {
                copied("Text copied", "Text not copied", copy_text(text))
            }
            Ok(text::Outcome::Nothing(why)) => {
                eprintln!("autark-shot: {why}");
                ("Nothing to copy".to_owned(), why)
            }
            Err(_) => (
                "Nothing to copy".to_owned(),
                "Reading the area failed.".to_owned(),
            ),
        };
        // Notices take a little markup, and the text is from the screen: it must not be taken for any.
        record::notify(&summary, &glib::markup_escape_text(&body));
    });
}

/// Prints `text`, serves it on the clipboard, and gives the line a notice can show of it, or why it could not be copied.
fn copy_text(text: String) -> Result<String, String> {
    println!("{}", text::printable(&text));
    let shown = text::preview(&text, 80);
    match clipboard::serve_text(text) {
        Ok(serving) => {
            CLIPBOARD.set(Some(serving));
            Ok(shown)
        }
        Err(error) => {
            eprintln!("autark-shot: copying: {error}");
            Err(error.to_string())
        }
    }
}

/// The notice for a copy: `done` and what was copied, or `failed` and why it was not, so a notice never says
/// "copied" of something that is not on the clipboard.
fn copied(done: &str, failed: &str, result: Result<String, String>) -> (String, String) {
    match result {
        Ok(shown) => (done.to_owned(), shown),
        Err(error) => (
            failed.to_owned(),
            format!("Couldn't use the clipboard: {error}"),
        ),
    }
}

/// Something that went wrong delivering a picture: the notice's summary and what to say.
type Problem = (&'static str, String);

/// The one notice for `problems`, or none if there are none. The same problem on several outputs is said once;
/// different ones go in the one notice, a line each.
fn one_notice(problems: &[Problem]) -> Option<(String, String)> {
    let mut distinct: Vec<&Problem> = Vec::new();
    for problem in problems {
        if !distinct.contains(&problem) {
            distinct.push(problem);
        }
    }
    let first = distinct.first()?;
    let summary = if distinct.iter().all(|(summary, _)| *summary == first.0) {
        first.0
    } else {
        "Screenshot not saved or copied"
    };
    let body: Vec<&str> = distinct.iter().map(|(_, body)| body.as_str()).collect();
    Some((summary.to_owned(), body.join("\n")))
}

/// Says what went wrong in `problems`, once, through `say`: a notice, and stderr.
fn report_with(problems: &[Problem], say: impl Fn(&str, &str)) {
    if let Some((summary, body)) = one_notice(problems) {
        eprintln!("autark-shot: {summary}: {body}");
        say(&summary, &glib::markup_escape_text(&body));
    }
}

fn report(problems: &[Problem]) {
    report_with(problems, record::notify);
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

/// Where a picture went.
#[derive(Debug, Default, PartialEq)]
struct Stored {
    saved: Option<PathBuf>,
    copied: bool,
}

impl Stored {
    /// Whether there is anything for a thumbnail to say: it says "saved" or "copied", so it is not shown for a picture
    /// that is in neither place. The notice says why it isn't.
    fn anywhere(&self) -> bool {
        self.saved.is_some() || self.copied
    }
}

/// Puts `png` where the options say: saved in `folder`, and, if `first`, on the clipboard through `copy`. Where it
/// went, and what went wrong.
fn store(
    png: Vec<u8>,
    folder: &Path,
    name: &str,
    options: &Options,
    first: bool,
    copy: impl FnOnce(Vec<u8>) -> Result<(), String>,
) -> (Stored, Vec<Problem>) {
    let mut stored = Stored::default();
    let mut problems = Vec::new();
    if options.save_to.folder() {
        match save_png(folder, name, &png) {
            Ok(path) => stored.saved = Some(path),
            Err(why) => problems.push(("Screenshot not saved", why)),
        }
    }
    if first && options.save_to.clipboard() {
        match copy(png) {
            Ok(()) => stored.copied = true,
            Err(error) => problems.push(("Screenshot not copied", error)),
        }
    }
    (stored, problems)
}

/// Saves, copies and shows one picture as the options say, and returns what went wrong, for `report`. Only the first
/// of several goes on the clipboard.
fn deliver(app: &gtk::Application, image: &Image, options: &Options, first: bool) -> Vec<Problem> {
    if first {
        autark_common::audio::play(autark_common::audio::Effect::Shutter);
    }
    let texture = texture(image);
    let name = glib::DateTime::now_local()
        .map(|now| options::file_name(&now))
        .unwrap_or_else(|_| "Screenshot.png".to_owned());
    let (stored, problems) = store(
        texture.save_to_png_bytes().to_vec(),
        &options::folder(),
        &name,
        options,
        first,
        |png| clipboard::serve(png).map(|serving| CLIPBOARD.set(Some(serving))),
    );
    if options.thumbnail && stored.anywhere() {
        thumb::show(app, &texture, stored.saved);
    } else if let Some(path) = stored.saved {
        println!("{}", path.display());
    }
    problems
}

#[cfg(test)]
mod tests {
    /// Frost's toolbar, menu and thumbnail are glass, so no word on them is a grey.
    #[test]
    fn frosts_words_on_glass_are_the_main_ink() {
        let css = include_str!("shot.css");
        for selector in [
            "window.shot-thumb.frost .thumb-label",
            "popover.shot-popover.frost .shot-menu .heading",
            "popover.shot-popover.frost .shot-menu radio",
        ] {
            let said = css.split('}').any(|rule| {
                rule.split_once('{').is_some_and(|(list, body)| {
                    let list = list.rsplit("*/").next().unwrap_or(list);
                    list.split(',').any(|one| one.trim() == selector)
                        && body.contains("color: @text;")
                })
            });
            assert!(said, "{selector}");
        }
    }

    /// The toolbar lies over the frozen picture of the screen, in its own window, where nothing blurs: only the
    /// nearly opaque glass keeps it readable over text.
    #[test]
    fn frosts_toolbar_is_the_nearly_opaque_glass() {
        let css = include_str!("shot.css");
        let (_, rule) = css
            .split_once("window.shot-overlay.frost .shot-bar {")
            .expect("the toolbar's rule");
        let (body, _) = rule.split_once('}').expect("its end");
        assert!(body.contains("background-color: @glass_app;"), "{body}");
    }

    use std::io::{Error, ErrorKind};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    use super::*;
    use crate::options::SaveTo;

    const NOTIFICATIONS: &str = r#"<node><interface name="org.freedesktop.Notifications">
        <method name="Notify">
          <arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/>
          <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
          <arg type="a{sv}" direction="in"/><arg type="i" direction="in"/><arg type="u" direction="out"/>
        </method></interface></node>"#;

    /// A stand-in for the notification daemon, on a private peer-to-peer D-Bus connection (no session bus is
    /// touched): the connection to send notices through, and what the daemon was sent as (summary, body).
    struct Daemon {
        client: gio::DBusConnection,
        notices: mpsc::Receiver<(String, String)>,
        stop: Arc<AtomicBool>,
        serving: Option<std::thread::JoinHandle<()>>,
        /// Holds the server's socket and nothing else.
        dir: PathBuf,
    }

    impl Drop for Daemon {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(serving) = self.serving.take() {
                let _ = serving.join();
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Daemon {
        fn start() -> Self {
            // In /tmp and not in $TMPDIR: a socket's path is limited to 108 bytes.
            static STARTED: AtomicU32 = AtomicU32::new(0);
            let dir = PathBuf::from(format!(
                "/tmp/autark-shot-bus-{}-{}",
                std::process::id(),
                STARTED.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir(&dir).unwrap();
            let address = format!("unix:tmpdir={}", dir.display());
            let (address_tx, address_rx) = mpsc::channel();
            let (notice_tx, notices) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let stopping = stop.clone();
            let serving = std::thread::spawn(move || {
                let context = glib::MainContext::new();
                let _ = context.with_thread_default(|| {
                    let server = gio::DBusServer::new_sync(
                        &address,
                        gio::DBusServerFlags::AUTHENTICATION_ALLOW_ANONYMOUS,
                        &gio::dbus_generate_guid(),
                        None,
                        gio::Cancellable::NONE,
                    )
                    .unwrap();
                    let kept = Rc::new(RefCell::new(Vec::new()));
                    let keep = kept.clone();
                    server.connect_new_connection(move |_, connection| {
                        let notice_tx = notice_tx.clone();
                        let node = gio::DBusNodeInfo::for_xml(NOTIFICATIONS).unwrap();
                        let interface = node
                            .lookup_interface("org.freedesktop.Notifications")
                            .unwrap();
                        connection
                            .register_object("/org/freedesktop/Notifications", &interface)
                            .method_call(move |_, _, _, _, method, params, invocation| {
                                assert_eq!(method, "Notify");
                                let (_, _, _, summary, body, _, _, _) = params
                                    .get::<(
                                        String,
                                        u32,
                                        String,
                                        String,
                                        String,
                                        Vec<String>,
                                        std::collections::HashMap<String, glib::Variant>,
                                        i32,
                                    )>()
                                    .unwrap();
                                notice_tx.send((summary, body)).unwrap();
                                invocation.return_value(Some(&(1u32,).to_variant()));
                            })
                            .build()
                            .unwrap();
                        keep.borrow_mut().push(connection.clone());
                        true
                    });
                    server.start();
                    address_tx
                        .send(server.client_address().to_string())
                        .unwrap();
                    while !stopping.load(Ordering::Relaxed) {
                        context.iteration(false);
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    server.stop();
                });
            });
            let address = address_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let client = gio::DBusConnection::for_address_sync(
                &address,
                gio::DBusConnectionFlags::AUTHENTICATION_CLIENT,
                None,
                gio::Cancellable::NONE,
            )
            .unwrap();
            Self {
                client,
                notices,
                stop,
                serving: Some(serving),
                dir,
            }
        }

        fn say(&self, summary: &str, body: &str) {
            record::notify_on(&self.client, summary, body);
        }

        fn next(&self) -> Option<(String, String)> {
            self.notices.recv_timeout(Duration::from_secs(2)).ok()
        }

        fn nothing_more(&self) -> bool {
            self.notices
                .recv_timeout(Duration::from_millis(300))
                .is_err()
        }
    }

    #[test]
    fn the_notice_reaches_a_notification_daemon() {
        let daemon = Daemon::start();
        daemon.say("Hello", "a <body>");
        assert_eq!(daemon.next(), Some(("Hello".into(), "a <body>".into())));
        assert!(daemon.nothing_more());
    }

    #[test]
    fn a_save_that_fails_on_every_output_sends_one_notice() {
        let dir = scratch("notice");
        // A file where the folder should be, so every save fails the same way.
        let blocked = dir.join("Screenshots");
        std::fs::write(&blocked, b"in the way").unwrap();
        let options = Options::default();
        // Two outputs, as `autark-shot screen` delivers them: only the first goes on the clipboard.
        let mut problems = Vec::new();
        for first in [true, false] {
            let (stored, found) = store(
                b"png".to_vec(),
                &blocked.join("more"),
                "S.png",
                &options,
                first,
                |_| panic!("the clipboard was not asked for"),
            );
            assert!(!stored.anywhere());
            problems.extend(found);
        }
        assert_eq!(problems.len(), 2);
        let daemon = Daemon::start();
        report_with(&problems, |summary, body| daemon.say(summary, body));
        let (summary, body) = daemon.next().expect("a notice");
        assert_eq!(summary, "Screenshot not saved");
        // The body goes out as notice markup, so the apostrophe is escaped.
        assert!(body.contains("Couldn&apos;t save to"), "{body}");
        assert!(daemon.nothing_more(), "a second notice was sent");
        // Nothing wrong, nothing said.
        report_with(&[], |summary, body| daemon.say(summary, body));
        assert!(daemon.nothing_more());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_a_picture_that_was_saved_or_copied_has_a_thumbnail() {
        let dir = scratch("copy");
        let put = |save_to, first, copy: Result<(), String>| {
            let options = Options {
                save_to,
                ..Options::default()
            };
            store(b"png".to_vec(), &dir, "S.png", &options, first, |_| copy)
        };
        let failed = || Err("no clipboard".to_owned());

        let (stored, problems) = put(SaveTo::Clipboard, true, Ok(()));
        assert!(stored.copied && stored.anywhere());
        assert_eq!(problems, []);
        // The copy failed: the notice says so, and no thumbnail says "copied".
        let (stored, problems) = put(SaveTo::Clipboard, true, failed());
        assert_eq!(stored, Stored::default());
        assert!(!stored.anywhere());
        assert_eq!(
            problems,
            [("Screenshot not copied", "no clipboard".to_owned())]
        );
        // A second output is never copied, so it isn't called copied either.
        let (stored, problems) = put(SaveTo::Clipboard, false, Ok(()));
        assert!(!stored.anywhere());
        assert_eq!(problems, []);
        // Saved though not copied: the thumbnail is of the file.
        let (stored, problems) = put(SaveTo::Both, true, failed());
        assert_eq!(stored.saved, Some(dir.join("S.png")));
        assert!(stored.anywhere() && !stored.copied);
        assert_eq!(problems.len(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn different_problems_share_one_notice_and_markup_is_kept_out_of_it() {
        let problems = [
            ("Screenshot not saved", "The disk is full.".to_owned()),
            ("Screenshot not copied", "no <b>clipboard</b>".to_owned()),
        ];
        let daemon = Daemon::start();
        report_with(&problems, |summary, body| daemon.say(summary, body));
        let (summary, body) = daemon.next().expect("a notice");
        assert_eq!(summary, "Screenshot not saved or copied");
        assert_eq!(body, "The disk is full.\nno &lt;b&gt;clipboard&lt;/b&gt;");
        assert!(daemon.nothing_more());
    }

    #[test]
    fn a_copy_that_failed_is_not_called_copied() {
        assert_eq!(
            copied("Text copied", "Text not copied", Ok("hello".into())),
            ("Text copied".into(), "hello".into())
        );
        let (summary, body) = copied(
            "QR code copied",
            "QR code not copied",
            Err("no display".into()),
        );
        assert_eq!(summary, "QR code not copied");
        assert!(body.contains("no display"), "{body}");
    }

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
