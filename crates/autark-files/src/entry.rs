//! What a folder holds: one `Entry` per file, with what the views and the info pane show.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use autark_common::files::Trashed;
use gtk::{gio, glib};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub content_type: String,
    /// A symbolic link; the other fields describe what it points at.
    pub link: bool,
    /// A link whose target is gone; it shows as a file.
    pub broken: bool,
    /// A FIFO, socket or device: listed, but never opened or read.
    pub special: bool,
    /// Dotfiles for now; kept in the listing but dimmed when Show Hidden is on.
    pub hidden: bool,
    /// Set for items shown in the Trash.
    pub trashed: Option<Trashed>,
}

/// What a row is, for grouping, filtering by kind and picking an icon.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Category {
    Folder,
    Image,
    Video,
    Audio,
    Document,
    Archive,
    Code,
    Other,
}

impl Entry {
    pub fn read(path: &Path) -> Option<Self> {
        use std::os::unix::fs::FileTypeExt;

        let name = path.file_name()?.to_string_lossy().into_owned();
        let own = path.symlink_metadata().ok()?;
        let link = own.file_type().is_symlink();
        // A link shows as what it points at; a broken one as a file.
        let (metadata, broken) = match path.metadata() {
            Ok(target) => (target, false),
            Err(_) if link => (own, true),
            Err(_) => return None,
        };
        let kind = metadata.file_type();
        let is_dir = metadata.is_dir();
        // Only the name and the file type are looked at, so a FIFO is never opened.
        let special_type = if kind.is_fifo() {
            Some("inode/fifo")
        } else if kind.is_socket() {
            Some("inode/socket")
        } else if kind.is_block_device() {
            Some("inode/blockdevice")
        } else if kind.is_char_device() {
            Some("inode/chardevice")
        } else {
            None
        };
        let content_type = if is_dir {
            "inode/directory".to_owned()
        } else if let Some(special) = special_type {
            special.to_owned()
        } else {
            gio::content_type_guess(Some(&name), None).0.to_string()
        };
        Some(Self {
            path: path.to_path_buf(),
            hidden: name.starts_with('.'),
            name,
            is_dir,
            size: metadata.len(),
            modified: metadata.modified().ok(),
            content_type,
            link,
            broken,
            special: special_type.is_some(),
            trashed: None,
        })
    }

    pub fn trashed(item: &Trashed) -> Option<Self> {
        let mut entry = Self::read(&item.path)?;
        if let Some(name) = item.original.file_name() {
            entry.name = name.to_string_lossy().into_owned();
        }
        entry.trashed = Some(item.clone());
        Some(entry)
    }

    /// The name as one line of text: a newline or another control character in it
    /// shows as its control picture ("\n" as "␊") instead of breaking the row.
    pub fn display_name(&self) -> String {
        self.name
            .chars()
            .map(|c| match c {
                '\0'..='\u{1f}' => char::from_u32(0x2400 + c as u32).unwrap_or('\u{fffd}'),
                '\u{7f}' => '\u{2421}',
                // Line and paragraph separators break a label just as a newline does.
                '\u{2028}' | '\u{2029}' => '\u{2424}',
                '\u{80}'..='\u{9f}' => '\u{fffd}',
                c => c,
            })
            .collect()
    }

    pub fn category(&self) -> Category {
        if self.is_dir {
            return Category::Folder;
        }
        let kind = self.content_type.as_str();
        let is = |parent: &str| gio::content_type_is_a(kind, parent);
        if kind.starts_with("image/") {
            Category::Image
        } else if kind.starts_with("video/") {
            Category::Video
        } else if kind.starts_with("audio/") {
            Category::Audio
        } else if is("application/x-archive")
            || is("application/zip")
            || is("application/x-compressed-tar")
            || is("application/x-tar")
            || is("application/gzip")
            || is("application/x-7z-compressed")
            || is("application/x-xz")
        {
            Category::Archive
        } else if is("application/pdf")
            || is("application/rtf")
            || is("application/msword")
            || is("application/vnd.oasis.opendocument.text")
            || is("application/vnd.openxmlformats-officedocument.wordprocessingml.document")
            || is("text/markdown")
            || is("text/html")
        {
            Category::Document
        } else if [
            "text/rust",
            "text/x-rust",
            "text/x-csrc",
            "text/x-chdr",
            "text/x-c++src",
            "text/x-python",
            "text/x-java",
            "text/x-go",
            "text/x-lua",
            "text/x-perl",
            "text/x-ruby",
            "text/x-sql",
            "text/css",
            "text/javascript",
            "text/typescript",
            "text/x-script",
            "text/x-source",
            "application/javascript",
            "application/json",
            "application/x-shellscript",
        ]
        .iter()
        .any(|code| is(code))
        {
            Category::Code
        } else if is("text/plain") {
            Category::Document
        } else {
            Category::Other
        }
    }

