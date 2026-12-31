//! Archives. `autark-archive file…` opens each in a window to look inside and take things out. Without a window:
//! `autark-archive extract [--names ENCODING] file…` unpacks each beside itself, and `autark-archive compress [--tar] file…` packs
//! files from one folder into a zip (or `tar.gz`) beside them. Each prints the paths it made, one a line, as bytes. Nothing
//! is ever overwritten. With `--progress` (as Files runs it) it also prints `progress DONE TOTAL` lines in bytes as it goes,
//! and a `cancel` line on its input stops it, leaving nothing half made.

mod archive;
#[cfg(test)]
#[path = "../../autark-common/testing/pane_check.rs"]
mod pane_check;
mod window;

use std::ffi::OsString;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};

/// What the command line asked for, besides the files.
#[derive(Debug, Default, PartialEq)]
struct Flags {
    tar: bool,
    progress: bool,
    names: Option<String>,
    files: Vec<PathBuf>,
}

/// Reads `--tar`, `--progress` and `--names ENCODING` from among the files. Names are taken as bytes, so a file whose
/// name isn't UTF-8 is one like any other.
fn flags(args: &[OsString]) -> Flags {
    let mut flags = Flags::default();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--tar") => flags.tar = true,
            Some("--progress") => flags.progress = true,
            Some("--names") => {
                flags.names = args.next().map(|name| name.to_string_lossy().into_owned())
            }
            _ => flags.files.push(PathBuf::from(arg)),
        }
    }
    flags
}

fn main() -> glib::ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let command = args.first().and_then(|arg| arg.to_str());
    if let Some(verb @ ("extract" | "compress")) = command {
        let flags = flags(&args[1..]);
        let mut watch = watcher(flags.progress);
        let problems = if verb == "extract" {
            let mut problems = Vec::new();
            for file in &flags.files {
                problems.extend(extract(file, flags.names.as_deref(), &mut watch));
                if problems.iter().any(|problem| problem == archive::CANCELLED) {
                    break;
                }
            }
            problems
        } else {
            match archive::compress(&flags.files, flags.tar, &mut watch) {
                Ok(path) => {
                    print_path(&path);
                    Vec::new()
                }
                Err(error) => vec![error],
            }
        };
        for problem in &problems {
            eprintln!("autark-archive: {problem}");
        }
        return if problems.is_empty() {
            glib::ExitCode::SUCCESS
        } else {
            glib::ExitCode::FAILURE
        };
    }
    // Each run has its window; `HANDLES_OPEN` gives it the files from the command line.
    let app = gtk::Application::builder()
        .application_id("org.autark.Archive")
        .flags(gio::ApplicationFlags::HANDLES_OPEN | gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_startup(|_| autark_common::app::install(include_str!("archive.css")));
    app.connect_activate(|app| window::Window::new(app).window.present());
    app.connect_open(|app, files, _| {
        for file in files {
            let window = window::Window::new(app);
            match file.path() {
                Some(path) => window.open(&path),
                None => window.fail("Only files on this computer can be opened."),
            }
            window.window.present();
        }
    });
    app.run()
}

/// A path on a line of its own, byte for byte.
fn print_path(path: &Path) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(path.as_os_str().as_bytes());
    let _ = out.write_all(b"\n");
    let _ = out.flush();
}

/// What a command-line job is told as it goes. With `progress`, it prints how far it got a few times a second and
/// stops once a `cancel` line comes in; otherwise it says nothing and always goes on.
fn watcher(progress: bool) -> impl FnMut(u64, u64) -> bool {
    let stop = Arc::new(AtomicBool::new(false));
    if progress {
        let stop = stop.clone();
        std::thread::spawn(move || {
            for line in std::io::stdin().lines() {
                match line {
                    Ok(line) if line.trim() == "cancel" => {
                        stop.store(true, Ordering::Relaxed);
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        });
    }
    let mut last: Option<Instant> = None;
    move |done, total| {
        if progress
            && (done == total
                || last.is_none_or(|last| last.elapsed() >= Duration::from_millis(100)))
        {
            println!("progress {done} {total}");
            last = Some(Instant::now());
        }
        !stop.load(Ordering::Relaxed)
    }
}

/// Unpacks `file` beside itself and prints what it made; returns what went wrong, each with the archive's name.
fn extract(file: &Path, names: Option<&str>, watch: archive::Watch) -> Vec<String> {
    let entries = match archive::list(file, names) {
        Ok(listing) => listing.entries,
        Err(error) => return vec![format!("{}: {error}", file.display())],
    };
    let dest = file
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    match archive::extract(file, dest, &[], &entries, names, watch) {
        Ok(done) => {
            for path in &done.made {
                print_path(path);
            }
            done.failed
                .iter()
                .map(|why| format!("{}: {why}", file.display()))
                .collect()
        }
        Err(error) if error == archive::CANCELLED => vec![error],
        Err(error) => vec![format!("{}: {error}", file.display())],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn flags_are_read_from_among_files_named_in_any_bytes() {
        let odd = OsString::from_vec(b"/x/bad\xff.txt".to_vec());
        let args: Vec<OsString> = vec![
            "--tar".into(),
            odd.clone(),
            "--names".into(),
            "CP932".into(),
            "--progress".into(),
            "/x/@types".into(),
        ];
        assert_eq!(
            flags(&args),
            Flags {
                tar: true,
                progress: true,
                names: Some("CP932".to_owned()),
                files: vec![PathBuf::from(odd), PathBuf::from("/x/@types")],
            }
        );
    }
}
