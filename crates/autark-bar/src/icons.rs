//! The bar's icons: Lucide's line icons (see `icons/README.md`), compiled into the binary and added to the icon theme as
//! `lucide-<name>-symbolic`, so they are drawn in the colour of the text around them.

static RESOURCE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/icons.gresource"));

const PATH: &str = "/org/autark/bar/icons";

/// Registers the icons. Called once the display is open.
pub fn install() {
    match gtk::gio::Resource::from_data(&gtk::glib::Bytes::from_static(RESOURCE)) {
        Ok(resource) => gtk::gio::resources_register(&resource),
        Err(err) => {
            eprintln!("autark-bar: icons: {err}");
            return;
        }
    }
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::IconTheme::for_display(&display).add_resource_path(PATH);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// Every `lucide-<name>-symbolic` written in the sources under `dir`.
    fn asked_for(dir: &Path, found: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).expect("src").flatten() {
            let path = entry.path();
            if path.is_dir() {
                asked_for(&path, found);
            } else if path.extension().is_some_and(|e| e == "rs")
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                for (at, _) in text.match_indices("\"lucide-") {
                    let rest = &text[at + 8..];
                    if let Some(end) = rest.find("-symbolic\"") {
                        found.push((rest[..end].to_owned(), path.display().to_string()));
                    }
                }
            }
        }
    }

    #[test]
    fn every_icon_the_bar_asks_for_is_in_the_set_and_the_set_has_its_licence() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut asked = Vec::new();
        asked_for(&root.join("src"), &mut asked);
        assert!(asked.len() > 20, "the sources name their icons");
        let missing: Vec<_> = asked
            .iter()
            .filter(|(name, _)| {
                !root
                    .join("icons/lucide")
                    .join(format!("{name}.svg"))
                    .exists()
            })
            .collect();
        assert!(missing.is_empty(), "not in icons/lucide: {missing:?}");
        let licence = std::fs::read_to_string(root.join("icons/LICENSE-lucide")).expect("licence");
        assert!(licence.contains("ISC License") && licence.contains("Lucide"));
    }
}
