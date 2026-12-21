//! Reading and writing archives through `bsdtar` (libarchive), which knows zip, tar with gzip, bzip2, xz and zstd, 7z
//! and more. Nothing here overwrites a file: extraction goes into a fresh folder beside its destination and is
//! moved into place under names that are free. Names are handled as bytes, so a name that isn't UTF-8 (or is
//! written in an old Windows encoding) comes out as it went in, and a long job can be watched and stopped.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// What a stopped job fails with.
pub const CANCELLED: &str = "cancelled";

/// The name encodings offered for an archive whose names aren't UTF-8 (zips from older Windows): what to show,
/// and what libarchive calls it. The first is the names as they are stored.
pub const ENCODINGS: [(&str, Option<&str>); 8] = [
    ("Names as stored", None),
    ("Western (Windows 1252)", Some("CP1252")),
    ("Western (DOS 437)", Some("CP437")),
    ("Central European (1250)", Some("CP1250")),
    ("Cyrillic (1251)", Some("CP1251")),
    ("Japanese (Shift JIS)", Some("CP932")),
    ("Chinese (GBK)", Some("GBK")),
    ("Korean (949)", Some("CP949")),
];

/// Told the bytes done and the bytes in all as a job goes; answers whether to go on.
pub type Watch<'a> = &'a mut dyn FnMut(u64, u64) -> bool;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// As the archive names it, to show; a folder ends in `/`. Bytes that aren't UTF-8 show as �.
    pub path: String,
    /// The same name byte for byte, to pick it out again.
    pub exact: OsString,
    pub size: u64,
    pub dir: bool,
    pub modified: String,
}

/// What is in an archive, and what of it couldn't be read: a name in another encoding, a damaged part.
#[derive(Clone, Debug, Default)]
pub struct Listing {
    pub entries: Vec<Entry>,
    pub problems: Vec<String>,
}

impl Listing {
    /// Whether some names aren't UTF-8 or couldn't be turned into it: likely written in another encoding.
    pub fn odd_names(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.exact.to_str().is_none())
            || self.problems.iter().any(|problem| {
                problem.contains("convert") || problem.contains("unreadable filename")
            })
    }
}

/// What an extraction put down, and what of the archive didn't come out (each with why).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extracted {
    pub made: Vec<PathBuf>,
    pub failed: Vec<String>,
}

/// bsdtar's printed names back to bytes: it writes `\\` for a backslash, `\n` and the like for controls, and
/// `\ooo` for a byte it can't print.
fn unescape(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] == b'\\' && i + 1 < text.len() {
            let next = text[i + 1];
            let control = match next {
                b'\\' => Some(b'\\'),
                b'a' => Some(7),
                b'b' => Some(8),
                b't' => Some(9),
                b'n' => Some(10),
                b'v' => Some(11),
                b'f' => Some(12),
                b'r' => Some(13),
                _ => None,
            };
            if let Some(byte) = control {
                out.push(byte);
                i += 2;
                continue;
            }
            if let Some(digits) = text.get(i + 1..i + 4)
                && digits.iter().all(|digit| (b'0'..=b'7').contains(digit))
            {
                let value = digits
                    .iter()
                    .fold(0u32, |value, digit| value * 8 + u32::from(digit - b'0'));
                if let Ok(byte) = u8::try_from(value) {
                    out.push(byte);
                    i += 4;
                    continue;
                }
            }
        }
        out.push(text[i]);
        i += 1;
    }
    out
}

/// A name as a pattern that matches only itself: bsdtar reads `[ ] * ?` and `\` in the names it's given as a pattern.
fn exact_pattern(name: &OsStr) -> OsString {
    let mut out = Vec::with_capacity(name.len());
    for &byte in name.as_bytes() {
        if matches!(byte, b'\\' | b'[' | b']' | b'*' | b'?') {
            out.push(b'\\');
        }
        out.push(byte);
    }
    OsString::from_vec(out)
}

