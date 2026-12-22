//! The sixteen colours programs paint with, as named pairs: one for a light theme, one for a dark one. A preset is only
//! these. The body's text, background, cursor and selection are the theme's own tokens (colors.rs), whichever preset is
//! picked.

use serde::Deserialize;

/// `preset` in `terminal.toml`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Preset {
    /// Muted and warm, the design's own.
    #[default]
    Warm,
    /// Saturated, for telling colours apart at a glance.
    Vivid,
    /// Slate greys and quiet blues.
    Cool,
}

impl Preset {
    /// Black … white then the bright ones, for a light or a dark theme.
    pub fn sixteen(self, dark: bool) -> &'static [&'static str; 16] {
        match (self, dark) {
            (Self::Warm, false) => &WARM_LIGHT,
            (Self::Warm, true) => &WARM_DARK,
            (Self::Vivid, false) => &VIVID_LIGHT,
            (Self::Vivid, true) => &VIVID_DARK,
            (Self::Cool, false) => &COOL_LIGHT,
            (Self::Cool, true) => &COOL_DARK,
        }
    }
}

// Each reads at 4.5:1 on either look's background (the tests below). A light set's normal colours are no deeper than
// that and its black is near black, as programs write dark text on them (`ls`); its bright colours are the deeper
// ones, which is how they stand apart.

const WARM_LIGHT: [&str; 16] = [
    "#1A1916", "#A94C3E", "#4B714D", "#816421", "#466B93", "#825A87", "#2F7275",
    "#CFC9BE", // black … white
    "#6B665C", "#913A2E", "#3C5D3E", "#6C5116", "#34587E", "#6E4872", "#235E5F",
    "#F2EEE6", // bright
];

const WARM_DARK: [&str; 16] = [
    "#2E2B26", "#E0806F", "#8DBE8A", "#D8B263", "#7FA6D6", "#C092C6", "#6DBDBE",
    "#D8D2C6", // black … white
    "#99948B", "#EE9A8A", "#A3D0A0", "#E6C77E", "#98BCE6", "#D3A8D8", "#88CFCF",
    "#F4F0E8", // bright
];

const VIVID_LIGHT: [&str; 16] = [
    "#141416", "#C52E25", "#177830", "#975A00", "#0064D2", "#A831B7", "#007383",
    "#D1D1D6", // black … white
    "#636366", "#B00011", "#006416", "#804800", "#0040DD", "#9600A5", "#005F69",
    "#F2F2F7", // bright
];

const VIVID_DARK: [&str; 16] = [
    "#2C2C2E", "#FF5F57", "#32D74B", "#FFD60A", "#409CFF", "#DA8FFF", "#40CBE0",
    "#D1D1D6", // black … white
    "#949498", "#FF8A80", "#6FE585", "#FFE566", "#80BFFF", "#E9B8FF", "#80E0EE",
    "#FFFFFF", // bright
];

const COOL_LIGHT: [&str; 16] = [
    "#171B24", "#A54C57", "#4C7151", "#7F6524", "#486A97", "#805B8A", "#2A727B",
    "#C9CFD9", // black … white
    "#5C6678", "#8F3846", "#3C5D3E", "#695218", "#375782", "#6B4879", "#1E5E66",
    "#EEF1F6", // bright
];

const COOL_DARK: [&str; 16] = [
    "#2E3440", "#D9868F", "#A3BE8C", "#E5C988", "#88A9D2", "#BE9CC4", "#88C0D0",
    "#D8DEE9", // black … white
    "#8B95A8", "#E8A3AA", "#B9D3A4", "#F0DAA5", "#A6C3E8", "#D2B3D8", "#A8D8E5",
    "#ECEFF4", // bright
];

#[cfg(test)]
mod tests {
    use autark_common::theme::{Design, Look, Palette, Theme, contrast_ratio};

    use super::*;
    use crate::colors::body;
    use crate::config::Config;

    const ALL: [Preset; 3] = [Preset::Warm, Preset::Vivid, Preset::Cool];

