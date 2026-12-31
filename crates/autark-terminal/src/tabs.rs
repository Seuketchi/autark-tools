//! The tab strip in the title bar: a pill for each of the notebook's pages, in their order, the current one filled. The
//! notebook holds the pages and draws no tabs; the strip follows it, and a press or a drag on a pill moves it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{accessible, gdk, glib};

use crate::split::Splits;

/// How far one notch of the wheel moves a strip that has more tabs than it can show.
const WHEEL: f64 = 40.0;
/// How near the strip's edge a dragged tab starts to scroll it.
const EDGE: f64 = 24.0;

struct Pill {
    page: Splits,
    root: gtk::Box,
    title: gtk::Label,
}

pub struct Tabs {
    /// The tabs and the New tab button, for the title bar.
    pub strip: gtk::Box,
    pub add: gtk::Button,
    scroller: gtk::ScrolledWindow,
    list: gtk::Box,
    notebook: gtk::Notebook,
    pills: RefCell<Vec<Pill>>,
}

impl Tabs {
    /// The strip for `notebook`, empty: each page added to the notebook is then given to [`Tabs::insert`].
    pub fn new(notebook: &gtk::Notebook) -> Rc<Self> {
        let list = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(4)
            .valign(gtk::Align::Center)
            .accessible_role(gtk::AccessibleRole::TabList)
            .css_classes(["tab-list"])
            .build();
        // Each tab is as wide as its name; what doesn't fit is scrolled to, not squeezed.
        let viewport = gtk::Viewport::builder()
            .hscroll_policy(gtk::ScrollablePolicy::Natural)
            .child(&list)
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_width(true)
            .child(&viewport)
            .build();
        let add = gtk::Button::from_icon_name("list-add-symbolic");
        add.add_css_class("flat");
        add.add_css_class("tab-add");
        add.set_valign(gtk::Align::Center);
        add.set_focus_on_click(false);
        add.set_tooltip_text(Some("New tab (Ctrl+Shift+T)"));
        add.update_property(&[accessible::Property::Label("New tab")]);
        let strip = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        strip.add_css_class("tabstrip");
        strip.append(&scroller);
        strip.append(&add);

        let this = Rc::new(Self {
            strip,
            add,
            scroller,
            list,
            notebook: notebook.clone(),
            pills: RefCell::default(),
        });
        this.follow();
        this.wheel();
        this.drag();
        this
    }

    /// Each tab's page, pill and name, as the strip has them.
    #[cfg(test)]
    pub fn pills(&self) -> Vec<(Splits, gtk::Box, gtk::Label)> {
        self.pills
            .borrow()
            .iter()
            .map(|pill| (pill.page.clone(), pill.root.clone(), pill.title.clone()))
            .collect()
    }

    /// A pill for `page`, which the notebook already holds, where the notebook has it. `close` is what its button does.
    pub fn insert(&self, page: &Splits, close: impl Fn() + 'static) {
        let title = gtk::Label::builder()
            .label("Terminal")
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(22)
            .css_classes(["tab-title"])
            .build();
        let button = gtk::Button::from_icon_name("window-close-symbolic");
        button.add_css_class("flat");
        button.add_css_class("tab-close");
        button.set_valign(gtk::Align::Center);
        button.set_focus_on_click(false);
        button.update_property(&[accessible::Property::Label("Close tab")]);
        button.connect_clicked(move |_| close());
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(4)
            .accessible_role(gtk::AccessibleRole::Tab)
            .css_classes(["tab"])
            .build();
        root.update_property(&[accessible::Property::Label("Terminal")]);
        root.append(&title);
        root.append(&button);

        let at = self.notebook.page_num(page).unwrap_or(0) as usize;
        {
            let mut pills = self.pills.borrow_mut();
            let at = at.min(pills.len());
            let before = at.checked_sub(1).map(|before| pills[before].root.clone());
            self.list.insert_child_after(&root, before.as_ref());
            let page = page.clone();
            pills.insert(at, Pill { page, root, title });
        }
        let current = self.notebook.nth_page(self.notebook.current_page());
        self.mark(current.as_ref());
    }

    pub fn set_title(&self, page: &Splits, text: &str) {
        let pills = self.pills.borrow();
        let Some(pill) = pills.iter().find(|pill| pill.page == *page) else {
            return;
        };
        if pill.title.label() == text {
            return;
        }
        pill.title.set_label(text);
        pill.root
            .update_property(&[accessible::Property::Label(text)]);
        // The current tab stays in sight as its name grows.
        if pill.root.has_css_class("active") {
            self.reveal(&pill.root);
        }
    }

    /// Fills the pill of `current`, and brings it into sight.
    fn mark(&self, current: Option<&gtk::Widget>) {
        for pill in self.pills.borrow().iter() {
            let on = current == Some(pill.page.upcast_ref());
            if on {
                pill.root.add_css_class("active");
                self.reveal(&pill.root);
            } else {
                pill.root.remove_css_class("active");
            }
            pill.root
                .update_state(&[accessible::State::Selected(Some(on))]);
        }
    }

