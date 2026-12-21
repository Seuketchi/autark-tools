//! Whether the getty that started a text-console session asks for a password, read from the root-owned drop-ins of its unit.
//!
//! logind says the session came from the PAM service `login`, but `login -f` (which agetty's `--autologin` uses unless told
//! otherwise) uses the same service and skips authentication. The only place that tells the two apart is how getty was
//! started, so the drop-ins of `getty@<tty>.service` are read, and anything unclear counts as "does not authenticate".

use std::collections::BTreeMap;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The places systemd looks for drop-ins, the one that wins a name clash first.
pub const DROP_IN_ROOTS: [&str; 2] = ["/etc/systemd/system", "/usr/lib/systemd/system"];

/// One drop-in file as read: `None` when it could not be trusted or read (unreadable, not root-owned, or writable by others).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropIn {
    pub content: Option<String>,
}

/// Whether `drop_ins`, in the order systemd applies them, start getty so that the user must authenticate.
///
/// True only when the effective `ExecStart=` is an `agetty` that either has no `--autologin`, or has `--autologin` together
/// with `--login-options` holding `-p` and no `-f`; never with `--skip-login` or `--login-program`. No drop-ins, an
/// untrusted one, no effective command or anything ambiguous gives false.
pub fn authenticates(drop_ins: &[DropIn]) -> bool {
    let mut commands = Vec::new();
    for drop_in in drop_ins {
        let Some(content) = &drop_in.content else {
            return false;
        };
        if !collect_exec_start(content, &mut commands) {
            return false;
        }
    }
    let [command] = commands.as_slice() else {
        return false;
    };
    command_authenticates(command)
}

/// Applies the `ExecStart=` lines of one drop-in to `commands` (an empty one resets them). False for a section other than
/// `[Service]`, which a getty drop-in has no business with.
fn collect_exec_start(content: &str, commands: &mut Vec<String>) -> bool {
    let mut joined = Vec::new();
    let mut pending = String::new();
    for line in content.lines() {
        match line.strip_suffix('\\') {
            Some(start) => {
                pending.push_str(start);
                pending.push(' ');
            }
            None => {
                pending.push_str(line);
                joined.push(std::mem::take(&mut pending));
            }
        }
    }
    if !pending.is_empty() {
        joined.push(pending);
    }
    let mut in_service = false;
    for line in joined {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') {
            match line {
                "[Service]" => in_service = true,
                "[Unit]" | "[Install]" => in_service = false,
                _ => return false,
            }
            continue;
        }
        if !in_service {
            continue;
        }
        if let Some(value) = line.strip_prefix("ExecStart=") {
            let value = value.trim();
            if value.is_empty() {
                commands.clear();
            } else {
                commands.push(value.to_string());
            }
        }
    }
    true
}

/// Splits like systemd does for a command line: whitespace, single and double quotes, backslash escapes. None if a quote
/// is not closed.
fn split(command: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(e @ ('\\' | '"' | '\'' | ' ')) => word.push(e),
                Some(e) => {
                    word.push('\\');
                    word.push(e);
                }
                None => word.push('\\'),
            },
            c if Some(c) == quote => quote = None,
            '"' | '\'' if quote.is_none() => {
                quote = Some(c);
                started = true;
            }
            c if c.is_whitespace() && quote.is_none() => {
                if started || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            c => word.push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    if started || !word.is_empty() {
        words.push(word);
    }
    Some(words)
}

