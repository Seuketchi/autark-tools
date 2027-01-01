//! Frost's Mail windows are one pane each: the folders, the toolbar and the status on the glass, the messages and the
//! one being read (or written) on a sheet. Needs a display and a throwaway HOME (tests/look/session.sh). It is a file
//! of its own because tests/accounts_change.rs builds the window on its own.

use autark_common::theme;
use gtk::prelude::*;

use crate::drafts::Draft;
use crate::pane_check as check;
use crate::window::Mail;

#[test]
#[ignore = "needs a display and a throwaway HOME"]
fn frosts_window_is_one_pane() {
    let app = check::frost_app("org.autark.Mail.PaneTest", crate::css::SHEET);
    let me = Mail::new(&app);
    me.window.present();
    check::spin();
    me.hold(autark_accounts::model::preset("generic", "ada@example.org").unwrap());
    me.say("Checked just now", false);
    check::spin();
    let palette = theme::look().palette.clone();
    let header = check::find(&me.window, "app-header");
    let sidebar = check::find(&me.window, "sidebar");
    let messages = check::find(&me.window, "messages");
    let statusbar = check::find(&me.window, "statusbar");
    check::pane(
        &me.window,
        &[&messages, &check::find(&me.window, "reader")],
        &[&header, &sidebar, &statusbar],
        &palette.surface,
    );
    let seen = check::inks(&me.window);
    assert!(seen.contains(&"Checked just now".to_owned()), "{seen:?}");
    me.say("the server said no", true);
    check::spin();
    check::inks(&me.window);
    check::error_has_a_fill(&me.window, &check::find(&statusbar, "status"));

    let list = |of: &gtk::Widget| {
        check::find(of, "app-list")
            .downcast::<gtk::ListBox>()
            .expect("a list")
    };
    let lines = list(&messages);
    let line = gtk::ListBoxRow::builder()
        .child(&gtk::Label::new(Some("A message")))
        .build();
    lines.remove_all();
    lines.append(&line);
    lines.select_row(Some(&line));
    check::spin();
    check::ringed(&me.window, line.upcast_ref());

    // The folder last: one that cannot be listed gives its page the whole sheet, and the lines go.
    let folders = list(&sidebar);
    let folder = folders.row_at_index(1).expect("the folder");
    folders.select_row(Some(&folder));
    check::spin();
    check::inks(&me.window);
    check::ringed(&me.window, folder.upcast_ref());
    crate::compose::open(&me, Draft::default());
    check::spin();
    let compose = gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|widget| widget.downcast::<gtk::Window>().ok())
        .find(|window| window.has_css_class("compose"))
        .expect("the compose window");
    let header = check::find(&compose, "app-header");
    check::pane(&compose, &[], &[&header], &palette.surface);
    check::inks(&compose);
}
