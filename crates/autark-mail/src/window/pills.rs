//! To and Cc as pills over their plain text field.
//!
//! The entry stays the truth: it holds the whole line, and is what is kept and sent, but it is not on screen. On screen
//! are a pill for each finished address at the front of the line, then a box for the rest, which is what is typed in.
//! Every change in the box is in the entry at once.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use autark_common::{kit, theme};
use autark_pim::mime::Address;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, pango};

use crate::drafts;

const FACE: i32 = 22;
/// How tall a line's pills may stand before they scroll: two rows and part of a third, which shows there is more.
const TALLEST: i32 = 80;
const CROSS: &str = "M6.5 6.5L17.5 17.5M17.5 6.5L6.5 17.5";

/// What the person written to at `email` is called on screen: the name on the line, else the one `names` knows them
/// by, else the address. A name that reads as an address could be taken for the one it goes to, so the real one
/// stands in its place.
pub fn shown_name(name: String, email: &str, names: &BTreeMap<String, String>) -> String {
    let name = match names.get(email) {
        _ if !name.is_empty() => name,
        Some(known) => known.clone(),
        None => return email.to_owned(),
    };
    if name.contains('@') {
        email.to_owned()
    } else {
        name
    }
}

/// Where the pills end: the finished addresses at the front of `line`, each as written there, and the rest of the
/// line. One is finished when a comma follows it, or with `all` at the end of the line too. The first entry that is not
/// one address ends them, so nothing changes place.
fn split(line: &str, all: bool) -> (Vec<&str>, &str) {
    let mut found = Vec::new();
    for entry in drafts::entries(line) {
        // Each entry is a part of `line`: where it starts there.
        let start = entry.as_ptr() as usize - line.as_ptr() as usize;
        let finished = all || line[start + entry.len()..].trim_start().starts_with(',');
        if !finished || !drafts::recipients(entry).is_ok_and(|one| one.len() == 1) {
            return (found, &line[start..]);
        }
        found.push(entry);
    }
    (found, "")
}

/// One field's pills and box.
struct Field {
    line: gtk::Entry,
    names: BTreeMap<String, String>,
    flow: glib::WeakRef<gtk::Box>,
    typing: glib::WeakRef<gtk::Entry>,
    /// What each pill holds of the line, in the order shown.
    pills: RefCell<Vec<(String, gtk::Box)>>,
    /// The line or the box is being written from here: not a change to take up.
    writing: Cell<bool>,
}

impl Field {
    /// Puts what the pills and the box hold into the line.
    fn write(&self) {
        let Some(typing) = self.typing.upgrade() else {
            return;
        };
        let typed = typing.text();
        let pills = self.pills.borrow();
        let mut parts: Vec<&str> = pills.iter().map(|(held, _)| held.as_str()).collect();
        if !typed.is_empty() {
            parts.push(&typed);
        }
        let line = parts.join(", ");
        drop(pills);
        self.writing.set(true);
        self.line.set_text(&line);
        self.writing.set(false);
    }

    /// Fills the box, the cursor `at` that many letters in (-1: at the end). The line is not touched.
    fn fill(&self, text: &str, at: i32) {
        let Some(typing) = self.typing.upgrade() else {
            return;
        };
        self.writing.set(true);
        typing.set_text(text);
        typing.set_position(at);
        self.writing.set(false);
    }

    /// Makes pills of the finished addresses at the front of the box. The line says the same already.
    fn commit(self: &Rc<Self>, all: bool) {
        let Some(typing) = self.typing.upgrade() else {
            return;
        };
        let text = typing.text();
        let (found, rest) = split(&text, all);
        if found.is_empty() {
            return;
        }
        for held in found {
            self.add(held);
        }
        self.fill(rest, -1);
    }

    /// The line was set from elsewhere: it is drawn afresh.
    fn load(self: &Rc<Self>) {
        let Some(flow) = self.flow.upgrade() else {
            return;
        };
        for (_, pill) in self.pills.take() {
            flow.remove(&pill);
        }
        let line = self.line.text();
        let (found, rest) = split(&line, true);
        for held in found {
            self.add(held);
        }
        self.fill(rest, -1);
    }

