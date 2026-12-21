//! Modules the system has switched off on purpose: `blacklist` lines and `install <name> /bin/false` (or `true`) in
//! modprobe.d, and `modprobe.blacklist=`, `module_blacklist=` and `rd.driver.blacklist=` on the kernel command line.
//! A `blacklist` line only stops a module loading on its own; `modprobe <name>` still loads it, so whatever offers to
//! load a driver by name leaves these out.

use std::collections::BTreeSet;
use std::path::Path;

/// A module's name as the kernel keeps it: dashes are underscores.
fn plain(name: &str) -> String {
    name.replace('-', "_")
}

/// The modules a modprobe.d file switches off, added to `into`.
pub fn from_conf(text: &str, into: &mut BTreeSet<String>) {
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or_default();
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["blacklist", name, ..] => {
                into.insert(plain(name));
            }
            ["install", name, command, ..]
                if matches!(command.rsplit('/').next(), Some("false" | "true")) =>
            {
                into.insert(plain(name));
            }
            _ => {}
        }
    }
}

/// The modules the kernel command line switches off, added to `into`.
pub fn from_cmdline(cmdline: &str, into: &mut BTreeSet<String>) {
    for word in cmdline.split_whitespace() {
        let Some((key, names)) = word.split_once('=') else {
            continue;
        };
        if matches!(
            key,
            "modprobe.blacklist" | "module_blacklist" | "rd.driver.blacklist"
        ) {
            into.extend(names.split(',').filter(|name| !name.is_empty()).map(plain));
        }
    }
}

/// What this system switches off, from the modprobe.d folders under `root` (`/` on the machine) and `cmdline`.
pub fn read(root: &Path, cmdline: &str) -> BTreeSet<String> {
    let mut blocked = BTreeSet::new();
    for folder in [
        "etc/modprobe.d",
        "run/modprobe.d",
        "usr/lib/modprobe.d",
        "lib/modprobe.d",
    ] {
        let Ok(entries) = std::fs::read_dir(root.join(folder)) else {
            continue;
        };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().ends_with(".conf")
                && let Ok(text) = std::fs::read_to_string(entry.path())
            {
                from_conf(&text, &mut blocked);
            }
        }
    }
    from_cmdline(cmdline, &mut blocked);
    blocked
}

/// What this machine switches off.
pub fn system() -> BTreeSet<String> {
    read(
        Path::new("/"),
        &std::fs::read_to_string("/proc/cmdline").unwrap_or_default(),
    )
}

/// Whether `module` is one of `blocked`.
pub fn is_blocked(blocked: &BTreeSet<String>, module: &str) -> bool {
    blocked.contains(&plain(module))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blacklist_and_install_false_lines_switch_a_module_off() {
        let mut blocked = BTreeSet::new();
        from_conf(
            "# NVIDIA's own driver, so not this one\nblacklist nouveau\noptions nouveau modeset=0\n\
             install nvidia-drm /bin/false\ninstall snd_foo /usr/bin/true # off\n\
             install bar /sbin/modprobe --ignore-install bar\n  # blacklist commented\nsoftdep baz pre: qux\n",
            &mut blocked,
        );
        assert_eq!(
            blocked.into_iter().collect::<Vec<_>>(),
            ["nouveau", "nvidia_drm", "snd_foo"]
        );
    }

    #[test]
    fn the_kernel_command_line_switches_modules_off() {
        let mut blocked = BTreeSet::new();
        from_cmdline(
            "BOOT_IMAGE=/vmlinuz quiet modprobe.blacklist=nouveau,nvidia-drm module_blacklist=nvidia rd.driver.blacklist=foo nouveau.modeset=0",
            &mut blocked,
        );
        assert_eq!(
            blocked.into_iter().collect::<Vec<_>>(),
            ["foo", "nouveau", "nvidia", "nvidia_drm"]
        );
    }

    #[test]
    fn the_folders_are_read_and_only_conf_files_count() {
        let root = std::env::temp_dir().join(format!("autark-hw-blocklist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("etc/modprobe.d")).unwrap();
        std::fs::create_dir_all(root.join("usr/lib/modprobe.d")).unwrap();
        std::fs::write(
            root.join("etc/modprobe.d/nvidia.conf"),
            "blacklist nouveau\n",
        )
        .unwrap();
        std::fs::write(root.join("etc/modprobe.d/old.conf.bak"), "blacklist kept\n").unwrap();
        std::fs::write(root.join("usr/lib/modprobe.d/x.conf"), "blacklist pcspkr\n").unwrap();
        let blocked = read(&root, "module_blacklist=nvidia");
        assert!(is_blocked(&blocked, "nouveau") && is_blocked(&blocked, "pcspkr"));
        assert!(is_blocked(&blocked, "nvidia") && !is_blocked(&blocked, "kept"));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
