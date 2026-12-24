//! Frost's field: the Island itself, a black capsule that grows from the one at rest in the bar. The widget draws the
//! capsule and clips what it holds to it, so the field grows inside a surface that keeps its size (as the Island does,
//! see `autark-bar/src/island/stage.rs`); a CSS size would resize the window on every frame.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

/// Where the field's top is, from the screen's top edge: where the Island's is, 4 px into the bar.
pub const TOP: i32 = 4;
/// The field's size.
const WIDTH: i32 = 640;
const HEIGHT: i32 = 56;
/// The Island at rest, which the field grows from.
const REST: (f64, f64) = (72.0, 24.0);
/// The corner at its largest; below twice this height it is half the height.
const RADIUS: f64 = 28.0;

/// Width, height and corner radius of the capsule `open` of the way from the Island at rest (0) to the field (1); past 1
/// while the spring overshoots.
pub fn shape(open: f64) -> (f64, f64, f64) {
    let width = REST.0 + (f64::from(WIDTH) - REST.0) * open;
    let height = REST.1 + (f64::from(HEIGHT) - REST.1) * open;
    (width, height, (height / 2.0).min(RADIUS))
}

glib::wrapper! {
    pub struct Capsule(ObjectSubclass<imp::Capsule>) @extends gtk::Widget, @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Capsule {
    /// Holds `child`, the launcher's header. Until [`set_field`](Self::set_field) it only holds it.
    pub fn new(child: &impl IsA<gtk::Widget>) -> Capsule {
        let capsule: Capsule = glib::Object::new();
        let child = child.clone().upcast::<gtk::Widget>();
        child.set_parent(&capsule);
        capsule.imp().child.replace(Some(child));
        capsule
    }

    /// Frost: draws the field. Linen: nothing of its own.
    pub fn set_field(&self, field: bool) {
        self.imp().field.set(field);
        self.set_halign(if field {
            gtk::Align::Center
        } else {
            gtk::Align::Fill
        });
        self.queue_resize();
    }

    /// How far the field has grown (see [`shape`]).
    pub fn set_open(&self, open: f64) {
        if self.imp().open.replace(open) != open {
            self.queue_draw();
        }
    }
}

mod imp {
    use std::cell::{Cell, RefCell};

    use gtk::{gdk, graphene, gsk};

    use super::*;

    #[derive(Default)]
    pub struct Capsule {
        pub child: RefCell<Option<gtk::Widget>>,
        pub field: Cell<bool>,
        pub open: Cell<f64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Capsule {
        const NAME: &'static str = "AutarkLauncherCapsule";
        type Type = super::Capsule;
        type ParentType = gtk::Widget;

        fn class_init(class: &mut Self::Class) {
            class.set_css_name("capsule");
        }
    }

    impl ObjectImpl for Capsule {
        fn dispose(&self) {
            if let Some(child) = self.child.take() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for Capsule {
        fn measure(&self, orientation: gtk::Orientation, for_size: i32) -> (i32, i32, i32, i32) {
            let Some(child) = self.child.borrow().clone() else {
                return (0, 0, -1, -1);
            };
            let (minimum, natural, _, _) = child.measure(orientation, for_size);
            if !self.field.get() {
                return (minimum, natural, -1, -1);
            }
            let size = if orientation == gtk::Orientation::Horizontal {
                WIDTH
            } else {
                HEIGHT
            };
            (size.max(minimum), size.max(minimum), -1, -1)
        }

        fn size_allocate(&self, width: i32, height: i32, baseline: i32) {
            if let Some(child) = &*self.child.borrow() {
                child.allocate(width, height, baseline, None);
            }
        }

        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let Some(child) = self.child.borrow().clone() else {
                return;
            };
            let obj = self.obj();
            if !self.field.get() {
                obj.snapshot_child(&child, snapshot);
                return;
            }
            let open = self.open.get();
            let (width, height, radius) = shape(open);
            let left = (f64::from(obj.width()) - width) / 2.0;
            let rect = graphene::Rect::new(left as f32, 0.0, width as f32, height as f32);
            snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(rect, radius as f32));
            snapshot.append_color(&gdk::RGBA::BLACK, &rect);
            snapshot.push_opacity(open.clamp(0.0, 1.0));
            obj.snapshot_child(&child, snapshot);
            snapshot.pop();
            snapshot.pop();
        }
    }
}