fn command_authenticates(command: &str) -> bool {
    let Some(words) = split(command) else {
        return false;
    };
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    let program = program.trim_start_matches(['-', ':', '+', '!']);
    if Path::new(program)
        .file_name()
        .is_none_or(|name| name != "agetty")
    {
        return false;
    }
    let mut autologin: Option<&str> = None;
    let mut options: Option<&str> = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let (slot, value): (&mut Option<&str>, Option<&str>) = match arg.as_str() {
            "--skip-login" | "--login-program" => return false,
            "--autologin" => (&mut autologin, args.next().map(String::as_str)),
            "--login-options" => (&mut options, args.next().map(String::as_str)),
            long if long.starts_with("--login-program=") => return false,
            long if long.starts_with("--autologin=") => {
                (&mut autologin, long.split_once('=').map(|(_, v)| v))
            }
            long if long.starts_with("--login-options=") => {
                (&mut options, long.split_once('=').map(|(_, v)| v))
            }
            long if long.starts_with("--") => continue,
            short if short.len() > 1 && short.starts_with('-') => {
                // A cluster of short options; `a` and `o` take the rest, or the next word, as their value.
                let mut found = None;
                for (at, flag) in short.char_indices().skip(1) {
                    match flag {
                        'n' | 'l' => return false,
                        'a' | 'o' => {
                            let rest = &short[at + 1..];
                            let value = if rest.is_empty() {
                                args.next().map(String::as_str)
                            } else {
                                Some(rest)
                            };
                            found = Some((flag, value));
                            break;
                        }
                        _ => {}
                    }
                }
                match found {
                    Some(('a', value)) => (&mut autologin, value),
                    Some((_, value)) => (&mut options, value),
                    None => continue,
                }
            }
            _ => continue,
        };
        let Some(value) = value else {
            return false;
        };
        if slot.replace(value).is_some() {
            return false;
        }
    }
    match (autologin, options) {
        (None, None) => true,
        (None, Some(options)) => login_options_ok(options, false),
        (Some(user), Some(options)) => !user.is_empty() && login_options_ok(options, true),
        (Some(_), None) => false,
    }
}

/// `login`'s options as agetty will pass them: no `-f`, and (when `need_p`) a `-p`, before the `--` that ends the options.
fn login_options_ok(options: &str, need_p: bool) -> bool {
    if options.contains(['$', '%', '"', '\'', '`']) {
        return false;
    }
    let mut preserves = false;
    for word in options.split_whitespace() {
        if word == "--" {
            break;
        }
        if word.starts_with("--") {
            return false;
        }
        if let Some(flags) = word.strip_prefix('-') {
            if flags.contains('f') {
                return false;
            }
            preserves |= flags.contains('p');
        }
    }
    preserves || !need_p
}

/// The drop-ins of `getty@<tty>.service`, in the order systemd applies them (by file name, `/etc` shadowing `/usr/lib`).
/// `tty` is what logind calls the session's TTY (`tty1` or `/dev/tty1`); a name that is not a plain tty name gives none.
/// Files and directories not owned by `owner` or writable by others come back untrusted.
pub fn read_drop_ins(roots: &[&Path], tty: &str, owner: u32) -> Vec<DropIn> {
    let tty = tty.strip_prefix("/dev/").unwrap_or(tty);
    if tty.is_empty()
        || !tty
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Vec::new();
    }
    let trusted =
        |meta: &std::fs::Metadata| meta.uid() == owner && meta.permissions().mode() & 0o022 == 0;
    let mut found: BTreeMap<String, DropIn> = BTreeMap::new();
    for (at, root) in roots.iter().enumerate() {
        let dir = root.join(format!("getty@{tty}.service.d"));
        let meta = match std::fs::symlink_metadata(&dir) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                found
                    .entry(format!("\0{at}"))
                    .or_insert(DropIn { content: None });
                continue;
            }
        };
        let dir_ok = meta.is_dir() && trusted(&meta);
        let Ok(entries) = std::fs::read_dir(&dir) else {
            found
                .entry(format!("\0{at}"))
                .or_insert(DropIn { content: None });
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.ends_with(".conf") {
                continue;
            }
            let path: PathBuf = entry.path();
            let content = std::fs::symlink_metadata(&path)
                .ok()
                .filter(|meta| dir_ok && meta.is_file() && trusted(meta))
                .and_then(|_| std::fs::read_to_string(&path).ok());
            found.entry(name).or_insert(DropIn { content });
        }
    }
    found.into_values().collect()
}

/// Whether the getty of this session's tty asks for a password, from the real drop-ins.
pub fn tty_authenticates(tty: &str) -> bool {
    let roots: Vec<&Path> = DROP_IN_ROOTS.iter().map(Path::new).collect();
    authenticates(&read_drop_ins(&roots, tty, 0))
}

#[cfg(test)]
mod tests {
    use super::*;

