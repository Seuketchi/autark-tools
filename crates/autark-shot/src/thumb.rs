//! The thumbnail at the bottom right after a capture: click opens the picture, dragging drops the file into
//! an app. It goes five seconds after it appears, whatever the pointer or the desktop does meanwhile.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

const SHOWN: Duration = Duration::from_secs(5);

pub fn show(app: &gtk::Application, texture: &gdk::MemoryTexture, path: Option<PathBuf>) {
    let window = gtk::ApplicationWindow::new(app);
    window.add_css_class("shot-thumb");
    autark_common::app::adopt(&window);
    window.init_layer_shell();
    window.set_layer(Layer::Overlay);
    window.set_namespace(Some("autark-shot-thumbnail"));
    window.set_keyboard_mode(KeyboardMode::None);
    for (edge, margin) in [(Edge::Bottom, 24), (Edge::Right, 24)] {
        window.set_anchor(edge, true);
        window.set_margin(edge, margin);
    }

    let picture = gtk::Picture::for_paintable(texture);
    picture.set_content_fit(gtk::ContentFit::Contain);
    picture.set_can_shrink(true);
    // A picture asks for its full size; a scrolled window without scrollbars holds it to the thumbnail's.
    let fit = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::External)
        .min_content_width(208)
        .min_content_height(128)
        .child(&picture)
        .build();
    let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
    frame.add_css_class("thumb-frame");
    frame.set_halign(gtk::Align::End);
    frame.set_overflow(gtk::Overflow::Hidden);
    frame.append(&fit);
    let text = match &path {
        Some(_) => "Saved to Screenshots · drag it into an app, or click to open",
        None => "Copied to the clipboard",
    };
    let label = gtk::Label::new(Some(text));
    label.add_css_class("thumb-label");
    label.set_halign(gtk::Align::End);
    let column = gtk::Box::new(gtk::Orientation::Vertical, 8);
    column.append(&frame);
    column.append(&label);
    window.set_child(Some(&column));

    let state = Rc::new(RefCell::new(Life::default()));
    if let Some(path) = path {
        let file = gio::File::for_path(&path);
        frame.set_cursor_from_name(Some("pointer"));
        let click = gtk::GestureClick::new();
        let (uri, weak) = (file.uri(), window.downgrade());
        click.connect_released(move |_, _, _, _| {
            let context = gdk::Display::default()
                .map_or_else(gio::AppLaunchContext::new, |display| {
                    display.app_launch_context().upcast()
                });
            autark_common::launch::open_uri_later("autark-shot", &uri, &context);
            if let Some(window) = weak.upgrade() {
                window.close();
            }
        });
        frame.add_controller(click);
        let drag = gtk::DragSource::new();
        drag.set_actions(gdk::DragAction::COPY);
        drag.set_content(Some(&gdk::ContentProvider::for_value(
            &gdk::FileList::from_array(&[file]).to_value(),
        )));
        let paintable = texture.clone();
        let life = state.clone();
        drag.connect_drag_begin(move |source, _| {
            life.borrow_mut().dragging = true;
            source.set_icon(Some(&paintable), 24, 24)
        });
        let weak = window.downgrade();
        drag.connect_drag_end(move |_, _, _| {
            if let Some(window) = weak.upgrade() {
                window.close();
            }
        });
        frame.add_controller(drag);
    }

    // One timer, started now and never put off: a pointer resting where the thumbnail appears, or sent in and out of it by
    // the desktop's own animations, would otherwise keep it up for good. Only a drag out of it holds it, until it ends.
    let (held, weak) = (state.clone(), window.downgrade());
    glib::timeout_add_local_once(SHOWN, move || {
        if held.borrow_mut().expire()
            && let Some(window) = weak.upgrade()
        {
            window.close();
        }
    });
    window.present();
}

/// Whether the thumbnail may go when its time is up.
#[derive(Default)]
struct Life {
    dragging: bool,
}

impl Life {
    /// The time is up: true if it goes now.
    fn expire(&mut self) -> bool {
        !self.dragging
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_goes_when_its_time_is_up_unless_it_is_being_dragged_out() {
        assert!(Life::default().expire());
        assert!(!Life { dragging: true }.expire());
    }
}
