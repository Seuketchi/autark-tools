//! A widget's opacity, moved on the frame clock: how the Island's content fades in step with the notch's move (strip text,
//! the card's body, a page that comes up, a banner that goes). It ticks only while it fades, takes no timer, and with
//! motion off (`motion::enabled()`) the opacity is its target at once. The numbers are [`Fade`], which has no widgets and is
//! tested on its own.

use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::Duration;

use autark_common::motion::{self as shared, Drive};
use gtk::prelude::*;

use super::motion::Fade;

type Done = Box<dyn FnOnce()>;

struct Inner {
    widget: gtk::Widget,
    fade: RefCell<Fade>,
    drive: Drive,
    /// Called once when the fade has got where it goes (and not if another one takes its place first).
    done: RefCell<Option<Done>>,
}

/// Fades one widget's opacity. Cloning gives another handle on the same fade.
#[derive(Clone)]
pub struct Fader(Rc<Inner>);

impl Fader {
    pub fn new(widget: &impl IsA<gtk::Widget>) -> Fader {
        Fader(Rc::new(Inner {
            widget: widget.clone().upcast(),
            fade: RefCell::new(Fade::new(widget.opacity())),
            drive: Drive::default(),
            done: RefCell::new(None),
        }))
    }

    /// How opaque the widget is now.
    pub fn value(&self) -> f64 {
        self.0.fade.borrow().value()
    }

    /// Jumps to `opacity` and stays, dropping whatever was on its way.
    pub fn set(&self, opacity: f64) {
        self.0.drive.stop();
        self.0.done.borrow_mut().take();
        *self.0.fade.borrow_mut() = Fade::new(opacity);
        self.0.widget.set_opacity(opacity);
    }

    /// Fades to `target` over `span`, starting `delay` after the next frame.
    pub fn to(&self, target: f64, delay: Duration, span: Duration) {
        self.go(target, delay, span, None);
    }

    /// As [`to`](Self::to), then calls `then` once it is there (at once if it is there already or motion is off).
    pub fn to_then(
        &self,
        target: f64,
        delay: Duration,
        span: Duration,
        then: impl FnOnce() + 'static,
    ) {
        self.go(target, delay, span, Some(Box::new(then)));
    }

    fn go(&self, target: f64, delay: Duration, span: Duration, then: Option<Done>) {
        let inner = &self.0;
        // Sent somewhere else, what waited on the old fade never happens; sent where it goes already, it is left to finish.
        let elsewhere = inner.fade.borrow().target() != target;
        inner
            .fade
            .borrow_mut()
            .go_timed(target, shared::enabled(), delay, span);
        if elsewhere || then.is_some() {
            *inner.done.borrow_mut() = then;
        }
        if inner.fade.borrow().running() {
            let weak: Weak<Inner> = Rc::downgrade(inner);
            inner.drive.start(&inner.widget, move |now| {
                let Some(inner) = weak.upgrade() else {
                    return false;
                };
                let more = inner.fade.borrow_mut().step(now);
                inner.widget.set_opacity(inner.fade.borrow().value());
                if !more {
                    finish(&inner);
                }
                more
            });
        } else {
            inner.drive.stop();
            inner.widget.set_opacity(inner.fade.borrow().value());
            finish(inner);
        }
    }
}

fn finish(inner: &Inner) {
    let done = inner.done.borrow_mut().take();
    if let Some(done) = done {
        done();
    }
}
