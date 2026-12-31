//! Which pointing devices the laptop has, from `/sys/class/input`.

use std::path::Path;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Devices {
    pub touchpad: bool,
    /// The first mouse's name.
    pub mouse: Option<String>,
}

/// INPUT_PROP_POINTER: what moves a pointer rather than being touched where it shows.
const POINTER: u64 = 1;

/// The bits of a capability file: hex words, the last the lowest. Only the lowest is read.
fn low_bits(path: &Path) -> u64 {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| u64::from_str_radix(text.split_whitespace().next_back()?, 16).ok())
        .unwrap_or(0)
}

pub fn read(class: &Path) -> Devices {
    let text = |path: &Path| {
        std::fs::read_to_string(path)
            .map(|text| text.trim().to_owned())
            .unwrap_or_default()
    };
    let mut inputs: Vec<_> = std::fs::read_dir(class)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("input"))
        })
        .collect();
    inputs.sort();
    // A touchpad: a pointer that says where the finger is.
    let touchpads: Vec<_> = inputs
        .iter()
        .filter(|input| {
            low_bits(&input.join("properties")) & POINTER != 0
                && low_bits(&input.join("capabilities/abs")) != 0
        })
        .map(|input| text(&input.join("phys")))
        .collect();
    // A mouse: it moves both ways by so much. Many touchpads also pose as one, on the same wire.
    let mouse = inputs
        .iter()
        .find(|input| {
            let phys = text(&input.join("phys"));
            low_bits(&input.join("capabilities/rel")) & 0b11 == 0b11
                && (phys.is_empty() || !touchpads.contains(&phys))
        })
        .map(|input| text(&input.join("name")));
    Devices {
        touchpad: !touchpads.is_empty(),
        mouse,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::path::PathBuf;

    use super::*;

    /// A fake `/sys/class/input` with these devices: name, wire, properties, abs, rel.
    pub fn class(test: &str, devices: &[(&str, &str, &str, &str, &str)]) -> PathBuf {
        let class = std::env::temp_dir().join(format!("inputs-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&class);
        std::fs::create_dir_all(class.join("event0")).unwrap();
        for (index, (name, phys, properties, abs, rel)) in devices.iter().enumerate() {
            let input = class.join(format!("input{index}"));
            std::fs::create_dir_all(input.join("capabilities")).unwrap();
            for (file, text) in [
                ("name", name),
                ("phys", phys),
                ("properties", properties),
                ("capabilities/abs", abs),
                ("capabilities/rel", rel),
            ] {
                std::fs::write(input.join(file), format!("{text}\n")).unwrap();
            }
        }
        class
    }

    #[test]
    fn a_touchpads_other_face_is_not_a_mouse() {
        let pad = [
            ("ELAN Mouse", "i2c-ELAN", "0", "0", "3"),
            ("ELAN Touchpad", "i2c-ELAN", "5", "2e0800000000003", "0"),
            // A keyboard with a wheel moves no pointer.
            ("Keyboard", "usb-1", "0", "0", "1040"),
        ];
        let inputs = class("pad", &pad);
        assert_eq!(
            read(&inputs),
            Devices {
                touchpad: true,
                mouse: None
            }
        );
        let mut both = pad.to_vec();
        both.push(("MX Master 3S", "aa:bb", "0", "0", "903"));
        let inputs = class("both", &both);
        assert_eq!(read(&inputs).mouse.as_deref(), Some("MX Master 3S"));
        assert_eq!(read(Path::new("/nonexistent")), Devices::default());
    }
}