    /// Scrolls the strip to `pill`, once it has been laid out: a frame after the change that asked for it.
    fn reveal(&self, pill: &gtk::Box) {
        let list = self.list.downgrade();
        let across = self.scroller.hadjustment();
        let frames = Cell::new(0);
        pill.add_tick_callback(move |pill, _| {
            frames.set(frames.get() + 1);
            if frames.get() < 2 {
                return glib::ControlFlow::Continue;
            }
            if let Some(bounds) = list.upgrade().and_then(|list| pill.compute_bounds(&list)) {
                let left = f64::from(bounds.x());
                across.clamp_page(left, left + f64::from(bounds.width()));
            }
            glib::ControlFlow::Break
        });
    }

    /// Keeps the pills as the notebook has its pages.
    fn follow(self: &Rc<Self>) {
        self.notebook.connect_switch_page({
            let this = Rc::downgrade(self);
            move |_, page, _| {
                if let Some(this) = this.upgrade() {
                    this.mark(Some(page));
                }
            }
        });
        self.notebook.connect_page_removed({
            let this = Rc::downgrade(self);
            move |_, page, _| {
                let Some(this) = this.upgrade() else { return };
                let mut pills = this.pills.borrow_mut();
                if let Some(at) = pills
                    .iter()
                    .position(|pill| pill.page.upcast_ref::<gtk::Widget>() == page)
                {
                    this.list.remove(&pills.remove(at).root);
                }
            }
        });
        self.notebook.connect_page_reordered({
            let this = Rc::downgrade(self);
            move |_, page, to| {
                let Some(this) = this.upgrade() else { return };
                let mut pills = this.pills.borrow_mut();
                let Some(from) = pills
                    .iter()
                    .position(|pill| pill.page.upcast_ref::<gtk::Widget>() == page)
                else {
                    return;
                };
                let pill = pills.remove(from);
                let to = (to as usize).min(pills.len());
                let before = to.checked_sub(1).map(|before| &pills[before].root);
                this.list.reorder_child_after(&pill.root, before);
                pills.insert(to, pill);
            }
        });
        // A narrower window leaves the current tab in sight too.
        self.scroller.hadjustment().connect_page_size_notify({
            let this = Rc::downgrade(self);
            move |_| {
                let Some(this) = this.upgrade() else { return };
                let pills = this.pills.borrow();
                if let Some(pill) = pills.iter().find(|pill| pill.root.has_css_class("active")) {
                    this.reveal(&pill.root);
                }
            }
        });
    }

    /// An ordinary wheel, which turns one way only, scrolls the strip sideways.
    fn wheel(&self) {
        let wheel = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        wheel.set_name(Some("strip-wheel"));
        let across = self.scroller.hadjustment();
        wheel.connect_scroll(move |wheel, _, by| {
            let step = if wheel.unit() == gdk::ScrollUnit::Surface {
                1.0
            } else {
                WHEEL
            };
            across.set_value(across.value() + by * step);
            glib::Propagation::Stop
        });
        self.scroller.add_controller(wheel);
    }

    /// A press on a pill brings its tab up, and a drag from there moves it. The rest of the title bar is left to
    /// move the window.
    fn drag(self: &Rc<Self>) {
        let drag = gtk::GestureDrag::new();
        drag.set_button(gdk::BUTTON_PRIMARY);
        // The page held, and whether the pointer has gone far enough to be moving it.
        let held: Rc<RefCell<Option<(Splits, bool)>>> = Rc::default();
        drag.connect_drag_begin({
            let (this, held) = (Rc::downgrade(self), held.clone());
            move |drag, x, y| {
                held.take();
                let Some(this) = this.upgrade() else { return };
                let page = this
                    .list
                    .pick(x, y, gtk::PickFlags::DEFAULT)
                    // The close button's presses are its own.
                    .filter(|hit| hit.ancestor(gtk::Button::static_type()).is_none())
                    .and_then(|hit| {
                        let pills = this.pills.borrow();
                        pills
                            .iter()
                            .find(|pill| hit == pill.root || hit.is_ancestor(&pill.root))
                            .map(|pill| pill.page.clone())
                    });
                let Some(page) = page else {
                    drag.set_state(gtk::EventSequenceState::Denied);
                    return;
                };
                // Claimed, or the title bar would take the drag and move the window.
                drag.set_state(gtk::EventSequenceState::Claimed);
                this.notebook
                    .set_current_page(this.notebook.page_num(&page));
                held.replace(Some((page, false)));
            }
        });
        drag.connect_drag_update({
            let this = Rc::downgrade(self);
            move |drag, by, _| {
                let Some(this) = this.upgrade() else { return };
                let Some((page, moving)) = held.borrow().clone() else {
                    return;
                };
                // Its shell may have ended, and the tab with it, while it was held.
                if this.notebook.page_num(&page).is_none() {
                    return;
                }
                if !moving && !this.list.drag_check_threshold(0, 0, by as i32, 0) {
                    return;
                }
                held.replace(Some((page.clone(), true)));
                let Some((start, _)) = drag.start_point() else {
                    return;
                };
                let pointer = start + by;
                // Its place is after every other tab whose middle the pointer has passed.
                let place = this
                    .pills
                    .borrow()
                    .iter()
                    .filter(|pill| pill.page != page)
                    .filter_map(|pill| pill.root.compute_bounds(&this.list))
                    .filter(|bounds| f64::from(bounds.x() + bounds.width() / 2.0) < pointer)
                    .count();
                this.notebook.reorder_child(&page, Some(place as u32));
                this.scroller
                    .hadjustment()
                    .clamp_page(pointer - EDGE, pointer + EDGE);
            }
        });
        self.list.add_controller(drag);
    }
}