    pub fn is_image(&self) -> bool {
        self.content_type.starts_with("image/")
    }

    pub fn is_text(&self) -> bool {
        gio::content_type_is_a(&self.content_type, "text/plain")
    }

    /// "Folder", "Markdown document".
    pub fn kind(&self) -> String {
        if self.is_dir {
            return "Folder".to_owned();
        }
        let description = gio::content_type_get_description(&self.content_type).to_string();
        let mut chars = description.chars();
        chars.next().map_or_else(String::new, |first| {
            first.to_uppercase().chain(chars).collect()
        })
    }

    /// The badge on a document's icon: its extension, up to four letters.
    pub fn badge(&self) -> String {
        match self.name.rfind('.') {
            Some(dot) if dot > 0 => self.name[dot + 1..]
                .chars()
                .take(4)
                .collect::<String>()
                .to_uppercase(),
            _ => String::new(),
        }
    }

    /// How many items a folder holds, hidden ones left out.
    pub fn children(&self) -> Option<usize> {
        let entries = std::fs::read_dir(&self.path).ok()?;
        Some(
            entries
                .flatten()
                .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
                .count(),
        )
    }
}

/// A folder's entries that `keep` accepts, folders first, names in natural order ("2" before
/// "10"), and how many it left out.
pub fn scan(dir: &Path, keep: impl Fn(&Entry) -> bool) -> std::io::Result<(Vec<Entry>, usize)> {
    let all: Vec<Entry> = std::fs::read_dir(dir)?
        .flatten()
        .filter_map(|entry| Entry::read(&entry.path()))
        .collect();
    let total = all.len();
    let mut entries: Vec<Entry> = all.into_iter().filter(|entry| keep(entry)).collect();
    let left_out = total - entries.len();
    sort(&mut entries, Sort::Name, false);
    Ok((entries, left_out))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sort {
    #[default]
    Name,
    Size,
    Modified,
    Kind,
}

/// Folders always come first; `descending` flips the order within each group.
pub fn sort(entries: &mut [Entry], by: Sort, descending: bool) {
    entries.sort_by(|a, b| {
        let order = compare(a, b, by);
        b.is_dir
            .cmp(&a.is_dir)
            .then(if descending { order.reverse() } else { order })
    });
}

/// The order within folders or within files.
pub fn compare(a: &Entry, b: &Entry, by: Sort) -> Ordering {
    let by_name = || natural(&a.name, &b.name);
    match by {
        Sort::Name => by_name(),
        Sort::Size => a.size.cmp(&b.size).then_with(by_name),
        Sort::Modified => a.modified.cmp(&b.modified).then_with(by_name),
        Sort::Kind => a.content_type.cmp(&b.content_type).then_with(by_name),
    }
}

/// Compares names ignoring case, with runs of digits compared as numbers.
pub fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    // Case only decides between names that are otherwise the same.
    let mut by_case = Ordering::Equal;
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return by_case,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let take = |chars: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut digits = String::new();
                    while let Some(c) = chars.peek().copied().filter(char::is_ascii_digit) {
                        digits.push(c);
                        chars.next();
                    }
                    digits
                };
                let (x, y) = (take(&mut a), take(&mut b));
                let (tx, ty) = (x.trim_start_matches('0'), y.trim_start_matches('0'));
                let order = tx
                    .len()
                    .cmp(&ty.len())
                    .then_with(|| tx.cmp(ty))
                    .then_with(|| x.len().cmp(&y.len()));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                let order = x.to_lowercase().cmp(y.to_lowercase());
                if order != Ordering::Equal {
                    return order;
                }
                by_case = by_case.then(x.cmp(&y));
                a.next();
                b.next();
            }
        }
    }
}

