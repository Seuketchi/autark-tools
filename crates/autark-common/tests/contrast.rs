//! Every app's stylesheet, read as text, in every look, light and dark, every accent, with and without more
//! contrast: text reads at 4.5:1 on the fill its own rule gives it, or on the fill of the rule its selector sits
//! inside (`.row.selected .detail` on `.row.selected`), or else on the look's plain grounds. The palette's own test
//! (theme.rs) says each token reads where it belongs; this one says the stylesheets put it there.
//!
//! Not seen here: a fill that comes from the shared sheet (`app.css`, such as a selected `.app-list` row), a colour a
//! widget inherits (`inherit`, or no `color` in its own rule), CSS written in `.rs` files, and what is drawn with cairo.

use std::path::{Path, PathBuf};

use autark_common::theme::{
    ACCENTS, CONTACT_FACES, Design, FACES, FROST_ACCENTS, MAIL_FACES, Mode, Palette, Theme,
    contrast_ratio, mix,
};

const TEXT: f64 = 4.5;
/// Icons and marks (WCAG 2, 1.4.11).
const MARK: f64 = 3.0;

/// Rules for something that is not text: a selector ending in one of these needs [`MARK`].
const MARKS: [(&str, &str); 12] = [
    ("autark-bar/src/bar.css", ".logo"),
    ("autark-bar/src/island/pages/tiles.css", ".island-glyph"),
    ("autark-player/src/player.css", ".glyph"),
    // The sign in a widget's header.
    ("autark-notifyd/src/widgets/css/desktop.css", ".widget-tile"),
    (
        "autark-notifyd/src/widgets/css/desktop.css",
        ".widget-tile.sys_blue",
    ),
    (
        "autark-notifyd/src/widgets/css/desktop.css",
        ".widget-tile.sys_indigo",
    ),
    // The Manor's header signs in their own colours: an icon on a tile, beside the widget's name.
    (
        "autark-notifyd/src/widgets/css/manor.css",
        ".widget-tile.sys_red",
    ),
    (
        "autark-notifyd/src/widgets/css/manor.css",
        ".widget-tile.sys_purple",
    ),
    // The same signs in gray while the Manor has nothing to show.
    (
        "autark-notifyd/src/widgets/css/manor.css",
        ".resting .widget-tile",
    ),
    // The larger sign beside why there is nothing: an icon, with the words next to it.
    ("autark-notifyd/src/widgets/css/manor.css", ".manor-why"),
    ("autark-settings/src/settings.css", ".mark"),
    // An app's icon in the picture of the launcher's results.
    ("autark-settings/src/css/launcher.css", ".mini-tile"),
];

/// Rules left out: pictures in the accent as the design draws them, each with its name in text beside it, and text
/// whose ground is no colour of the look.
const LEFT_OUT: [(&str, &str); 13] = [
    ("autark-files/src/css/views.css", " .folder-icon"),
    ("autark-files/src/css/sidebar.css", " .glyph"),
    ("autark-notes/src/css/sidebar.css", "button.folder image"),
    (
        "autark-notes/src/css/sidebar.css",
        "button.folder:hover image",
    ),
    ("autark-notes/src/css/list.css", "button.note image"),
    ("autark-notes/src/css/list.css", "button.note:hover image"),
    ("autark-notes/src/css/list.css", "button.note.current image"),
    ("autark-notifyd/src/notifyd.css", ".meter"),
    // Headings between the rows: they cannot be selected.
    ("autark-contacts/src/contacts.css", "row:selected .letter"),
    ("autark-mail/src/mail.css", "row:selected .account"),
    // White straight on the lock screen's blurred, dimmed wallpaper.
    ("autark-lock/src/lock.css", "window.lock-window.frost"),
    ("autark-lock/src/lock.css", ".frost .hint"),
    // The part names on the drawn laptop's screen, which is dark in every look.
    ("autark-settings/src/css/hardware.css", ".hardware-part"),
];

fn listed(list: &[(&str, &str)], file: &str, selector: &str) -> bool {
    list.iter()
        .any(|(sheet, end)| *sheet == file && selector.ends_with(end))
}

struct Rule {
    selector: String,
    color: Option<String>,
    fill: Option<String>,
    opacity: f64,
}

