//! The window's sheets as one: `mail.css`, then each page's own under `css/`.

pub const SHEET: &str = concat!(
    include_str!("mail.css"),
    include_str!("css/frame.css"),
    include_str!("css/list.css"),
    include_str!("css/home.css"),
    include_str!("css/reader.css"),
    include_str!("css/files.css"),
    include_str!("css/compose.css"),
    include_str!("css/pills.css"),
    include_str!("css/drafts.css"),
    include_str!("css/search.css"),
    include_str!("css/states.css"),
);
