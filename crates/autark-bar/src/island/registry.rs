//! The pages of the expanded card, and what they say in the strip. A page is a name, a title and an order; what it
//! shows is built by the view from its id, and what it has to say in the strip is set here by whatever watches its
//! data. No widgets in here, so the order, the choice of page and the strip text are tested without a compositor.

/// A module of the Island: what the grid shows as a tile, and what a shortcut letter opens. The table is [`MODULES`]; a
/// module's page is built by its own ticket (`pages/<id>.rs`), and a module without a page has no tile.
#[derive(Debug, PartialEq, Eq)]
pub struct Module {
    /// The page's id: `pages/<id>.rs`, the `Open` call of the bus and the key in `island-<id>.toml`.
    pub id: &'static str,
    pub title: &'static str,
    /// A `lucide-<name>-symbolic` icon (see `icons.rs`).
    pub icon: &'static str,
    /// The letter of its shortcut (Super+Alt+letter); stable, and one to a module.
    pub key: char,
    /// What the grid's search also answers to ("music" finds Now Playing).
    pub words: &'static [&'static str],
}

/// Every module, in the order the grid shows them by default.
pub static MODULES: [Module; 15] = [
    Module {
        id: "controls",
        title: "Controls",
        icon: "lucide-sliders-horizontal-symbolic",
        key: 'c',
        words: &["settings", "brightness", "quick", "home"],
    },
    Module {
        id: "mixer",
        title: "Volume mixer",
        icon: "lucide-volume-2-symbolic",
        key: 'v',
        words: &["sound", "audio", "apps", "output"],
    },
    Module {
        id: "music",
        title: "Now Playing",
        icon: "lucide-music-symbolic",
        key: 'm',
        words: &["music", "player", "song", "media"],
    },
    Module {
        id: "clipboard",
        title: "Clipboard",
        icon: "lucide-clipboard-symbolic",
        key: 'b',
        words: &["copy", "paste", "history"],
    },
    Module {
        id: "captures",
        title: "Recent captures",
        icon: "lucide-camera-symbolic",
        key: 's',
        words: &["screenshot", "screen", "recording", "shot"],
    },
    Module {
        id: "files",
        title: "Files",
        icon: "lucide-folder-symbolic",
        key: 'f',
        words: &["shelf", "drop", "drag", "zip"],
    },
    Module {
        id: "system",
        title: "System",
        icon: "lucide-activity-symbolic",
        key: 'i',
        words: &["cpu", "memory", "disk", "network", "battery", "stats"],
    },
    Module {
        id: "tools",
        title: "Tools",
        icon: "lucide-wrench-symbolic",
        key: 't',
        words: &["launcher", "utilities", "ocr", "picker"],
    },
    Module {
        id: "notifications",
        title: "Notifications",
        icon: "lucide-bell-symbolic",
        key: 'n',
        words: &["alerts", "messages"],
    },
    Module {
        id: "timer",
        title: "Timer",
        icon: "lucide-alarm-clock-symbolic",
        key: 'r',
        words: &["countdown", "stopwatch", "pomodoro", "alarm"],
    },
    Module {
        id: "camera",
        title: "Camera mirror",
        icon: "lucide-webcam-symbolic",
        key: 'w',
        words: &["webcam", "video", "selfie"],
    },
    Module {
        id: "downloads",
        title: "Downloads",
        icon: "lucide-folder-down-symbolic",
        key: 'd',
        words: &["download", "browser", "transfers"],
    },
    Module {
        id: "scratchpad",
        title: "Scratchpad",
        icon: "lucide-pencil-symbolic",
        key: 'p',
        words: &["notes", "pad", "text", "scratch"],
    },
    Module {
        id: "agents",
        title: "AI Agents",
        icon: "lucide-terminal-symbolic",
        key: 'g',
        words: &["ai", "claude", "codex", "usage", "tokens", "limits"],
    },
    Module {
        id: "manor",
        title: "Manor",
        icon: "lucide-house-symbolic",
        key: 'h',
        words: &[
            "home",
            "wall",
            "calendar",
            "chores",
            "groceries",
            "fridge",
            "power",
            "money",
            "alfred",
        ],
    },
];

/// The page of a connected voice assistant. It is no tile of the grid, whose fifteen fill its rows: its ring in the capsule
/// opens it, and so does `Open` by its id.
pub static ASSISTANT: Module = Module {
    id: "assistant",
    title: "Assistant",
    icon: "lucide-mic-symbolic",
    key: 'a',
    words: &[],
};

