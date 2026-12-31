//! The window's shortcuts, all in one table: what is pressed and what it does.

use crate::split::{Axis, Direction};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    NewTab,
    /// The pane, and the tab with it when it is the only one.
    Close,
    NewWindow,
    Copy,
    /// The clipboard.
    Paste,
    /// What is selected, wherever it was selected.
    PasteSelection,
    Search,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    NextTab,
    PreviousTab,
    /// The tab at this place, counted from 0.
    Tab(u32),
    /// The current pane becomes two along this axis.
    Split(Axis),
    /// The keys go to the pane on that side.
    Focus(Direction),
    /// A divider beside the pane moves that way.
    Resize(Direction),
    /// The current pane takes the whole tab, or gives it back.
    ZoomPane,
    /// What a pane does with what its shell told: the action of this name on its terminal (see `integration.rs`).
    Shell(&'static str),
}

/// Each shortcut as GTK writes it. No key is listed twice.
pub const SHORTCUTS: &[(&str, Action)] = &[
    ("<Control><Shift>t", Action::NewTab),
    ("<Control><Shift>w", Action::Close),
    ("<Control><Shift>n", Action::NewWindow),
    ("<Control><Shift>c", Action::Copy),
    ("<Control><Shift>v", Action::Paste),
    ("<Shift>Insert", Action::PasteSelection),
    ("<Control><Shift>f", Action::Search),
    ("<Control>plus", Action::ZoomIn),
    ("<Control>equal", Action::ZoomIn),
    ("<Control>KP_Add", Action::ZoomIn),
    ("<Control>minus", Action::ZoomOut),
    ("<Control>KP_Subtract", Action::ZoomOut),
    ("<Control>0", Action::ZoomReset),
    ("<Control>KP_0", Action::ZoomReset),
    ("<Control>Page_Down", Action::NextTab),
    ("<Control>Page_Up", Action::PreviousTab),
    ("<Alt>1", Action::Tab(0)),
    ("<Alt>2", Action::Tab(1)),
    ("<Alt>3", Action::Tab(2)),
    ("<Alt>4", Action::Tab(3)),
    ("<Alt>5", Action::Tab(4)),
    ("<Alt>6", Action::Tab(5)),
    ("<Alt>7", Action::Tab(6)),
    ("<Alt>8", Action::Tab(7)),
    ("<Alt>9", Action::Tab(8)),
    ("<Control><Shift>d", Action::Split(Axis::Across)),
    ("<Control><Shift>e", Action::Split(Axis::Down)),
    ("<Control><Alt>Left", Action::Focus(Direction::Left)),
    ("<Control><Alt>Right", Action::Focus(Direction::Right)),
    ("<Control><Alt>Up", Action::Focus(Direction::Up)),
    ("<Control><Alt>Down", Action::Focus(Direction::Down)),
    ("<Control><Alt><Shift>Left", Action::Resize(Direction::Left)),
    (
        "<Control><Alt><Shift>Right",
        Action::Resize(Direction::Right),
    ),
    ("<Control><Alt><Shift>Up", Action::Resize(Direction::Up)),
    ("<Control><Alt><Shift>Down", Action::Resize(Direction::Down)),
    ("<Control><Shift>Return", Action::ZoomPane),
    ("<Control><Shift>KP_Enter", Action::ZoomPane),
    ("<Control><Shift>Up", Action::Shell("shell.previous-prompt")),
    ("<Control><Shift>Down", Action::Shell("shell.next-prompt")),
    ("<Control><Shift><Alt>c", Action::Shell("shell.copy-output")),
];

#[cfg(test)]
mod tests {
    use super::SHORTCUTS;

    /// A shortcut written one way, however the table writes it: GTK takes modifiers in any order, under more than one
    /// name, and doesn't mind the case of them or of a letter.
    fn pressed(keys: &str) -> (Vec<String>, String) {
        let mut rest = keys;
        let mut modifiers = Vec::new();
        while let Some((modifier, after)) =
            rest.strip_prefix('<').and_then(|rest| rest.split_once('>'))
        {
            modifiers.push(match modifier.to_lowercase().as_str() {
                "ctrl" | "ctl" | "primary" => "control".to_owned(),
                "shft" => "shift".to_owned(),
                other => other.to_owned(),
            });
            rest = after;
        }
        modifiers.sort();
        (modifiers, rest.to_lowercase())
    }

    #[test]
    fn no_shortcut_is_listed_twice() {
        assert_eq!(pressed("<Control><Shift>t"), pressed("<Shift><Ctrl>T"));
        let mut seen = std::collections::HashMap::new();
        for (keys, action) in SHORTCUTS {
            if let Some(other) = seen.insert(pressed(keys), action) {
                panic!("{keys} is listed twice: {other:?} and {action:?}");
            }
        }
    }
}