fn stylesheets() -> Vec<PathBuf> {
    fn walk(folder: &Path, found: &mut Vec<PathBuf>) {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.extension().is_some_and(|kind| kind == "css") {
                found.push(path);
            }
        }
    }
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut found = Vec::new();
    for entry in std::fs::read_dir(crates).unwrap().flatten() {
        walk(&entry.path().join("src"), &mut found);
    }
    found.sort();
    found
}

/// One [`Rule`] for each selector of each rule in `css`.
fn rules(css: &str) -> Vec<Rule> {
    let mut plain = String::new();
    let mut rest = css;
    while let Some(at) = rest.find("/*") {
        plain.push_str(&rest[..at]);
        rest = rest[at..]
            .find("*/")
            .map_or("", |end| &rest[at + end + 2..]);
    }
    plain.push_str(rest);
    let mut found = Vec::new();
    for block in plain.split('}') {
        let Some((selectors, body)) = block.split_once('{') else {
            continue;
        };
        let value = |names: &[&str]| {
            body.split(';')
                .filter_map(|line| line.split_once(':'))
                .filter(|(name, _)| names.contains(&name.trim()))
                .map(|(_, value)| value.trim().to_owned())
                .next_back()
        };
        for selector in split_top(selectors) {
            found.push(Rule {
                selector: selector.split_whitespace().collect::<Vec<_>>().join(" "),
                color: value(&["color"]),
                fill: value(&["background-color", "background"]),
                opacity: value(&["opacity"]).map_or(1.0, |value| value.parse().unwrap()),
            });
        }
    }
    found
}

/// `text` cut at the commas outside brackets.
fn split_top(text: &str) -> Vec<&str> {
    let (mut depth, mut from, mut parts) = (0, 0, Vec::new());
    for (at, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(text[from..at].trim());
                from = at + 1;
            }
            _ => {}
        }
    }
    parts.push(text[from..].trim());
    parts
}

/// A CSS colour as `#RRGGBB` and its alpha; `None` for what is no colour of its own (`none`, `inherit`, a gradient).
fn colour(value: &str, palette: &Palette) -> Option<(String, f64)> {
    if let Some(name) = value.strip_prefix('@') {
        let name = if name == "destructive_bg_color" {
            "danger"
        } else {
            name
        };
        let tokens = palette.tokens();
        let (_, value) = tokens
            .iter()
            .find(|(token, _)| *token == name)
            .unwrap_or_else(|| panic!("no token @{name}"));
        return colour(value, palette);
    }
    let inside = |function: &str| {
        value
            .strip_prefix(function)
            .and_then(|rest| rest.strip_suffix(')'))
            .map(split_top)
    };
    if let Some(parts) = inside("rgba(") {
        let part = |index: usize| parts[index].parse::<f64>().unwrap();
        let hex = format!(
            "#{:02X}{:02X}{:02X}",
            part(0) as u8,
            part(1) as u8,
            part(2) as u8
        );
        return Some((hex, part(3)));
    }
    if let Some(parts) = inside("alpha(") {
        let (hex, alpha) = colour(parts[0], palette)?;
        return Some((hex, alpha * parts[1].parse::<f64>().unwrap()));
    }
    if let Some(parts) = inside("shade(") {
        let (hex, alpha) = colour(parts[0], palette)?;
        let by = parts[1].parse::<f64>().unwrap();
        assert!(by <= 1.0, "only darker shades are worked out: {value}");
        return Some((mix("#000000", &hex, 1.0 - by), alpha));
    }
    if let Some(parts) = inside("mix(") {
        let ((a, _), (b, _)) = (colour(parts[0], palette)?, colour(parts[1], palette)?);
        return Some((mix(&b, &a, parts[2].parse().unwrap()), 1.0));
    }
    match (value, value.strip_prefix('#').map(str::len)) {
        ("white", _) => Some(("#FFFFFF".into(), 1.0)),
        ("black", _) => Some(("#000000".into(), 1.0)),
        (_, Some(6)) => Some((value.to_uppercase(), 1.0)),
        (_, Some(3)) => {
            let double: String = value[1..].chars().flat_map(|c| [c, c]).collect();
            Some((format!("#{}", double.to_uppercase()), 1.0))
        }
        _ => None,
    }
}

/// Whether a widget `inner` matches sits in, or is, one that `outer` matches.
fn sits_in(inner: &str, outer: &str) -> bool {
    inner
        .strip_prefix(outer)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', ':', '.']))
}

