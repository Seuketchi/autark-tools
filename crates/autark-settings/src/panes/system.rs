//! System. Not built yet: its ticket fills this file.

use gtk::prelude::*;

use crate::ui;

pub fn build() -> gtk::Widget {
    let (page, column) = ui::page();
    column.append(&ui::title("System", None));
    page.upcast()
}
