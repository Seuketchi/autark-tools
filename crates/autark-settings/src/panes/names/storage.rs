//! What search and the shell are told about the Storage page.

use super::super::Names;

pub const NAMES: Names = Names {
    rows: &[
        ("Disks", &[]),
        ("Empty Trash", &[]),
        ("Caches", &[]),
        ("Cache", &[]),
        ("Free up space", &[]),
        ("Cleaner", &[]),
        ("Clean up", &[]),
        ("Thumbnails", &[]),
        ("Free up", &[]),
    ],
    also: &["Disk", "Drive", "Disk space", "Clear the cache", "Reclaim"],
    ..Names::NONE
};