/// The module with this id.
pub fn module(id: &str) -> Option<&'static Module> {
    (MODULES.iter().chain([&ASSISTANT])).find(|m| m.id == id)
}

/// The module whose shortcut letter this is (either case).
pub fn module_by_key(key: char) -> Option<&'static Module> {
    let key = key.to_ascii_lowercase();
    MODULES.iter().find(|m| m.key == key)
}

/// A page of the card.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub id: &'static str,
    pub title: &'static str,
    /// Higher comes first, in the card and in the strip.
    pub priority: i32,
    /// Whether the page has anything to show (the agent page: whether `org.autark.Agents1` is on the bus).
    pub available: bool,
    /// What the strip says for this page when no notice is showing.
    pub glance: Option<String>,
}

#[derive(Debug, Default)]
pub struct Registry {
    pages: Vec<Page>,
    selected: Option<&'static str>,
    /// The page the card showed when the grid was opened: where "back" goes.
    came_from: Option<&'static str>,
}

impl Registry {
    /// Adds a page, or replaces the one with the same id.
    pub fn register(&mut self, page: Page) {
        match self.pages.iter_mut().find(|p| p.id == page.id) {
            Some(old) => *old = page,
            None => self.pages.push(page),
        }
    }

    fn find(&mut self, id: &str) -> Option<&mut Page> {
        self.pages.iter_mut().find(|p| p.id == id)
    }

    /// Returns whether anything changed.
    pub fn set_available(&mut self, id: &str, available: bool) -> bool {
        self.find(id)
            .is_some_and(|p| std::mem::replace(&mut p.available, available) != available)
    }

    /// Moves a page up or down the order (a page that is there for a button, not for its content, sits last). Returns
    /// whether anything changed.
    pub fn set_priority(&mut self, id: &str, priority: i32) -> bool {
        self.find(id)
            .is_some_and(|p| std::mem::replace(&mut p.priority, priority) != priority)
    }

    /// Returns whether anything changed.
    pub fn set_glance(&mut self, id: &str, glance: Option<String>) -> bool {
        self.find(id).is_some_and(|p| {
            let changed = p.glance != glance;
            p.glance = glance;
            changed
        })
    }

    /// The pages that have something to show, in order.
    pub fn available(&self) -> Vec<&Page> {
        let mut pages: Vec<&Page> = self.pages.iter().filter(|p| p.available).collect();
        // Stable: pages of one priority stay in the order they were registered.
        pages.sort_by_key(|p| std::cmp::Reverse(p.priority));
        pages
    }

    /// The page the card shows: the one chosen if it is still available, else the first.
    pub fn selected(&self) -> Option<&Page> {
        let pages = self.available();
        pages
            .iter()
            .find(|p| Some(p.id) == self.selected)
            .or(pages.first())
            .copied()
    }

    /// Chooses a page by id (for a notice or a button that leads to one). False if there is no such available page.
    pub fn select(&mut self, id: &str) -> bool {
        let found = self.available().iter().find(|p| p.id == id).map(|p| p.id);
        self.selected = found.or(self.selected);
        found.is_some()
    }

    /// Remembers the page the card shows now, for a trip to the grid.
    pub fn remember_page(&mut self) {
        self.came_from = self.selected().map(|p| p.id);
    }