    /// A pill before the box for `held`, one address of the line.
    fn add(self: &Rc<Self>, held: &str) {
        let (Some(flow), Some(typing)) = (self.flow.upgrade(), self.typing.upgrade()) else {
            return;
        };
        let Some(address) = drafts::recipients(held).ok().and_then(|mut one| one.pop()) else {
            return;
        };
        let Address { name, email } = address;
        let name = shown_name(name, &email, &self.names);

        let face = kit::face(
            &kit::initials(&name),
            kit::face_colour(&name, theme::MAIL_FACES),
            FACE,
        );
        let cross = kit::sign(CROSS, 12, |palette| &palette.text);
        cross.add_css_class("cross");
        cross.set_halign(gtk::Align::Center);
        cross.set_valign(gtk::Align::Center);
        // The face turns into a cross under the pointer or the keyboard, so the pill keeps its width.
        let over = gtk::Overlay::new();
        over.set_child(Some(&face));
        over.add_overlay(&cross);
        let off = gtk::Button::builder().child(&over).build();
        off.add_css_class("off");
        off.set_tooltip_text(Some("Remove"));
        off.update_property(&[gtk::accessible::Property::Label(&format!(
            "Remove {name}, {email}"
        ))]);

        let label = gtk::Label::builder()
            .label(&name)
            .ellipsize(pango::EllipsizeMode::End)
            .max_width_chars(28)
            .build();
        let pill = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        pill.add_css_class("pill");
        pill.set_tooltip_text(Some(&email));
        pill.append(&off);
        pill.append(&label);
        pill.insert_before(&flow, Some(&typing));

        let (field, gone) = (Rc::downgrade(self), pill.downgrade());
        off.connect_clicked(move |_| {
            if let (Some(field), Some(pill)) = (field.upgrade(), gone.upgrade()) {
                field.remove(&pill);
            }
        });
        self.pills.borrow_mut().push((held.to_owned(), pill));
    }

    fn remove(&self, pill: &gtk::Box) {
        let (Some(flow), Some(typing)) = (self.flow.upgrade(), self.typing.upgrade()) else {
            return;
        };
        // The keyboard leaves the pill before it goes, and selects nothing the next key would type over.
        typing.grab_focus_without_selecting();
        let found = (self.pills.borrow().iter()).position(|(_, other)| other == pill);
        let Some(at) = found else { return };
        self.pills.borrow_mut().remove(at);
        flow.remove(pill);
        self.write();
    }

    /// The last pill becomes text again, in front of what is in the box. Says whether there was one.
    fn take_back(&self) -> bool {
        let (Some(flow), Some(typing)) = (self.flow.upgrade(), self.typing.upgrade()) else {
            return false;
        };
        let Some((held, pill)) = self.pills.borrow_mut().pop() else {
            return false;
        };
        flow.remove(&pill);
        let after = typing.text();
        let at = held.chars().count() as i32;
        let text = if after.is_empty() {
            held
        } else {
            format!("{held}, {after}")
        };
        self.fill(&text, at);
        self.write();
        true
    }
}

/// Puts the keyboard in the box of what `field` returned.
pub fn focus(field: &gtk::Widget) {
    let mut found = vec![field.clone()];
    while let Some(widget) = found.pop() {
        if widget.is::<gtk::Entry>() {
            widget.grab_focus();
            return;
        }
        found.extend(children(&widget));
    }
}

