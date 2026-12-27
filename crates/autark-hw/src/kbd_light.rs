//! The keyboard's four-zone light on MSI's "MysticLight MS-1565" controller (USB 1462:1601), which no kernel driver
//! offers: two 64-byte HID feature reports through hidraw, one naming the zones and one saying what they do.
//!
//! The byte layout was learnt from OpenRGB (GPL-2.0-or-later), and the code here was written from the layout, none
//! copied from it:
//!   https://gitlab.com/CalcProgrammer1/OpenRGB/-/tree/master/Controllers/MSIKeyboardController/MSIKeyboard1565Controller
//! OpenRGB marks this device as saving what it is sent by itself.

use std::ffi::{c_int, c_ulong};
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

/// The controller's USB ids.
pub const VENDOR: u16 = 0x1462;
pub const PRODUCT: u16 = 0x1601;

/// Every report is this long, its report number (2) first.
pub const REPORT_LEN: usize = 64;
pub type Report = [u8; REPORT_LEN];

/// The zones, one bit each, left to right.
pub const ALL_ZONES: u8 = 0x0f;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgb(pub u8, pub u8, pub u8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Off,
    Static,
    Breathing,
    ColorCycle,
    Wave,
}

/// Which way a wave travels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
}

/// Everything the light is set to: what the window shows and the file remembers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setting {
    pub effect: Effect,
    /// The colour of each zone, left to right, for the static and breathing effects.
    pub zones: [Rgb; 4],
    /// 0 to 100, for the effects that move.
    pub speed: u8,
    /// 0 to 100.
    pub brightness: u8,
    /// For the wave.
    pub direction: Direction,
}

impl Default for Setting {
    fn default() -> Self {
        Self {
            effect: Effect::Static,
            zones: [Rgb(255, 255, 255); 4],
            speed: 50,
            brightness: 100,
            direction: Direction::Right,
        }
    }
}

/// What a colour cycle and a wave run through.
pub const RAINBOW: [Rgb; 6] = [
    Rgb(255, 0, 0),
    Rgb(255, 255, 0),
    Rgb(0, 255, 0),
    Rgb(0, 255, 255),
    Rgb(0, 0, 255),
    Rgb(255, 0, 255),
];

/// Whatever takes the reports: the keyboard, or a stand-in for it in a test.
pub trait Device {
    fn send_feature(&mut self, report: &Report) -> io::Result<()>;
}

impl<D: Device> Device for &mut D {
    fn send_feature(&mut self, report: &Report) -> io::Result<()> {
        (**self).send_feature(report)
    }
}

/// Sets the keyboard to `setting`.
pub fn apply(device: &mut impl Device, setting: &Setting) -> io::Result<()> {
    let Setting {
        effect,
        zones,
        speed,
        brightness,
        direction,
    } = *setting;
    let mut send = |mask: u8, colors: &[Rgb]| {
        device.send_feature(&select_report(mask))?;
        device.send_feature(&effect_report(effect, colors, speed, brightness, direction))
    };
    match effect {
        Effect::Off => send(ALL_ZONES, &[Rgb::default()]),
        Effect::ColorCycle | Effect::Wave => send(ALL_ZONES, &RAINBOW),
        Effect::Static | Effect::Breathing if zones.iter().all(|zone| *zone == zones[0]) => {
            send(ALL_ZONES, &zones[..1])
        }
        Effect::Static | Effect::Breathing => zones
            .iter()
            .enumerate()
            .try_for_each(|(at, color)| send(1 << at, std::slice::from_ref(color))),
    }
}

/// The cycle's length at the slowest and the fastest speed, in hundredths of a second.
const SLOWEST: u16 = 1200;
const FASTEST: u16 = 300;

/// The most colours one report's ten keyframes take, one being kept to close the cycle.
const MOST_COLORS: usize = 9;

/// Names the zones the next effect report is for.
pub fn select_report(zones: u8) -> Report {
    let mut report = [0; REPORT_LEN];
    report[..3].copy_from_slice(&[2, 1, zones]);
    report
}