    /// Every preset, in both looks and both modes, with and without more contrast: the body's text, the selection's,
    /// the cursor and the sixteen all read at 4.5:1 on what they are painted on. The neutral at the paper's end (black
    /// in the dark, the two whites in the light) is there to be painted behind text, so it is the body's text that has
    /// to read on it.
    #[test]
    fn every_presets_colours_read_in_both_looks_and_modes() {
        let mut found = Vec::new();
        for design in [Design::Linen, Design::Frost] {
            for dark in [false, true] {
                for contrast in [false, true] {
                    let theme = Theme {
                        design,
                        contrast,
                        accent: "blue".into(),
                        ..Theme::default()
                    };
                    let palette = match design {
                        Design::Linen => Palette::linen(dark, &theme.accent, contrast),
                        Design::Frost => Palette::frost(dark, &theme.accent, contrast, theme.blur),
                    };
                    let look = Look {
                        theme,
                        dark,
                        palette,
                    };
                    let body = body(&look, &Config::default(), &|hex| hex.to_owned());
                    let mut check = |what: String, ink: &str, under: &str| {
                        let ratio = contrast_ratio(ink, under);
                        if ratio < 4.5 {
                            found.push(format!(
                                "{design:?} dark={dark} contrast={contrast} {what}: {ratio:.2}"
                            ));
                        }
                    };
                    check("text".into(), &body.foreground, &body.background);
                    check("cursor".into(), &body.cursor, &body.background);
                    check("selection".into(), &body.highlight_text, &body.highlight);
                    for preset in ALL {
                        let paper: &[usize] = if dark { &[0] } else { &[7, 15] };
                        for (index, hex) in preset.sixteen(dark).iter().enumerate() {
                            let what = format!("{preset:?} {index} {hex}");
                            if paper.contains(&index) {
                                check(what, &body.foreground, hex);
                            } else {
                                check(what, hex, &body.background);
                            }
                        }
                    }
                }
            }
        }
        assert!(found.is_empty(), "{}", found.join("\n"));
    }

    /// Light: programs write dark text on the six colours (`ls` has black on green and on yellow, and yellow and red
    /// on black), so black reads on each. The body's own text reads on them in Frost; Linen's is too soft to stand 3:1
    /// off any colour that reads on its paper (9.6:1 is all it has to share), and gets 2:1.
    #[test]
    fn dark_text_reads_on_every_light_sets_coloured_backgrounds() {
        let mut found = Vec::new();
        for (design, floor) in [(Design::Linen, 2.0), (Design::Frost, 3.0)] {
            let palette = match design {
                Design::Linen => Palette::linen(false, "blue", false),
                Design::Frost => Palette::frost(false, "blue", false, true),
            };
            let look = Look {
                theme: Theme {
                    design,
                    ..Theme::default()
                },
                dark: false,
                palette,
            };
            let text = body(&look, &Config::default(), &|hex| hex.to_owned()).foreground;
            for preset in ALL {
                let sixteen = preset.sixteen(false);
                for (index, under) in sixteen.iter().enumerate().take(7).skip(1) {
                    let black = contrast_ratio(sixteen[0], under);
                    let plain = contrast_ratio(&text, under);
                    if black < 3.0 || plain < floor {
                        found.push(format!(
                            "{design:?} {preset:?} {index} {under}: black {black:.2}, text {plain:.2}"
                        ));
                    }
                }
            }
        }
        assert!(found.is_empty(), "{}", found.join("\n"));
    }

    #[test]
    fn a_light_sets_bright_colours_stand_apart_from_the_normal_ones() {
        for preset in ALL {
            let sixteen = preset.sixteen(false);
            for index in 1..7 {
                let apart = contrast_ratio(sixteen[index], sixteen[index + 8]);
                assert!(apart >= 1.25, "{preset:?} {index}: {apart:.2}");
            }
        }
    }

    #[test]
    fn each_preset_is_its_own_pair() {
        for (index, preset) in ALL.iter().enumerate() {
            assert_ne!(preset.sixteen(false), preset.sixteen(true), "{preset:?}");
            for other in &ALL[index + 1..] {
                for dark in [false, true] {
                    assert_ne!(
                        preset.sixteen(dark),
                        other.sixteen(dark),
                        "{preset:?} {other:?}"
                    );
                }
            }
        }
    }
}
