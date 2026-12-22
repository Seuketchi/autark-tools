//! Layouts remembered per set of monitors, in `~/.config/autark/displays.toml`. Which monitors count is the
//! connected ones, less the laptop's panel while its lid is shut with another monitor plugged in. A set seen
//! for the first time gets every monitor on, each as it was last set, side by side; after that, whatever the
//! set was last changed to is what it comes back to, and is put back if the compositor strays from it
//! (Wayfire resets every output from its own config when one is plugged in).
//!
//! ```toml
//! [[layout]]
//! monitors = ["BOE NE160QDM-NY1 0x00000000", "Dell Inc. DELL U2723QE 5KC0Y83"]
//!
//! [[layout.output]]
//! id = "BOE NE160QDM-NY1 0x00000000"
//! mode = "2560x1600@165.00"
//! position = [0, 0]
//! scale = 1.5
//!
//! [[layout.output]]
//! id = "Dell Inc. DELL U2723QE 5KC0Y83"
//! enabled = false
//! ```

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mode {
    pub width: i32,
    pub height: i32,
    /// Millihertz.
    pub refresh: i32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preferred: bool,
}

impl Mode {
    /// `2560x1600@165.00`, or `2560x1600` when the refresh doesn't matter.
    pub fn text(&self) -> String {
        format!(
            "{}x{}@{:.2}",
            self.width,
            self.height,
            f64::from(self.refresh) / 1000.0
        )
    }

    pub fn parse(text: &str) -> Option<Mode> {
        let (size, refresh) = text
            .split_once('@')
            .map_or((text, None), |(size, refresh)| (size, Some(refresh)));
        let (width, height) = size.split_once('x')?;
        let refresh = match refresh {
            Some(hertz) => {
                (hertz.trim_end_matches("Hz").parse::<f64>().ok()? * 1000.0).round() as i32
            }
            None => 0,
        };
        Some(Mode {
            width: width.parse().ok()?,
            height: height.parse().ok()?,
            refresh,
            preferred: false,
        })
    }

    /// Whether a wanted mode (refresh 0 meaning any) is this one.
    fn matches(&self, wanted: &Mode) -> bool {
        self.width == wanted.width
            && self.height == wanted.height
            && (wanted.refresh == 0 || (self.refresh - wanted.refresh).abs() <= 500)
    }
}

/// One monitor as the compositor reports it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Head {
    pub name: String,
    pub description: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    /// Millimetres.
    pub physical: (i32, i32),
    pub modes: Vec<Mode>,
    pub enabled: bool,
    pub mode: Option<Mode>,
    pub x: i32,
    pub y: i32,
    pub scale: f64,
    pub transform: String,
    /// Another head has the same make, model and serial (two of a model with a made-up serial), so the
    /// connector goes into the id to tell them apart.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub twin: bool,
}

/// Marks the heads that would share an id with another (see `Head::twin`).
pub fn mark_twins(heads: &mut [Head]) {
    for head in heads.iter_mut() {
        head.twin = false;
    }
    let ids: Vec<String> = heads.iter().map(Head::id).collect();
    for (index, head) in heads.iter_mut().enumerate() {
        head.twin = ids.iter().filter(|id| **id == ids[index]).count() > 1;
    }
}

impl Head {
    /// Make, model and serial, which stay put when the connector changes; the connector when there's none.
    pub fn id(&self) -> String {
        let id = [
            self.make.as_str(),
            self.model.as_str(),
            self.serial.as_str(),
        ]
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" ");
        match (id.is_empty(), self.serial.is_empty()) {
            (true, _) => self.name.clone(),
            (false, true) => format!("{id} ({})", self.name),
            (false, false) if self.twin => format!("{id} ({})", self.name),
            (false, false) => id,
        }
    }

    /// The laptop's own panel.
    pub fn internal(&self) -> bool {
        ["eDP", "LVDS", "DSI"]
            .iter()
            .any(|prefix| self.name.starts_with(prefix))
    }

    fn preferred(&self) -> Option<Mode> {
        self.modes
            .iter()
            .find(|mode| mode.preferred)
            .or_else(|| self.modes.first())
            .cloned()
            .map(|mode| Mode {
                preferred: false,
                ..mode
            })
    }

    /// Width on the desktop, in logical pixels.
    fn logical_width(&self, mode: &Mode, scale: f64, transform: &str) -> i32 {
        let width = if transform.ends_with("90") || transform.ends_with("270") {
            mode.height
        } else {
            mode.width
        };
        (f64::from(width) / scale.max(0.25)).round() as i32
    }
}

