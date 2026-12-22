//! Sound's source: the default output's level and mute, from PipeWire through `autark_common::audio`, which watches it on a
//! thread of its own. The Control Center shows the level and mute; the output to use is chosen from the list here, which the
//! Control Center puts in its Sound page. When an output comes or goes, `sound.toml`'s priority rules may pick another (see
//! `audio::Rules`). The apps' own levels are the Island's Volume mixer page.

use std::cell::RefCell;

pub use autark_common::audio::Snapshot;
use autark_common::audio::{self, Rules, set_default};
use gtk::glib;
use gtk::prelude::*;

use crate::menu;
use crate::shared::Shared;

/// Watches PipeWire once for every bar, and applies the output priority rules as outputs come and go.
pub fn source() -> Shared<Snapshot> {
    let shared = Shared::new(Snapshot::default());
    let received = audio::spawn();
    glib::spawn_future_local({
        let shared = shared.clone();
        async move {
            let mut before = Snapshot::default();
            while let Ok(update) = received.recv().await {
                // Read when an output comes or goes, so editing the file needs no restart.
                if audio::outputs_changed(&before, &update)
                    && let Some(id) = Rules::load().on_change(&before, &update)
                {
                    set_default(id);
                }
                before = update.clone();
                shared.set(update);
            }
            shared.set(Snapshot::default());
        }
    });
    shared
}

/// Two made-up outputs, the first in use, for the screen-reader name test.
#[cfg(test)]
pub fn sample() -> Snapshot {
    let output = |id, nick: &str| audio::Device {
        id,
        name: nick.to_owned(),
        nick: nick.to_owned(),
        kind: "Internal",
        level: Some(audio::Level {
            volume: 0.5,
            muted: false,
        }),
    };
    Snapshot {
        outputs: vec![output(1, "Speaker"), output(2, "HDMI")],
        default_output: Some(1),
        ..Snapshot::default()
    }
}

/// The outputs to choose from, a check on the one in use, kept up to date while the list exists.
pub fn outputs(source: &Shared<Snapshot>) -> gtk::Box {
    let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
    list.add_css_class("card");
    let shown = RefCell::new(None::<(Vec<(u32, String)>, Option<u32>)>);
    source.watch(&list, move |list, update| {
        let now = (
            update
                .outputs
                .iter()
                .map(|output| (output.id, output.nick.clone()))
                .collect::<Vec<_>>(),
            update.default_output,
        );
        let mut shown = shown.borrow_mut();
        if shown.as_ref() == Some(&now) {
            return;
        }
        while let Some(child) = list.first_child() {
            list.remove(&child);
        }
        for output in &update.outputs {
            let row = menu::row(&output.nick, Some(output.id) == update.default_output);
            let id = output.id;
            row.connect_clicked(move |_| set_default(id));
            list.append(&row);
        }
        *shown = Some(now);
    });
    list
}
