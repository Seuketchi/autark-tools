//! What the pages that are not a folder share: their header and body.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gio, glib};

use crate::menus::Ctx;
use crate::window::Window;

pub const ACTIONS: &[&str] = &[];
pub const RESERVED: &[&str] = &[];
pub const ACCELS: &[(&str, &[&str])] = &[];
pub const KEYS: &[(&str, &str)] = &[];

/// What runs after each listing.
type Shown = Rc<dyn Fn(&Window)>;

#[derive(Default)]
struct Part {
    header: RefCell<Option<gtk::Widget>>,
    body: RefCell<Option<gtk::Widget>>,
    shown: RefCell<Vec<Shown>>,
}

pub fn install(win: &Rc<Window>) {
    let me = win.me.clone();
    // The header goes with the view that is on screen: it can only be in one.
    win.views.connect_visible_child_name_notify(move |_| {
        if let Some(this) = me.upgrade() {
            place_header(&this);
        }
    });
}

/// Puts `header` over the icons and the list, scrolling with them; `None` takes it away. It goes by itself when the
/// window lists something else.
#[allow(dead_code, reason = "for the Home header (F-12) and the pages")]
pub fn header(win: &Window, header: Option<gtk::Widget>) {
    win.part::<Part>().header.replace(header);
    place_header(win);
}

/// Shows `body` in place of the views, or them again with `None`. One that can be taller than the window brings its
/// own scrolling. It goes by itself when the window lists something else.
#[allow(dead_code, reason = "for the drive, Tidy and grouped Recents pages")]
pub fn body(win: &Window, body: Option<gtk::Widget>) {
    let Some(over) = win.views.parent().and_downcast::<gtk::Overlay>() else {
        return;
    };
    let part = win.part::<Part>();
    if let Some(old) = part.body.replace(body.clone()) {
        over.remove_overlay(&old);
    }
    if let Some(body) = &body {
        over.add_overlay(body);
    }
    // Not hidden: what they say of themselves (which view, their size) stays as it is.
    win.views.set_child_visible(body.is_none());
    win.empty.root.set_child_visible(body.is_none());
}

/// Runs `then` after each listing, when its rows are all in: where a page sets its header or body.
#[allow(dead_code, reason = "for the pages")]
pub fn on_shown(win: &Window, then: impl Fn(&Window) + 'static) {
    win.part::<Part>().shown.borrow_mut().push(Rc::new(then));
}

/// Tells the pages a listing is in.
pub fn shown(win: &Window) {
    let shown = win.part::<Part>().shown.borrow().clone();
    for then in shown {
        then(win);
    }
}

/// Lets the views scroll their last rows `room` pixels up from the foot, clear of what lies over it.
pub fn room(win: &Window, room: i32) {
    for (_, host) in hosts(win) {
        host.set_room(room);
    }
}

/// Takes the last page's header and body away, and starts at the top.
pub fn clear(win: &Window) {
    header(win, None);
    body(win, None);
    for (scroller, _) in hosts(win) {
        scroller.vadjustment().set_value(0.0);
    }
}

/// The icon view's and the list's scrolling windows, and what each scrolls.
fn hosts(win: &Window) -> impl Iterator<Item = (gtk::ScrolledWindow, Host)> {
    ["grid", "list"].into_iter().filter_map(|name| {
        let scroller = win
            .views
            .child_by_name(name)
            .and_downcast::<gtk::ScrolledWindow>()?;
        let host = scroller.child().and_downcast::<Host>()?;
        Some((scroller, host))
    })
}

fn place_header(win: &Window) {
    let header = win.part::<Part>().header.borrow().clone();
    let on = win.views.visible_child();
    let (shown, hidden): (Vec<_>, Vec<_>) =
        hosts(win).partition(|(scroller, _)| on.as_ref() == Some(scroller.upcast_ref()));
    // Out of the other first: a widget has one parent.
    for (_, host) in hidden {
        host.set_header(None);
    }
    for (_, host) in shown {
        host.set_header(header.as_ref());
    }
}

pub fn menu(_win: &Window, _ctx: &Ctx) -> Option<gio::Menu> {
    None
}

mod imp {
    use std::cell::{Cell, OnceCell, RefCell};

    use gtk::prelude::*;
    use gtk::subclass::prelude::*;
    use gtk::{glib, graphene, gsk};