/// `selector` without the state its last part ends in, or `None` if it ends in none.
fn at_rest(selector: &str) -> Option<&str> {
    const STATES: [&str; 8] = [
        ":hover",
        ":selected",
        ":checked",
        ".current",
        ".selected",
        ".first",
        ".on",
        ".hot",
    ];
    STATES.iter().find_map(|state| selector.strip_suffix(state))
}

/// The rules, and for each fill a state gives (`.row:hover`) the texts of the resting widget that no rule of that
/// state colours again (`.row .detail`), as rules on that fill.
fn with_states(rules: Vec<Rule>) -> Vec<Rule> {
    let mut more = Vec::new();
    for state in rules.iter().filter(|rule| rule.fill.is_some()) {
        let Some(rest) = at_rest(&state.selector) else {
            continue;
        };
        // A sheet that names the text without its row (`.people .sub`) means it in a selected row too.
        let list = [" row", " button.result"]
            .iter()
            .find_map(|row| rest.strip_suffix(row));
        for inner in rules.iter().filter(|rule| rule.color.is_some()) {
            let tail = inner.selector.strip_prefix(rest).or_else(|| {
                let tail = inner.selector.strip_prefix(list?)?;
                (!tail.contains("row") && !tail.contains("button")).then_some(tail)
            });
            let Some(tail) = tail else { continue };
            let selector = format!("{}{tail}", state.selector);
            let own = rules.iter().find(|rule| rule.selector == selector);
            let coloured = rules
                .iter()
                .any(|rule| rule.selector == selector && rule.color.is_some());
            if (tail.is_empty() || tail.starts_with(' ')) && !coloured {
                more.push(Rule {
                    color: inner.color.clone(),
                    fill: inner.fill.clone().filter(|_| !tail.is_empty()),
                    opacity: own.map_or(inner.opacity, |rule| rule.opacity),
                    selector,
                });
            }
        }
    }
    rules.into_iter().chain(more).collect()
}

fn failures(file: &str, css: &str) -> Vec<String> {
    let black = ["/island/", "autark-player/"]
        .iter()
        .any(|part| file.contains(part))
        .then(|| "#000000".to_owned());
    // The Control Center is black only in Linen, whose rules say `:not(.frost)`; Frost's is glass like any panel.
    let linens_black = |selector: &str| {
        (file.contains("/control/") && selector.contains(":not(.frost)"))
            .then(|| "#000000".to_owned())
    };
    let rules = with_states(rules(css));
    let mut worst: Vec<(String, f64, usize)> = Vec::new();
    for design in [Design::Linen, Design::Frost] {
        for mode in [Mode::Light, Mode::Dark] {
            for accent in ACCENTS
                .iter()
                .map(|a| a.0)
                .chain(FROST_ACCENTS.iter().map(|a| a.0))
            {
                for contrast in [false, true] {
                    let theme = Theme {
                        design,
                        theme: mode,
                        accent: accent.into(),
                        contrast,
                        ..Theme::default()
                    };
                    let p = theme.palette();
                    for rule in &rules {
                        let selector = rule.selector.as_str();
                        let frost = selector.replace(":not(.frost)", "").contains(".frost");
                        if (selector.contains(":not(.frost)") && design == Design::Frost)
                            || (frost && design == Design::Linen)
                            || (selector.contains(".dark") && mode != Mode::Dark)
                            || selector.contains(":disabled")
                            || rule.opacity == 0.0
                            || listed(&LEFT_OUT, file, selector)
                        {
                            continue;
                        }
                        let Some((ink, alpha)) =
                            rule.color.as_deref().and_then(|value| colour(value, &p))
                        else {
                            continue;
                        };
                        // The fills of the rules it sits in and its own, outermost first. One for the same
                        // widget (`.row:hover` after `.row`) takes the place of the one before.
                        let mut outers: Vec<&Rule> = rules
                            .iter()
                            .filter(|outer| {
                                outer.fill.is_some() && sits_in(selector, &outer.selector)
                            })
                            .collect();
                        outers.sort_by_key(|outer| outer.selector.len());
                        let mut fills: Vec<(&str, (String, f64))> = Vec::new();
                        for outer in outers {
                            let Some(fill) = colour(outer.fill.as_deref().unwrap(), &p) else {
                                continue;
                            };
                            let same =
                                |last: &(&str, _)| !outer.selector[last.0.len()..].contains(' ');
                            if fills.last().is_some_and(same) {
                                fills.pop();
                            }
                            fills.push((&outer.selector, fill));
                        }
                        let black = black.clone().or_else(|| linens_black(selector));
                        let plain = [&p.ground, &p.surface, &p.sidebar, &p.raised];
                        for ground in plain.map(|ground| black.as_ref().unwrap_or(ground)) {
                            let under = fills
                                .iter()
                                .fold(ground.clone(), |under, (_, (hex, alpha))| {
                                    mix(hex, &under, *alpha)
                                });
                            let shown = mix(&ink, &under, alpha * rule.opacity);
                            let ratio = contrast_ratio(&shown, &under);
                            let wanted = if listed(&MARKS, file, selector) {
                                MARK
                            } else {
                                TEXT
                            };
                            if ratio >= wanted {
                                continue;
                            }
                            let what = format!(
                                "{file}: {selector} {{ color: {} }} in {design:?}",
                                rule.color.as_deref().unwrap()
                            );
                            match worst.iter_mut().find(|(name, ..)| *name == what) {
                                Some((_, least, count)) => {
                                    *least = least.min(ratio);
                                    *count += 1;
                                }
                                None => worst.push((what, ratio, 1)),
                            }
                        }
                    }
                }
            }
        }
    }
    worst
        .into_iter()
        .map(|(what, ratio, count)| format!("{what}: {ratio:.2} at worst, {count} cases"))
        .collect()
}

