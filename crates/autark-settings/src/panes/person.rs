//! One person on this laptop. Not built yet: its ticket fills this file.

use gtk::prelude::*;

use crate::ui;

/// The page for `who`, the account's login name.
pub fn build(who: Option<&str>) -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title(who.unwrap_or("Person"), None));
    ui::unavailable(&column, "This page isn't built yet.");
    page.upcast()
}