    #[derive(glib::Properties)]
    #[properties(wrapper_type = super::Host)]
    pub struct Host {
        #[property(override_interface = gtk::Scrollable, get, set, nullable)]
        hadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(override_interface = gtk::Scrollable, get, set = Self::set_outer, nullable)]
        vadjustment: RefCell<Option<gtk::Adjustment>>,
        #[property(override_interface = gtk::Scrollable, get, set, builder(gtk::ScrollablePolicy::Minimum))]
        hscroll_policy: Cell<gtk::ScrollablePolicy>,
        #[property(override_interface = gtk::Scrollable, get, set, builder(gtk::ScrollablePolicy::Minimum))]
        vscroll_policy: Cell<gtk::ScrollablePolicy>,
        pub view: OnceCell<gtk::Widget>,
        pub header: RefCell<Option<gtk::Widget>>,
        /// Blank room to scroll into under the last row, for what lies over the foot of the view.
        pub room: Cell<i32>,
        /// The view's own place in its list: it scrolls itself, and this widget says where to.
        pub inner: gtk::Adjustment,
        /// Where the view was last put: it moving from there on its own (the keyboard going to a row, a rubber band
        /// reaching the edge) is the page scrolling.
        placed: Cell<f64>,
        /// Laying out: what the two adjustments say meanwhile is our own doing.
        busy: Cell<bool>,
        outer_changed: RefCell<Option<glib::SignalHandlerId>>,
    }

    impl Default for Host {
        fn default() -> Self {
            Self {
                hadjustment: RefCell::default(),
                vadjustment: RefCell::default(),
                hscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                vscroll_policy: Cell::new(gtk::ScrollablePolicy::Minimum),
                view: OnceCell::new(),
                header: RefCell::default(),
                room: Cell::new(0),
                inner: gtk::Adjustment::new(0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
                placed: Cell::new(0.0),
                busy: Cell::new(false),
                outer_changed: RefCell::default(),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Host {
        const NAME: &'static str = "AutarkFilesHost";
        type Type = super::Host;
        type ParentType = gtk::Widget;
        type Interfaces = (gtk::Scrollable,);
    }

    #[glib::derived_properties]
    impl ObjectImpl for Host {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().set_overflow(gtk::Overflow::Hidden);
            // Not from inside the signal: the view says these while it is being laid out.
            let lay_out_again = {
                let host = self.obj().downgrade();
                move || {
                    let host = host.clone();
                    glib::idle_add_local_full(glib::Priority::HIGH_IDLE, move || {
                        if let Some(host) = host.upgrade() {
                            host.queue_allocate();
                        }
                        glib::ControlFlow::Break
                    });
                }
            };
            for signal in ["value-changed", "changed"] {
                let (host, again) = (self.obj().downgrade(), lay_out_again.clone());
                self.inner.connect_local(signal, false, move |_| {
                    if host.upgrade().is_some_and(|host| !host.imp().busy.get()) {
                        again();
                    }
                    None
                });
            }
        }

        fn dispose(&self) {
            if let Some(header) = self.header.take() {
                header.unparent();
            }
            if let Some(view) = self.view.get() {
                view.unparent();
            }
        }
    }

    impl ScrollableImpl for Host {}

    impl Host {
        fn set_outer(&self, adjustment: Option<gtk::Adjustment>) {
            if let (Some(old), Some(id)) = (self.vadjustment.take(), self.outer_changed.take()) {
                old.disconnect(id);
            }
            if let Some(adjustment) = &adjustment {
                let host = self.obj().downgrade();
                let id = adjustment.connect_value_changed(move |_| {
                    if let Some(host) = host.upgrade()
                        && !host.imp().busy.get()
                    {
                        host.queue_allocate();
                    }
                });
                self.outer_changed.replace(Some(id));
            }
            self.vadjustment.replace(adjustment);
        }

        fn shown_header(&self) -> Option<gtk::Widget> {
            self.header
                .borrow()
                .clone()
                .filter(|header| header.is_visible())
        }
    }

    impl WidgetImpl for Host {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(view) = self.view.get() else {
                return (0, 0, -1, -1);
            };
            let (view_min, view_natural, ..) = view.measure(orientation, for_size);
            let (min, natural) = self.shown_header().map_or((0, 0), |header| {
                let (min, natural, ..) = header.measure(orientation, for_size);
                (min, natural)
            });
            match orientation {
                gtk::Orientation::Horizontal => {
                    (view_min.max(min), view_natural.max(natural), -1, -1)
                }
                // It scrolls: no height is the least.
                _ => (0, view_natural + natural, -1, -1),
            }
        }

        fn size_allocate(&self, width: i32, height: i32, _baseline: i32) {
            let (Some(view), Some(outer)) = (self.view.get(), self.vadjustment.borrow().clone())
            else {
                return;
            };
            self.busy.set(true);
            let header = self.shown_header();
            let top = header.as_ref().map_or(0, |header| {
                header.measure(gtk::Orientation::Vertical, width).1
            });
            let at = |y: f64| gsk::Transform::new().translate(&graphene::Point::new(0.0, y as f32));
            let inner = &self.inner;
            let mut value = outer.value();
            let (mut y, mut tall);
            // A second and third go for when the view scrolls by itself, to bring the row the keyboard is on into its
            // place or because a rubber band has reached the edge: the page scrolls that far, header first.
            let mut goes = 0;
            loop {
                let moved = inner.value() - self.placed.get();
                // Given room enough, a view can no longer be where it was: that is our doing, not it scrolling.
                let held =
                    moved < 0.0 && self.placed.get() > inner.upper() - inner.page_size() + 0.5;
                if held {
                    self.placed.set(inner.value());
                } else if moved.abs() >= 0.5 {
                    value = (value + moved).max(0.0);
                    self.placed.set(inner.value());
                }
                // The header's height that is still in sight, and the view under it, as tall as what is left.
                y = (f64::from(top) - value).max(0.0).round();
                tall = (height - y as i32).max(0);
                view.allocate(width, tall, -1, Some(at(y)));
                let to = (value - f64::from(top)).max(0.0);
                if (inner.value() - self.placed.get()).abs() < 0.5
                    && (inner.value() - to).abs() >= 0.5
                {
                    inner.set_value(to);
                    self.placed.set(inner.value());
                    view.allocate(width, tall, -1, Some(at(y)));
                }
                goes += 1;
                if goes == 3 || (inner.value() - self.placed.get()).abs() < 0.5 {
                    break;
                }
            }
            self.placed.set(inner.value());
            // All of the list: what it says when it scrolls, and what it asks for when it is shorter than its place.
            let list = if inner.upper() > inner.page_size() + 0.5 {
                inner.upper() + f64::from(tall) - inner.page_size()
            } else {
                f64::from(view.measure(gtk::Orientation::Vertical, width).1)
            };
            let end = f64::from(top) + list;
            let room = f64::from(self.room.get());
            let upper = (end + room).max(f64::from(height));
            value = value.clamp(0.0, upper - f64::from(height));
            // Scrolled into the room: the view gives up that much of its foot, and its last rows come up with it.
            let under = (value + f64::from(height) - end).clamp(0.0, room).round() as i32;
            if under > 0 && tall > under {
                view.allocate(width, tall - under, -1, Some(at(y)));
                inner.set_value((value - f64::from(top)).max(0.0));
                self.placed.set(inner.value());
                view.allocate(width, tall - under, -1, Some(at(y)));
            }
            if let Some(header) = &header {
                header.allocate(width, top, -1, Some(at(-value.round())));
            }
            outer.configure(
                value,
                0.0,
                upper,
                f64::from(height) * 0.1,
                f64::from(height) * 0.9,
                f64::from(height),
            );
            self.busy.set(false);
        }
    }
}

glib::wrapper! {
    /// A view and the header over it, scrolling as one in a `gtk::ScrolledWindow`. The view still builds only the rows
    /// that are in sight: it is as tall as the window has room for, and this widget scrolls it.
    pub struct Host(ObjectSubclass<imp::Host>)
        @extends gtk::Widget,
        @implements gtk::Scrollable, gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Host {
    pub fn new<V: IsA<gtk::Widget> + IsA<gtk::Scrollable>>(view: &V) -> Self {
        let host: Self = glib::Object::new();
        view.set_vadjustment(Some(&host.imp().inner));
        let widget = view.clone().upcast::<gtk::Widget>();
        widget.set_parent(&host);
        let _ = host.imp().view.set(widget);
        host
    }

    /// Leaves `room` pixels to scroll into under the last row.
    fn set_room(&self, room: i32) {
        if self.imp().room.replace(room) != room {
            self.queue_allocate();
        }
    }

    /// Puts `header` over the view, instead of what was there.
    pub fn set_header(&self, header: Option<&gtk::Widget>) {
        let imp = self.imp();
        if imp.header.borrow().as_ref() == header {
            return;
        }
        if let Some(old) = imp.header.take() {
            old.unparent();
        }
        if let Some(header) = header {
            // Before the view, so that Tab comes to it first.
            header.insert_before(self, imp.view.get());
        }
        imp.header.replace(header.cloned());
        self.queue_resize();
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use gtk::graphene;

    use super::*;

    fn spin() {
        let context = glib::MainContext::default();
        let end = Instant::now() + Duration::from_millis(250);
        while Instant::now() < end {
            context.iteration(false);
        }
    }

    fn names(n: u32) -> gtk::SingleSelection {
        let names: Vec<String> = (0..n).map(|n| format!("item {n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        gtk::SingleSelection::new(Some(gtk::StringList::new(&names)))
    }

    /// Labels 80 px tall, each named after its row.
    fn factory() -> gtk::SignalListItemFactory {
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(|_, item| {
            let label = gtk::Label::new(None);
            label.set_size_request(60, 80);
            item.downcast_ref::<gtk::ListItem>()
                .unwrap()
                .set_child(Some(&label));
        });
        factory.connect_bind(|_, item| {
            let item = item.downcast_ref::<gtk::ListItem>().unwrap();
            let name = item
                .item()
                .and_downcast::<gtk::StringObject>()
                .unwrap()
                .string();
            item.child()
                .and_downcast::<gtk::Label>()
                .unwrap()
                .set_label(&name);
        });
        factory
    }

    fn descendants(widget: &gtk::Widget, found: &mut Vec<gtk::Widget>) {
        let mut child = widget.first_child();
        while let Some(widget) = child {
            found.push(widget.clone());
            descendants(&widget, found);
            child = widget.next_sibling();
        }
    }

    /// The label that says `name`, and where it is in `scroller`.
    fn found(scroller: &gtk::ScrolledWindow, name: &str) -> Option<(gtk::Widget, graphene::Rect)> {
        let mut all = Vec::new();
        descendants(scroller.upcast_ref(), &mut all);
        let label = all.into_iter().find(|widget| {
            widget.is_child_visible()
                && widget
                    .downcast_ref::<gtk::Label>()
                    .is_some_and(|label| label.label() == name)
        })?;
        let bounds = label.compute_bounds(scroller)?;
        Some((label, bounds))
    }

    struct Page {
        window: gtk::Window,
        scroller: gtk::ScrolledWindow,
        host: Host,
        header: gtk::Widget,
    }

    fn page<V: IsA<gtk::Widget> + IsA<gtk::Scrollable>>(view: &V) -> Page {
        let host = Host::new(view);
        let header = gtk::Box::new(gtk::Orientation::Vertical, 0);
        header.set_size_request(-1, 300);
        let header = header.upcast::<gtk::Widget>();
        host.set_header(Some(&header));
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&host)
            .build();
        let window = gtk::Window::builder()
            .default_width(420)
            .default_height(600)
            .decorated(false)
            .child(&scroller)
            .build();
        window.present();
        spin();
        Page {
            window,
            scroller,
            host,
            header,
        }
    }

    impl Page {
        fn top(&self) -> f32 {
            self.header.compute_bounds(&self.scroller).unwrap().y()
        }

        fn assert_in_sight(&self, name: &str) {
            let (_, bounds) =
                found(&self.scroller, name).unwrap_or_else(|| panic!("{name} isn't built"));
            let height = self.scroller.height() as f32;
            assert!(
                bounds.y() >= -0.5 && bounds.y() + bounds.height() <= height + 0.5,
                "{name} is at {} to {} of {height}",
                bounds.y(),
                bounds.y() + bounds.height()
            );
        }

        fn built(&self) -> usize {
            let mut all = Vec::new();
            descendants(self.scroller.upcast_ref(), &mut all);
            all.iter()
                .filter(|widget| widget.is::<gtk::Label>())
                .count()
        }
    }

    fn the_keyboard(page: &Page, go: impl Fn(u32)) {
        // Under the fold at first: in the view's rows that the header pushes out of the window.
        for at in [0, 4, 9, 900, 905, 40, 3, 1999] {
            go(at);
            spin();
            page.assert_in_sight(&format!("item {at}"));
        }
    }

    #[test]
    #[ignore = "needs a display (tests/look/files.sh)"]
    fn a_header_scrolls_with_the_list_and_the_keyboard_keeps_its_row_in_sight() {
        gtk::init().expect("a display");
        let rows = names(2000);
        let list = gtk::ListView::new(Some(rows), Some(factory()));
        let page = page(&list);
        assert_eq!(page.top(), 0.0);
        let first = |page: &Page| found(&page.scroller, "item 0").unwrap().1.y();
        assert!(first(&page) >= 300.0, "under the header");
        // Scrolling moves the two as one.
        page.scroller.vadjustment().set_value(120.0);
        spin();
        assert_eq!(page.top(), -120.0);
        assert!((first(&page) - 180.0).abs() < 10.0, "{}", first(&page));
        assert!(page.built() < 300, "{} rows built of 2000", page.built());
        page.scroller.vadjustment().set_value(0.0);
        spin();
        the_keyboard(&page, |at| {
            list.scroll_to(at, gtk::ListScrollFlags::FOCUS, None)
        });
        assert!(page.built() < 300, "{} rows built of 2000", page.built());
        page.window.destroy();

        let grid = gtk::GridView::new(Some(names(2000)), Some(factory()));
        grid.set_max_columns(4);
        let page = self::page(&grid);
        the_keyboard(&page, |at| {
            grid.scroll_to(at, gtk::ListScrollFlags::FOCUS, None)
        });
        page.window.destroy();

        // A short list under a tall header still scrolls as far as its end.
        let short = gtk::ListView::new(Some(names(4)), Some(factory()));
        let page = self::page(&short);
        let bar = page.scroller.vadjustment();
        assert!(
            bar.upper() > bar.page_size() + 1.0,
            "{} of {}",
            bar.upper(),
            bar.page_size()
        );
        short.scroll_to(3, gtk::ListScrollFlags::FOCUS, None);
        spin();
        page.assert_in_sight("item 3");
        page.host.set_header(None);
        spin();
        assert_eq!(bar.upper(), bar.page_size());
        page.window.destroy();
    }

    #[test]
    #[ignore = "needs a display (tests/look/files.sh)"]
    fn a_list_that_fits_once_the_header_gives_way_stays_where_it_scrolled() {
        gtk::init().expect("a display");
        // More rows than fit under the header, few enough to fit once some of the header is gone: in a column view,
        // with its own header over them, as the Trash has.
        for rows in [5, 6] {
            let view = gtk::ColumnView::new(Some(names(rows)));
            view.append_column(&gtk::ColumnViewColumn::new(Some("Name"), Some(factory())));
            let page = page(&view);
            view.scroll_to(rows - 1, None, gtk::ListScrollFlags::FOCUS, None);
            spin();
            page.assert_in_sight(&format!("item {}", rows - 1));
            let outer = page.scroller.vadjustment().value();
            let inner = page.host.imp().inner.value();
            assert!(
                (inner - (outer - 300.0).max(0.0)).abs() < 1.0,
                "{rows} rows: the list is at {inner} with the page at {outer}"
            );
            page.window.destroy();
        }
    }

    #[test]
    #[ignore = "needs a display and a throwaway HOME (tests/look/files.sh)"]
    fn a_pages_header_and_body_last_as_long_as_its_listing() {
        use crate::App;
        use crate::nav::{self, Location};

        let home = gtk::glib::home_dir();
        assert!(
            home.starts_with("/tmp"),
            "run in a throwaway HOME, not {}",
            home.display()
        );
        let (first, second) = (home.join("page-test/a"), home.join("page-test/b"));
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        gtk::init().expect("a display");
        autark_common::app::install(crate::CSS);
        let app = gtk::Application::builder()
            .application_id("org.autark.Files.PageTest")
            .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gtk::gio::Cancellable::NONE).unwrap();
        let shared = App::new(crate::state::State::load());
        let win = crate::window::Window::new(&app, &shared, Location::Folder(first));
        win.window.present();
        spin();

        let listings = Rc::new(std::cell::Cell::new(0));
        let counted = listings.clone();
        on_shown(&win, move |_| counted.set(counted.get() + 1));
        let over = gtk::Box::new(gtk::Orientation::Vertical, 0);
        over.set_size_request(-1, 40);
        header(&win, Some(over.clone().upcast()));
        win.grid_button.set_active(true);
        spin();
        assert!(over.is_mapped());
        win.list_button.set_active(true);
        spin();
        assert!(over.is_mapped() && over.is_ancestor(&win.list.parent().unwrap()));

        let instead = gtk::Label::new(Some("instead"));
        body(&win, Some(instead.clone().upcast()));
        spin();
        assert!(instead.is_mapped() && !win.list.is_mapped() && !win.empty.root.is_mapped());
        body(&win, None);
        spin();
        assert!(win.list.is_mapped() && instead.parent().is_none());

        nav::go(&win, Location::Folder(second), true);
        spin();
        assert!(listings.get() >= 1, "told of the listing");
        assert!(
            over.parent().is_none(),
            "the last page's header went with it"
        );
        win.grid_button.set_active(true);
        spin();
        win.window.close();
    }
}