#[test]
fn text_reads_in_every_stylesheet() {
    let mut found = Vec::new();
    for path in stylesheets() {
        let file = path
            .to_string_lossy()
            .rsplit("/crates/")
            .next()
            .unwrap()
            .to_owned();
        // The shared sheet's tokens and classes have tests of their own (theme.rs, app.rs).
        if file.starts_with("autark-common/") {
            continue;
        }
        found.extend(failures(&file, &std::fs::read_to_string(&path).unwrap()));
    }
    assert!(found.is_empty(), "{}", found.join("\n"));
}

/// The darkest and lightest spot of a look's own wallpaper.
fn wallpaper_ends(wallpaper: &str, dark: bool) -> [String; 2] {
    use gtk::cairo::{Context, Format, ImageSurface};

    let scene = autark_common::wallpaper::scene_for(wallpaper, dark).unwrap();
    let mut surface = ImageSurface::create(Format::ARgb32, 96, 60).unwrap();
    autark_common::wallpaper::draw(&Context::new(&surface).unwrap(), scene, 96.0, 60.0);
    let mut pixels: Vec<String> = surface
        .data()
        .unwrap()
        .chunks(4)
        .map(|p| format!("#{:02X}{:02X}{:02X}", p[2], p[1], p[0]))
        .collect();
    pixels.sort_by(|a, b| contrast_ratio(a, "#000000").total_cmp(&contrast_ratio(b, "#000000")));
    [pixels.remove(0), pixels.pop().unwrap()]
}

