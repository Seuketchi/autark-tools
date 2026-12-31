//! Holds its one child to a width, in the middle of what there is: GTK's CSS has no `max-width`.

use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct Clamp {
        pub width: std::cell::Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Clamp {
        const NAME: &'static str = "AutarkSettingsClamp";
        type Type = super::Clamp;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for Clamp {}

    impl LayoutManagerImpl for Clamp {
        fn request_mode(&self, _widget: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let Some(child) = widget.first_child() else {
                return (0, 0, -1, -1);
            };
            if orientation == gtk::Orientation::Horizontal {
                let (min, natural, ..) = child.measure(orientation, for_size);
                (min, natural.min(self.width.get()).max(min), -1, -1)
            } else {
                let width = if for_size < 0 {
                    for_size
                } else {
                    held(&child, for_size, self.width.get())
                };
                let (min, natural, ..) = child.measure(orientation, width);
                (min, natural, -1, -1)
            }
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            let Some(child) = widget.first_child() else {
                return;
            };
            let wide = held(&child, width, self.width.get());
            let left = (width - wide) / 2;
            child.size_allocate(&gtk::Allocation::new(left, 0, wide, height), baseline);
        }
    }

    /// The child's width in `there`: no more than `most`, and never less than it can be.
    fn held(child: &gtk::Widget, there: i32, most: i32) -> i32 {
        let min = child.measure(gtk::Orientation::Horizontal, -1).0;
        there.min(most).max(min)
    }
}

glib::wrapper! {
    pub struct Clamp(ObjectSubclass<imp::Clamp>)
        @extends gtk::LayoutManager;
}

/// A box that shows `child` no wider than `width`.
pub fn clamp(child: &impl IsA<gtk::Widget>, width: i32) -> gtk::Box {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let layout: Clamp = glib::Object::new();
    layout.imp().width.set(width);
    holder.set_layout_manager(Some(layout));
    holder.append(child);
    holder
}
