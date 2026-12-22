//! Compiles `icons/lucide/*.svg` into a GResource (`$OUT_DIR/icons.gresource`) that `src/widgets/manor.rs` registers. Each file is
//! named in it `lucide-<name>-symbolic.svg`, which is the name GTK is asked for and what makes it take the text's colour.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    let dir = PathBuf::from("icons/lucide");
    println!("cargo:rerun-if-changed=icons/lucide");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .expect("icons/lucide")
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            (path.extension()? == "svg").then(|| path.file_stem()?.to_str().map(str::to_owned))?
        })
        .collect();
    names.sort();
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gresources>\n  <gresource prefix=\"/org/autark/notifyd/icons\">\n",
    );
    for name in &names {
        xml.push_str(&format!(
            "    <file alias=\"lucide-{name}-symbolic.svg\">{name}.svg</file>\n"
        ));
    }
    xml.push_str("  </gresource>\n</gresources>\n");
    let manifest = out.join("icons.gresource.xml");
    std::fs::write(&manifest, xml).expect("write the resource manifest");
    let status = Command::new("glib-compile-resources")
        .arg("--sourcedir")
        .arg(&dir)
        .arg("--target")
        .arg(out.join("icons.gresource"))
        .arg(&manifest)
        .status()
        .expect("glib-compile-resources (it comes with the GLib development files) is needed to build the icons");
    assert!(status.success(), "glib-compile-resources failed");
}