    impl DropIn {
        fn new(content: &str) -> Self {
            Self {
                content: Some(content.to_string()),
            }
        }
    }

    fn conf(exec: &str) -> DropIn {
        DropIn::new(&format!(
            "[Service]\nExecStart=\nExecStart=-/usr/sbin/agetty {exec}\n"
        ))
    }

    #[test]
    fn autologin_with_login_options_p_and_no_f_authenticates() {
        assert!(authenticates(&[conf(
            "--autologin tan --login-options '-p -- \\u' --noreset --noclear - ${TERM}"
        )]));
        assert!(authenticates(&[conf(
            "--autologin=tan --login-options=\"-p -- \\u\" - ${TERM}"
        )]));
        assert!(authenticates(&[conf("-a tan -o '-p -- \\u' - ${TERM}")]));
    }

    #[test]
    fn the_old_login_f_drop_in_does_not() {
        // What the laptop has today: autologin, and no login options, so agetty runs `login -f tan`.
        assert!(!authenticates(&[DropIn::new(
            "[Service]\nExecStart=\nExecStart=-/usr/sbin/agetty --autologin tan --noreset --noclear - ${TERM}\n"
        )]));
        assert!(!authenticates(&[conf(
            "--autologin tan --login-options '-f -- \\u' - ${TERM}"
        )]));
        assert!(!authenticates(&[conf(
            "--autologin tan --login-options '-pf -- \\u' - ${TERM}"
        )]));
        assert!(!authenticates(&[conf(
            "--autologin tan --login-options '-p -f -- \\u' - ${TERM}"
        )]));
    }

    #[test]
    fn autologin_with_options_that_lack_p_does_not() {
        assert!(!authenticates(&[conf(
            "--autologin tan --login-options '-- \\u' - ${TERM}"
        )]));
        // `-p` after `--` is the user name's place, not an option.
        assert!(!authenticates(&[conf(
            "--autologin tan --login-options '-- -p' - ${TERM}"
        )]));
    }

    #[test]
    fn a_getty_without_autologin_authenticates() {
        assert!(authenticates(&[conf("--noreset --noclear - ${TERM}")]));
        assert!(!authenticates(&[conf(
            "--login-options '-f -- \\u' - ${TERM}"
        )]));
    }

    #[test]
    fn skipping_the_login_or_another_login_program_does_not() {
        assert!(!authenticates(&[conf("--skip-login - ${TERM}")]));
        assert!(!authenticates(&[conf("-n - ${TERM}")]));
        assert!(!authenticates(&[conf("--login-program /bin/sh - ${TERM}")]));
        assert!(!authenticates(&[conf("--login-program=/bin/sh - ${TERM}")]));
        assert!(!authenticates(&[conf("-l /bin/sh - ${TERM}")]));
    }

    #[test]
    fn ambiguity_fails_closed() {
        // Nothing to read.
        assert!(!authenticates(&[]));
        // A drop-in that is not trusted, even beside a good one.
        let good = conf("--autologin tan --login-options '-p -- \\u' - ${TERM}");
        assert!(authenticates(std::slice::from_ref(&good)));
        assert!(!authenticates(&[good.clone(), DropIn { content: None }]));
        // No ExecStart anywhere: the unit's own command line is not in the drop-ins.
        assert!(!authenticates(&[DropIn::new(
            "[Service]\nTTYVTDisallocate=no\n"
        )]));
        // Two commands without a reset between them.
        assert!(!authenticates(&[DropIn::new(
            "[Service]\nExecStart=/usr/sbin/agetty --autologin tan --login-options '-p -- \\u' - x\nExecStart=/usr/sbin/agetty - y\n"
        )]));
        // Not agetty.
        assert!(!authenticates(&[DropIn::new(
            "[Service]\nExecStart=/bin/sh\n"
        )]));
        // The same option twice, an unterminated quote, a specifier or variable in the options.
        assert!(!authenticates(&[conf(
            "--autologin tan --login-options '-p -- \\u' --login-options '-f' - x"
        )]));
        assert!(!authenticates(&[conf(
            "--autologin tan --login-options '-p -- \\u - x"
        )]));
        assert!(!authenticates(&[conf(
            "--autologin tan --login-options '-p $X -- \\u' - x"
        )]));
        // An option missing its value.
        assert!(!authenticates(&[conf("--autologin")]));
    }

