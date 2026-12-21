//! What the night light daemon does at a flip, after it has written the night flag: passes the auto theme's
//! dark or light on to other GTK apps (`settings.ini` and `gtk-4.0/gtk.css`). The look harness runs it so a
//! flip in a private session leaves the files a real one does (see tests/look/shoot.sh).

fn main() {
    let theme = autark_common::theme::Theme::load();
    if let Err(error) = autark_common::theme::write_gtk_settings(&theme) {
        eprintln!("write_gtk_settings: {error}");
        std::process::exit(1);
    }
}
