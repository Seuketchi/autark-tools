//! An app that knows nothing of Autark, for `tests/look/test_picker.sh`: a plain GTK4 window that asks for a file with
//! `gtk::FileDialog`, as any GTK4 app does, and prints what it got. Where GTK takes the dialog from is GTK's choice.
//!
//! `portal_app open|save FOLDER`: `open` prints the file chosen and what is in it; `save` writes a line to the file
//! chosen (`draft.txt` unless changed) and prints it. A dialog that is dismissed prints `dismissed`.

use std::cell::Cell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

fn main() -> glib::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (save, folder) = match args.as_slice() {
        [mode, folder] if mode == "open" => (false, gio::File::for_path(folder)),
        [mode, folder] if mode == "save" => (true, gio::File::for_path(folder)),
        _ => {
            eprintln!("usage: portal_app open|save FOLDER");
            return glib::ExitCode::from(2);
        }
    };
    let app = gtk::Application::builder()
        .application_id("org.autark.test.PortalApp")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let failed = Rc::new(Cell::new(false));
    let fail = failed.clone();
    app.connect_activate(move |app| {
        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("Portal app")
            .default_width(800)
            .default_height(600)
            .build();
        // Asked for once the window has the keyboard, as someone at the app would: before that it may not be on the
        // screen yet, and the compositor hangs a dialog only over a window that is.
        let asked = Cell::new(false);
        let (app, fail, folder) = (app.clone(), fail.clone(), folder.clone());
        window.connect_is_active_notify(move |window| {
            if window.is_active() && !asked.replace(true) {
                ask(&app, window, save, &folder, &fail);
            }
        });
        window.present();
    });
    let status = app.run_with_args::<&str>(&[]);
    if failed.get() {
        glib::ExitCode::FAILURE
    } else {
        status
    }
}

fn ask(
    app: &gtk::Application,
    window: &gtk::ApplicationWindow,
    save: bool,
    folder: &gio::File,
    fail: &Rc<Cell<bool>>,
) {
    let dialog = gtk::FileDialog::builder()
        .title(if save {
            "Save from the app"
        } else {
            "Open in the app"
        })
        .initial_folder(folder)
        .build();
    if save {
        dialog.set_initial_name(Some("draft.txt"));
    }
    let (app, fail) = (app.clone(), fail.clone());
    let answer = move |chosen: Result<gio::File, glib::Error>| {
        match chosen {
            Ok(file) => match use_file(&file, save) {
                Ok(words) => println!("{words}"),
                Err(err) => {
                    eprintln!("portal_app: {err}");
                    fail.set(true);
                }
            },
            Err(err) if err.matches(gtk::DialogError::Dismissed) => println!("dismissed"),
            Err(err) => {
                eprintln!("portal_app: {err}");
                fail.set(true);
            }
        }
        app.quit();
    };
    if save {
        dialog.save(Some(window), gio::Cancellable::NONE, answer);
    } else {
        dialog.open(Some(window), gio::Cancellable::NONE, answer);
    }
}

/// Writes or reads the file chosen, as the app would.
fn use_file(file: &gio::File, save: bool) -> Result<String, glib::Error> {
    let path = file
        .path()
        .map(|path| path.display().to_string())
        .unwrap_or_default();
    if save {
        file.replace_contents(
            b"saved by portal_app\n",
            None,
            false,
            gio::FileCreateFlags::NONE,
            gio::Cancellable::NONE,
        )?;
        Ok(format!("saved {path}"))
    } else {
        let (bytes, _) = file.load_contents(gio::Cancellable::NONE)?;
        Ok(format!(
            "opened {path}: {}",
            String::from_utf8_lossy(&bytes).trim_end()
        ))
    }
}