    /// The page remembered, if it is still there to go back to.
    pub fn came_from(&self) -> Option<&'static str> {
        self.came_from
            .filter(|id| self.pages.iter().any(|p| p.available && p.id == *id))
    }

    /// Goes back to the page remembered and forgets it. False if there is none, or it has gone.
    pub fn go_back(&mut self) -> bool {
        let id = self.came_from();
        self.came_from = None;
        id.is_some_and(|id| self.select(id))
    }

    /// What the page `id` has to say in the strip, if it is there and says anything.
    pub fn glance(&self, id: &str) -> Option<String> {
        self.pages
            .iter()
            .find(|p| p.id == id && p.available)
            .and_then(|p| p.glance.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(id: &'static str, priority: i32, available: bool) -> Page {
        Page {
            id,
            title: id,
            priority,
            available,
            glance: None,
        }
    }

    fn registry() -> Registry {
        let mut r = Registry::default();
        r.register(page("agents", 10, true));
        r.register(page("music", 5, true));
        r.register(page("net", 5, true));
        r.register(page("hidden", 99, false));
        r
    }

    fn ids(r: &Registry) -> Vec<&'static str> {
        r.available().iter().map(|p| p.id).collect()
    }

    #[test]
    fn pages_are_ordered_by_priority_then_by_when_they_were_added_and_hidden_ones_are_left_out() {
        assert_eq!(ids(&registry()), ["agents", "music", "net"]);
    }

    #[test]
    fn the_modules_have_one_id_and_one_letter_each_and_the_two_built_pages_are_among_them() {
        assert_eq!(MODULES.len(), 15);
        let mut ids: Vec<_> = MODULES.iter().map(|m| m.id).collect();
        let mut keys: Vec<_> = MODULES.iter().map(|m| m.key).collect();
        ids.sort_unstable();
        ids.dedup();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!((ids.len(), keys.len()), (15, 15));
        assert!(MODULES.iter().all(|m| m.key.is_ascii_lowercase()));
        // The ids of the pages that exist are the ones the registry knows them by.
        assert_eq!(module(crate::island::agents::PAGE).unwrap().key, 'g');
        assert_eq!(module(crate::island::pages::music::PAGE).unwrap().key, 'm');
        // The letters of the owner's list, either case.
        assert_eq!(module_by_key('M').map(|m| m.title), Some("Now Playing"));
        assert_eq!(module_by_key('b').map(|m| m.id), Some("clipboard"));
        assert_eq!(module_by_key('h').map(|m| m.id), Some("manor"));
        assert_eq!(module_by_key('o'), None);
        assert_eq!(module("nothing"), None);
        // The assistant's page has an id, and neither a tile nor a letter.
        assert!(module("assistant").is_some() && module_by_key('a').is_none());
    }

    #[test]
    fn the_page_the_grid_was_opened_from_is_remembered_and_gone_pages_are_not_returned_to() {
        let mut r = registry();
        r.select("music");
        r.remember_page();
        r.select("net");
        assert_eq!(r.came_from(), Some("music"));
        assert!(r.go_back());
        assert_eq!(r.selected().map(|p| p.id), Some("music"));
        // Going back uses the memory up.
        assert_eq!(r.came_from(), None);
        assert!(!r.go_back());
        // A page that is no longer available is not gone back to.
        r.remember_page();
        r.set_available("music", false);
        assert_eq!(r.came_from(), None);
        assert!(!r.go_back());
    }

    #[test]
    fn registering_an_id_again_replaces_the_page() {
        let mut r = registry();
        r.register(Page {
            title: "Agents!",
            ..page("agents", 1, true)
        });
        assert_eq!(ids(&r), ["music", "net", "agents"]);
        assert_eq!(r.available().len(), 3);
    }

    #[test]
    fn the_first_page_is_shown_until_another_is_chosen_and_a_vanished_choice_falls_back() {
        let mut r = registry();
        assert_eq!(r.selected().unwrap().id, "agents");
        assert!(r.select("net"));
        assert_eq!(r.selected().unwrap().id, "net");
        assert!(
            !r.select("hidden"),
            "a page with nothing to show cannot be chosen"
        );
        assert!(!r.select("nope"));
        assert_eq!(r.selected().unwrap().id, "net");
        r.set_available("net", false);
        assert_eq!(r.selected().unwrap().id, "agents");
        r.set_available("net", true);
        assert_eq!(
            r.selected().unwrap().id,
            "net",
            "the choice comes back with the page"
        );
    }

    #[test]
    fn each_page_says_its_own_words_and_one_that_is_not_there_says_nothing() {
        let mut r = registry();
        assert_eq!(r.glance("net"), None);
        assert!(r.set_glance("net", Some("Wi-Fi: Hotel".into())));
        assert!(
            !r.set_glance("net", Some("Wi-Fi: Hotel".into())),
            "no change"
        );
        r.set_glance("agents", Some("2 agents working".into()));
        // A page that says something does not silence another: the song is still named while an agent works.
        assert_eq!(r.glance("net").as_deref(), Some("Wi-Fi: Hotel"));
        assert_eq!(r.glance("agents").as_deref(), Some("2 agents working"));
        // A page with nothing to show says nothing, whatever it set.
        r.set_glance("hidden", Some("x".into()));
        assert_eq!(r.glance("hidden"), None);
        r.set_available("agents", false);
        assert_eq!(r.glance("agents"), None);
        assert_eq!(r.glance("nope"), None);
        assert!(!r.set_available("nope", true));
    }

    #[test]
    fn a_page_can_be_moved_down_the_order_and_up_again() {
        let mut r = registry();
        assert!(r.set_priority("music", -1));
        assert!(!r.set_priority("music", -1), "no change");
        assert!(!r.set_priority("nope", 3));
        assert_eq!(ids(&r), ["agents", "net", "music"]);
        assert!(r.set_priority("music", 5));
        assert_eq!(ids(&r), ["agents", "music", "net"]);
    }
}
