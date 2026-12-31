//! Locations: the system disk, whatever is mounted under `/run/media`, `/media` or `/mnt`, and the
//! removable drives UDisks2 knows (FILES-10): those that are mounted, which `mounted()` adds to
//! what the mount table shows, and those that are not, which `unmounted()` lists. The UDisks2
//! side is a `Snapshot` that `mount.rs` keeps up to date from the service's signals; without
//! UDisks2 it stays empty and the list is the mount table's, as it always was.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use gtk::gio;
use gtk::prelude::*;
use zbus::{OwnedObjectPath, OwnedVariant};

#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    pub name: String,
    pub path: PathBuf,
    pub filesystem: String,
    /// The system disk can't be ejected.
    pub removable: bool,
}

pub fn mounted() -> Vec<Drive> {
    let text = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
    let mut drives = parse(&text, &system_name());
    SNAPSHOT.with(|snapshot| add_udisks(&mut drives, &snapshot.borrow()));
    drives
}

/// A volume of a removable drive, as UDisks2 describes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Volume {
    /// Its block device's object path, what Mount and Unmount are called on.
    pub object: String,
    pub name: String,
    pub filesystem: String,
    pub size: u64,
    /// Where it is mounted, when it is.
    pub mount: Option<PathBuf>,
    /// The object path of the drive it sits on.
    pub drive: String,
    /// For an unlocked encrypted volume: the encrypted device, locked again once this is unmounted.
    pub backing: Option<String>,
}

/// What UDisks2 says about a drive that decides how it is let go of.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DriveInfo {
    pub ejectable: bool,
    pub can_power_off: bool,
    /// The block devices on the drive that hold a mount, whatever their hints: a hidden partition
    /// counts, and so does an unlocked encrypted volume (its cleartext device is the one mounted).
    /// While any of them is mounted the drive is busy and isn't powered off.
    pub mounted: Vec<String>,
}

/// The removable volumes and their drives, as of the last look at UDisks2.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub volumes: Vec<Volume>,
    pub drives: HashMap<String, DriveInfo>,
    /// The removable drives left out of the two above for a mount outside the media folders: in use, though nothing
    /// of them is listed.
    pub left_out: Vec<String>,
}

thread_local! {
    static SNAPSHOT: RefCell<Snapshot> = RefCell::default();
}

/// Replaces what UDisks2 is known to say; true when that changed anything.
pub fn set_snapshot(snapshot: Snapshot) -> bool {
    SNAPSHOT.with(|current| current.replace(snapshot.clone()) != snapshot)
}

/// The removable drives that are plugged in and not mounted.
pub fn unmounted() -> Vec<Volume> {
    SNAPSHOT.with(|snapshot| {
        snapshot
            .borrow()
            .volumes
            .iter()
            .filter(|volume| volume.mount.is_none())
            .cloned()
            .collect()
    })
}

/// A copy of what UDisks2 is known to say.
pub fn snapshot() -> Snapshot {
    SNAPSHOT.with(|snapshot| snapshot.borrow().clone())
}

/// The mounted volumes in `snapshot` that the mount table didn't already give.
fn add_udisks(drives: &mut Vec<Drive>, snapshot: &Snapshot) {
    for volume in &snapshot.volumes {
        let Some(path) = &volume.mount else { continue };
        if drives.iter().any(|drive| drive.path == *path) {
            continue;
        }
        drives.push(Drive {
            name: volume.name.clone(),
            path: path.clone(),
            filesystem: volume.filesystem.clone(),
            removable: true,
        });
    }
}

type Props = HashMap<String, OwnedVariant>;
/// What UDisks2's `GetManagedObjects` gives: object path, then interface, then properties.
pub type Managed = HashMap<String, HashMap<String, Props>>;

fn string(props: &Props, key: &str) -> String {
    props
        .get(key)
        .and_then(|value| String::try_from(value.try_clone().ok()?).ok())
        .unwrap_or_default()
}

fn flag(props: &Props, key: &str) -> bool {
    props
        .get(key)
        .and_then(|value| bool::try_from(value).ok())
        .unwrap_or(false)
}

/// A byte string from UDisks2 (nul-ended) as a path.
fn path_of(bytes: Vec<u8>) -> PathBuf {
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    PathBuf::from(OsString::from_vec(bytes[..end].to_vec()))
}

