//! The controls and gauges a laptop offers through the kernel's standard interfaces: backlights and LEDs, the
//! battery, fans and temperatures, radios and the platform power profile. A laptop that has them in the standard
//! places is handled with no knowledge of its make; what it keeps somewhere of its own is a vendor profile's job.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slider {
    pub label: String,
    /// `backlight` or `leds`, the subsystems logind sets for the active user without root.
    pub subsystem: &'static str,
    pub name: String,
    pub value: u32,
    pub max: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reading {
    pub label: String,
    pub value: String,
}

/// The lowest charge limit offered: the root helper takes 20 to 100 (below a fifth a battery is no use).
pub const LIMIT_MIN: u32 = 20;

/// Where a charge limit of `percent` sits on a slider from the lowest limit to full, 0 to 1. A reading outside the
/// driver's range is held to it, so the slider and the number beside it agree.
pub fn limit_position(percent: u32) -> f64 {
    f64::from(percent.clamp(LIMIT_MIN, 100) - LIMIT_MIN) / f64::from(100 - LIMIT_MIN)
}

/// The charge limit, in percent, at `position` (0 to 1) on that slider: always one the driver takes.
pub fn limit_at(position: f64) -> u32 {
    let span = f64::from(100 - LIMIT_MIN);
    (LIMIT_MIN + (position.clamp(0.0, 1.0) * span).round() as u32).clamp(LIMIT_MIN, 100)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limit {
    pub percent: u8,
    pub path: PathBuf,
    /// Whether this user may change it; most often only root may.
    pub writable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Battery {
    pub name: String,
    pub percent: u8,
    pub status: String,
    pub cycles: Option<u32>,
    /// What it holds now against what it held new, as a percentage.
    pub health: Option<u8>,
    pub limit: Option<Limit>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Radio {
    pub index: u32,
    pub kind: String,
    pub name: String,
    pub soft_blocked: bool,
    pub hard_blocked: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub current: String,
    pub choices: Vec<String>,
    pub path: PathBuf,
    pub writable: bool,
}

/// One of the laptop controller's own modes (fan mode, performance mode, cooler boost), as the msi-ec driver offers it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mode {
    pub label: &'static str,
    pub note: &'static str,
    pub current: String,
    pub choices: Vec<String>,
    pub path: PathBuf,
    pub writable: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Controls {
    pub vendor: String,
    pub product: String,
    pub brightness: Vec<Slider>,
    pub lights: Vec<Slider>,
    pub batteries: Vec<Battery>,
    pub fans: Vec<Reading>,
    pub temperatures: Vec<Reading>,
    pub radios: Vec<Radio>,
    pub profile: Option<Profile>,
    pub modes: Vec<Mode>,
}

fn text(path: &Path) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|text| text.trim().to_owned())
}

fn number<T: std::str::FromStr>(path: &Path) -> Option<T> {
    text(path)?.parse().ok()
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .collect();
    paths.sort();
    paths
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Whether this user can write `path`.
pub fn writable(path: &Path) -> bool {
    fs::OpenOptions::new().write(true).open(path).is_ok()
}

/// The LEDs worth offering: a keyboard's backlight, in whatever way the driver names it. Caps Lock and the like are
/// indicators, and a Wi-Fi LED is the radio's.
fn is_light(name: &str) -> bool {
    let name = name.to_lowercase();
    (name.contains("kbd") || name.contains("keyboard") || name.contains("backlight"))
        && !name.contains("capslock")
        && !name.contains("numlock")
        && !name.contains("scrolllock")
}

fn label_for_light(name: &str) -> String {
    if name.to_lowercase().contains("kbd") || name.to_lowercase().contains("keyboard") {
        "Keyboard backlight".to_owned()
    } else {
        name.to_owned()
    }
}

/// What it's like to measure `microdegrees`-style hwmon temperatures: thousandths of a degree.
fn degrees(path: &Path) -> Option<String> {
    number::<i64>(path).map(|milli| format!("{:.0} °C", milli as f64 / 1000.0))
}

/// Whether the device at `device` (its udev path) has an iPhone's fast-charging supply set to fast.
pub fn fast_charging(sys: &Path, device: &str) -> bool {
    entries(&sys.join(device.trim_start_matches('/')).join("power_supply"))
        .iter()
        .any(|supply| {
            file_name(supply).starts_with("apple_mfi_fastcharge")
                && text(&supply.join("charge_type")).as_deref() == Some("Fast")
        })
}

pub fn detect(sys: &Path) -> Controls {
    let mut controls = Controls::default();
    let dmi = sys.join("class/dmi/id");
    controls.vendor = text(&dmi.join("sys_vendor")).unwrap_or_default();
    controls.product = text(&dmi.join("product_name")).unwrap_or_default();

    for path in entries(&sys.join("class/backlight")) {
        if let (Some(value), Some(max)) = (
            number(&path.join("brightness")),
            number::<u32>(&path.join("max_brightness")),
        ) && max > 0
        {
            controls.brightness.push(Slider {
                label: "Screen brightness".to_owned(),
                subsystem: "backlight",
                name: file_name(&path),
                value,
                max,
            });
        }
    }
    for path in entries(&sys.join("class/leds")) {
        let name = file_name(&path);
        if is_light(&name)
            && let (Some(value), Some(max)) = (
                number(&path.join("brightness")),
                number::<u32>(&path.join("max_brightness")),
            )
            && max > 0
        {
            controls.lights.push(Slider {
                label: label_for_light(&name),
                subsystem: "leds",
                name,
                value,
                max,
            });
        }
    }

    for path in entries(&sys.join("class/power_supply")) {
        if text(&path.join("type")).as_deref() != Some("Battery") {
            continue;
        }
        let Some(percent) = number::<u8>(&path.join("capacity")) else {
            continue;
        };
        let health = [
            ("energy_full", "energy_full_design"),
            ("charge_full", "charge_full_design"),
        ]
        .iter()
        .find_map(|(now, new)| {
            Some((
                number::<f64>(&path.join(now))?,
                number::<f64>(&path.join(new))?,
            ))
        })
        .filter(|(_, new)| *new > 0.0)
        .map(|(now, new)| (now / new * 100.0).round().min(100.0) as u8);
        let limit_path = path.join("charge_control_end_threshold");
        let limit = number::<u8>(&limit_path).map(|percent| Limit {
            // The helper takes 20 to 100. The driver reads 0 while the firmware has no limit set (the battery is charging to
            // full), which is no limit, not a limit of nothing.
            percent: if percent == 0 { 100 } else { percent },
            writable: writable(&limit_path),
            path: limit_path,
        });
        controls.batteries.push(Battery {
            name: file_name(&path),
            percent,
            status: text(&path.join("status")).unwrap_or_default(),
            cycles: number(&path.join("cycle_count")).filter(|cycles| *cycles > 0),
            health,
            limit,
        });
    }

    for path in entries(&sys.join("class/hwmon")) {
        let chip = text(&path.join("name")).unwrap_or_default();
        for file in entries(&path) {
            let name = file_name(&file);
            if let Some(n) = name
                .strip_prefix("fan")
                .and_then(|rest| rest.strip_suffix("_input"))
                && let Some(rpm) = number::<u32>(&file)
                && rpm > 0
            {
                controls.fans.push(Reading {
                    label: format!("Fan {n}"),
                    value: format!("{rpm} rpm"),
                });
            }
            // One temperature that stands for each chip: the CPU package, the SSD's composite, the ACPI zone.
            if let Some(n) = name
                .strip_prefix("temp")
                .and_then(|rest| rest.strip_suffix("_input"))
            {
                let label = text(&path.join(format!("temp{n}_label"))).unwrap_or_default();
                let wanted = match chip.as_str() {
                    "coretemp" => label == "Package id 0",
                    "nvme" => label == "Composite",
                    "acpitz" => n == "1",
                    _ => false,
                };
                if wanted && let Some(value) = degrees(&file) {
                    let what = match chip.as_str() {
                        "coretemp" => "Processor",
                        "nvme" => "SSD",
                        _ => "Chassis",
                    };
                    controls.temperatures.push(Reading {
                        label: what.to_owned(),
                        value,
                    });
                }
            }
        }
    }

    for path in entries(&sys.join("class/rfkill")) {
        let index = file_name(&path)
            .trim_start_matches("rfkill")
            .parse()
            .unwrap_or(0);
        controls.radios.push(Radio {
            index,
            kind: text(&path.join("type")).unwrap_or_default(),
            name: text(&path.join("name")).unwrap_or_default(),
            soft_blocked: number::<u8>(&path.join("soft")) == Some(1),
            hard_blocked: number::<u8>(&path.join("hard")) == Some(1),
        });
    }

    let profile_path = sys.join("firmware/acpi/platform_profile");
    if let Some(current) = text(&profile_path) {
        let choices = text(&sys.join("firmware/acpi/platform_profile_choices"))
            .map(|text| text.split_whitespace().map(str::to_owned).collect())
            .unwrap_or_default();
        controls.profile = Some(Profile {
            current,
            choices,
            writable: writable(&profile_path),
            path: profile_path,
        });
    }

    // The embedded controller's modes, where its driver (msi-ec) is loaded. The fan mode lists only automatic and quiet: the third,
    // "advanced", runs the fans from a curve nobody has set, so it isn't offered (the helper refuses it too).
    let ec = sys.join("devices/platform/msi-ec");
    let offered = |file: &str, only: Option<&[&str]>| -> Vec<String> {
        text(&ec.join(file))
            .map(|text| {
                text.split_whitespace()
                    .filter(|mode| only.is_none_or(|only| only.contains(mode)))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    for (attribute, available, label, note, only) in [
        (
            "fan_mode",
            Some("available_fan_modes"),
            "Fan mode",
            "Automatic runs the fans as the controller sees fit; silent keeps them quieter and lets the laptop get hotter.",
            Some(&["auto", "silent"][..]),
        ),
        (
            "shift_mode",
            Some("available_shift_modes"),
            "Performance mode",
            "Turbo for the most speed, eco for the least heat and noise, comfort between.",
            None,
        ),
        (
            "cooler_boost",
            None,
            "Cooler boost",
            "Runs the fans at full speed until you turn it off.",
            None,
        ),
    ] {
        let path = ec.join(attribute);
        let Some(current) = text(&path) else { continue };
        let choices = match available {
            Some(file) => offered(file, only),
            None => vec!["off".to_owned(), "on".to_owned()],
        };
        if !choices.is_empty() {
            controls.modes.push(Mode {
                label,
                note,
                current,
                choices,
                writable: writable(&path),
                path,
            });
        }
    }
    controls
}

/// Switches a radio off (`true`) or on, through `/dev/rfkill` as the `rfkill` tool does: an 8-byte event.
pub fn set_radio(index: u32, blocked: bool) -> std::io::Result<()> {
    set_radio_at(Path::new("/dev/rfkill"), index, blocked)
}

fn set_radio_at(device: &Path, index: u32, blocked: bool) -> std::io::Result<()> {
    // struct rfkill_event { __u32 idx; __u8 type; __u8 op; __u8 soft; __u8 hard; }, op RFKILL_OP_CHANGE = 2.
    let mut event = [0u8; 8];
    event[..4].copy_from_slice(&index.to_ne_bytes());
    event[5] = 2;
    event[6] = u8::from(blocked);
    fs::OpenOptions::new()
        .write(true)
        .open(device)?
        .write_all(&event)
}

/// Writes a sysfs value that this user may write, such as the power profile or a charge limit.
pub fn write_value(path: &Path, value: &str) -> std::io::Result<()> {
    fs::OpenOptions::new()
        .write(true)
        .open(path)?
        .write_all(value.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_iphone_charges_fast_when_its_own_supply_says_so() {
        let root = std::env::temp_dir().join(format!("autark-hw-charge-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let supply = |port: &str, name: &str, kind: &str| {
            put(
                &root,
                &format!("devices/usb1/{port}/power_supply/{name}/charge_type"),
                kind,
            );
        };
        supply("1-5", "apple_mfi_fastcharge_1-10", "Fast\n");
        supply("1-6", "apple_mfi_fastcharge_1-11", "Trickle\n");
        // Another kind of supply that says Fast isn't an iPhone's.
        supply("1-7", "hidpp_battery_0", "Fast\n");
        assert!(fast_charging(&root, "/devices/usb1/1-5"));
        assert!(!fast_charging(&root, "/devices/usb1/1-6"));
        assert!(!fast_charging(&root, "/devices/usb1/1-7"));
        assert!(!fast_charging(&root, "/devices/usb1/1-8"));
        fs::remove_dir_all(&root).unwrap();
    }

    fn put(root: &Path, path: &str, content: &str) {
        let full = root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, content).unwrap();
    }

    fn fake_sys() -> PathBuf {
        // One folder per call: tests run side by side, and one of them adds files another says aren't there.
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "autark-hw-sys-{}-{}",
            std::process::id(),
            CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        put(
            &root,
            "class/dmi/id/sys_vendor",
            "Micro-Star International Co., Ltd.\n",
        );
        put(&root, "class/dmi/id/product_name", "Cyborg 15 A13UCK\n");
        put(
            &root,
            "class/backlight/intel_backlight/brightness",
            "48000\n",
        );
        put(
            &root,
            "class/backlight/intel_backlight/max_brightness",
            "96000\n",
        );
        put(&root, "class/leds/input3::capslock/brightness", "0\n");
        put(&root, "class/leds/input3::capslock/max_brightness", "1\n");
        put(
            &root,
            "class/leds/platform::kbd_backlight/brightness",
            "1\n",
        );
        put(
            &root,
            "class/leds/platform::kbd_backlight/max_brightness",
            "3\n",
        );
        put(&root, "class/power_supply/BAT1/type", "Battery\n");
        put(&root, "class/power_supply/BAT1/capacity", "80\n");
        put(&root, "class/power_supply/BAT1/status", "Not charging\n");
        put(&root, "class/power_supply/BAT1/cycle_count", "212\n");
        put(&root, "class/power_supply/BAT1/energy_full", "45000000\n");
        put(
            &root,
            "class/power_supply/BAT1/energy_full_design",
            "50000000\n",
        );
        put(
            &root,
            "class/power_supply/BAT1/charge_control_end_threshold",
            "100\n",
        );
        put(&root, "class/power_supply/ADP1/type", "Mains\n");
        put(&root, "class/hwmon/hwmon4/name", "msi_wmi_platform\n");
        put(&root, "class/hwmon/hwmon4/fan1_input", "3555\n");
        put(&root, "class/hwmon/hwmon4/fan2_input", "0\n");
        put(&root, "class/hwmon/hwmon5/name", "coretemp\n");
        put(&root, "class/hwmon/hwmon5/temp1_label", "Package id 0\n");
        put(&root, "class/hwmon/hwmon5/temp1_input", "62000\n");
        put(&root, "class/hwmon/hwmon5/temp2_label", "Core 0\n");
        put(&root, "class/hwmon/hwmon5/temp2_input", "55000\n");
        put(&root, "class/rfkill/rfkill1/type", "wlan\n");
        put(&root, "class/rfkill/rfkill1/name", "phy0\n");
        put(&root, "class/rfkill/rfkill1/soft", "1\n");
        put(&root, "class/rfkill/rfkill1/hard", "0\n");
        put(&root, "firmware/acpi/platform_profile", "balanced\n");
        put(
            &root,
            "firmware/acpi/platform_profile_choices",
            "low-power balanced performance\n",
        );
        root
    }

    #[test]
    fn a_laptop_in_the_standard_places_is_understood() {
        let sys = fake_sys();
        let controls = detect(&sys);
        assert_eq!(
            (controls.vendor.as_str(), controls.product.as_str()),
            ("Micro-Star International Co., Ltd.", "Cyborg 15 A13UCK")
        );
        assert_eq!(
            controls.brightness,
            [Slider {
                label: "Screen brightness".into(),
                subsystem: "backlight",
                name: "intel_backlight".into(),
                value: 48000,
                max: 96000
            }]
        );
        // Caps Lock's LED isn't a light to offer; the keyboard's is.
        assert_eq!(controls.lights.len(), 1);
        assert_eq!(
            (
                controls.lights[0].label.as_str(),
                controls.lights[0].name.as_str(),
                controls.lights[0].max
            ),
            ("Keyboard backlight", "platform::kbd_backlight", 3)
        );
        let battery = &controls.batteries[0];
        assert_eq!(
            (
                battery.percent,
                battery.status.as_str(),
                battery.cycles,
                battery.health
            ),
            (80, "Not charging", Some(212), Some(90))
        );
        assert_eq!(battery.limit.as_ref().map(|limit| limit.percent), Some(100));
        // Only fans that turn, and one temperature for each chip.
        assert_eq!(
            controls.fans,
            [Reading {
                label: "Fan 1".into(),
                value: "3555 rpm".into()
            }]
        );
        assert_eq!(
            controls.temperatures,
            [Reading {
                label: "Processor".into(),
                value: "62 °C".into()
            }]
        );
        assert_eq!(controls.radios.len(), 1);
        assert!(
            controls.radios[0].soft_blocked
                && !controls.radios[0].hard_blocked
                && controls.radios[0].index == 1
        );
        assert!(
            controls.modes.is_empty(),
            "no controller driver, no controller modes"
        );
        let profile = controls.profile.as_ref().unwrap();
        assert_eq!(
            (profile.current.as_str(), profile.choices.len()),
            ("balanced", 3)
        );
        fs::remove_dir_all(&sys).unwrap();
    }

    #[test]
    fn a_laptop_with_nothing_standard_has_nothing_listed() {
        let empty = std::env::temp_dir().join(format!("autark-hw-empty-{}", std::process::id()));
        fs::create_dir_all(&empty).unwrap();
        let controls = detect(&empty);
        assert_eq!(controls, Controls::default());
        fs::remove_dir_all(&empty).unwrap();
    }

    #[test]
    fn a_radio_is_switched_by_an_eight_byte_event() {
        let device = std::env::temp_dir().join(format!("autark-hw-rfkill-{}", std::process::id()));
        fs::write(&device, "").unwrap();
        set_radio_at(&device, 3, true).unwrap();
        assert_eq!(fs::read(&device).unwrap(), [3, 0, 0, 0, 0, 2, 1, 0]);
        fs::remove_file(&device).unwrap();
    }

    #[test]
    fn only_keyboard_lights_are_lights() {
        assert!(
            is_light("platform::kbd_backlight")
                && is_light("rgb:kbd_backlight")
                && is_light("asus::kbd_backlight")
        );
        assert!(
            !is_light("input3::capslock") && !is_light("phy0-led") && !is_light("input3::numlock")
        );
    }

    #[test]
    fn the_controllers_modes_are_read_without_the_unsafe_fan_mode() {
        let root = fake_sys();
        put(&root, "devices/platform/msi-ec/fan_mode", "auto\n");
        put(
            &root,
            "devices/platform/msi-ec/available_fan_modes",
            "auto silent advanced\n",
        );
        put(&root, "devices/platform/msi-ec/shift_mode", "comfort\n");
        put(
            &root,
            "devices/platform/msi-ec/available_shift_modes",
            "turbo eco comfort\n",
        );
        put(&root, "devices/platform/msi-ec/cooler_boost", "off\n");
        let controls = detect(&root);
        let by = |label: &str| {
            controls
                .modes
                .iter()
                .find(|mode| mode.label == label)
                .unwrap()
        };
        assert_eq!(
            (
                by("Fan mode").current.as_str(),
                by("Fan mode").choices.as_slice()
            ),
            ("auto", &["auto".to_owned(), "silent".to_owned()][..])
        );
        assert_eq!(by("Performance mode").choices, ["turbo", "eco", "comfort"]);
        assert_eq!(
            (
                by("Cooler boost").current.as_str(),
                by("Cooler boost").choices.as_slice()
            ),
            ("off", &["off".to_owned(), "on".to_owned()][..])
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn the_limit_slider_spans_what_the_driver_takes() {
        // The helper takes 20 to 100, so the slider never offers less.
        assert_eq!(limit_at(0.0), 20);
        assert_eq!(limit_at(1.0), 100);
        assert_eq!(limit_at(-3.0), 20);
        assert_eq!(limit_at(7.0), 100);
        // A limit of 30 is not shown as the end of the track.
        assert!(limit_position(30) > 0.0 && limit_position(30) < 0.5);
        for percent in 20..=100 {
            assert_eq!(limit_at(limit_position(percent)), percent, "{percent}");
        }
        // Out of range, the slider holds to the ends, and what it would write is in range.
        assert_eq!(limit_position(0), 0.0);
        assert_eq!(limit_position(250), 1.0);
    }

    #[test]
    fn a_threshold_of_zero_is_no_limit_not_a_limit_of_nothing() {
        // msi-ec reads 0 while the firmware's limit is unset, on a battery that is full: it's no limit at all.
        let root = fake_sys();
        put(
            &root,
            "class/power_supply/BAT1/charge_control_end_threshold",
            "0\n",
        );
        let controls = detect(&root);
        assert_eq!(
            controls.batteries[0]
                .limit
                .as_ref()
                .map(|limit| limit.percent),
            Some(100)
        );
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_empty_battery_reads_empty_not_full() {
        let root = fake_sys();
        put(&root, "class/power_supply/BAT1/capacity", "0\n");
        assert_eq!(detect(&root).batteries[0].percent, 0);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn without_msi_ec_no_fan_shift_or_charge_limit_controls_are_offered() {
        // A laptop with a battery of another name that has no charge limit, and no msi-ec folder at all.
        let root = fake_sys();
        fs::remove_file(root.join("class/power_supply/BAT1/charge_control_end_threshold")).unwrap();
        fs::rename(
            root.join("class/power_supply/BAT1"),
            root.join("class/power_supply/BAT0"),
        )
        .unwrap();
        assert!(!root.join("devices/platform/msi-ec").exists());
        let controls = detect(&root);
        assert!(controls.modes.is_empty(), "{:?}", controls.modes);
        assert_eq!(controls.batteries.len(), 1);
        assert_eq!(controls.batteries[0].name, "BAT0");
        assert_eq!(controls.batteries[0].percent, 80);
        assert_eq!(controls.batteries[0].limit, None);
        // The rest of the laptop is still found.
        assert_eq!(controls.brightness.len(), 1);
        assert!(controls.profile.is_some());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_msi_ec_folder_with_nothing_in_it_offers_no_modes() {
        let root = fake_sys();
        fs::create_dir_all(root.join("devices/platform/msi-ec")).unwrap();
        assert!(detect(&root).modes.is_empty());
        fs::remove_dir_all(&root).unwrap();
    }
}