/// What stands in a compose window for the field `entry`, called `name`; `names` gives an address the name shown for
/// it. The entry's text stays the truth: it is what is kept and sent. It is not shown itself, so the keyboard is put in
/// this with `focus`.
pub fn field(entry: &gtk::Entry, name: &str, names: &BTreeMap<String, String>) -> gtk::Widget {
    let flow = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    flow.set_layout_manager(Some(glib::Object::new::<Wrap>()));
    flow.add_css_class("pills");
    let typing = gtk::Entry::builder().width_chars(1).build();
    typing.update_property(&[gtk::accessible::Property::Label(name)]);
    flow.append(&typing);

    let field = Rc::new(Field {
        line: entry.clone(),
        names: names.clone(),
        flow: flow.downgrade(),
        typing: typing.downgrade(),
        pills: RefCell::default(),
        writing: Cell::new(false),
    });
    field.load();

    let weak = Rc::downgrade(&field);
    entry.connect_changed(move |_| {
        if let Some(field) = weak.upgrade().filter(|field| !field.writing.get()) {
            field.load();
        }
    });
    let keys = gtk::EventControllerKey::new();
    keys.set_name(Some("take-back"));
    // Before the entry, which would take the key for its own.
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let (weak, held) = (Rc::downgrade(&field), typing.downgrade());
    keys.connect_key_pressed(move |_, key, _, _| {
        let at_the_start = held
            .upgrade()
            .is_some_and(|typing| typing.position() == 0 && typing.selection_bounds().is_none());
        if key == gdk::Key::BackSpace
            && at_the_start
            && weak.upgrade().is_some_and(|field| field.take_back())
        {
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    typing.add_controller(keys);
    let weak = Rc::downgrade(&field);
    typing.connect_activate(move |_| {
        if let Some(field) = weak.upgrade() {
            field.commit(true);
        }
    });
    let focus = gtk::EventControllerFocus::new();
    let weak = Rc::downgrade(&field);
    focus.connect_leave(move |_| {
        if let Some(field) = weak.upgrade() {
            field.commit(true);
        }
    });
    typing.add_controller(focus);
    // The box holds the field: the others only look.
    typing.connect_changed(move |typing| {
        if field.writing.get() {
            return;
        }
        field.write();
        // A comma typed or pasted at the end finishes what is before it, once the cursor has moved past it.
        let (weak, typing) = (Rc::downgrade(&field), typing.downgrade());
        glib::idle_add_local_once(move || {
            if let (Some(field), Some(typing)) = (weak.upgrade(), typing.upgrade())
                && typing.position() == i32::from(typing.text_length())
            {
                field.commit(false);
            }
        });
    });

    let scroller = gtk::ScrolledWindow::builder()
        .child(&flow)
        .hscrollbar_policy(gtk::PolicyType::Never)
        // No scrollbar: one would make every line as tall as the least it can be drawn.
        .vscrollbar_policy(gtk::PolicyType::External)
        .propagate_natural_height(true)
        .max_content_height(TALLEST)
        .hexpand(true)
        .valign(gtk::Align::Center)
        // Not a stop for the keyboard: asked for, the keyboard goes on into what it holds.
        .focusable(false)
        .build();
    // The box is under the last row: while it is typed in, that is what is seen, however the rows change.
    let rows = scroller.vadjustment();
    let held = typing.downgrade();
    let to_the_box = move |rows: &gtk::Adjustment| {
        let typed_in = held
            .upgrade()
            .is_some_and(|typing| typing.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN));
        if typed_in {
            // Once the rows are laid out: this is told in the middle of it.
            let rows = rows.clone();
            glib::idle_add_local_once(move || rows.set_value(rows.upper()));
        }
    };
    rows.connect_changed(to_the_box.clone());
    let entered = gtk::EventControllerFocus::new();
    entered.connect_enter(move |_| to_the_box(&rows));
    typing.add_controller(entered);
    scroller.upcast()
}

/// Between two pills, and between two rows of them.
const BETWEEN: (i32, i32) = (6, 4);
/// The least room the box is typed in: with less left on a row it starts the next.
const BOX: i32 = 140;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Wrap;

    #[glib::object_subclass]
    impl ObjectSubclass for Wrap {
        const NAME: &'static str = "AutarkMailPills";
        type Type = super::Wrap;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for Wrap {}

    impl LayoutManagerImpl for Wrap {
        fn request_mode(&self, _widget: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let least = children(widget)
                .filter(|child| child.should_layout())
                .map(|child| child.measure(gtk::Orientation::Horizontal, -1).0)
                .max()
                .unwrap_or(0);
            if orientation == gtk::Orientation::Horizontal {
                return (least, least.max(BOX), -1, -1);
            }
            let width = if for_size < 0 {
                least.max(BOX)
            } else {
                for_size
            };
            let height = rows(widget, width)
                .last()
                .map_or(0, |last| last.top + last.height);
            (height, height, -1, -1)
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, _height: i32, _baseline: i32) {
            let turned = widget.direction() == gtk::TextDirection::Rtl;
            for row in rows(widget, width) {
                for (child, left, wide) in row.children {
                    let tall = child.measure(gtk::Orientation::Vertical, wide).1;
                    let left = if turned { width - left - wide } else { left };
                    let top = row.top + (row.height - tall) / 2;
                    child.size_allocate(&gtk::Allocation::new(left, top, wide, tall), -1);
                }
            }
        }
    }
}

glib::wrapper! {
    pub struct Wrap(ObjectSubclass<imp::Wrap>)
        @extends gtk::LayoutManager;
}

struct Row {
    top: i32,
    height: i32,
    /// Each child with where it starts and how wide it is.
    children: Vec<(gtk::Widget, i32, i32)>,
}

fn children(widget: &gtk::Widget) -> impl Iterator<Item = gtk::Widget> {
    std::iter::successors(widget.first_child(), |child| child.next_sibling())
}

/// The children in rows `width` wide: each pill as wide as it likes, the box over what is left of its row.
fn rows(widget: &gtk::Widget, width: i32) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut left = 0;
    for child in children(widget).filter(|child| child.should_layout()) {
        let (least, liked, ..) = child.measure(gtk::Orientation::Horizontal, -1);
        let typed_in = child.is::<gtk::Entry>();
        let needs = if typed_in {
            BOX.min(width).max(least)
        } else {
            liked.min(width).max(least)
        };
        if rows.is_empty() || left + needs > width {
            let top = rows
                .last()
                .map_or(0, |last| last.top + last.height + BETWEEN.1);
            rows.push(Row {
                top,
                height: 0,
                children: Vec::new(),
            });
            left = 0;
        }
        let wide = if typed_in {
            (width - left).max(needs)
        } else {
            needs
        };
        let tall = child.measure(gtk::Orientation::Vertical, wide).1;
        if let Some(row) = rows.last_mut() {
            row.height = row.height.max(tall);
            row.children.push((child, left, wide));
        }
        left += wide + BETWEEN.0;
    }
    rows
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn pills_are_the_finished_addresses_at_the_front_of_the_line() {
        let john = r#""Doe, John" <john@x.org>"#;
        let half = r#""Doe, John" <john@x.org>, "Bea, "#;
        for (line, all, pills, rest) in [
            ("", true, vec![], ""),
            (" , ,", false, vec![], ""),
            ("sam@x.org", false, vec![], "sam@x.org"),
            ("sam@x.org", true, vec!["sam@x.org"], ""),
            ("sam@x.org, ", false, vec!["sam@x.org"], ""),
            ("sam@x.org,bea@x.org", false, vec!["sam@x.org"], "bea@x.org"),
            (half, true, vec![john], r#""Bea, "#),
            (
                "sam@x.org, nobody, bea@x.org",
                true,
                vec!["sam@x.org"],
                "nobody, bea@x.org",
            ),
            (
                "<a@x.org, b@x.org>, c@x.org",
                true,
                vec![],
                "<a@x.org, b@x.org>, c@x.org",
            ),
        ] {
            assert_eq!(split(line, all), (pills, rest), "{line:?} {all}");
        }
    }

    #[test]
    fn a_name_that_reads_as_an_address_gives_way_to_the_real_one() {
        let names = BTreeMap::from([
            ("sam@x.org".to_owned(), "Sam Field".to_owned()),
            ("eve@bad.example".to_owned(), "boss@work.example".to_owned()),
        ]);
        for (name, email, shown) in [
            ("Bea", "bea@x.org", "Bea"),
            ("", "sam@x.org", "Sam Field"),
            ("", "new@x.org", "new@x.org"),
            ("boss@work.example", "eve@bad.example", "eve@bad.example"),
            ("", "eve@bad.example", "eve@bad.example"),
        ] {
            let got = shown_name(name.to_owned(), email, &names);
            assert_eq!(got, shown, "{name:?} {email}");
        }
    }

    fn spin() {
        let context = glib::MainContext::default();
        let end = Instant::now() + Duration::from_millis(150);
        while Instant::now() < end {
            context.iteration(false);
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// A field in a window, with somewhere else for the keyboard to go.
    struct Shown {
        window: gtk::Window,
        line: gtk::Entry,
        field: gtk::Widget,
        elsewhere: gtk::Button,
    }

    fn all(widget: &gtk::Widget, found: &mut Vec<gtk::Widget>) {
        found.push(widget.clone());
        let mut child = widget.first_child();
        while let Some(widget) = child {
            all(&widget, found);
            child = widget.next_sibling();
        }
    }

    impl Shown {
        fn new(text: &str, names: &[(&str, &str)]) -> Self {
            gtk::init().expect("a display");
            let line = gtk::Entry::builder().text(text).build();
            let names = names
                .iter()
                .map(|(email, name)| ((*email).to_owned(), (*name).to_owned()))
                .collect();
            let field = field(&line, "To", &names);
            let elsewhere = gtk::Button::with_label("Elsewhere");
            let page = gtk::Box::new(gtk::Orientation::Vertical, 8);
            page.append(&field);
            page.append(&elsewhere);
            let window = gtk::Window::builder()
                .default_width(480)
                .default_height(360)
                .child(&page)
                .build();
            window.present();
            spin();
            Shown {
                window,
                line,
                field,
                elsewhere,
            }
        }

        fn widgets(&self) -> Vec<gtk::Widget> {
            let mut found = Vec::new();
            all(&self.field, &mut found);
            found
        }

        /// The box typed in.
        fn typing(&self) -> gtk::Entry {
            let mut boxes = self
                .widgets()
                .into_iter()
                .filter_map(|widget| widget.downcast().ok());
            let typing: gtk::Entry = boxes.next().expect("a box to type in");
            assert!(typing != self.line && boxes.next().is_none());
            typing
        }

        fn pills(&self) -> Vec<gtk::Widget> {
            let widgets = self.widgets().into_iter();
            widgets
                .filter(|widget| widget.has_css_class("pill"))
                .collect()
        }

        /// The names on the pills.
        fn names(&self) -> Vec<String> {
            let name = |pill: gtk::Widget| {
                let label = pill.last_child().and_downcast::<gtk::Label>();
                label.expect("a name").text().to_string()
            };
            self.pills().into_iter().map(name).collect()
        }

        /// Types or pastes `text` where the cursor is.
        fn put(&self, text: &str) {
            let typing = self.typing();
            let mut at = typing.position();
            typing.insert_text(text, &mut at);
            typing.set_position(at);
        }

        fn backspace(&self) -> bool {
            use gtk::glib::translate::IntoGlib;
            let controllers = self.typing().observe_controllers();
            let keys = (0..controllers.n_items())
                .filter_map(|at| {
                    controllers
                        .item(at)
                        .and_downcast::<gtk::EventControllerKey>()
                })
                .find(|keys| keys.name().as_deref() == Some("take-back"))
                .expect("the key");
            keys.emit_by_name::<bool>(
                "key-pressed",
                &[
                    &gdk::Key::BackSpace.into_glib(),
                    &0u32,
                    &gdk::ModifierType::empty(),
                ],
            )
        }

        /// Whether the keyboard is in the box.
        fn in_the_box(&self) -> bool {
            gtk::prelude::GtkWindowExt::focus(&self.window)
                .is_some_and(|focus| focus.is_ancestor(&self.typing()))
        }

        #[track_caller]
        fn expect(&self, names: &[&str], typed: &str, line: &str) {
            assert_eq!(self.names(), names, "pills");
            assert_eq!(self.typing().text(), typed, "the box");
            assert_eq!(self.line.text(), line, "the line");
        }
    }

    #[test]
    #[ignore = "needs a private display"]
    fn pills_show_who_it_is_and_leave_the_line_as_it_was() {
        let line = "Luca <luca@x.org>,sam@x.org, boss@bank.com <evil@x.org>, ";
        let shown = Shown::new(line, &[("sam@x.org", "Sam Whitfield")]);
        let names = ["Luca", "Sam Whitfield", "evil@x.org"];
        shown.expect(&names, "", line);
        // The address a name stands for is there to be seen.
        assert_eq!(
            shown.pills()[0].tooltip_text().as_deref(),
            Some("luca@x.org")
        );
        // Looking in and out again is not an edit.
        shown.typing().grab_focus();
        spin();
        shown.elsewhere.grab_focus();
        spin();
        shown.expect(&names, "", line);
    }

    #[test]
    #[ignore = "needs a private display"]
    fn pills_what_is_typed_is_in_the_line_at_once() {
        let shown = Shown::new("", &[]);
        shown.typing().grab_focus();
        shown.put("sam@x.o");
        assert_eq!(shown.line.text(), "sam@x.o");
        shown.put("rg");
        spin();
        shown.expect(&[], "sam@x.org", "sam@x.org");
        shown.put(",");
        assert_eq!(shown.line.text(), "sam@x.org,");
        spin();
        shown.expect(&["sam@x.org"], "", "sam@x.org,");
        shown.put("bea");
        shown.expect(&["sam@x.org"], "bea", "sam@x.org, bea");
        // Several at once, the last not finished.
        shown.put("@x.org, Priya <priya@x.org>, dee@");
        assert_eq!(
            shown.line.text(),
            "sam@x.org, bea@x.org, Priya <priya@x.org>, dee@"
        );
        spin();
        assert_eq!(shown.names(), ["sam@x.org", "bea@x.org", "Priya"]);
        assert_eq!(shown.typing().text(), "dee@");
    }

    #[test]
    #[ignore = "needs a private display"]
    fn pills_a_comma_put_in_before_the_end_finishes_nothing() {
        let shown = Shown::new("", &[]);
        shown.typing().grab_focus();
        shown.put("sam@x.org bea@x.org");
        shown.typing().set_position(9);
        shown.put(",");
        spin();
        shown.expect(&[], "sam@x.org, bea@x.org", "sam@x.org, bea@x.org");
    }

    #[test]
    #[ignore = "needs a private display"]
    fn pills_undo_does_not_name_anyone_twice() {
        let shown = Shown::new("", &[]);
        shown.typing().grab_focus();
        shown.put("sam@x.org,");
        spin();
        let inner = shown.typing().delegate().expect("the text within");
        for _ in 0..3 {
            inner.activate_action("text.undo", None).expect("undo");
            spin();
        }
        shown.expect(&["sam@x.org"], "", "sam@x.org,");
    }

    #[test]
    #[ignore = "needs a private display"]
    fn pills_enter_and_leaving_the_box_finish_an_address() {
        let shown = Shown::new("", &[]);
        shown.typing().grab_focus();
        shown.put("sam@x.org");
        shown.typing().emit_activate();
        spin();
        shown.expect(&["sam@x.org"], "", "sam@x.org");
        shown.put("bea@x.org");
        shown.elsewhere.grab_focus();
        spin();
        shown.expect(&["sam@x.org", "bea@x.org"], "", "sam@x.org, bea@x.org");
    }

    #[test]
    #[ignore = "needs a private display"]
    fn pills_an_entry_that_is_no_address_stays_as_text() {
        let shown = Shown::new("", &[]);
        shown.typing().grab_focus();
        shown.put("sam@x.org, nobody, bea@x.org, ");
        shown.typing().emit_activate();
        spin();
        shown.expect(
            &["sam@x.org"],
            "nobody, bea@x.org, ",
            "sam@x.org, nobody, bea@x.org, ",
        );
    }

    #[test]
    #[ignore = "needs a private display"]
    fn pills_backspace_brings_the_last_one_back_as_text() {
        let line = r#""Doe, John" <john@x.org>, Sam <sam@x.org>"#;
        let shown = Shown::new(line, &[]);
        shown.typing().grab_focus();
        assert!(shown.backspace());
        spin();
        shown.expect(&["john@x.org"], "Sam <sam@x.org>", line);
        assert_eq!(shown.typing().position(), 15);
        // Within the text it is GTK's own, one letter at a time.
        assert!(!shown.backspace());
        // Before what is typed it brings the pill in front of it, the cursor between the two.
        shown.typing().set_position(0);
        assert!(shown.backspace());
        spin();
        shown.expect(&[], line, line);
        assert_eq!(shown.typing().position(), 24);
        // Nothing left to bring back.
        shown.typing().set_position(0);
        assert!(!shown.backspace());
    }

    #[test]
    #[ignore = "needs a private display"]
    fn pills_a_press_takes_one_off() {
        let shown = Shown::new("sam@x.org, bea@x.org, dee", &[]);
        let off = shown.pills()[0].first_child().and_downcast::<gtk::Button>();
        off.expect("a way to take it off").emit_clicked();
        spin();
        shown.expect(&["bea@x.org"], "dee", "bea@x.org, dee");
        assert!(shown.in_the_box());
        // Nothing is selected for the next key to type over.
        assert_eq!(shown.typing().selection_bounds(), None);
    }

    #[test]
    #[ignore = "needs a private display"]
    fn pills_a_line_set_from_outside_is_drawn_again() {
        let shown = Shown::new("sam@x.org", &[]);
        shown.line.set_text("bea@x.org, Dee <dee@x.org>, no");
        spin();
        shown.expect(
            &["bea@x.org", "Dee"],
            "no",
            "bea@x.org, Dee <dee@x.org>, no",
        );
        shown.line.set_text("");
        spin();
        shown.expect(&[], "", "");
    }

    #[test]
    #[ignore = "needs a private display"]
    fn pills_the_keyboard_goes_to_the_box_before_the_window_shows() {
        gtk::init().expect("a display");
        let line = gtk::Entry::new();
        let field = field(&line, "To", &BTreeMap::new());
        let window = gtk::Window::builder().child(&field).build();
        focus(&field);
        window.present();
        spin();
        let shown = Shown {
            window,
            line,
            field,
            elsewhere: gtk::Button::new(),
        };
        assert!(shown.in_the_box());
    }

    #[test]
    #[ignore = "needs a private display"]
    fn pills_a_line_is_no_taller_than_what_is_in_it() {
        let shown = Shown::new("", &[]);
        let box_needs = shown.typing().measure(gtk::Orientation::Vertical, -1).1;
        assert_eq!(shown.field.height(), box_needs);
    }

    #[test]
    #[ignore = "needs a private display"]
    fn pills_many_wrap_and_the_box_stays_in_view() {
        let line: Vec<String> = (0..30).map(|n| format!("person{n}@example.org")).collect();
        let shown = Shown::new(&line.join(", "), &[]);
        let width = shown.field.width() as f32;
        assert!(width > 0.0 && width <= 480.0, "{width}");
        let mut rows = std::collections::BTreeSet::new();
        for pill in shown.pills() {
            let at = pill.compute_bounds(&shown.field).expect("a place");
            assert!(at.x() >= 0.0 && at.x() + at.width() <= width, "{at:?}");
            rows.insert(at.y() as i32);
        }
        assert!(rows.len() > 2, "{rows:?}");
        // A line takes so much of the window and no more; the rest is scrolled to.
        assert!(shown.field.height() <= 80, "{}", shown.field.height());
        let in_view = || {
            // The scroll is eased.
            spin();
            spin();
            spin();
            let at = shown
                .typing()
                .compute_bounds(&shown.field)
                .expect("a place");
            let tall = shown.field.height() as f32;
            assert!(
                at.y() >= 0.0 && at.y() + at.height() <= tall,
                "{at:?} in {tall}"
            );
        };
        shown.typing().grab_focus();
        spin();
        in_view();
        // A row added under the cursor is shown too.
        shown.put("another.person.with.a.long.address@example.org, and.one.more@example.org, ");
        spin();
        in_view();
    }
}