/// Where drives are mounted: UDisks2's own folders, and any more that `AUTARK_FILES_MEDIA` names
/// (colon-separated; a test's fake service mounts somewhere it may write).
fn media_roots(extra: Option<&str>) -> Vec<PathBuf> {
    ["/run/media", "/media", "/mnt"]
        .into_iter()
        .map(PathBuf::from)
        .chain(
            extra
                .unwrap_or_default()
                .split(':')
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from),
        )
        .collect()
}

/// The removable, non-system volumes among `objects`, with their drives.
pub fn snapshot_of(objects: &Managed) -> Snapshot {
    let extra = std::env::var("AUTARK_FILES_MEDIA").ok();
    snapshot_in(objects, &media_roots(extra.as_deref()))
}

/// The object path in `props[key]`, unless it is "/" (UDisks2's "none").
fn object_at(props: &Props, key: &str) -> Option<String> {
    props
        .get(key)
        .and_then(|value| OwnedObjectPath::try_from(value.try_clone().ok()?).ok())
        .map(|path| path.to_string())
        .filter(|path| path != "/")
}

/// A volume is a block device with a file system that isn't hidden or a system one, on a drive that
/// is removable or on USB (an unlocked encrypted volume is on the drive of its backing device). A
/// drive that holds a mount outside `roots` is a system disk that happens to be on USB, and all of
/// it is left out. Anything that can't be made sense of is left out too.
fn snapshot_in(objects: &Managed, roots: &[PathBuf]) -> Snapshot {
    const BLOCK: &str = "org.freedesktop.UDisks2.Block";
    const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
    const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
    let mut snapshot = Snapshot::default();
    for (object, interfaces) in objects {
        let Some(drive) = interfaces.get(DRIVE) else {
            continue;
        };
        if flag(drive, "Removable") || string(drive, "ConnectionBus") == "usb" {
            snapshot.drives.insert(
                object.clone(),
                DriveInfo {
                    ejectable: flag(drive, "Ejectable"),
                    can_power_off: flag(drive, "CanPowerOff"),
                    mounted: Vec::new(),
                },
            );
        }
    }
    let known: Vec<String> = snapshot.drives.keys().cloned().collect();
    // The drive a block device is on: its own, or its encrypted backing device's.
    let drive_of = |block: &Props| {
        object_at(block, "Drive")
            .or_else(|| {
                let backing = object_at(block, "CryptoBackingDevice")?;
                object_at(objects.get(&backing)?.get(BLOCK)?, "Drive")
            })
            .filter(|drive| known.contains(drive))
    };
    let mount_of = |filesystem: &Props| {
        filesystem
            .get("MountPoints")
            .and_then(|value| Vec::<Vec<u8>>::try_from(value.try_clone().ok()?).ok())
            .and_then(|points| points.into_iter().next())
            .map(path_of)
    };
    // Every block device on a removable drive counts toward it being busy, hidden or not.
    let mut busy: Vec<(String, String)> = Vec::new();
    let mut system: Vec<String> = Vec::new();
    for (object, interfaces) in objects {
        let (Some(block), Some(filesystem)) = (interfaces.get(BLOCK), interfaces.get(FILESYSTEM))
        else {
            continue;
        };
        let (Some(drive), Some(mount)) = (drive_of(block), mount_of(filesystem)) else {
            continue;
        };
        if !roots
            .iter()
            .any(|root| mount.starts_with(root) && mount != *root)
        {
            system.push(drive.clone());
        }
        busy.push((drive, object.clone()));
    }
    for (drive, object) in busy {
        if let Some(info) = snapshot.drives.get_mut(&drive) {
            info.mounted.push(object);
        }
    }
    for info in snapshot.drives.values_mut() {
        info.mounted.sort();
    }
    for drive in &system {
        snapshot.drives.remove(drive);
    }
    snapshot.left_out = system.clone();
    snapshot.left_out.sort();
    snapshot.left_out.dedup();
    for (object, interfaces) in objects {
        let (Some(block), Some(filesystem)) = (interfaces.get(BLOCK), interfaces.get(FILESYSTEM))
        else {
            continue;
        };
        if flag(block, "HintIgnore") || flag(block, "HintSystem") {
            continue;
        }
        let Some(drive) = drive_of(block).filter(|drive| !system.contains(drive)) else {
            continue;
        };
        let size = block
            .get("Size")
            .and_then(|value| u64::try_from(value).ok())
            .unwrap_or(0);
        let label = string(block, "IdLabel");
        snapshot.volumes.push(Volume {
            object: object.clone(),
            name: if label.is_empty() {
                format!("{} Volume", crate::entry::size(size))
            } else {
                label
            },
            filesystem: string(block, "IdType"),
            size,
            mount: mount_of(filesystem),
            drive,
            backing: object_at(block, "CryptoBackingDevice"),
        });
    }
    snapshot.volumes.sort_by(|a, b| a.object.cmp(&b.object));
    snapshot
}