/// One line of `bsdtar -tv`: `-rw-r--r--  0 user group  1234 Oct 19 12:00 path/to file`.
fn parse(line: &str) -> Option<Entry> {
    let mut rest = line;
    let mut field = || {
        rest = rest.trim_start();
        let end = rest.find(char::is_whitespace)?;
        let (word, tail) = rest.split_at(end);
        rest = tail;
        Some(word)
    };
    let permissions = field()?;
    let _links = field()?;
    let _owner = field()?;
    let _group = field()?;
    let size = field()?.parse().ok()?;
    let (month, day, when) = (field()?, field()?, field()?);
    let mut path = rest.trim_start();
    if path.is_empty() {
        return None;
    }
    // A link is listed with what it points at.
    if permissions.starts_with('l') {
        if let Some((name, _)) = path.split_once(" -> ") {
            path = name;
        }
    } else if permissions.starts_with('h')
        && let Some((name, _)) = path.split_once(" link to ")
    {
        path = name;
    }
    let exact = OsString::from_vec(unescape(path.as_bytes()));
    Some(Entry {
        dir: permissions.starts_with('d') || path.ends_with('/'),
        path: exact.to_string_lossy().into_owned(),
        exact,
        size,
        modified: format!("{month} {day} {when}"),
    })
}

/// An entry's `modified` as the clock setting shows it: bsdtar writes `Oct 19 12:00` (or the year for an old one), and
/// with the 12-hour clock that reads `Oct 19 12:00 PM`.
pub fn modified_as(modified: &str, twelve: bool) -> String {
    let Some((date, when)) = modified.rsplit_once(' ') else {
        return modified.to_owned();
    };
    let time = when
        .split_once(':')
        .and_then(|(hour, minute)| Some((hour.parse::<u32>().ok()?, minute.parse::<u32>().ok()?)));
    match time {
        Some((hour, minute)) if twelve && hour < 24 && minute < 60 => {
            format!("{date} {}", autark_common::hours::hm(hour, minute, true))
        }
        _ => modified.to_owned(),
    }
}

/// What bsdtar complained of, one line each, without the line that only says it complained before.
fn complaints(stderr: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(stderr)
        .lines()
        .map(|line| line.trim().trim_start_matches("bsdtar: ").to_owned())
        .filter(|line| !line.is_empty() && !line.starts_with("Error exit delayed"))
        .collect()
}

/// bsdtar, reading names as UTF-8 whatever the session's language, or as `names` when it's given.
fn bsdtar(names: Option<&str>) -> Command {
    let mut command = Command::new("bsdtar");
    command.env("LC_ALL", "C.UTF-8");
    if let Some(names) = names {
        command.arg("--options").arg(format!("hdrcharset={names}"));
    }
    command
}

/// Lists `archive`, reading its names as `names` when given. A part that can't be read (a name in another
/// encoding, a damaged entry) is a problem of the listing, not a failure of it: the rest is still listed.
pub fn list(archive: &Path, names: Option<&str>) -> Result<Listing, String> {
    let output = bsdtar(names)
        .arg("-tvf")
        .arg(archive)
        .output()
        .map_err(|error| format!("bsdtar: {error}"))?;
    let entries: Vec<Entry> = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(parse)
        .collect();
    let problems = complaints(&output.stderr);
    if !output.status.success() {
        if entries.is_empty() {
            return Err(problems
                .into_iter()
                .next()
                .unwrap_or_else(|| "bsdtar failed".to_owned()));
        }
        return Ok(Listing { entries, problems });
    }
    Ok(Listing {
        entries,
        problems: Vec::new(),
    })
}

/// The first part of each path, once: what unpacking puts down at the top.
pub fn top_level(entries: &[Entry]) -> Vec<String> {
    let mut tops: Vec<String> = Vec::new();
    for entry in entries {
        let path = entry.path.trim_start_matches("./");
        if let Some(top) = path.split('/').find(|part| !part.is_empty())
            && !tops.iter().any(|known| known == top)
        {
            tops.push(top.to_owned());
        }
    }
    tops
}

/// What an archive's folder is called when it has none of its own: its file name without the archive extensions.
pub fn stem(archive: &Path) -> String {
    let name = archive
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let lower = name.to_lowercase();
    for extension in [
        ".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.lz", ".tgz", ".tbz2", ".txz", ".tar",
        ".zip", ".7z", ".rar", ".gz", ".bz2", ".xz", ".zst", ".jar",
    ] {
        if lower.ends_with(extension) && name.len() > extension.len() {
            return name[..name.len() - extension.len()].to_owned();
        }
    }
    name
}

/// How a bsdtar run with `-v` ended: whether it succeeded, and what went wrong, each with why.
struct Ran {
    ok: bool,
    failed: Vec<String>,
}