/// What the selected zones do: `effect`, a cycle through `colors` whose length `speed` (0 to 100) sets, the colours
/// dimmed to `brightness` (0 to 100) and, for a wave, the way it travels.
pub fn effect_report(
    effect: Effect,
    colors: &[Rgb],
    speed: u8,
    brightness: u8,
    direction: Direction,
) -> Report {
    let mode = match effect {
        Effect::Off => 0,
        Effect::Static => 1,
        Effect::Breathing => 2,
        Effect::ColorCycle => 3,
        Effect::Wave => 4,
    };
    let shorter = u32::from(SLOWEST - FASTEST) * u32::from(speed.min(100)) / 100;
    let cycle = SLOWEST - shorter as u16;
    let [low, high] = cycle.to_le_bytes();
    let way = match direction {
        Direction::Left => 0,
        Direction::Right => 1,
    };
    let mut report = [0; REPORT_LEN];
    report[..10].copy_from_slice(&[2, 2, mode, low, high, 0, 0, 0x0f, 0x01, way]);

    // Keyframes of time (percent of the cycle), red, green, blue: the colours evenly spread, then the first again.
    let colors = &colors[..colors.len().min(MOST_COLORS)];
    let dim = |part: u8| (u16::from(part) * u16::from(brightness.min(100)) / 100) as u8;
    let frames = colors
        .iter()
        .enumerate()
        .map(|(at, color)| ((at * 100 / colors.len()) as u8, color))
        .chain(colors.first().map(|first| (100, first)));
    for (frame, (time, color)) in report[10..].as_chunks_mut::<4>().0.iter_mut().zip(frames) {
        *frame = [time, dim(color.0), dim(color.1), dim(color.2)];
    }
    report
}

impl Effect {
    pub const ALL: [Effect; 5] = [
        Effect::Off,
        Effect::Static,
        Effect::Breathing,
        Effect::ColorCycle,
        Effect::Wave,
    ];

    /// Its name in the file and on its button.
    pub fn name(self) -> &'static str {
        match self {
            Effect::Off => "off",
            Effect::Static => "static",
            Effect::Breathing => "breathing",
            Effect::ColorCycle => "colour-cycle",
            Effect::Wave => "wave",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|effect| effect.name() == name)
    }

    /// Whether it shows the zones' own colours.
    pub fn uses_zones(self) -> bool {
        matches!(self, Effect::Static | Effect::Breathing)
    }

    /// Whether it moves, so has a speed.
    pub fn uses_speed(self) -> bool {
        matches!(self, Effect::Breathing | Effect::ColorCycle | Effect::Wave)
    }

    /// Whether it lights anything, so has a brightness.
    pub fn uses_brightness(self) -> bool {
        self != Effect::Off
    }
}

impl Direction {
    pub const ALL: [Direction; 2] = [Direction::Left, Direction::Right];

    pub fn name(self) -> &'static str {
        match self {
            Direction::Left => "left",
            Direction::Right => "right",
        }
    }

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|direction| direction.name() == name)
    }
}

impl Rgb {
    /// `#rrggbb`, as the file writes it.
    pub fn hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }

    pub fn from_hex(text: &str) -> Option<Self> {
        let digits = text.strip_prefix('#')?;
        if digits.len() != 6 || !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let [_, red, green, blue] = u32::from_str_radix(digits, 16).ok()?.to_be_bytes();
        Some(Rgb(red, green, blue))
    }
}

/// The choice a saved file holds, if it holds one: it must name an effect; anything else it gets wrong or leaves out
/// keeps its default. The file is TOML, read line by line as only this program writes it.
pub fn from_text(text: &str) -> Option<Setting> {
    let mut setting = Setting::default();
    let mut effect = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let word = value.trim_matches('"');
        let percent = || {
            value
                .parse::<u32>()
                .ok()
                .map(|number| number.min(100) as u8)
        };
        match key.trim() {
            "effect" => effect = Effect::named(word),
            "direction" => setting.direction = Direction::named(word).unwrap_or(setting.direction),
            "speed" => setting.speed = percent().unwrap_or(setting.speed),
            "brightness" => setting.brightness = percent().unwrap_or(setting.brightness),
            "zones" => {
                let colors = value.trim_matches(['[', ']']).split(',');
                for (zone, color) in setting.zones.iter_mut().zip(colors) {
                    *zone = Rgb::from_hex(color.trim().trim_matches('"')).unwrap_or(*zone);
                }
            }
            _ => {}
        }
    }
    setting.effect = effect?;
    Some(setting)
}

pub fn load(file: &Path) -> Option<Setting> {
    from_text(&fs::read_to_string(file).ok()?)
}