/// "4 KB", "1.2 MB", in powers of 1000 as the rest of the desktop shows sizes.
pub fn size(bytes: u64) -> String {
    match bytes {
        1 => "1 byte".to_owned(),
        0..1_000 => format!("{bytes} bytes"),
        1_000..1_000_000 => format!("{} KB", bytes / 1_000),
        1_000_000..1_000_000_000 => format!("{:.1} MB", bytes as f64 / 1e6),
        _ => format!("{:.1} GB", bytes as f64 / 1e9),
    }
}

/// A count with thousands separators: "20,000".
pub fn count(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The bar's clock setting, which Settings > Date & Time switches between 24 and 12 hours.
#[derive(Deserialize, Default)]
#[serde(default)]
struct BarClock {
    clock_format: String,
}

/// Whether times show on the 12-hour clock, as the bar's clock does. Read once.
fn twelve_hour() -> bool {
    static TWELVE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *TWELVE.get_or_init(|| is_twelve(&autark_common::config::load::<BarClock>("bar").clock_format))
}

fn is_twelve(clock_format: &str) -> bool {
    ["%p", "%I", "%-I", "%l"]
        .iter()
        .any(|part| clock_format.contains(part))
}

/// How today's and yesterday's times are written.
fn day_formats(twelve: bool) -> (&'static str, &'static str) {
    if twelve {
        ("Today %-I:%M %p", "Yesterday %-I:%M %p")
    } else {
        ("Today %H:%M", "Yesterday %H:%M")
    }
}

/// "Today 14:32" (or "Today 2:32 PM" on the 12-hour clock), "Yesterday 09:10", "16 Oct 2026".
pub fn date(time: Option<SystemTime>) -> String {
    let Some(seconds) = time.and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
    else {
        return String::new();
    };
    let (Ok(when), Ok(now)) = (
        glib::DateTime::from_unix_local(seconds.as_secs() as i64),
        glib::DateTime::now_local(),
    ) else {
        return String::new();
    };
    let same_day = |a: &glib::DateTime, b: &glib::DateTime| {
        a.year() == b.year() && a.day_of_year() == b.day_of_year()
    };
    let (today, yesterday) = day_formats(twelve_hour());
    let format = if same_day(&when, &now) {
        today
    } else if now
        .add_days(-1)
        .is_ok_and(|yesterday| same_day(&when, &yesterday))
    {
        yesterday
    } else {
        "%-d %b %Y"
    };
    when.format(format).map(String::from).unwrap_or_default()
}

/// A path with the home folder shown as `~`.
pub fn tilde(path: &Path) -> String {
    tilde_in(path, &glib::home_dir())
}

/// [`tilde`] for a given home folder.
pub fn tilde_in(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_follow_the_bars_twelve_hour_clock() {
        assert!(is_twelve("%a %-d %b  %-I:%M %p"));
        assert!(!is_twelve("%a %-d %b  %H:%M"));
        assert!(!is_twelve(""));
        let when = glib::DateTime::from_local(2026, 12, 21, 14, 5, 0.0).unwrap();
        let (today, _) = day_formats(true);
        assert_eq!(when.format(today).unwrap(), "Today 2:05 PM");
        let (today, _) = day_formats(false);
        assert_eq!(when.format(today).unwrap(), "Today 14:05");
    }

    #[test]
    fn natural_order() {
        let mut names = vec!["file10", "File2", "file1", "a", "B", "file02"];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(names, vec!["a", "B", "file1", "File2", "file02", "file10"]);
    }

    #[test]
    fn sizes() {
        assert_eq!(size(0), "0 bytes");
        assert_eq!(size(1), "1 byte");
        assert_eq!(size(512), "512 bytes");
        assert_eq!(size(4_096), "4 KB");
        assert_eq!(size(1_234_567), "1.2 MB");
    }

    #[test]
    fn counts_have_separators() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1_000), "1,000");
        assert_eq!(count(20_000), "20,000");
        assert_eq!(count(1_234_567), "1,234,567");
    }

    /// A fresh folder under the system temp folder, removed when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("autark-files-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn mkfifo(path: &Path) {
        let status = std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn a_fifo_is_special_and_never_opened() {
        let dir = Scratch::new("fifo");
        let fifo = dir.0.join("pipe");
        mkfifo(&fifo);
        // Opening a FIFO with no writer would block this test forever.
        let entry = Entry::read(&fifo).unwrap();
        assert!(entry.special);
        assert!(!entry.is_dir && !entry.link && !entry.broken);
        assert_eq!(entry.content_type, "inode/fifo");
        assert!(!entry.is_text());
        assert_eq!(entry.category(), Category::Other);
    }

    #[test]
    fn a_dangling_link_is_broken() {
        let dir = Scratch::new("dangling");
        let link = dir.0.join("gone");
        std::os::unix::fs::symlink(dir.0.join("missing"), &link).unwrap();
        let entry = Entry::read(&link).unwrap();
        assert!(entry.link && entry.broken);
        assert!(!entry.is_dir && !entry.special);
    }

    #[test]
    fn a_good_link_shows_its_target() {
        let dir = Scratch::new("link");
        std::fs::create_dir(dir.0.join("real")).unwrap();
        std::os::unix::fs::symlink(dir.0.join("real"), dir.0.join("alias")).unwrap();
        let entry = Entry::read(&dir.0.join("alias")).unwrap();
        assert!(entry.link && !entry.broken && entry.is_dir);
        assert_eq!(entry.category(), Category::Folder);
    }

    #[test]
    fn a_newline_in_a_name_shows_on_one_line() {
        let dir = Scratch::new("newline");
        let path = dir.0.join("two\nlines\ttab");
        std::fs::write(&path, "x").unwrap();
        let entry = Entry::read(&path).unwrap();
        assert_eq!(entry.name, "two\nlines\ttab");
        let shown = entry.display_name();
        assert!(!shown.chars().any(char::is_control), "{shown:?}");
        assert_eq!(shown, "two\u{240a}lines\u{2409}tab");
        let odd = dir.0.join("a\u{2028}b\u{2029}c");
        std::fs::write(&odd, "x").unwrap();
        let separators = Entry::read(&odd).unwrap();
        assert_eq!(separators.display_name(), "a\u{2424}b\u{2424}c");
    }

    #[test]
    fn scan_counts_what_it_leaves_out() {
        let dir = Scratch::new("scan");
        for name in ["a.txt", ".dot", "b.txt"] {
            std::fs::write(dir.0.join(name), "").unwrap();
        }
        let (shown, left_out) = scan(&dir.0, |entry| !entry.hidden).unwrap();
        let names: Vec<_> = shown.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(names, ["a.txt", "b.txt"]);
        assert_eq!(left_out, 1);
        let (all, left_out) = scan(&dir.0, |_| true).unwrap();
        assert_eq!((all.len(), left_out), (3, 0));
        assert!(all.iter().any(|entry| entry.hidden && entry.name == ".dot"));
    }

    #[test]
    fn categories() {
        let category = |name: &str| {
            Entry {
                path: PathBuf::from(name),
                name: name.to_owned(),
                is_dir: false,
                size: 0,
                modified: None,
                content_type: gio::content_type_guess(Some(name), None).0.to_string(),
                link: false,
                broken: false,
                special: false,
                hidden: false,
                trashed: None,
            }
            .category()
        };
        assert_eq!(category("a.png"), Category::Image);
        assert_eq!(category("a.mp4"), Category::Video);
        assert_eq!(category("a.mp3"), Category::Audio);
        assert_eq!(category("a.zip"), Category::Archive);
        assert_eq!(category("a.pdf"), Category::Document);
        assert_eq!(category("a.rs"), Category::Code);
        assert_eq!(category("a.py"), Category::Code);
        assert_eq!(category("a.sh"), Category::Code);
    }

    #[test]
    fn tilde_in_a_given_home() {
        let home = Path::new("/h/me");
        assert_eq!(tilde_in(home, home), "~");
        assert_eq!(tilde_in(Path::new("/h/me/Documents"), home), "~/Documents");
        assert_eq!(tilde_in(Path::new("/srv"), home), "/srv");
    }
}