    #[test]
    fn the_last_drop_in_wins_and_an_empty_exec_start_resets() {
        let good = conf("--autologin tan --login-options '-p -- \\u' - ${TERM}");
        let old = conf("--autologin tan - ${TERM}");
        assert!(authenticates(&[old.clone(), good.clone()]));
        assert!(!authenticates(&[good, old]));
        // Comments and other sections are not commands.
        assert!(!authenticates(&[DropIn::new(
            "[Service]\n# ExecStart=/usr/sbin/agetty -\n[Install]\nExecStart=/usr/sbin/agetty -\n"
        )]));
    }

    #[test]
    fn line_continuations_and_modifiers_are_read() {
        assert!(authenticates(&[DropIn::new(
            "[Service]\nExecStart=\nExecStart=-/usr/sbin/agetty --autologin tan \\\n  --login-options '-p -- \\\\u' - x\n"
        )]));
    }

    // --- reading the files ---

    struct Tree(PathBuf);
    impl Tree {
        fn new(name: &str) -> Self {
            let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target")
                .join(format!("getty-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn write(&self, root: &str, file: &str, content: &str) {
            let dir = self.0.join(root).join("getty@tty1.service.d");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            let path = dir.join(file);
            std::fs::write(&path, content).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        fn roots(&self) -> Vec<PathBuf> {
            vec![self.0.join("etc"), self.0.join("usr")]
        }
        fn read(&self, tty: &str, owner: u32) -> Vec<DropIn> {
            let roots = self.roots();
            let roots: Vec<&Path> = roots.iter().map(PathBuf::as_path).collect();
            read_drop_ins(&roots, tty, owner)
        }
    }
    impl Drop for Tree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn me() -> u32 {
        std::fs::metadata(env!("CARGO_MANIFEST_DIR")).unwrap().uid()
    }

    #[test]
    fn drop_ins_come_in_file_name_order_and_etc_shadows_usr_lib() {
        let tree = Tree::new("order");
        tree.write("usr", "10-a.conf", "usr a");
        tree.write("usr", "20-b.conf", "usr b");
        tree.write("etc", "20-b.conf", "etc b");
        tree.write("etc", "05-z.conf", "etc z");
        tree.write("etc", "ignored.txt", "not a conf");
        let got: Vec<_> = tree
            .read("tty1", me())
            .into_iter()
            .map(|d| d.content.unwrap())
            .collect();
        assert_eq!(got, ["etc z", "usr a", "etc b"]);
        // `/dev/tty1` is the same tty.
        assert_eq!(tree.read("/dev/tty1", me()).len(), 3);
    }

    #[test]
    fn files_of_another_owner_or_writable_by_others_are_untrusted() {
        let tree = Tree::new("trust");
        tree.write("etc", "10-a.conf", "fine");
        assert_eq!(tree.read("tty1", me())[0].content.as_deref(), Some("fine"));
        // Not owned by the expected owner.
        assert_eq!(tree.read("tty1", me() + 1)[0].content, None);
        // Group- or world-writable file.
        let file = tree.0.join("etc/getty@tty1.service.d/10-a.conf");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o664)).unwrap();
        assert_eq!(tree.read("tty1", me())[0].content, None);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        // Writable directory.
        let dir = tree.0.join("etc/getty@tty1.service.d");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(tree.read("tty1", me()).iter().all(|d| d.content.is_none()));
        assert!(!tree.read("tty1", me()).is_empty());
    }

    #[test]
    fn a_tty_name_that_is_not_plain_gets_nothing() {
        let tree = Tree::new("names");
        tree.write("etc", "10-a.conf", "fine");
        for tty in [
            "",
            "../tty1",
            "tty1/../tty1",
            "/dev/../tty1",
            "tty 1",
            "tty1\n",
        ] {
            assert!(tree.read(tty, me()).is_empty(), "{tty:?}");
        }
    }

    #[test]
    fn nothing_on_disk_is_nothing() {
        let tree = Tree::new("none");
        assert!(tree.read("tty1", me()).is_empty());
    }
}