pub fn save(file: &Path, setting: &Setting) -> io::Result<()> {
    let zones = setting
        .zones
        .map(|zone| format!("\"{}\"", zone.hex()))
        .join(", ");
    let text = format!(
        "# The keyboard light as Hardware last set it.\neffect = \"{}\"\ndirection = \"{}\"\nspeed = {}\nbrightness = {}\nzones = [{zones}]\n",
        setting.effect.name(),
        setting.direction.name(),
        setting.speed,
        setting.brightness,
    );
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    autark_common::files::write_atomically(file, text.as_bytes())
}

/// The keyboard's hidraw node, if the controller is in this machine: `sys` is `/sys`, `dev` is `/dev`.
pub fn find(sys: &Path, dev: &Path) -> Option<PathBuf> {
    // HID_ID is bus:vendor:product, and bus 3 is USB.
    let wanted = format!("HID_ID=0003:{VENDOR:08X}:{PRODUCT:08X}");
    fs::read_dir(sys.join("class/hidraw"))
        .ok()?
        .flatten()
        .filter(|node| {
            fs::read_to_string(node.path().join("device/uevent"))
                .is_ok_and(|uevent| uevent.lines().any(|line| line == wanted))
        })
        .map(|node| dev.join(node.file_name()))
        .next()
}

/// Where the choice is remembered: `~/.config/autark/keyboard-light.toml`.
pub fn config_path() -> Option<PathBuf> {
    autark_common::config::paths("keyboard-light")
        .into_iter()
        .next()
}

/// Sends the choice saved in `file` again, if there is one and the keyboard is here; `open` opens its node.
pub fn restore<D: Device>(
    file: &Path,
    sys: &Path,
    dev: &Path,
    open: impl FnOnce(&Path) -> io::Result<D>,
) -> io::Result<()> {
    let (Some(setting), Some(node)) = (load(file), find(sys, dev)) else {
        return Ok(());
    };
    apply(&mut open(&node)?, &setting)
}

/// `HIDIOCSFEATURE(64)`: read and write (3), the report's length, hidraw's letter and the request's number.
const SET_FEATURE: c_ulong =
    (3 << 30) | ((REPORT_LEN as c_ulong) << 16) | ((b'H' as c_ulong) << 8) | 0x06;

unsafe extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
}

/// `HIDIOCGRAWINFO`: read (2), the size of `RawInfo`, hidraw's letter and the request's number.
const RAW_INFO: c_ulong =
    (2 << 30) | ((size_of::<RawInfo>() as c_ulong) << 16) | ((b'H' as c_ulong) << 8) | 0x03;

/// linux/hidraw.h's `struct hidraw_devinfo`.
#[repr(C)]
#[derive(Default)]
struct RawInfo {
    bus: u32,
    vendor: i16,
    product: i16,
}

/// Whether a node that says this about itself is the keyboard's controller: bus 3 is USB, and the ids are unsigned
/// numbers the kernel hands out as signed ones.
fn is_keyboard(bus: u32, vendor: i16, product: i16) -> bool {
    bus == 3 && vendor as u16 == VENDOR && product as u16 == PRODUCT
}

/// The keyboard itself, through its hidraw node.
pub struct Hidraw(fs::File);

impl Hidraw {
    /// Opens `node` and asks it who it is: hidraw numbers move as devices come and go, and these reports must reach
    /// nothing else.
    pub fn open(node: &Path) -> io::Result<Self> {
        let file = fs::OpenOptions::new().read(true).write(true).open(node)?;
        let mut info = RawInfo::default();
        // SAFETY: the request writes one `RawInfo`, whose size is in its number, to the pointer given.
        if unsafe { ioctl(file.as_raw_fd(), RAW_INFO, &raw mut info) } < 0 {
            return Err(io::Error::last_os_error());
        }
        if !is_keyboard(info.bus, info.vendor, info.product) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "that device is not the keyboard’s controller",
            ));
        }
        Ok(Self(file))
    }
}