/// Runs `command`, a bsdtar with `-v`, which names each entry on its error output as it starts (`x name` or
/// `a name`, with `: why` after it when that entry failed). `size_of` says how big an entry is, so `watch` hears the bytes
/// done; when it says stop, bsdtar is killed and this fails with [`CANCELLED`].
fn run(
    mut command: Command,
    total: u64,
    size_of: &dyn Fn(&[u8]) -> Option<u64>,
    watch: Watch,
) -> Result<Ran, String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("bsdtar: {error}"))?;
    let (send, lines) = std::sync::mpsc::channel::<Vec<u8>>();
    let stderr = child.stderr.take();
    let reader = std::thread::spawn(move || {
        if let Some(stderr) = stderr {
            for line in BufReader::new(stderr).split(b'\n').map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        }
    });
    let (mut done, mut current) = (0u64, 0u64);
    let mut failed = Vec::new();
    let mut go_on = watch(0, total);
    while go_on {
        match lines.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => {
                if let Some(name) = line
                    .strip_prefix(b"x ")
                    .or_else(|| line.strip_prefix(b"a "))
                {
                    done += current;
                    current = 0;
                    // The whole line is the name, or the name then ": why", where it failed.
                    let mut cut = Some(name.len());
                    while let Some(end) = cut {
                        let unescaped = unescape(&name[..end]);
                        if let Some(size) = size_of(&unescaped) {
                            current = size;
                            break;
                        }
                        cut = name[..end].windows(2).rposition(|pair| pair == b": ");
                    }
                    let end = cut.unwrap_or_else(|| {
                        name.windows(2)
                            .position(|pair| pair == b": ")
                            .unwrap_or(name.len())
                    });
                    if end < name.len() {
                        failed.push(format!(
                            "{}{}",
                            String::from_utf8_lossy(&unescape(&name[..end])),
                            String::from_utf8_lossy(&name[end..])
                        ));
                    }
                } else {
                    failed.extend(complaints(&line));
                }
                go_on = watch(done, total);
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => go_on = watch(done, total),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    if !go_on {
        let _ = child.kill();
        let _ = child.wait();
        let _ = reader.join();
        return Err(CANCELLED.to_owned());
    }
    let status = child.wait().map_err(|error| format!("bsdtar: {error}"))?;
    let _ = reader.join();
    if status.success() {
        watch(total, total);
    }
    Ok(Ran {
        ok: status.success(),
        failed,
    })
}

/// Renames `from` to `to`. A folder that is read-only (some archives make their folders so) can't be moved into
/// another folder, its `..` having to change: it is made writable for the move and gets its mode back after.
fn move_out(from: &Path, to: &Path) -> std::io::Result<()> {
    let metadata = from.symlink_metadata()?;
    let mode = metadata.permissions().mode() & 0o7777;
    let locked = metadata.is_dir() && mode & 0o200 == 0;
    if locked {
        std::fs::set_permissions(from, std::fs::Permissions::from_mode(mode | 0o200))?;
    }
    let moved = std::fs::rename(from, to);
    if locked {
        let now = if moved.is_ok() { to } else { from };
        let _ = std::fs::set_permissions(now, std::fs::Permissions::from_mode(mode));
    }
    moved
}

/// Takes `selected` (everything, when empty) out of `archive` into `dest`, reading names as `names` when given, and says
/// what was put there. Everything comes out into a hidden folder in `dest` first: a lone top-level folder is moved up
/// as it is, loose files go into a folder named for the archive, and whatever is already there is left alone, as the
/// new things take free names. What did come out stays when part of the archive is damaged, and the parts that
/// didn't are named in `failed`. A stopped job leaves nothing behind.
pub fn extract(
    archive: &Path,
    dest: &Path,
    selected: &[OsString],
    entries: &[Entry],
    names: Option<&str>,
    watch: Watch,
) -> Result<Extracted, String> {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |time| time.subsec_nanos());
    let work = dest.join(format!(".autark-extracting-{}-{nonce}", std::process::id()));
    std::fs::create_dir_all(&work).map_err(|error| format!("{}: {error}", dest.display()))?;
    let result = (|| {
        let chosen = |entry: &Entry| {
            selected.is_empty()
                || selected.iter().any(|name| {
                    entry.exact == *name
                        || (entry.exact.as_bytes().starts_with(name.as_bytes())
                            && (name.as_bytes().ends_with(b"/")
                                || entry.exact.as_bytes().get(name.len()) == Some(&b'/')))
                })
        };
        let sizes: HashMap<&[u8], u64> = entries
            .iter()
            .map(|entry| (entry.exact.as_bytes(), entry.size))
            .collect();
        let total = entries
            .iter()
            .filter(|entry| chosen(entry))
            .map(|entry| entry.size)
            .sum();
        let mut command = bsdtar(names);
        command.arg("-xvf").arg(archive).arg("-C").arg(&work);
        if !selected.is_empty() {
            command
                .arg("--")
                .args(selected.iter().map(|name| exact_pattern(name)));
        }
        let ran = run(command, total, &|name| sizes.get(name).copied(), watch)?;
        let mut found: Vec<PathBuf> = std::fs::read_dir(&work)
            .map_err(|error| error.to_string())?
            .flatten()
            .map(|entry| entry.path())
            .collect();
        found.sort();
        let mut failed = Vec::new();
        if !ran.ok {
            failed = ran.failed;
            if failed.is_empty() {
                failed.push("bsdtar failed".to_owned());
            }
            if found.is_empty() {
                return Err(failed.join("; "));
            }
        }
        let mut made = Vec::new();
        let whole = selected.is_empty();
        if whole && found.len() > 1 && top_level(entries).len() > 1 {
            // Loose files: into a folder of their own, so they don't spill into the one that holds the archive.
            let folder = autark_common::files::free_name(dest, &stem(archive));
            std::fs::create_dir(&folder)
                .map_err(|error| format!("{}: {error}", folder.display()))?;
            for path in &found {
                let target = folder.join(path.file_name().unwrap_or_default());
                move_out(path, &target)
                    .map_err(|error| format!("{}: {error}", target.display()))?;
            }
            made.push(folder);
        } else {
            for path in &found {
                let target =
                    autark_common::files::free_name_os(dest, path.file_name().unwrap_or_default());
                move_out(path, &target)
                    .map_err(|error| format!("{}: {error}", target.display()))?;
                made.push(target);
            }
        }
        Ok(Extracted { made, failed })
    })();
    // What was left in it can be read-only folders: a plain delete would leave them.
    let _ = autark_common::files::remove_tree(&work);
    result
}

