//! The window's sheets as one: `contacts.css`, then each page's own under `css/`.

pub const SHEET: &str = concat!(
    include_str!("contacts.css"),
    include_str!("css/frame.css"),
    include_str!("css/card.css"),
    include_str!("css/editor.css"),
    include_str!("css/everyone.css"),
    include_str!("css/groups.css"),
    include_str!("css/theirtime.css"),
    include_str!("css/search.css"),
);
