//! `terminal.toml`: every field is optional, and open windows pick up a change as it's saved.
//!
//! ```toml
//! scheme = "follow"      # "follow" the desktop's light or dark, or force "light" or "dark" for the terminal's body
//! preset = "warm"        # the sixteen colours: "warm", "vivid", "cool" or "iterm2", each with a light and a dark set;
//!                        # "iterm2" also has iTerm2's black (or white) body, text and cursor, in place of the theme's
//! tabs = "auto"          # the tab strip in the title bar: "auto" for two tabs or more (one has its title there), or
//!                        # "always"
//! opacity = 1.0          # 0.5 to 1.0; below 1.0 the desktop shows through the body, unless blur is off (in theme.toml, or
//!                        # Wayfire's plugin not on) or contrast on
//! font = "Geist Mono"
//! font_size = 13         # pixels
//! line_height = 1.0      # 1.0 to 2.0; above 1.0 stretches block and box-drawing characters (VTE draws them to fill the cell)
//! scrollback = 10000     # lines kept
//! cursor = "block"       # block, bar or underline
//! cursor_blink = false
//! foreground = "#3E3A34" # any of these three replace the scheme's colour
//! background = "#EFECE5"
//! cursor_color = "#24221E"
//! palette = ["#3A3731", …] # sixteen colours, black … white then the bright ones, in place of the preset's
//! status_bar = false     # a line under the terminals: folder, git branch, the last command's exit status and time
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use serde::Deserialize;

use crate::presets::Preset;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scheme {
    #[default]
    Follow,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Cursor {
    #[default]
    Block,
    Bar,
    Underline,
}

/// `tabs` in `terminal.toml`: when the title bar has the strip of tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ShowTabs {
    #[default]
    Auto,
    Always,
}

impl ShowTabs {
    /// Whether the strip is up in a window of `pages` tabs.
    pub fn strip_up(self, pages: u32) -> bool {
        self == Self::Always || pages > 1
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub scheme: Scheme,
    pub preset: Preset,
    pub tabs: ShowTabs,
    pub opacity: f64,
    pub font: String,
    pub font_size: f64,
    pub line_height: f64,
    pub scrollback: u32,
    pub cursor: Cursor,
    pub cursor_blink: bool,
    pub foreground: Option<String>,
    pub background: Option<String>,
    pub cursor_color: Option<String>,
    pub palette: Option<Vec<String>>,
    pub status_bar: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            scheme: Scheme::Follow,
            preset: Preset::default(),
            tabs: ShowTabs::Auto,
            opacity: 1.0,
            font: "Geist Mono".to_owned(),
            font_size: 13.0,
            line_height: 1.0,
            scrollback: 10_000,
            cursor: Cursor::Block,
            cursor_blink: false,
            foreground: None,
            background: None,
            cursor_color: None,
            palette: None,
            status_bar: false,
        }
    }
}

impl Config {
    /// What was asked for, with sizes held to what a terminal can show.
    fn sane(mut self) -> Self {
        self.font_size = self.font_size.clamp(8.0, 48.0);
        self.line_height = self.line_height.clamp(1.0, 2.0);
        self.scrollback = self.scrollback.min(1_000_000);
        self.opacity = if self.opacity.is_nan() {
            1.0
        } else {
            self.opacity.clamp(0.5, 1.0)
        };
        if self.font.trim().is_empty() {
            self.font = Self::default().font;
        }
        self
    }
}

pub fn load() -> Config {
    autark_common::config::load::<Config>("terminal").sane()
}

/// A listener to a config change: it returns whether it's still wanted, so a closed tab's drops out.
type Listener = Rc<dyn Fn(&Config) -> bool>;

#[derive(Default)]
struct State {
    current: Option<Rc<Config>>,
    listeners: Vec<Listener>,
    watch: Option<autark_common::watch::Watch>,
}

thread_local!(static STATE: RefCell<State> = RefCell::default());

/// The config as it is now.
pub fn current() -> Rc<Config> {
    STATE.with_borrow_mut(|state| state.current.get_or_insert_with(|| Rc::new(load())).clone())
}

/// Calls `changed` whenever `terminal.toml` changes, until it returns false.
pub fn on_change(changed: impl Fn(&Config) -> bool + 'static) {
    STATE.with_borrow_mut(|state| {
        state.listeners.push(Rc::new(changed));
        if state.watch.is_none() {
            state.watch = Some(autark_common::watch::config("terminal", reload));
        }
    });
}

fn reload() {
    let config = Rc::new(load());
    let listeners = STATE.with_borrow_mut(|state| {
        if state.current.as_deref() == Some(&*config) {
            return Vec::new();
        }
        state.current = Some(config.clone());
        state.listeners.clone()
    });
    let wanted: Vec<bool> = listeners.iter().map(|listener| listener(&config)).collect();
    STATE.with_borrow_mut(|state| {
        let mut wanted = wanted.into_iter();
        state.listeners.retain(|_| wanted.next().unwrap_or(true));
    });
}

#[cfg(test)]
mod tests {
    use serde::de::value::{Error, MapDeserializer};

    use super::*;

    #[test]
    fn opacity_is_whole_unless_asked_and_never_under_a_half() {
        assert_eq!(Config::default().opacity, 1.0);
        let sane = |opacity| {
            Config {
                opacity,
                ..Config::default()
            }
            .sane()
            .opacity
        };
        assert_eq!(
            [0.0, 0.5, 0.8, 3.0, f64::NAN].map(sane),
            [0.5, 0.5, 0.8, 1.0, 1.0]
        );
    }

    #[test]
    fn a_preset_is_named_in_lowercase() {
        for (name, preset) in [
            ("warm", Preset::Warm),
            ("vivid", Preset::Vivid),
            ("cool", Preset::Cool),
            ("iterm2", Preset::Iterm2),
        ] {
            let map = MapDeserializer::<_, Error>::new([("preset", name)].into_iter());
            assert_eq!(Config::deserialize(map).expect("a config").preset, preset);
        }
    }

    #[test]
    fn the_tab_strip_is_for_several_tabs_unless_asked_to_stay() {
        assert_eq!(Config::default().tabs, ShowTabs::Auto);
        for (name, tabs) in [("auto", ShowTabs::Auto), ("always", ShowTabs::Always)] {
            let map = MapDeserializer::<_, Error>::new([("tabs", name)].into_iter());
            assert_eq!(Config::deserialize(map).expect("a config").tabs, tabs);
        }
        let map = MapDeserializer::<_, Error>::new([("tabs", "never")].into_iter());
        assert!(Config::deserialize(map).is_err());
        // Up with several tabs; with one only when asked.
        for (pages, tabs, up) in [
            (1, ShowTabs::Auto, false),
            (2, ShowTabs::Auto, true),
            (1, ShowTabs::Always, true),
            (2, ShowTabs::Always, true),
        ] {
            assert_eq!(tabs.strip_up(pages), up, "{tabs:?} with {pages}");
        }
    }
}