/// How to let go of the volume mounted at `path`: unmount it, then power its drive off (or eject
/// it, for media) if no other volume of the drive is still mounted. `None` when UDisks2 doesn't
/// know the mount.
#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub unmount: String,
    /// The object path of the drive the volume sits on.
    pub drive: String,
    pub name: String,
    pub then: Option<(String, Then)>,
    /// The encrypted device to lock once it is unmounted, before the drive is powered off.
    pub lock: Option<String>,
    /// No other volume of the drive is mounted, so once this one is, it can be unplugged.
    pub last: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Then {
    PowerOff,
    Eject,
}

pub fn release(snapshot: &Snapshot, path: &Path) -> Option<Release> {
    let volume = snapshot
        .volumes
        .iter()
        .find(|volume| volume.mount.as_deref() == Some(path))?;
    let info = snapshot
        .drives
        .get(&volume.drive)
        .cloned()
        .unwrap_or_default();
    // Anything else on the drive that is mounted keeps it busy, listed or not.
    let others_mounted = info.mounted.iter().any(|object| *object != volume.object);
    Some(Release {
        unmount: volume.object.clone(),
        drive: volume.drive.clone(),
        name: volume.name.clone(),
        then: if others_mounted {
            None
        } else {
            then_of(&volume.drive, &info)
        },
        lock: volume.backing.clone(),
        last: !others_mounted,
    })
}

/// What is done to a drive once nothing on it is mounted.
fn then_of(drive: &str, info: &DriveInfo) -> Option<(String, Then)> {
    let then = if info.can_power_off {
        Then::PowerOff
    } else if info.ejectable {
        Then::Eject
    } else {
        return None;
    };
    Some((drive.to_owned(), then))
}

/// `release` worked out again from `now`, looked at once its volume is unmounted: `then` and `last` hold only
/// if nothing on the drive is mounted, the volume itself at a second place included. A drive that `now` doesn't
/// list (pulled out, or holding a mount outside the media folders) or no answer at all leaves it alone too.
pub fn after_unmount(now: Option<&Snapshot>, mut release: Release) -> Release {
    let idle = now
        .and_then(|now| now.drives.get(&release.drive))
        .filter(|info| info.mounted.is_empty());
    release.then = idle.and_then(|info| then_of(&release.drive, info));
    release.last = idle.is_some();
    release
}

/// The removable drive mounted at `path`, if one is.
pub fn removable_at(path: &Path) -> Option<Drive> {
    mounted()
        .into_iter()
        .find(|drive| drive.removable && drive.path == path)
}

/// The system's name from os-release, "Autark" on Autark.
pub fn system_name() -> String {
    let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    text.lines()
        .find_map(|line| line.strip_prefix("NAME="))
        .map(|name| name.trim_matches('"').to_owned())
        .unwrap_or_else(|| "Computer".to_owned())
}

fn parse(mountinfo: &str, system: &str) -> Vec<Drive> {
    let mut drives = Vec::new();
    for line in mountinfo.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        let Some(separator) = fields.iter().position(|field| *field == "-") else {
            continue;
        };
        let (Some(mount), Some(filesystem)) = (fields.get(4), fields.get(separator + 1)) else {
            continue;
        };
        let path = PathBuf::from(unescape(mount));
        let removable = ["/run/media/", "/media/", "/mnt/"].iter().any(|prefix| {
            path.starts_with(prefix) && path != Path::new(prefix.trim_end_matches('/'))
        });
        if path != Path::new("/") && !removable {
            continue;
        }
        let name = if removable {
            path.file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
        } else {
            system.to_owned()
        };
        if !drives.iter().any(|drive: &Drive| drive.path == path) {
            drives.push(Drive {
                name,
                path,
                filesystem: (*filesystem).to_owned(),
                removable,
            });
        }
    }
    drives
}