/// How one monitor should be, as stored and as applied.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Output {
    pub id: String,
    #[serde(default = "yes", skip_serializing_if = "Clone::clone")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default)]
    pub position: (i32, i32),
    #[serde(default = "one")]
    pub scale: f64,
    #[serde(default = "normal")]
    pub transform: String,
}

fn yes() -> bool {
    true
}

fn one() -> f64 {
    1.0
}

fn normal() -> String {
    "normal".into()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layout {
    pub monitors: Vec<String>,
    #[serde(default, rename = "output")]
    pub outputs: Vec<Output>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Saved {
    /// Run the laptop's panel at 60 Hz while on battery (see `battery`).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub battery_60hz: bool,
    #[serde(rename = "layout")]
    pub layouts: Vec<Layout>,
}

pub fn path() -> PathBuf {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    config.join("autark/displays.toml")
}

/// The layouts and the file they live in. A file with a mistake in it is never saved over: the daemon runs on what
/// it had (or the system's file) and tells the owner, and saves again once the file is fixed. The file is read again
/// whenever it changes, so a hand edit made while the daemon runs is kept, comments and all.
pub struct Store {
    path: PathBuf,
    pub saved: Saved,
    /// The file as last read or written, to see when it changes.
    seen: Option<Stamp>,
    /// Why the file can't be used, while it can't.
    pub broken: Option<autark_common::config::Broken>,
}

/// What a file looked like: enough to see that it changed.
type Stamp = (u64, i64, i64, u64);

fn stamp(path: &std::path::Path) -> Option<Stamp> {
    use std::os::unix::fs::MetadataExt;
    let metadata = std::fs::metadata(path).ok()?;
    Some((
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ino(),
    ))
}

impl Store {
    /// The user's file, or else the system's (`/etc/autark/displays.toml`), or nothing yet.
    pub fn open() -> Self {
        let mut store = Self::at(path());
        if store.broken.is_none() && store.seen.is_none() {
            store.saved =
                autark_common::config::load_from(&[PathBuf::from("/etc/autark/displays.toml")]);
        }
        store
    }

    pub fn at(path: PathBuf) -> Self {
        let mut store = Self {
            path,
            saved: Saved::default(),
            seen: None,
            broken: None,
        };
        store.refresh();
        store
    }

    /// Reads the file again if it changed since it was last read or written; says whether the layouts changed.
    pub fn refresh(&mut self) -> bool {
        let now = stamp(&self.path);
        if now == self.seen {
            return false;
        }
        self.seen = now;
        match autark_common::config::parse_file::<Saved>(&self.path) {
            Ok(saved) => {
                self.broken = None;
                // A file that was removed leaves what is known; the next save writes it again.
                let Some(saved) = saved else { return false };
                let changed = saved != self.saved;
                self.saved = saved;
                changed
            }
            Err(broken) => {
                // Tests don't pop notifications up on the desktop they run on.
                if cfg!(test) {
                    eprintln!("{broken}");
                } else {
                    autark_common::config::tell(&broken);
                }
                self.broken = Some(broken);
                false
            }
        }
    }

    /// Stores `heads` as their set's layout and saves it, on top of the file as it is now (a hand edit made since the
    /// last look is kept). Says whether anything changed; an error when it couldn't be saved.
    pub fn remember(&mut self, heads: &[Head], lid_closed: bool) -> Result<bool, String> {
        self.refresh();
        if !self.saved.remember(heads, lid_closed) {
            return Ok(false);
        }
        self.save().map(|()| true)
    }

    /// Writes the layouts, keeping the file's comments and the way each unchanged layout is written. Refused while
    /// the file has a mistake in it, so it is never replaced by what the daemon happens to know.
    fn save(&mut self) -> Result<(), String> {
        if let Some(broken) = &self.broken {
            return Err(format!(
                "{broken}; it was left as it is and is saved again once fixed"
            ));
        }
        let old = std::fs::read_to_string(&self.path).unwrap_or_default();
        let text = render(&old, &self.saved)?;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        autark_common::files::write_atomically(&self.path, text.as_bytes())
            .map_err(|error| format!("{}: {error}", self.path.display()))?;
        self.seen = stamp(&self.path);
        Ok(())
    }
}

/// The text for `saved`, made from `old` where it can be: what comes before the first `[[layout]]` (comments, say)
/// stays at the top, and a layout that didn't change is written as it was, with its comments. New and changed
/// layouts are written fresh.
fn render(old: &str, saved: &Saved) -> Result<String, String> {
    let write = |saved: &Saved| toml::to_string(saved).map_err(|error| error.to_string());
    // The old file in pieces: the top, then one piece per `[[layout]]`, each with its outputs.
    let mut top = String::new();
    let mut pieces: Vec<String> = Vec::new();
    for line in old.split_inclusive('\n') {
        if line.trim() == "[[layout]]" {
            pieces.push(String::new());
        }
        pieces.last_mut().unwrap_or(&mut top).push_str(line);
    }
    // Each piece must be one whole layout, or the file is written fresh.
    let mut known: Vec<Option<(Layout, String)>> = Vec::new();
    for piece in pieces {
        match toml::from_str::<Saved>(&piece) {
            Ok(mut one) if one.layouts.len() == 1 => {
                known.push(Some((one.layouts.remove(0), piece)))
            }
            _ => return write(saved),
        }
    }
    let mut text = top;
    for layout in &saved.layouts {
        let kept = known
            .iter_mut()
            .find(|piece| piece.as_ref().is_some_and(|(old, _)| old == layout))
            .and_then(Option::take);
        let piece = match kept {
            Some((_, piece)) => piece,
            None => write(&Saved {
                layouts: vec![layout.clone()],
                ..Saved::default()
            })?,
        };
        if !text.is_empty() && !text.ends_with("\n\n") {
            if !text.ends_with('\n') {
                text.push('\n');
            }
            text.push('\n');
        }
        text.push_str(piece.trim_end());
        text.push('\n');
    }
    // Whatever went wrong in the piecing, the file must say exactly what is saved.
    match toml::from_str::<Saved>(&text) {
        Ok(back) if back == *saved => Ok(text),
        _ => write(saved),
    }
}

impl Saved {
    pub fn find(&self, key: &[String]) -> Option<&Layout> {
        self.layouts
            .iter()
            .find(|layout| sorted(&layout.monitors) == key)
    }

    /// How a monitor was last set on, in any layout, the latest first.
    pub fn last_known(&self, id: &str) -> Option<&Output> {
        self.layouts
            .iter()
            .rev()
            .flat_map(|layout| &layout.outputs)
            .find(|output| output.id == id && output.enabled)
    }

    /// Stores `heads` as the layout for their set, as the latest; says whether that changed anything.
    pub fn remember(&mut self, heads: &[Head], lid_closed: bool) -> bool {
        let key = key(heads, lid_closed);
        if key.is_empty() {
            return false;
        }
        let outputs: Vec<Output> = heads
            .iter()
            .filter(|head| key.contains(&head.id()))
            .map(current)
            .collect();
        let layout = Layout {
            monitors: key.clone(),
            outputs,
        };
        let stored = self
            .layouts
            .iter()
            .position(|stored| sorted(&stored.monitors) == key);
        if let Some(index) = stored
            && same(&self.layouts[index], &layout)
        {
            return false;
        }
        if let Some(index) = stored {
            self.layouts.remove(index);
        }
        self.layouts.push(layout);
        true
    }
}

fn sorted(ids: &[String]) -> Vec<String> {
    let mut ids = ids.to_vec();
    ids.sort();
    ids
}

/// The monitors that count: all connected, less the laptop panel while the lid is shut with another plugged in.
pub fn key(heads: &[Head], lid_closed: bool) -> Vec<String> {
    let docked = heads.iter().any(|head| !head.internal());
    sorted(
        &heads
            .iter()
            .filter(|head| !(lid_closed && docked && head.internal()))
            .map(Head::id)
            .collect::<Vec<_>>(),
    )
}

/// How a head is set now, as an output to store or apply.
pub fn current(head: &Head) -> Output {
    Output {
        id: head.id(),
        enabled: head.enabled,
        mode: head.mode.as_ref().filter(|_| head.enabled).map(Mode::text),
        position: (head.x, head.y),
        scale: head.scale,
        transform: head.transform.clone(),
    }
}

fn same(a: &Layout, b: &Layout) -> bool {
    let order = |layout: &Layout| {
        let mut outputs = layout.outputs.clone();
        outputs.sort_by(|x, y| x.id.cmp(&y.id));
        outputs
    };
    let (a, b) = (order(a), order(b));
    a.len() == b.len()
        && a.iter().zip(&b).all(|(x, y)| {
            x.id == y.id
                && x.enabled == y.enabled
                && (!x.enabled
                    || (x.mode == y.mode
                        && x.position == y.position
                        && (x.scale - y.scale).abs() < 0.001
                        && x.transform == y.transform))
        })
}

/// A head and the mode to give it, ready to apply; `None` turns it off.
#[derive(Clone, Debug, PartialEq)]
pub struct Setting {
    pub name: String,
    pub on: Option<(Mode, (i32, i32), f64, String)>,
}

/// Settings for `outputs`, matched to the heads by id or connector. Heads not mentioned stay as they are. A mode
/// the monitor lacks is refused when `strict`, or replaced by its preferred one.
pub fn settings(heads: &[Head], outputs: &[Output], strict: bool) -> Result<Vec<Setting>, String> {
    let mut settings = Vec::new();
    for head in heads {
        let Some(output) = outputs
            .iter()
            .find(|output| output.id == head.id() || output.id == head.name)
        else {
            settings.push(Setting {
                name: head.name.clone(),
                on: current_setting(head),
            });
            continue;
        };
        if !output.enabled {
            settings.push(Setting {
                name: head.name.clone(),
                on: None,
            });
            continue;
        }
        let wanted = match &output.mode {
            Some(text) => Some(Mode::parse(text).ok_or_else(|| {
                format!("{}: {text:?} isn't a mode like 2560x1600@60.00", head.name)
            })?),
            None => None,
        };
        let mode = match &wanted {
            Some(wanted) => {
                let found = head
                    .modes
                    .iter()
                    .filter(|mode| mode.matches(wanted))
                    .max_by_key(|mode| mode.refresh)
                    .cloned()
                    .map(|mode| Mode {
                        preferred: false,
                        ..mode
                    });
                if found.is_none() && strict {
                    return Err(format!(
                        "{} has no mode {}; `autark-displays list` shows its modes",
                        head.name,
                        output.mode.as_deref().unwrap_or_default()
                    ));
                }
                found
            }
            None => head.mode.clone().or_else(|| head.preferred()),
        }
        .or_else(|| head.preferred())
        .ok_or_else(|| format!("{} has no modes", head.name))?;
        if !(0.25..=8.0).contains(&output.scale) {
            return Err(format!(
                "{}: scale {} is out of range",
                head.name, output.scale
            ));
        }
        settings.push(Setting {
            name: head.name.clone(),
            on: Some((
                mode,
                output.position,
                output.scale,
                output.transform.clone(),
            )),
        });
    }
    if !settings.iter().any(|setting| setting.on.is_some()) {
        return Err("that would turn every monitor off".into());
    }
    Ok(settings)
}

fn current_setting(head: &Head) -> Option<(Mode, (i32, i32), f64, String)> {
    head.enabled
        .then(|| head.mode.clone())
        .flatten()
        .map(|mode| (mode, (head.x, head.y), head.scale, head.transform.clone()))
}

/// What the monitors should be for the set now connected: the stored layout, or every monitor on as it was
/// last set (or as it is), side by side in their current order. Heads outside the set (a shut laptop's panel)
/// are turned off.
pub fn plan(saved: &Saved, heads: &[Head], lid_closed: bool) -> Result<Vec<Setting>, String> {
    let key = key(heads, lid_closed);
    let outside = heads
        .iter()
        .filter(|head| !key.contains(&head.id()))
        .map(|head| Output {
            enabled: false,
            ..current(head)
        });
    if let Some(layout) = saved.find(&key) {
        let mut outputs = layout.outputs.clone();
        outputs.extend(outside.clone());
        if let Ok(settings) = settings(heads, &outputs, false) {
            return Ok(settings);
        }
    }
    let mut inside: Vec<&Head> = heads
        .iter()
        .filter(|head| key.contains(&head.id()))
        .collect();
    inside.sort_by_key(|head| (!head.enabled, head.x, head.y));
    let mut right = 0;
    let mut outputs: Vec<Output> = outside.collect();
    for head in inside {
        let Some((output, width)) = placed(saved, head, right) else {
            continue;
        };
        outputs.push(output);
        right += width;
    }
    settings(heads, &outputs, false)
}

/// A head that is to be on, as it was last set on (else as it is, else as its monitor prefers), with its left edge at `right`; and the
/// width it takes on the desktop. `None` when the monitor has no modes at all.
pub fn placed(saved: &Saved, head: &Head, right: i32) -> Option<(Output, i32)> {
    let known = saved.last_known(&head.id());
    let mode = known
        .and_then(|output| output.mode.as_deref())
        .and_then(Mode::parse)
        .filter(|mode| head.modes.iter().any(|offered| offered.matches(mode)));
    let mode = mode
        .or_else(|| head.enabled.then(|| head.mode.clone()).flatten())
        .or_else(|| head.preferred())?;
    let scale = known.map_or(if head.scale > 0.0 { head.scale } else { 1.0 }, |output| {
        output.scale
    });
    let transform = known.map_or_else(|| head.transform.clone(), |output| output.transform.clone());
    let width = head.logical_width(&mode, scale, &transform);
    Some((
        Output {
            id: head.id(),
            enabled: true,
            mode: Some(mode.text()),
            position: (right, 0),
            scale,
            transform,
        },
        width,
    ))
}

/// The heads as they'll be once `settings` are applied.
pub fn applied(heads: &[Head], settings: &[Setting]) -> Vec<Head> {
    let mut heads = heads.to_vec();
    for setting in settings {
        let Some(head) = heads.iter_mut().find(|head| head.name == setting.name) else {
            continue;
        };
        match &setting.on {
            None => (head.enabled, head.mode) = (false, None),
            Some((mode, (x, y), scale, transform)) => {
                (
                    head.enabled,
                    head.mode,
                    head.x,
                    head.y,
                    head.scale,
                    head.transform,
                ) = (true, Some(mode.clone()), *x, *y, *scale, transform.clone());
            }
        }
    }
    heads
}

/// Whether applying `settings` would change anything.
pub fn differs(heads: &[Head], settings: &[Setting]) -> bool {
    settings.iter().any(|setting| {
        let Some(head) = heads.iter().find(|head| head.name == setting.name) else {
            return true;
        };
        match (&setting.on, current_setting(head)) {
            (None, None) => false,
            (
                Some((mode, position, scale, transform)),
                Some((now_mode, now_position, now_scale, now_transform)),
            ) => {
                !now_mode.matches(mode)
                    || *position != now_position
                    || (scale - now_scale).abs() > 0.001
                    || *transform != now_transform
            }
            _ => true,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mode(width: i32, height: i32, hertz: i32, preferred: bool) -> Mode {
        Mode {
            width,
            height,
            refresh: hertz * 1000,
            preferred,
        }
    }

    fn laptop() -> Head {
        Head {
            name: "eDP-1".into(),
            make: "BOE".into(),
            model: "NE160QDM-NY1".into(),
            serial: "".into(),
            modes: vec![mode(2560, 1600, 165, true), mode(2560, 1600, 60, false)],
            enabled: true,
            mode: Some(mode(2560, 1600, 165, false)),
            scale: 1.5,
            transform: "normal".into(),
            ..Head::default()
        }
    }

    fn monitor() -> Head {
        Head {
            name: "DP-2".into(),
            make: "Dell Inc.".into(),
            model: "DELL U2723QE".into(),
            serial: "5KC0Y83".into(),
            modes: vec![mode(3840, 2160, 60, true), mode(1920, 1080, 60, false)],
            enabled: false,
            mode: None,
            scale: 1.0,
            transform: "normal".into(),
            ..Head::default()
        }
    }

    #[test]
    fn ids_modes_and_the_clamshell_key() {
        assert_eq!(laptop().id(), "BOE NE160QDM-NY1 (eDP-1)");
        assert_eq!(
            Head {
                name: "HEADLESS-1".into(),
                ..Head::default()
            }
            .id(),
            "HEADLESS-1"
        );
        assert_eq!(monitor().id(), "Dell Inc. DELL U2723QE 5KC0Y83");
        assert_eq!(
            Mode::parse("2560x1600@165.00"),
            Some(mode(2560, 1600, 165, false))
        );
        assert_eq!(Mode::parse("1920x1080").map(|mode| mode.refresh), Some(0));
        assert_eq!(mode(2560, 1600, 165, false).text(), "2560x1600@165.00");
        let heads = [laptop(), monitor()];
        assert_eq!(key(&heads, false).len(), 2);
        assert_eq!(key(&heads, true), vec![monitor().id()]);
        // Shut with nothing else plugged in: the panel still counts.
        assert_eq!(key(&[laptop()], true), vec![laptop().id()]);
    }

    #[test]
    fn twin_monitors_get_their_connector_in_the_id() {
        let mut heads = [
            monitor(),
            Head {
                name: "DP-3".into(),
                ..monitor()
            },
        ];
        mark_twins(&mut heads);
        assert_ne!(heads[0].id(), heads[1].id());
        assert_eq!(heads[1].id(), "Dell Inc. DELL U2723QE 5KC0Y83 (DP-3)");
        assert_eq!(key(&heads, false).len(), 2);
        let mut single = [monitor(), laptop()];
        mark_twins(&mut single);
        assert_eq!(single[0].id(), monitor().id());
    }

    #[test]
    fn a_new_set_turns_everything_on_with_newcomers_to_the_right() {
        let heads = [laptop(), monitor()];
        let plan = plan(&Saved::default(), &heads, false).unwrap();
        assert_eq!(plan[0].on.as_ref().map(|on| on.1), Some((0, 0)));
        // 2560 / 1.5 = 1707 logical pixels wide.
        assert_eq!(
            plan[1].on.as_ref().map(|on| (on.0.width, on.1)),
            Some((3840, (1707, 0)))
        );
        assert!(differs(&heads, &plan));
    }

    #[test]
    fn a_new_set_keeps_each_monitor_as_it_was_last_set() {
        // The laptop alone was set to 60 Hz at 2x; the compositor reset it on plugging in a monitor.
        let mut saved = Saved::default();
        let mut alone = laptop();
        alone.mode = Some(mode(2560, 1600, 60, false));
        alone.scale = 2.0;
        saved.remember(&[alone], false);
        let mut plugged = [laptop(), monitor()];
        plugged[0].scale = 1.0;
        let plan = plan(&saved, &plugged, false).unwrap();
        assert_eq!(
            plan[0].on.as_ref().map(|on| (on.0.refresh, on.2)),
            Some((60_000, 2.0))
        );
        // 2560 / 2 = 1280 logical pixels, so the monitor starts there.
        assert_eq!(plan[1].on.as_ref().map(|on| on.1), Some((1280, 0)));
    }

    #[test]
    fn closing_the_lid_turns_the_panel_off_and_opening_restores_it() {
        let mut docked = [laptop(), monitor()];
        docked[1].enabled = true;
        docked[1].mode = Some(mode(3840, 2160, 60, false));
        docked[1].x = 1707;
        let mut saved = Saved::default();
        assert!(saved.remember(&docked, false));
        assert!(
            !saved.remember(&docked, false),
            "remembering the same thing again changes nothing"
        );
        let shut = plan(&saved, &docked, true).unwrap();
        assert!(!differs(&applied(&docked, &shut), &shut));
        assert_eq!(shut[0].on, None);
        assert!(shut[1].on.is_some());
        // Lid shut: the panel is off, and the monitor alone is remembered as its own set.
        let mut clamshell = docked.clone();
        clamshell[0].enabled = false;
        clamshell[0].mode = None;
        assert!(saved.remember(&clamshell, true));
        assert_eq!(saved.layouts.len(), 2);
        // Lid open again: the two-monitor layout comes back.
        let open = plan(&saved, &clamshell, false).unwrap();
        assert_eq!(
            open[0].on.as_ref().map(|on| (on.0.refresh, on.2)),
            Some((165_000, 1.5))
        );
        assert!(differs(&clamshell, &open));
    }

    fn folder(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("autark-displays-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The laptop alone, at another scale than it starts at.
    fn rescaled(scale: f64) -> Head {
        let mut head = laptop();
        head.scale = scale;
        head
    }

    #[test]
    fn a_broken_file_is_never_saved_over_and_is_used_again_once_fixed() {
        let dir = folder("broken");
        let file = dir.join("displays.toml");
        let broken = "# mine\n[[layout]]\nmonitors = [\"a\"\n";
        std::fs::write(&file, broken).unwrap();

        let mut store = Store::at(file.clone());
        let why = store.broken.clone().expect("the mistake is seen");
        assert!(why.reason.starts_with("line "), "{why}");
        assert_eq!(store.saved, Saved::default());
        // The daemon carries on, but what it learns isn't written over the file.
        let error = store.remember(&[rescaled(2.0)], false).unwrap_err();
        assert!(error.contains("displays.toml"), "{error}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), broken);

        // Fixed by hand: read again, and saving works again.
        std::fs::write(&file, "# mine\n").unwrap();
        store.refresh();
        assert!(store.broken.is_none());
        assert!(store.remember(&[rescaled(1.5)], false).unwrap());
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("# mine\n\n[[layout]]\n"), "{text}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_hand_edit_made_while_running_and_its_comments_survive_a_save() {
        let dir = folder("hand-edit");
        let file = dir.join("displays.toml");
        let mut store = Store::at(file.clone());
        assert!(store.remember(&[rescaled(2.0)], false).unwrap());

        // By hand: a comment on top, one on the laptop's layout, and a layout for a set the daemon hasn't seen.
        let saved = std::fs::read_to_string(&file).unwrap();
        let edited = format!(
            "# arranged by hand\n{}# the desk\n\n[[layout]]\nmonitors = [\"Dell U2723QE\"]\n\n[[layout.output]]\nid = \"Dell U2723QE\"\nscale = 1.25 # sharp enough\n",
            saved.replacen("scale = 2.0", "scale = 2.0 # big text", 1)
        );
        std::fs::write(&file, &edited).unwrap();

        // The daemon learns another set: the monitor plugged in.
        let mut monitor = laptop();
        monitor.name = "DP-1".into();
        monitor.make = "Dell".into();
        assert!(store.remember(&[rescaled(2.0), monitor], false).unwrap());
        let text = std::fs::read_to_string(&file).unwrap();
        for kept in [
            "# arranged by hand\n",
            "scale = 2.0 # big text\n",
            "# the desk\n",
            "scale = 1.25 # sharp enough\n",
        ] {
            assert!(text.contains(kept), "{kept:?} lost:\n{text}");
        }
        let back: Saved = toml::from_str(&text).unwrap();
        assert_eq!(back.layouts.len(), 3, "{text}");
        assert_eq!(back, store.saved);

        // Changing the laptop's layout rewrites that one; the others are as they were.
        assert!(store.remember(&[rescaled(1.0)], false).unwrap());
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with("# arranged by hand\n"), "{text}");
        assert!(!text.contains("# big text"), "{text}");
        assert!(text.contains("scale = 1.25 # sharp enough\n"), "{text}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_battery_option_survives_the_daemon_saving() {
        let dir = folder("battery-option");
        let file = dir.join("displays.toml");
        std::fs::write(&file, "battery_60hz = true # saves power\n").unwrap();
        let mut store = Store::at(file.clone());
        assert!(store.saved.battery_60hz);
        for scale in [2.0, 1.0] {
            assert!(store.remember(&[rescaled(scale)], false).unwrap());
            let text = std::fs::read_to_string(&file).unwrap();
            assert!(
                text.starts_with("battery_60hz = true # saves power\n"),
                "{text}"
            );
        }
        // Also when the file has to be written afresh.
        std::fs::remove_file(&file).unwrap();
        assert!(store.remember(&[rescaled(1.5)], false).unwrap());
        assert!(Store::at(file).saved.battery_60hz);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn stored_layouts_come_back_and_bad_ones_are_refused() {
        let heads = [laptop()];
        let mut saved = Saved::default();
        let mut changed = laptop();
        changed.mode = Some(mode(2560, 1600, 60, false));
        changed.scale = 2.0;
        saved.remember(&[changed], false);
        let text = toml::to_string(&saved).unwrap();
        assert_eq!(toml::from_str::<Saved>(&text).unwrap(), saved);
        let plan = plan(&saved, &heads, false).unwrap();
        assert_eq!(
            plan[0].on.as_ref().map(|on| (on.0.refresh, on.2)),
            Some((60_000, 2.0))
        );
        let off = Output {
            id: laptop().id(),
            enabled: false,
            mode: None,
            position: (0, 0),
            scale: 1.0,
            transform: "normal".into(),
        };
        assert!(settings(&heads, &[off], true).is_err());
        let bad = Output {
            id: "eDP-1".into(),
            enabled: true,
            mode: Some("big".into()),
            position: (0, 0),
            scale: 1.0,
            transform: "normal".into(),
        };
        assert!(settings(&heads, &[bad], true).is_err());
        let missing = Output {
            id: "eDP-1".into(),
            enabled: true,
            mode: Some("1024x768".into()),
            position: (0, 0),
            scale: 1.0,
            transform: "normal".into(),
        };
        assert!(settings(&heads, std::slice::from_ref(&missing), true).is_err());
        assert!(settings(&heads, &[missing], false).is_ok());
    }
}
