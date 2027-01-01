//! A value watched once and shown by many widgets.

use std::cell::RefCell;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;

/// Shows a value, or with none only says whether its widget is still there.
type Listener<T> = Box<dyn Fn(Option<&T>) -> bool>;

pub struct Shared<T> {
    inner: Rc<RefCell<(T, Vec<Listener<T>>)>>,
}

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl<T: 'static> Shared<T> {
    pub fn new(value: T) -> Self {
        Self {
            inner: Rc::new(RefCell::new((value, Vec::new()))),
        }
    }

    pub fn get(&self) -> T
    where
        T: Clone,
    {
        self.inner.borrow().0.clone()
    }

    pub fn with<R>(&self, read: impl FnOnce(&T) -> R) -> R {
        read(&self.inner.borrow().0)
    }

    pub fn set(&self, value: T) {
        // Listeners run without the borrow held, so they may read the value themselves.
        let mut listeners = {
            let mut inner = self.inner.borrow_mut();
            inner.0 = value;
            std::mem::take(&mut inner.1)
        };
        let inner = self.inner.borrow();
        listeners.retain(|listener| listener(Some(&inner.0)));
        drop(inner);
        let mut inner = self.inner.borrow_mut();
        listeners.append(&mut inner.1);
        inner.1 = listeners;
    }

    /// Calls `show` with the value now and on every change, for as long as `widget` exists.
    pub fn watch<W: IsA<glib::Object>>(&self, widget: &W, show: impl Fn(&W, &T) + 'static) {
        // Those whose widget is gone go now: a value that never changes would keep them for good.
        let (kept, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.inner.borrow_mut().1)
            .into_iter()
            .partition(|listener| listener(None));
        self.inner.borrow_mut().1 = kept;
        // Dropped with nothing borrowed: they may hold widgets of their own.
        drop(gone);
        show(widget, &self.inner.borrow().0);
        let widget = widget.downgrade();
        self.inner
            .borrow_mut()
            .1
            .push(Box::new(move |value| match widget.upgrade() {
                Some(widget) => {
                    if let Some(value) = value {
                        show(&widget, value);
                    }
                    true
                }
                None => false,
            }));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[test]
    fn a_watcher_goes_with_its_widget() {
        let shared = Shared::new(0);
        let seen = Rc::new(Cell::new(0));
        let stays = glib::Object::new::<glib::Object>();
        let told = seen.clone();
        shared.watch(&stays, move |_, value| told.set(*value));
        // Each redraw's widgets are gone by the next, with the value never changing.
        let held = Rc::new(());
        for _ in 0..50 {
            let widget = glib::Object::new::<glib::Object>();
            let held = held.clone();
            shared.watch(&widget, move |_, _| {
                let _ = &held;
            });
        }
        // The last one gone is still held, until the next watch or change.
        assert!(Rc::strong_count(&held) <= 2, "{}", Rc::strong_count(&held));
        shared.set(7);
        assert_eq!(seen.get(), 7);
        assert_eq!(Rc::strong_count(&held), 1);
    }
}
