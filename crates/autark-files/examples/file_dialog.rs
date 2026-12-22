//! Shows one file chooser dialog, as another app would get it, and prints the answer: for trying and for screenshots.
//! `cargo run -p autark-files --example file_dialog -- open|many|folder|save|save-many [folder]`

use std::path::PathBuf;

use autark_files::picker::proto::{Choice, Common, Filter, Filters, OpenFile, Rule};
use autark_files::picker::proto::{SaveFile, SaveFiles};
use autark_files::picker::ui::{self, Request};
use gtk::prelude::*;
use gtk::{gio, glib};

fn main() -> glib::ExitCode {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_else(|| "open".to_owned());
    let folder = args.next().map(PathBuf::from);
    let app = gtk::Application::builder()
        .application_id("org.autark.Files.DialogDemo")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_startup(autark_files::picker::start);
    app.connect_activate(move |app| {
        let common = |choices| Common {
            accept_label: None,
            modal: true,
            folder: folder.clone(),
            choices,
        };
        let filters = || Filters {
            list: vec![
                Filter {
                    name: "All files".to_owned(),
                    rules: vec![Rule::Glob("*".to_owned())],
                },
                Filter {
                    name: "Images".to_owned(),
                    rules: vec![Rule::Mime("image/*".to_owned())],
                },
            ],
            current: None,
        };
        let open = |multiple, directory| {
            Request::Open(OpenFile {
                common: common(Vec::new()),
                filters: filters(),
                multiple,
                directory,
            })
        };
        let (title, request) = match mode.as_str() {
            "many" => ("Open Files", open(true, false)),
            "folder" => ("Choose a Folder", open(false, true)),
            "save" => (
                "Save As",
                Request::Save(SaveFile {
                    common: common(vec![
                        Choice {
                            id: "encoding".to_owned(),
                            label: "Encoding".to_owned(),
                            options: vec![("utf8".to_owned(), "Unicode (UTF-8)".to_owned())],
                            selected: "utf8".to_owned(),
                        },
                        Choice {
                            id: "ending".to_owned(),
                            label: "Add a line ending".to_owned(),
                            options: Vec::new(),
                            selected: "true".to_owned(),
                        },
                    ]),
                    filters: filters(),
                    name: Some("notes.txt".into()),
                }),
            ),
            "save-many" => (
                "Save Attachments",
                Request::SaveFiles(SaveFiles {
                    common: common(Vec::new()),
                    files: vec!["plan.pdf".into(), "photo.jpg".into()],
                }),
            ),
            _ => ("Open File", open(false, false)),
        };
        let hold = app.hold();
        let shared = autark_files::App::for_picking();
        ui::ask(app, &shared, title, request, move |answer| {
            println!("{answer:?}");
            drop(hold);
        })
        .window
        .present();
    });
    app.run_with_args::<&str>(&[])
}