impl Device for Hidraw {
    fn send_feature(&mut self, report: &Report) -> io::Result<()> {
        // SAFETY: the request reads the REPORT_LEN bytes its number names, which is what `report` holds.
        let sent = unsafe { ioctl(self.0.as_raw_fd(), SET_FEATURE, report.as_ptr()) };
        if sent < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Rgb = Rgb(255, 0, 0);
    const GREEN: Rgb = Rgb(0, 255, 0);

    /// A whole report from its leading bytes; the rest is zero.
    fn report(start: &[u8]) -> Report {
        let mut report = [0; REPORT_LEN];
        report[..start.len()].copy_from_slice(start);
        report
    }

    #[test]
    fn zones_are_picked_by_one_bit_each() {
        assert_eq!(select_report(0b0001), report(&[2, 1, 1]));
        assert_eq!(select_report(0b1000), report(&[2, 1, 8]));
        assert_eq!(select_report(ALL_ZONES), report(&[2, 1, 15]));
    }

    #[test]
    fn a_static_colour_is_held_from_the_start_of_the_cycle_to_its_end() {
        // Report 2, packet 2, mode 1, a cycle of 750 hundredths of a second (low byte first), two fixed bytes, the
        // wave's direction, then keyframes of time, red, green, blue.
        assert_eq!(
            effect_report(Effect::Static, &[Rgb(10, 20, 30)], 50, 100, Direction::Left),
            report(&[
                2, 2, 1, 0xee, 0x02, 0, 0, 0x0f, 0x01, 0, 0, 10, 20, 30, 100, 10, 20, 30
            ])
        );
    }

    #[test]
    fn each_effect_has_its_number_and_speed_shortens_the_cycle() {
        let start = |effect, speed| {
            let sent = effect_report(effect, &[RED], speed, 100, Direction::Left);
            (sent[2], u16::from_le_bytes([sent[3], sent[4]]))
        };
        assert_eq!(start(Effect::Off, 0), (0, 1200));
        assert_eq!(start(Effect::Static, 100), (1, 300));
        assert_eq!(start(Effect::Breathing, 50), (2, 750));
        assert_eq!(start(Effect::ColorCycle, 10), (3, 1110));
        assert_eq!(start(Effect::Wave, 200), (4, 300), "speed stops at 100");
    }

    #[test]
    fn a_wave_says_which_way_it_travels() {
        let way = |direction| effect_report(Effect::Wave, &[RED], 50, 100, direction)[9];
        assert_eq!((way(Direction::Left), way(Direction::Right)), (0, 1));
    }

    #[test]
    fn several_colours_are_spread_over_the_cycle_and_end_where_they_began() {
        let sent = effect_report(Effect::ColorCycle, &[RED, GREEN], 0, 100, Direction::Left);
        assert_eq!(sent[10..22], [0, 255, 0, 0, 50, 0, 255, 0, 100, 255, 0, 0]);
        assert_eq!(sent[22..], [0; 42]);
    }

    #[test]
    fn brightness_dims_the_colours_themselves() {
        let sent = effect_report(Effect::Static, &[Rgb(200, 101, 0)], 0, 50, Direction::Left);
        assert_eq!(sent[11..14], [100, 50, 0]);
        let full = effect_report(Effect::Static, &[Rgb(200, 101, 0)], 0, 250, Direction::Left);
        assert_eq!(full[11..14], [200, 101, 0], "brightness stops at 100");
    }

    #[test]
    fn colours_beyond_what_a_report_holds_are_left_out() {
        let sent = effect_report(Effect::ColorCycle, &[RED; 20], 0, 100, Direction::Left);
        // Nine colours and the one that closes the cycle: ten keyframes, then padding.
        assert_eq!(sent[46..50], [100, 255, 0, 0]);
        assert_eq!(sent[50..], [0; 14]);
    }

    /// The keyboard stood in for: it keeps what it was sent.
    #[derive(Default)]
    struct Fake {
        sent: Vec<Report>,
        refuses: bool,
    }

    impl Device for Fake {
        fn send_feature(&mut self, report: &Report) -> io::Result<()> {
            if self.refuses {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            self.sent.push(*report);
            Ok(())
        }
    }

    /// Each pair of reports a setting sends: the zones named, then the mode and the first colour.
    fn pairs(setting: &Setting) -> Vec<(u8, u8, [u8; 3])> {
        let mut fake = Fake::default();
        apply(&mut fake, setting).unwrap();
        fake.sent
            .chunks(2)
            .map(|pair| {
                let [select, effect] = pair else {
                    panic!("reports come in pairs")
                };
                assert_eq!(select[..2], [2, 1]);
                assert_eq!(effect[..2], [2, 2]);
                (select[2], effect[2], [effect[11], effect[12], effect[13]])
            })
            .collect()
    }

    fn four(effect: Effect) -> Setting {
        Setting {
            effect,
            zones: [RED, GREEN, Rgb(0, 0, 255), Rgb(9, 9, 9)],
            ..Setting::default()
        }
    }

    #[test]
    fn each_zone_of_its_own_colour_is_sent_by_itself_left_to_right() {
        for (effect, mode) in [(Effect::Static, 1), (Effect::Breathing, 2)] {
            assert_eq!(
                pairs(&four(effect)),
                [
                    (1, mode, [255, 0, 0]),
                    (2, mode, [0, 255, 0]),
                    (4, mode, [0, 0, 255]),
                    (8, mode, [9, 9, 9])
                ]
            );
        }
    }

    #[test]
    fn one_colour_everywhere_is_sent_once_to_all_the_zones() {
        let setting = Setting {
            effect: Effect::Static,
            zones: [GREEN; 4],
            ..Setting::default()
        };
        assert_eq!(pairs(&setting), [(15, 1, [0, 255, 0])]);
    }

    #[test]
    fn off_cycle_and_wave_are_the_whole_keyboard_s_whatever_the_zones_hold() {
        assert_eq!(pairs(&four(Effect::Off)), [(15, 0, [0, 0, 0])]);
        for effect in [Effect::ColorCycle, Effect::Wave] {
            let mut fake = Fake::default();
            apply(&mut fake, &four(effect)).unwrap();
            assert_eq!(fake.sent.len(), 2);
            assert_eq!(fake.sent[0], select_report(ALL_ZONES));
            let setting = four(effect);
            assert_eq!(
                fake.sent[1],
                effect_report(
                    effect,
                    &RAINBOW,
                    setting.speed,
                    setting.brightness,
                    setting.direction
                )
            );
        }
    }

    #[test]
    fn a_keyboard_that_refuses_a_report_is_said_so() {
        let mut fake = Fake {
            refuses: true,
            ..Fake::default()
        };
        let error = apply(&mut fake, &Setting::default()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("autark-hw-kbd-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn a_wave() -> Setting {
        Setting {
            effect: Effect::Wave,
            zones: [RED, GREEN, Rgb(1, 2, 3), Rgb(250, 128, 0)],
            speed: 80,
            brightness: 35,
            direction: Direction::Left,
        }
    }

    #[test]
    fn the_last_choice_is_kept_in_a_file_that_reads_back_the_same() {
        let dir = folder("save");
        let file = dir.join("not-there-yet/keyboard-light.toml");
        assert_eq!(load(&file), None);
        save(&file, &a_wave()).unwrap();
        assert_eq!(load(&file), Some(a_wave()));
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("effect = \"wave\"\n"), "{text}");
        assert!(
            text.contains("zones = [\"#ff0000\", \"#00ff00\", \"#010203\", \"#fa8000\"]\n"),
            "{text}"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn every_effect_and_direction_reads_back() {
        for effect in [
            Effect::Off,
            Effect::Static,
            Effect::Breathing,
            Effect::ColorCycle,
            Effect::Wave,
        ] {
            assert_eq!(Effect::named(effect.name()), Some(effect));
        }
        for direction in [Direction::Left, Direction::Right] {
            assert_eq!(Direction::named(direction.name()), Some(direction));
        }
    }

    #[test]
    fn each_effect_has_a_use_for_only_some_of_a_setting() {
        // Zones' colours, speed, brightness.
        let uses = Effect::ALL.map(|effect| {
            (
                effect.uses_zones(),
                effect.uses_speed(),
                effect.uses_brightness(),
            )
        });
        assert_eq!(
            uses,
            [
                (false, false, false),
                (true, false, true),
                (true, true, true),
                (false, true, true),
                (false, true, true),
            ]
        );
    }

    #[test]
    fn a_line_that_makes_no_sense_leaves_its_default() {
        assert_eq!(
            from_text(
                "# mine\neffect = \"breathing\"\nspeed = fast\nbrightness = 900\nzones = [\"#ff00\", \"#00ff00\", \"#zz0000\"]\n"
            ),
            Some(Setting {
                effect: Effect::Breathing,
                brightness: 100,
                zones: [
                    Rgb(255, 255, 255),
                    GREEN,
                    Rgb(255, 255, 255),
                    Rgb(255, 255, 255)
                ],
                ..Setting::default()
            })
        );
    }

    #[test]
    fn a_file_with_no_effect_is_no_choice_at_all() {
        assert_eq!(from_text(""), None);
        assert_eq!(from_text("effect = \"sparkle\"\nspeed = 3\n"), None);
    }

    fn hidraw(sys: &Path, node: &str, id: &str) {
        let device = sys.join("class/hidraw").join(node).join("device");
        fs::create_dir_all(&device).unwrap();
        fs::write(
            device.join("uevent"),
            format!("DRIVER=hid-generic\nHID_ID={id}\nHID_NAME=something\n"),
        )
        .unwrap();
    }

    #[test]
    fn only_the_keyboard_s_controller_is_picked_among_the_hidraw_nodes() {
        let sys = folder("find");
        let dev = Path::new("/somewhere");
        assert_eq!(find(&sys, dev), None);
        hidraw(&sys, "hidraw0", "0003:0000046D:0000C52B");
        // Another of MSI's devices, and this one's numbers on another bus, are not it.
        hidraw(&sys, "hidraw1", "0003:00001462:00007D25");
        hidraw(&sys, "hidraw2", "0005:00001462:00001601");
        assert_eq!(find(&sys, dev), None);
        hidraw(&sys, "hidraw3", "0003:00001462:00001601");
        assert_eq!(find(&sys, dev), Some(PathBuf::from("/somewhere/hidraw3")));
        fs::remove_dir_all(&sys).unwrap();
    }

    #[test]
    fn a_saved_choice_is_sent_again_to_the_keyboard_that_is_there() {
        let dir = folder("restore");
        let (file, sys, dev) = (
            dir.join("keyboard-light.toml"),
            dir.join("sys"),
            dir.join("dev"),
        );
        let mut fake = Fake::default();
        let opened = std::cell::RefCell::new(Vec::new());
        let run = |fake: &mut Fake| {
            restore(&file, &sys, &dev, |node| {
                opened.borrow_mut().push(node.to_owned());
                Ok(fake)
            })
            .unwrap();
        };
        // No keyboard and no choice; then a keyboard with no choice: it isn't even opened.
        run(&mut fake);
        hidraw(&sys, "hidraw3", "0003:00001462:00001601");
        run(&mut fake);
        assert!(opened.borrow().is_empty());

        save(&file, &a_wave()).unwrap();
        run(&mut fake);
        assert_eq!(*opened.borrow(), [dev.join("hidraw3")]);
        let mut expected = Fake::default();
        apply(&mut expected, &a_wave()).unwrap();
        assert_eq!(fake.sent, expected.sent);

        // A choice saved on a machine that has no such keyboard goes nowhere.
        fs::remove_dir_all(&sys).unwrap();
        run(&mut fake);
        assert_eq!(opened.borrow().len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_the_keyboard_s_own_node_is_taken() {
        // HIDIOCGRAWINFO, from linux/hidraw.h.
        assert_eq!(RAW_INFO, 0x8008_4803);
        assert!(is_keyboard(3, 0x1462, 0x1601));
        assert!(!is_keyboard(3, 0x046d, 0x1601), "another vendor");
        assert!(!is_keyboard(3, 0x1462, 0x7d25), "another product");
        assert!(!is_keyboard(5, 0x1462, 0x1601), "another bus");
    }

    #[test]
    fn the_reports_go_out_as_hidraw_s_set_feature_request() {
        // HIDIOCSFEATURE(64), from linux/hidraw.h.
        assert_eq!(SET_FEATURE, 0xc040_4806);
        // A plain file is no hidraw node: it can't say what it is, so it isn't opened.
        let dir = folder("plain");
        let node = dir.join("hidraw0");
        fs::write(&node, "").unwrap();
        let error = Hidraw::open(&node).map(drop).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(25), "ENOTTY: {error}");
        // And were one opened regardless, the kernel would refuse the report, and that is said.
        let mut unchecked = Hidraw(fs::OpenOptions::new().write(true).open(&node).unwrap());
        let error = unchecked
            .send_feature(&select_report(ALL_ZONES))
            .unwrap_err();
        assert_eq!(error.raw_os_error(), Some(25), "ENOTTY: {error}");
        assert_eq!(fs::read(&node).unwrap(), b"");
        fs::remove_dir_all(&dir).unwrap();
    }
}