/// As the design's `contrast.mjs`: a widget is glass, so its words are tried over the darkest and the lightest spot
/// of each wallpaper, in front of the windows and behind them. No stylesheet says which fill lies on the wallpaper,
/// so this is worked out here from the tokens.
#[test]
fn widgets_read_over_the_wallpapers_in_front_and_behind() {
    let mut failures = Vec::new();
    for (design, mode) in [Design::Linen, Design::Frost]
        .into_iter()
        .flat_map(|design| [Mode::Light, Mode::Dark].map(|mode| (design, mode)))
    {
        let accent = match design {
            Design::Linen => "sage",
            Design::Frost => "green",
        };
        let palette = Theme {
            design,
            theme: mode,
            accent: accent.into(),
            ..Theme::default()
        }
        .palette();
        for (wallpaper, behind) in ["linen", "frost"]
            .into_iter()
            .flat_map(|wallpaper| [false, true].map(|behind| (wallpaper, behind)))
        {
            let token = |name: &str| {
                let name = if behind {
                    format!("behind_{name}")
                } else {
                    name.to_owned()
                };
                let tokens = palette.tokens();
                // Behind, only what changes has a token of its own.
                let found = tokens
                    .iter()
                    .find(|(token, _)| *token == name)
                    .or_else(|| {
                        let front = name.strip_prefix("behind_")?;
                        tokens.iter().find(|(token, _)| *token == front)
                    })
                    .unwrap_or_else(|| panic!("no token {name}"))
                    .1
                    .to_owned();
                colour(&found, &palette).unwrap_or_else(|| panic!("{name} is no colour: {found}"))
            };
            let lay = |name: &str, under: &str| {
                let (hex, alpha) = token(name);
                mix(&hex, under, alpha)
            };
            let cards =
                wallpaper_ends(wallpaper, mode == Mode::Dark).map(|spot| lay("widget", &spot));
            let mut say = |what: &str, ink: &str, grounds: &[String], wanted: f64| {
                let least = grounds
                    .iter()
                    .map(|ground| contrast_ratio(&lay(ink, ground), ground))
                    .fold(f64::INFINITY, f64::min);
                if least < wanted {
                    failures.push(format!(
                        "{design:?} {mode:?} {wallpaper}{}: {what} is {least:.2} ({wanted})",
                        if behind { " behind" } else { "" }
                    ));
                }
            };
            for ink in ["text", "text2", "accent_text", "danger"] {
                say(&format!("{ink} on a widget"), ink, &cards, TEXT);
            }
            for line in ["accent", "dot_blue", "danger"] {
                say(&format!("{line} as a line"), line, &cards, MARK);
            }
            let on = |fill: &str| cards.clone().map(|card| lay(fill, &card));
            say("text on a chip", "text", &on("control"), TEXT);
            say("on_event on dot_blue", "on_event", &on("dot_blue"), TEXT);
            say("on_accent on accent", "on_accent", &on("accent"), TEXT);
            let plates = on("alert").map(|alert| lay("card", &alert));
            say("orange on the plate", "dot_orange", &plates, MARK);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Faces are drawn with cairo and not from a stylesheet, so their colours are checked here.
#[test]
fn white_initials_read_on_every_face() {
    assert_eq!((MAIL_FACES.len(), CONTACT_FACES.len()), (7, 6));
    assert_eq!(MAIL_FACES.end, CONTACT_FACES.start);
    assert_eq!(CONTACT_FACES.end, FACES.len());
    for face in FACES {
        let ratio = contrast_ratio("#FFFFFF", face);
        assert!(ratio >= TEXT, "white on {face} is {ratio:.2}");
    }
}

/// The title bars Wayfire draws cannot read the palette, so their colours are written out: they are the palette's.
#[test]
fn the_title_bars_have_the_palettes_colours() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |path: &str| std::fs::read_to_string(repo.join(path)).unwrap();
    let look = read("plugins/autark-decor/look.cpp");
    let from = look.find("if (look.frost && look.dark)").unwrap();
    let blocks: Vec<&str> = look[from..].split("} else").take(4).collect();
    let palettes = [
        |contrast| Palette::frost(true, "blue", contrast, true),
        |contrast| Palette::frost(false, "blue", contrast, true),
        |contrast| Palette::linen(true, "sage", contrast),
        |contrast| Palette::linen(false, "sage", contrast),
    ];
    for (index, palette) in palettes.iter().enumerate() {
        let (plain, more) = (palette(false), palette(true));
        let bar = if index < 2 {
            &plain.ground
        } else {
            &plain.sidebar
        };
        let one = |name: &str, hex: &str| format!("look.{name} = hex(\"{hex}\");");
        let two = |name: &str, more: &str, plain: &str| {
            format!("look.{name} = hex(contrast ? \"{more}\" : \"{plain}\");")
        };
        for line in [
            one("bar", bar),
            one("text", &plain.text),
            two("text2", &more.text2, &plain.text2),
            two("text3", &more.text3, &plain.text3),
            two("border", &more.border, &plain.border),
            one("danger", &plain.danger),
        ] {
            // The file lines its `=` up.
            let block = blocks[index]
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            assert!(
                block.contains(&line),
                "look.cpp, block {index}: no `{line}`"
            );
        }
        let on_danger = if index % 2 == 0 { "#1D1D1F" } else { "#FFFFFF" };
        assert_eq!(plain.on_danger, on_danger);
    }
    assert!(look.contains("glyph = hex(look.dark ? \"#1D1D1F\" : \"#FFFFFF\");"));

    let ini = read("data/wayfire/decoration.ini");
    let dark = Palette::frost(true, "blue", false, true);
    for (key, hex) in [
        ("active_color", &dark.sidebar),
        ("inactive_color", &dark.ground),
        ("font_color", &dark.text),
    ] {
        assert!(
            ini.contains(&format!("{key} = \\{hex}FF")),
            "{key} is not {hex}"
        );
    }
}