/// mountinfo writes spaces and the like as `\040`.
fn unescape(field: &str) -> String {
    let mut out = String::new();
    let mut rest = field;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        match rest
            .get(at + 1..at + 4)
            .and_then(|octal| u8::from_str_radix(octal, 8).ok())
        {
            Some(byte) => {
                out.push(byte as char);
                rest = &rest[at + 4..];
            }
            None => {
                out.push('\\');
                rest = &rest[at + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Bytes free on the disk holding `path`.
pub fn free_space(path: &Path) -> Option<u64> {
    let info = gio::File::for_path(path)
        .query_filesystem_info("filesystem::free", gio::Cancellable::NONE)
        .ok()?;
    Some(info.attribute_uint64("filesystem::free"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_system_disk_and_removable_ones() {
        let mountinfo = "\
22 1 259:2 / / rw,relatime shared:1 - ext4 /dev/mapper/root rw
23 22 0:5 / /proc rw - proc proc rw
40 22 8:17 / /run/media/tan/USB\\040STICK rw,nosuid shared:9 - vfat /dev/sdb1 rw
41 22 8:18 / /mnt rw - ext4 /dev/sdc1 rw
";
        let drives = parse(mountinfo, "Autark");
        assert_eq!(drives.len(), 2);
        assert_eq!(
            (
                drives[0].name.as_str(),
                drives[0].filesystem.as_str(),
                drives[0].removable
            ),
            ("Autark", "ext4", false)
        );
        assert_eq!(drives[1].name, "USB STICK");
        assert_eq!(drives[1].path, PathBuf::from("/run/media/tan/USB STICK"));
        assert!(drives[1].removable);
    }

    use zbus::{ObjectPath, Variant};

    fn owned<'a>(value: impl Into<Variant<'a>>) -> OwnedVariant {
        value.into().try_to_owned().unwrap()
    }

    fn props(list: Vec<(&str, OwnedVariant)>) -> Props {
        list.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
    }

    const BLOCK: &str = "org.freedesktop.UDisks2.Block";
    const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
    const DRIVE: &str = "org.freedesktop.UDisks2.Drive";

    fn drive(removable: bool, bus: &str, off: bool) -> HashMap<String, Props> {
        HashMap::from([(
            DRIVE.to_owned(),
            props(vec![
                ("Removable", owned(removable)),
                ("ConnectionBus", owned(bus)),
                ("Ejectable", owned(false)),
                ("CanPowerOff", owned(off)),
            ]),
        )])
    }

    fn volume(
        drive: &str,
        label: &str,
        hidden: bool,
        mount: Option<&str>,
    ) -> HashMap<String, Props> {
        let points: Vec<Vec<u8>> = mount
            .map(|path| {
                let mut bytes = path.as_bytes().to_vec();
                bytes.push(0);
                vec![bytes]
            })
            .unwrap_or_default();
        HashMap::from([
            (
                BLOCK.to_owned(),
                props(vec![
                    (
                        "Drive",
                        owned(ObjectPath::try_from(drive.to_owned()).unwrap()),
                    ),
                    ("IdLabel", owned(label)),
                    ("IdType", owned("vfat")),
                    ("Size", owned(8_000_000_000u64)),
                    ("HintIgnore", owned(hidden)),
                    ("HintSystem", owned(false)),
                ]),
            ),
            (
                FILESYSTEM.to_owned(),
                props(vec![("MountPoints", owned(points))]),
            ),
        ])
    }

    fn snap(objects: &Managed) -> Snapshot {
        snapshot_in(objects, &media_roots(None))
    }

    const USB: &str = "/org/freedesktop/UDisks2/drives/USB";
    const STICK: &str = "/org/freedesktop/UDisks2/block_devices/sdb1";

    fn object(name: &str) -> String {
        format!("/org/freedesktop/UDisks2/block_devices/{name}")
    }

    /// An encrypted volume's backing device on `drive`: a block device with no file system.
    fn backing(drive: &str) -> HashMap<String, Props> {
        let mut found = volume(drive, "", false, None);
        found.remove(FILESYSTEM);
        found
    }

    /// The cleartext device of an unlocked volume: it has no drive of its own, only its backing device.
    fn cleartext(backing: &str, label: &str, mount: &str) -> HashMap<String, Props> {
        let mut found = volume("/", label, false, Some(mount));
        found.get_mut(BLOCK).unwrap().insert(
            "CryptoBackingDevice".to_owned(),
            owned(ObjectPath::try_from(backing.to_owned()).unwrap()),
        );
        found
    }

    fn objects() -> Managed {
        let usb = "/org/freedesktop/UDisks2/drives/USB";
        let disk = "/org/freedesktop/UDisks2/drives/NVME";
        HashMap::from([
            (usb.to_owned(), drive(true, "usb", true)),
            (disk.to_owned(), drive(false, "pcie", false)),
            (
                "/org/freedesktop/UDisks2/block_devices/sdb1".to_owned(),
                volume(usb, "STICK", false, Some("/run/media/tan/STICK")),
            ),
            (
                "/org/freedesktop/UDisks2/block_devices/sdb2".to_owned(),
                volume(usb, "", false, None),
            ),
            (
                "/org/freedesktop/UDisks2/block_devices/sdb3".to_owned(),
                volume(usb, "Hidden", true, None),
            ),
            (
                "/org/freedesktop/UDisks2/block_devices/nvme0n1p2".to_owned(),
                volume(disk, "Autark", false, Some("/")),
            ),
        ])
    }

    #[test]
    fn only_the_removable_volumes_that_are_not_hidden_are_listed() {
        let snapshot = snap(&objects());
        let names: Vec<&str> = snapshot.volumes.iter().map(|v| v.name.as_str()).collect();
        // The system disk's volume and the hidden one are left out; an unlabelled one is named by size.
        assert_eq!(names, ["STICK", "8.0 GB Volume"]);
        assert_eq!(
            snapshot.volumes[0].mount,
            Some(PathBuf::from("/run/media/tan/STICK"))
        );
        assert_eq!(snapshot.volumes[1].mount, None);
        assert_eq!(snapshot.volumes[0].filesystem, "vfat");
        assert_eq!(snapshot.drives.len(), 1);
    }

    #[test]
    fn mounted_volumes_join_the_mount_table_once() {
        let snapshot = snap(&objects());
        let mut drives = vec![Drive {
            name: "STICK".to_owned(),
            path: PathBuf::from("/run/media/tan/STICK"),
            filesystem: "vfat".to_owned(),
            removable: true,
        }];
        add_udisks(&mut drives, &snapshot);
        assert_eq!(drives.len(), 1);
        drives.clear();
        add_udisks(&mut drives, &snapshot);
        assert_eq!(drives.len(), 1);
        assert_eq!(drives[0].path, PathBuf::from("/run/media/tan/STICK"));
        // Telling it the same twice changes nothing.
        assert!(set_snapshot(snapshot.clone()));
        assert!(!set_snapshot(snapshot));
        assert_eq!(unmounted().len(), 1);
        set_snapshot(Snapshot::default());
    }

    #[test]
    fn ejecting_powers_the_drive_off_once_its_last_volume_is_unmounted() {
        let snapshot = snap(&objects());
        let path = Path::new("/run/media/tan/STICK");
        let found = release(&snapshot, path).unwrap();
        assert_eq!(found.unmount, STICK);
        assert_eq!(found.then, Some((USB.to_owned(), Then::PowerOff)));
        assert!(found.last);
        // A drive that can't power off but holds media is ejected; one that does neither is just unmounted.
        let mut snapshot = snapshot;
        let info = |ejectable, can_power_off| DriveInfo {
            ejectable,
            can_power_off,
            mounted: vec![STICK.to_owned()],
        };
        snapshot.drives.insert(USB.to_owned(), info(true, false));
        assert_eq!(
            release(&snapshot, path).unwrap().then,
            Some((USB.to_owned(), Then::Eject))
        );
        snapshot.drives.insert(USB.to_owned(), info(false, false));
        assert_eq!(release(&snapshot, path).unwrap().then, None);
        // A mount UDisks2 doesn't know is for the caller's own `umount`.
        assert_eq!(release(&snapshot, Path::new("/mnt/other")), None);
    }

    #[test]
    fn a_mounted_hidden_partition_keeps_the_drive_busy() {
        let mut found = objects();
        // sdb3 is hidden (so it isn't listed) and mounted.
        found.insert(
            object("sdb3"),
            volume(USB, "Hidden", true, Some("/run/media/tan/Hidden")),
        );
        let snapshot = snap(&found);
        assert_eq!(snapshot.volumes.len(), 2);
        assert_eq!(
            snapshot.drives[USB].mounted,
            vec![STICK.to_owned(), object("sdb3")]
        );
        let release = release(&snapshot, Path::new("/run/media/tan/STICK")).unwrap();
        assert_eq!(release.then, None);
        assert!(!release.last);
    }

    #[test]
    fn an_unlocked_encrypted_volume_is_on_its_backing_drive_and_keeps_it_busy() {
        let mut found = objects();
        found.insert(object("sdb4"), backing(USB));
        found.insert(
            object("dm-0"),
            cleartext(&object("sdb4"), "SECRET", "/run/media/tan/SECRET"),
        );
        let snapshot = snap(&found);
        let names: Vec<&str> = snapshot.volumes.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["SECRET", "STICK", "8.0 GB Volume"]);
        assert_eq!(snapshot.volumes[0].drive, USB);
        // The plain volume can't power the drive off while the unlocked one is mounted...
        let plain = release(&snapshot, Path::new("/run/media/tan/STICK")).unwrap();
        assert_eq!((plain.then, plain.last), (None, false));
        // ...nor the unlocked one while the plain one is.
        let secret = release(&snapshot, Path::new("/run/media/tan/SECRET")).unwrap();
        assert_eq!(secret.unmount, object("dm-0"));
        // Locked again once unmounted, so the drive can be powered off.
        assert_eq!(secret.lock, Some(object("sdb4")));
        assert_eq!(plain.lock, None);
        assert_eq!(secret.then, None);
        // Alone on the drive, it is the last.
        found.remove(&object("sdb1"));
        let alone = release(&snap(&found), Path::new("/run/media/tan/SECRET")).unwrap();
        assert_eq!(alone.then, Some((USB.to_owned(), Then::PowerOff)));
        assert!(alone.last);
        // A locked one (cleartext device not there, nothing mounted) doesn't count.
        found.remove(&object("dm-0"));
        assert!(snap(&found).drives[USB].mounted.is_empty());
    }

    #[test]
    fn a_drive_with_one_partition_outside_the_media_folders_is_only_let_go_of_by_umount() {
        let mut found = objects();
        found.insert(object("sdb3"), volume(USB, "Data", false, Some("/data")));
        found.insert(
            object("sdb5"),
            volume(USB, "photos", false, Some("/mnt/photos")),
        );
        assert_eq!(release(&snap(&found), Path::new("/mnt/photos")), None);
    }

    #[test]
    fn a_drive_holding_a_mount_outside_the_media_folders_is_a_system_disk_and_is_left_out() {
        let mut found = objects();
        // A system disk on USB: its root partition is hidden, and mounted at /.
        found.insert(object("sdb5"), volume(USB, "root", true, Some("/")));
        let snapshot = snap(&found);
        assert!(snapshot.volumes.is_empty());
        assert!(snapshot.drives.is_empty());
        assert_eq!(snapshot.left_out, [USB]);
        // Mounted under /mnt is a media mount.
        found.insert(object("sdb5"), volume(USB, "root", true, Some("/mnt/data")));
        assert_eq!(snap(&found).volumes.len(), 2);
        // The folder itself isn't: /mnt can hold anything.
        found.insert(object("sdb5"), volume(USB, "root", true, Some("/mnt")));
        assert!(snap(&found).volumes.is_empty());
    }

    #[test]
    fn the_media_folders_can_be_extended_by_the_environment() {
        assert_eq!(media_roots(None).len(), 3);
        let roots = media_roots(Some("/tmp/a::/tmp/b"));
        assert_eq!(roots.len(), 5);
        assert_eq!(roots[3], PathBuf::from("/tmp/a"));
        assert_eq!(roots[4], PathBuf::from("/tmp/b"));
    }

    #[test]
    fn a_mount_point_is_read_without_its_nul() {
        assert_eq!(
            path_of(b"/run/media/a b\0".to_vec()),
            PathBuf::from("/run/media/a b")
        );
        assert_eq!(path_of(b"/x".to_vec()), PathBuf::from("/x"));
    }
}
