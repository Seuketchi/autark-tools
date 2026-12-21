//! A stand-in clipboard history for the Island's Clipboard page: it owns `org.autark.Clipboard1` on a private bus
//! (`fake_clipboard --private-bus`, or `... empty` for no history) and serves a small history that Pin, Delete and Clear
//! change, with the signal `Changed` after each (`... paused` starts it paused). Copy only counts. It refuses the live session's bus, where the real
//! launcher serves the real history.

use std::sync::Mutex;

use serde_json::{Value, json};
use zbus::object_server::SignalEmitter;

#[path = "fake/guard.rs"]
mod guard;

struct Clipboard {
    entries: Mutex<Vec<Value>>,
    paused: Mutex<bool>,
}

#[zbus::interface(name = "org.autark.Clipboard1")]
impl Clipboard {
    fn list(&self) -> String {
        let mut entries = self.entries.lock().unwrap().clone();
        // Pinned first, as the launcher lists them (the sort is stable).
        entries.sort_by_key(|entry| !entry["pinned"].as_bool().unwrap_or(false));
        Value::Array(entries).to_string()
    }

    fn copy(&self, id: &str) {
        eprintln!("fake_clipboard: copy {id}");
    }

    async fn pin(
        &self,
        id: &str,
        pinned: bool,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) {
        for entry in self.entries.lock().unwrap().iter_mut() {
            if entry["id"] == id {
                entry["pinned"] = json!(pinned);
            }
        }
        let _ = Self::changed(&emitter).await;
    }

    async fn delete(&self, id: &str, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        self.entries
            .lock()
            .unwrap()
            .retain(|entry| entry["id"] != id);
        let _ = Self::changed(&emitter).await;
    }

    async fn clear(&self, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        self.entries
            .lock()
            .unwrap()
            .retain(|entry| entry["pinned"].as_bool().unwrap_or(false));
        let _ = Self::changed(&emitter).await;
    }

    fn paused(&self) -> bool {
        *self.paused.lock().unwrap()
    }

    async fn set_paused(&self, paused: bool, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) {
        *self.paused.lock().unwrap() = paused;
        let _ = Self::changed(&emitter).await;
    }

    #[zbus(signal)]
    async fn changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

/// A small PNG gradient at `path`.
fn picture(path: &std::path::Path, seed: u8) -> bool {
    let (w, h) = (96, 64);
    let Some(pixbuf) =
        gtk::gdk_pixbuf::Pixbuf::new(gtk::gdk_pixbuf::Colorspace::Rgb, false, 8, w, h)
    else {
        return false;
    };
    for y in 0..h {
        for x in 0..w {
            pixbuf.put_pixel(
                x as u32,
                y as u32,
                (x * 255 / w) as u8,
                (y * 255 / h) as u8,
                seed,
                255,
            );
        }
    }
    pixbuf.savev(path, "png", &[]).is_ok()
}

fn main() {
    let args = guard::private_bus_only("fake_clipboard", "org.autark.Clipboard1");
    let empty = args.iter().any(|a| a == "empty");
    let paused = args.iter().any(|a| a == "paused");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let dir = std::env::temp_dir().join(format!("fake_clipboard_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let image = dir.join("shot.png");
    let image = picture(&image, 180).then(|| image.display().to_string());
    let text = |id: &str, text: &str, ago: u64, pinned: bool| {
        json!({"id": id, "kind": "text", "text": text, "image": null, "files": [], "file_count": 0,
               "pinned": pinned, "at": now - ago})
    };
    let entries = if empty {
        Vec::new()
    } else {
        vec![
            text("a", "https://autark.example/docs/clipboard", 20, false),
            text("b", "#3478f6", 130, false),
            json!({"id": "c", "kind": "image", "text": "", "image": image, "files": [], "file_count": 0,
                   "pinned": false, "at": now - 400}),
            text(
                "d",
                "The quick brown fox jumps over the lazy dog, and then it writes a long note \
                 about how the island keeps its history close to the screen edge.",
                900,
                false,
            ),
            json!({"id": "e", "kind": "files", "text": "", "image": null,
                   "files": ["/home/ada/Documents/Résumé 2026.pdf", "/home/ada/Pictures/cat.png"],
                   "file_count": 2, "pinned": false, "at": now - 4000}),
            text(
                "f",
                "cargo clippy --all-targets -- -D warnings",
                90_000,
                true,
            ),
            text(
                "g",
                "fn main() {\n    println!(\"hello\");\n}",
                200_000,
                false,
            ),
        ]
    };
    let served = gtk::glib::MainContext::default().block_on(async move {
        let _connection = zbus::connection::Builder::session()
            .name("org.autark.Clipboard1")
            .serve_at(
                "/org/autark/Clipboard",
                Clipboard {
                    entries: Mutex::new(entries),
                    paused: Mutex::new(paused),
                },
            )
            .build()
            .await?;
        std::future::pending::<()>().await;
        zbus::Result::Ok(())
    });
    if let Err(error) = served {
        eprintln!("fake_clipboard: {error}");
        std::process::exit(1);
    }
}