/// Whether every name in these trees is UTF-8.
fn all_utf8(paths: &[PathBuf]) -> bool {
    paths.iter().all(|path| {
        path.file_name().is_none_or(|name| name.to_str().is_some())
            && (!path
                .symlink_metadata()
                .is_ok_and(|metadata| metadata.is_dir())
                || std::fs::read_dir(path).is_ok_and(|children| {
                    all_utf8(
                        &children
                            .flatten()
                            .map(|child| child.path())
                            .collect::<Vec<_>>(),
                    )
                }))
    })
}

/// Packs `files` (all in one folder) into an archive beside them: a zip, or `tar.gz` when `tar` is set. It's named for
/// the file when there's one, and "Archive" when there are several, and takes a free name. A stopped job leaves no
/// archive behind.
pub fn compress(files: &[PathBuf], tar: bool, watch: Watch) -> Result<PathBuf, String> {
    let first = files.first().ok_or("nothing to pack")?;
    let parent = first
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if files.iter().any(|file| {
        file.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            != parent
    }) {
        return Err("pack files from one folder at a time".to_owned());
    }
    let mut name = if files.len() == 1 {
        first.file_name().unwrap_or_default().to_owned()
    } else {
        OsString::from("Archive")
    };
    name.push(if tar { ".tar.gz" } else { ".zip" });
    let out = autark_common::files::free_name_os(parent, &name);
    let mut command = bsdtar(None);
    // A zip marks its names as UTF-8 when made in a UTF-8 language, even a name that isn't, and then can't be read
    // back: with names that aren't, they are written as plain bytes, unmarked.
    if !tar && !all_utf8(files) {
        command.env("LC_ALL", "C");
    }
    // Each name goes in as "./name", so one starting with "@" (another archive, to bsdtar) or "-" (an option) is
    // read as a name, and the "./" is taken off again inside the archive.
    command
        .arg("-a")
        .arg("-cvf")
        .arg(&out)
        .arg("-C")
        .arg(parent)
        .arg("-s")
        .arg(r"|^\./||");
    for file in files {
        let mut name = OsString::from("./");
        name.push(file.file_name().ok_or("a file without a name")?);
        command.arg(name);
    }
    let total = autark_common::files::measure(files).0;
    let size_of = |name: &[u8]| {
        let metadata = parent
            .join(OsStr::from_bytes(name))
            .symlink_metadata()
            .ok()?;
        Some(if metadata.is_file() {
            metadata.len()
        } else {
            0
        })
    };
    match run(command, total, &size_of, watch) {
        Ok(Ran { ok: true, .. }) => Ok(out),
        Ok(Ran { failed, .. }) => {
            let _ = std::fs::remove_file(&out);
            Err(failed
                .into_iter()
                .next()
                .unwrap_or_else(|| "bsdtar failed".to_owned()))
        }
        Err(error) => {
            let _ = std::fs::remove_file(&out);
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch folder that goes when the test does.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("autark-archive-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            // Some tests leave read-only folders.
            let _ = autark_common::files::remove_tree(&self.0);
        }
    }

    /// Goes on, whatever it is told.
    fn quiet() -> impl FnMut(u64, u64) -> bool {
        |_, _| true
    }

    fn pack(files: &[PathBuf], tar: bool) -> PathBuf {
        compress(files, tar, &mut quiet()).unwrap()
    }

    fn unpack(
        archive: &Path,
        dest: &Path,
        selected: &[OsString],
        entries: &[Entry],
    ) -> Vec<PathBuf> {
        let done = extract(archive, dest, selected, entries, None, &mut quiet()).unwrap();
        assert!(done.failed.is_empty(), "{:?}", done.failed);
        done.made
    }

    fn entries(archive: &Path) -> Vec<Entry> {
        let listing = list(archive, None).unwrap();
        assert!(listing.problems.is_empty(), "{:?}", listing.problems);
        listing.entries
    }

    /// Bytes that don't pack small, without a random crate.
    fn noise(len: usize) -> Vec<u8> {
        let mut state = 0x2545_f491_u32;
        (0..len)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect()
    }

    #[test]
    fn times_follow_the_clock_setting_and_years_stay() {
        assert_eq!(modified_as("Oct 19 12:00", false), "Oct 19 12:00");
        assert_eq!(modified_as("Oct 19 12:00", true), "Oct 19 12:00 PM");
        assert_eq!(modified_as("Oct 19 07:05", true), "Oct 19 7:05 AM");
        assert_eq!(modified_as("Oct 19  2019", true), "Oct 19  2019");
    }

    #[test]
    fn lines_become_entries() {
        let entry =
            parse("-rw-r--r--  0 tan    users    1234 Oct 19 12:00 my notes/a file.txt").unwrap();
        assert_eq!(
            (
                entry.path.as_str(),
                entry.size,
                entry.dir,
                entry.modified.as_str()
            ),
            ("my notes/a file.txt", 1234, false, "Oct 19 12:00")
        );
        assert!(
            parse("drwxr-xr-x  0 tan users 0 Oct 19 12:00 folder/")
                .unwrap()
                .dir
        );
        assert_eq!(
            parse("lrwxr-xr-x  0 tan users 0 Oct 19 12:00 here -> there")
                .unwrap()
                .path,
            "here"
        );
        assert!(parse("not an entry").is_none());
    }

    #[test]
    fn names_lose_their_archive_extensions() {
        assert_eq!(stem(Path::new("/x/photos.tar.gz")), "photos");
        assert_eq!(stem(Path::new("/x/Photos.ZIP")), "Photos");
        assert_eq!(stem(Path::new("/x/notes.txt")), "notes.txt");
        assert_eq!(stem(Path::new("/x/.zip")), ".zip");
    }

    #[test]
    fn pack_list_and_unpack_round_trip_without_overwriting() {
        let scratch = Scratch::new("round");
        let src = scratch.0.join("src");
        std::fs::create_dir_all(src.join("pics")).unwrap();
        std::fs::write(src.join("a.txt"), "alpha").unwrap();
        std::fs::write(src.join("pics/b file.txt"), "beta").unwrap();

        for tar in [false, true] {
            let archive = pack(&[src.join("a.txt"), src.join("pics")], tar);
            assert!(
                archive
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("Archive.")
            );
            let entries = entries(&archive);
            let paths: Vec<&str> = entries.iter().map(|entry| entry.path.as_str()).collect();
            assert!(
                paths.contains(&"a.txt") && paths.contains(&"pics/b file.txt"),
                "{paths:?}"
            );
            assert_eq!(top_level(&entries), ["a.txt", "pics"]);

            // Several things at the top go into a folder named for the archive.
            let out = scratch.0.join(if tar { "out-tar" } else { "out-zip" });
            let made = unpack(&archive, &out, &[], &entries);
            assert_eq!(made.len(), 1);
            assert_eq!(
                std::fs::read_to_string(made[0].join("pics/b file.txt")).unwrap(),
                "beta"
            );
            // Doing it again leaves the first alone and makes a second.
            let again = unpack(&archive, &out, &[], &entries);
            assert_ne!(made, again);
            assert!(made[0].join("a.txt").exists() && again[0].join("a.txt").exists());
            // No working folder is left behind.
            assert!(
                std::fs::read_dir(&out)
                    .unwrap()
                    .flatten()
                    .all(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
            );
        }
    }

    #[test]
    fn a_lone_folder_is_not_wrapped_again_and_a_selection_comes_out_alone() {
        let scratch = Scratch::new("lone");
        let src = scratch.0.join("src");
        std::fs::create_dir_all(src.join("project")).unwrap();
        std::fs::write(src.join("project/one.txt"), "1").unwrap();
        std::fs::write(src.join("project/two.txt"), "2").unwrap();
        let archive = pack(&[src.join("project")], false);
        let entries = entries(&archive);
        let out = scratch.0.join("out");
        let made = unpack(&archive, &out, &[], &entries);
        assert_eq!(made, [out.join("project")]);
        assert!(out.join("project/one.txt").exists());

        let only = scratch.0.join("only");
        let picked = unpack(&archive, &only, &["project/two.txt".into()], &entries);
        assert_eq!(picked.len(), 1);
        assert!(only.join("project/two.txt").exists() && !only.join("project/one.txt").exists());
    }

    #[test]
    fn a_lone_file_comes_out_as_a_file() {
        let scratch = Scratch::new("file");
        std::fs::write(scratch.0.join("note.txt"), "text").unwrap();
        let archive = pack(&[scratch.0.join("note.txt")], true);
        let entries = entries(&archive);
        let out = scratch.0.join("out");
        assert_eq!(
            unpack(&archive, &out, &[], &entries),
            [out.join("note.txt")]
        );
        assert_eq!(
            unpack(&archive, &out, &[], &entries),
            [out.join("note 2.txt")]
        );
    }

    #[test]
    fn a_bad_archive_says_so() {
        let scratch = Scratch::new("bad");
        let bad = scratch.0.join("nothing.zip");
        std::fs::write(&bad, "this is not an archive").unwrap();
        assert!(list(&bad, None).is_err());
        assert!(compress(&[], false, &mut quiet()).is_err());
    }

    #[test]
    fn printed_names_turn_back_into_bytes() {
        assert_eq!(unescape(br"bad\377.txt"), b"bad\xff.txt");
        assert_eq!(unescape(br"back\\slash\n"), b"back\\slash\n");
        assert_eq!(unescape(br"plain \9 \"), br"plain \9 \");
        assert_eq!(
            exact_pattern(OsStr::new(r"photo [1]*?\.jpg")),
            r"photo \[1\]\*\?\\.jpg"
        );
    }

    #[test]
    fn a_selected_name_with_pattern_marks_comes_out_as_itself() {
        let scratch = Scratch::new("pattern");
        let src = scratch.0.join("src");
        std::fs::create_dir_all(&src).unwrap();
        // Each first name, read as a pattern, would match the second instead (or nothing).
        for (name, other) in [
            ("photo [1].jpg", "photo 1.jpg"),
            ("star*.txt", "starry.txt"),
            ("what?.txt", "whatx.txt"),
            (r"back\slash", "backslash"),
        ] {
            std::fs::write(src.join(name), name).unwrap();
            std::fs::write(src.join(other), other).unwrap();
        }
        let archive = pack(std::slice::from_ref(&src), false);
        let entries = entries(&archive);
        for (n, name) in ["photo [1].jpg", "star*.txt", "what?.txt", r"back\slash"]
            .into_iter()
            .enumerate()
        {
            let out = scratch.0.join(format!("out-{n}"));
            let made = unpack(&archive, &out, &[format!("src/{name}").into()], &entries);
            assert_eq!(made, [out.join("src")], "{name}");
            let inside: Vec<_> = std::fs::read_dir(out.join("src"))
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            assert_eq!(inside, [name], "{name}");
            assert_eq!(
                std::fs::read_to_string(out.join("src").join(name)).unwrap(),
                name
            );
        }
    }

    #[test]
    fn a_read_only_folder_comes_out_and_leaves_nothing_behind() {
        let scratch = Scratch::new("readonly");
        let src = scratch.0.join("src");
        std::fs::create_dir_all(src.join("locked/inner")).unwrap();
        std::fs::write(src.join("locked/inner/a.txt"), "a").unwrap();
        std::fs::write(src.join("loose.txt"), "b").unwrap();
        for folder in ["locked/inner", "locked"] {
            std::fs::set_permissions(src.join(folder), std::fs::Permissions::from_mode(0o555))
                .unwrap();
        }
        let lone = pack(&[src.join("locked")], true);
        let several = pack(&[src.join("locked"), src.join("loose.txt")], true);
        let out = scratch.0.join("out");
        let made = unpack(&lone, &out, &[], &entries(&lone));
        assert_eq!(made, [out.join("locked")]);
        assert_eq!(std::fs::read(out.join("locked/inner/a.txt")).unwrap(), b"a");
        // It keeps the mode it had in the archive.
        let mode = std::fs::metadata(out.join("locked"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o555);
        let made = unpack(&several, &out, &[], &entries(&several));
        assert_eq!(made, [out.join("Archive")]);
        assert!(out.join("Archive/locked/inner/a.txt").exists());
        let hidden: Vec<_> = std::fs::read_dir(&out)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with('.'))
            .collect();
        assert!(hidden.is_empty(), "{hidden:?}");
    }

    #[test]
    fn names_starting_with_at_or_dash_are_packed_as_names() {
        let scratch = Scratch::new("at-dash");
        let src = scratch.0.join("src");
        std::fs::create_dir_all(src.join("@types")).unwrap();
        std::fs::write(src.join("@types/index.d.ts"), "types").unwrap();
        std::fs::write(src.join("-x.txt"), "dash").unwrap();
        for tar in [false, true] {
            for files in [
                vec![src.join("@types")],
                vec![src.join("-x.txt")],
                vec![src.join("@types"), src.join("-x.txt")],
            ] {
                let archive = pack(&files, tar);
                let entries = entries(&archive);
                // Stored without the "./" it was given with.
                assert!(
                    entries.iter().all(|entry| !entry.path.starts_with("./")),
                    "{entries:?}"
                );
                let out = scratch.0.join(format!("out-{tar}-{}", files.len()));
                unpack(&archive, &out, &[], &entries);
            }
        }
        assert_eq!(
            std::fs::read(scratch.0.join("out-false-1/@types/index.d.ts")).unwrap(),
            b"types"
        );
        assert_eq!(
            std::fs::read(scratch.0.join("out-true-2/Archive/-x.txt")).unwrap(),
            b"dash"
        );
    }

    #[test]
    fn odd_bytes_in_names_pack_list_and_unpack_as_they_were() {
        let scratch = Scratch::new("bytes");
        let src = scratch.0.join("src");
        std::fs::create_dir_all(src.join("folder")).unwrap();
        let odd = OsString::from_vec(b"bad\xff\xfe name.txt".to_vec());
        std::fs::write(src.join("folder").join(&odd), "odd").unwrap();
        std::fs::write(src.join("folder/café.txt"), "cafe").unwrap();
        for tar in [false, true] {
            let archive = pack(&[src.join("folder")], tar);
            let entries = entries(&archive);
            let exact = Path::new("folder").join(&odd).into_os_string();
            assert!(
                entries.iter().any(|entry| entry.exact == exact),
                "{entries:?}"
            );
            let out = scratch.0.join(format!("all-{tar}"));
            unpack(&archive, &out, &[], &entries);
            assert_eq!(
                std::fs::read(out.join("folder").join(&odd)).unwrap(),
                b"odd"
            );
            assert_eq!(std::fs::read(out.join("folder/café.txt")).unwrap(), b"cafe");
            let one = scratch.0.join(format!("one-{tar}"));
            unpack(&archive, &one, &[exact], &entries);
            assert_eq!(std::fs::read_dir(one.join("folder")).unwrap().count(), 1);
            assert!(one.join("folder").join(&odd).exists());
        }
    }

    #[test]
    fn a_name_that_cant_be_read_leaves_the_rest_listed_and_unpacked() {
        let scratch = Scratch::new("unreadable");
        std::fs::write(scratch.0.join(OsStr::from_bytes(b"bad\xff.txt")), "x").unwrap();
        std::fs::write(scratch.0.join("good.txt"), "good").unwrap();
        // A zip that marks a name as UTF-8 when it isn't: what an older Compress made, and other tools do.
        let archive = scratch.0.join("marked.zip");
        let made = Command::new("bsdtar")
            .env("LC_ALL", "C.UTF-8")
            .arg("--format")
            .arg("zip")
            .arg("-cf")
            .arg(&archive)
            .arg("-C")
            .arg(&scratch.0)
            .arg(OsStr::from_bytes(b"bad\xff.txt"))
            .arg("good.txt")
            .status()
            .unwrap();
        assert!(made.success());
        let listing = list(&archive, None).unwrap();
        assert_eq!(top_level(&listing.entries), ["good.txt"]);
        assert!(listing.odd_names() && !listing.problems.is_empty());
        let out = scratch.0.join("out");
        let done = extract(&archive, &out, &[], &listing.entries, None, &mut quiet()).unwrap();
        assert_eq!(done.made, [out.join("good.txt")]);
        assert!(!done.failed.is_empty());
    }

    #[test]
    fn names_from_another_encoding_read_with_it() {
        let scratch = Scratch::new("encoding");
        // "café" as Windows 1252 writes it, in a zip with no UTF-8 mark, as old Windows made them.
        let name = OsStr::from_bytes(b"caf\xe9.txt");
        std::fs::write(scratch.0.join(name), "x").unwrap();
        let archive = pack(&[scratch.0.join(name)], false);
        let stored = list(&archive, None).unwrap();
        assert!(stored.odd_names());
        let read = list(&archive, Some("CP1252")).unwrap();
        assert_eq!(read.entries[0].path, "café.txt");
        assert!(!read.odd_names());
        let out = scratch.0.join("out");
        let done = extract(
            &archive,
            &out,
            &[],
            &read.entries,
            Some("CP1252"),
            &mut quiet(),
        )
        .unwrap();
        assert_eq!(done.made, [out.join("café.txt")]);
    }

    #[test]
    fn a_damaged_entry_keeps_what_came_out_and_is_named() {
        let scratch = Scratch::new("damaged");
        std::fs::write(scratch.0.join("first.bin"), noise(20_000)).unwrap();
        std::fs::write(scratch.0.join("second.txt"), "fine").unwrap();
        let archive = pack(
            &[scratch.0.join("first.bin"), scratch.0.join("second.txt")],
            false,
        );
        let entries = entries(&archive);
        let mut bytes = std::fs::read(&archive).unwrap();
        for byte in &mut bytes[2_000..2_010] {
            *byte ^= 0xff;
        }
        std::fs::write(&archive, bytes).unwrap();
        let out = scratch.0.join("out");
        let done = extract(&archive, &out, &[], &entries, None, &mut quiet()).unwrap();
        assert_eq!(done.made, [out.join("Archive")]);
        assert_eq!(
            std::fs::read(out.join("Archive/second.txt")).unwrap(),
            b"fine"
        );
        assert!(
            done.failed.iter().any(|why| why.starts_with("first.bin: ")),
            "{:?}",
            done.failed
        );
    }

    #[test]
    fn a_job_reports_its_bytes_and_stops_when_told() {
        let scratch = Scratch::new("stop");
        std::fs::create_dir_all(scratch.0.join("big")).unwrap();
        for n in 0..4 {
            std::fs::write(scratch.0.join(format!("big/{n}.bin")), noise(300_000)).unwrap();
        }
        let mut last = (0, 0);
        let archive = compress(&[scratch.0.join("big")], false, &mut |done, total| {
            last = (done, total);
            true
        })
        .unwrap();
        assert_eq!(last, (1_200_000, 1_200_000));
        let entries = entries(&archive);
        let out = scratch.0.join("out");
        let mut seen = (0, 0);
        extract(&archive, &out, &[], &entries, None, &mut |done, total| {
            seen = (done, total);
            true
        })
        .unwrap();
        assert_eq!(seen, (1_200_000, 1_200_000));

        // Stopped, it leaves no half archive and no half folder.
        let stopped = compress(&[scratch.0.join("big")], true, &mut |_, _| false);
        assert_eq!(stopped, Err(CANCELLED.to_owned()));
        assert!(!scratch.0.join("big.tar.gz").exists());
        let into = scratch.0.join("into");
        let stopped = extract(&archive, &into, &[], &entries, None, &mut |done, _| {
            done == 0
        });
        assert_eq!(stopped, Err(CANCELLED.to_owned()));
        assert_eq!(std::fs::read_dir(&into).unwrap().count(), 0);
    }
}
