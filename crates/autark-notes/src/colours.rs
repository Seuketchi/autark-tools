//! The colour of each folder.

use autark_common::theme::Palette;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Colour {
    Green,
    Orange,
    Purple,
    Blue,
    /// Outside any folder.
    Gray,
}

/// What the folders take in turn, in the sidebar's order.
const ROUND: [Colour; 4] = [Colour::Green, Colour::Orange, Colour::Purple, Colour::Blue];

impl Colour {
    /// The system colour, for a folder's tile or sign (`kit::tile`, `kit::sign`).
    pub fn system(self) -> fn(&Palette) -> &str {
        match self {
            Self::Green => |palette| &palette.sys_green,
            Self::Orange => |palette| &palette.sys_orange,
            Self::Purple => |palette| &palette.sys_purple,
            Self::Blue => |palette| &palette.sys_blue,
            Self::Gray => |palette| &palette.sys_gray,
        }
    }

    /// The colour of a dot drawn on a page, deeper by day so that it reads.
    pub fn dot(self) -> fn(&Palette) -> &str {
        match self {
            Self::Green => |palette| &palette.dot_green,
            Self::Orange => |palette| &palette.dot_orange,
            Self::Purple => |palette| &palette.dot_purple,
            Self::Blue => |palette| &palette.dot_blue,
            Self::Gray => |palette| &palette.dot_gray,
        }
    }

    /// The style class of a dot that is a widget: `.folder-dot` with this.
    pub fn class(self) -> &'static str {
        match self {
            Self::Green => "dot-green",
            Self::Orange => "dot-orange",
            Self::Purple => "dot-purple",
            Self::Blue => "dot-blue",
            Self::Gray => "dot-gray",
        }
    }
}

/// The colour of `folder`, one of `folders` as the vault lists them, or empty for the top level. A folder inside another
/// has the colour of the outermost one.
pub fn of(folders: &[String], folder: &str) -> Colour {
    let outer = folder.split('/').next().unwrap_or(folder);
    folders
        .iter()
        .filter(|folder| !folder.contains('/'))
        .position(|folder| folder == outer)
        .map_or(Colour::Gray, |at| ROUND[at % ROUND.len()])
}

/// The folder as a card names it: its own name, and "Notes" for the top level.
pub fn name(folder: &str) -> &str {
    match folder.rsplit('/').next() {
        Some(name) if !name.is_empty() => name,
        _ => "Notes",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_take_the_four_colours_in_turn_and_their_subfolders_follow() {
        let folders = [
            "Garden",
            "Home",
            "Reading",
            "Trips",
            "Trips/Someday",
            "Work",
            "Zoo",
        ]
        .map(str::to_owned);
        let colour = |folder| of(&folders, folder);
        assert_eq!(["Garden", "Home", "Reading", "Trips"].map(colour), ROUND);
        assert_eq!(colour("Trips/Someday"), Colour::Blue);
        // A fifth and a sixth go round again: the subfolder took no turn.
        assert_eq!(colour("Work"), Colour::Green);
        assert_eq!(colour("Zoo"), Colour::Orange);
        assert_eq!(colour(""), Colour::Gray);
        assert_eq!(name(""), "Notes");
        assert_eq!(name("Trips/Someday"), "Someday");
    }
}
