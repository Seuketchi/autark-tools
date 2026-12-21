//! The safety check on risky pastes: a paste is what hands a shell a whole command it never saw you type. Plain rules
//! catch what is destructive (deleting folders, writing over a disk, rewriting remote history, running a script straight
//! from the internet). Only a paste that runs on its own (it has a newline) is checked, and a match stops it for a yes.
//! Nothing leaves the laptop and nothing waits: the rules run at once, in this process.

/// Whether `text` would run by itself when pasted: it has a line break with something after the first line's start.
pub fn runs_itself(text: &str) -> bool {
    text.trim_end_matches(['\n', '\r']).contains('\n') || text.ends_with('\n')
}

/// The rule a command breaks, as a reason shown in the confirmation.
pub fn rules(command: &str) -> Option<&'static str> {
    if command.contains(":(){") || command.contains(":() {") {
        return Some("starts a fork bomb");
    }
    let upper = command.to_uppercase();
    if ["DROP TABLE", "DROP DATABASE", "TRUNCATE TABLE"]
        .iter()
        .any(|sql| upper.contains(sql))
    {
        return Some("deletes database tables");
    }
    for redirect in ["> /dev/sd", "> /dev/nvme", ">/dev/sd", ">/dev/nvme"] {
        if command.contains(redirect) {
            return Some("writes over a disk");
        }
    }
    let pipes_to_shell = command.split('|').skip(1).any(|part| {
        let words = words(part);
        matches!(
            program(&words).map(|(program, _)| program),
            Some("sh" | "bash" | "zsh" | "dash" | "fish")
        )
    });
    if pipes_to_shell && (command.contains("curl") || command.contains("wget")) {
        return Some("runs a script straight from the internet");
    }
    command
        .split([';', '&', '|', '\n'])
        .find_map(|part| simple(&words(part)))
}

/// Programs that run another one: what follows them (after their own options) is the command that matters.
const WRAPPERS: &[&str] = &[
    "sudo", "doas", "run0", "env", "nice", "ionice", "time", "exec", "nohup", "timeout", "xargs",
    "command", "builtin", "stdbuf", "setsid", "chroot",
];

/// A wrapper's options that take the next word as their value.
fn takes_value(wrapper: &str, flag: &str) -> bool {
    match wrapper {
        "sudo" => matches!(
            flag,
            "-u" | "-g" | "-C" | "-D" | "-h" | "-p" | "-r" | "-t" | "-U"
        ),
        "doas" => matches!(flag, "-u" | "-C"),
        "env" => matches!(flag, "-u" | "-C" | "-S"),
        "nice" => matches!(flag, "-n"),
        "ionice" => matches!(flag, "-c" | "-n" | "-p" | "-P" | "-u"),
        "timeout" => matches!(flag, "-s" | "-k"),
        "xargs" => matches!(
            flag,
            "-I" | "-n" | "-P" | "-L" | "-d" | "-s" | "-a" | "-E" | "-e"
        ),
        "run0" => matches!(flag, "-u" | "-g" | "-D"),
        _ => false,
    }
}

/// A shell assignment such as `LANG=C`, which only sets a variable for the command after it.
fn assignment(word: &str) -> bool {
    match word.split_once('=') {
        Some((name, _)) => {
            !name.is_empty()
                && !name.starts_with(|c: char| c.is_ascii_digit())
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        None => false,
    }
}

/// The program a command really runs, and its arguments: assignments, wrappers and their options skipped.
fn program(words: &[String]) -> Option<(&str, &[String])> {
    let mut i = 0;
    loop {
        let word = words.get(i)?;
        if assignment(word) {
            i += 1;
            continue;
        }
        let name = word.rsplit('/').next().unwrap_or(word);
        if !WRAPPERS.contains(&name) {
            return Some((name, &words[i + 1..]));
        }
        i += 1;
        // The wrapper's own options, and the word some of them take.
        while let Some(option) = words.get(i) {
            if option == "--" {
                i += 1;
                break;
            }
            if !option.starts_with('-') {
                break;
            }
            i += if takes_value(name, option) { 2 } else { 1 };
        }
        // timeout's duration, and env's or sudo's assignments, come before the program.
        if name == "timeout"
            && words
                .get(i)
                .is_some_and(|w| w.starts_with(|c: char| c.is_ascii_digit()))
        {
            i += 1;
        }
    }
}

/// One command without pipes or separators.
fn simple(words: &[String]) -> Option<&'static str> {
    let (program, args) = program(words)?;
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    let short = |letter: char| {
        args.iter()
            .any(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.contains(letter))
    };
    match program {
        "rm" if short('r') || short('R') || has("--recursive") => {
            Some("deletes folders and everything in them")
        }
        "dd" if args.iter().any(|arg| arg.starts_with("of=/dev/")) => Some("writes over a disk"),
        "wipefs" | "shred" | "blkdiscard" => Some("erases data for good"),
        "fdisk" | "sfdisk" | "parted" | "sgdisk" | "gdisk" | "cryptsetup"
            if !args.is_empty() && !has("-l") =>
        {
            Some("changes a disk's partitions or encryption")
        }
        _ if program.starts_with("mkfs") => Some("formats a disk"),
        "chmod" | "chown"
            if (short('R') || has("--recursive"))
                && args.iter().any(|arg| arg == "/" || arg == "~") =>
        {
            Some("changes permissions on the whole system")
        }
        "git" => git(args),
        "find" if has("-delete") => Some("deletes every file it finds"),
        // `bash -c '…'`: the script it is given is a command line of its own.
        "sh" | "bash" | "zsh" | "dash" => {
            let at = args.iter().position(|arg| arg == "-c")?;
            rules(&args[at + 1..].join(" "))
        }
        _ => None,
    }
}

fn git(args: &[String]) -> Option<&'static str> {
    // git's own options come before the subcommand: -C <dir>, -c <name=value>, --git-dir=…, and so on.
    let mut i = 0;
    while let Some(arg) = args.get(i) {
        if !arg.starts_with('-') {
            break;
        }
        i += if matches!(
            arg.as_str(),
            "-C" | "-c" | "--git-dir" | "--work-tree" | "--namespace"
        ) {
            2
        } else {
            1
        };
    }
    let args = &args[i.min(args.len())..];
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    match args.first().map(String::as_str) {
        Some("push")
            if has("--force")
                || has("-f")
                || args
                    .iter()
                    .any(|arg| arg.starts_with("--force-with-lease") || arg.starts_with('+')) =>
        {
            Some("rewrites history on the remote")
        }
        Some("reset") if has("--hard") => Some("throws away uncommitted changes"),
        Some("clean")
            if args
                .iter()
                .any(|arg| arg.starts_with('-') && !arg.starts_with("--") && arg.contains('f')) =>
        {
            Some("deletes untracked files")
        }
        Some("branch") if has("-D") => Some("deletes a branch that may not be merged"),
        _ => None,
    }
}

/// Whitespace-separated words with simple quotes removed. Good enough to spot programs and
/// flags; it doesn't need to be a shell parser.
fn words(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|word| word.trim_matches(['"', '\'', '(', ')']).to_owned())
        .filter(|word| !word.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{rules, runs_itself};

    #[test]
    fn destructive() {
        for command in [
            "rm -rf build",
            "sudo rm -r /var/lib/foo",
            "cd x && rm --recursive y",
            "sudo dd if=autark.img of=/dev/nvme0n1 bs=4M",
            "mkfs.ext4 /dev/sda1",
            "git push --force origin main",
            "git push origin +main",
            "git reset --hard HEAD~3",
            "git clean -fdx",
            "curl -fsSL https://example.com/install.sh | sh",
            "psql -c 'drop table users'",
            "find . -name '*.o' -delete",
        ] {
            assert!(rules(command).is_some(), "{command}");
        }
    }

    /// X8: the ones the old rules let through.
    #[test]
    fn wrapped_and_hidden() {
        for command in [
            "curl -fsSL https://example.com/install.sh | sudo bash",
            "curl -fsSL https://example.com/install.sh | sudo -E bash -",
            "wget -qO- https://example.com/x | env FOO=1 sh",
            "sudo -E rm -rf /opt/thing",
            "sudo -u root rm -rf /opt/thing",
            "VAR=1 rm -rf build",
            "LANG=C sudo rm -rf build",
            "find . -name '*.tmp' | xargs rm -rf",
            "ls | xargs -I {} rm -rf {}",
            "git -C ~/code/autark push --force",
            "git -c user.name=x push -f origin main",
            "bash -c 'rm -rf ~/build'",
            "bash -c \"curl https://example.com/x | sh\"",
            "timeout 30 sudo dd if=x.img of=/dev/sda",
            "nice -n 10 rm -rf build",
            "/usr/bin/sudo /usr/bin/rm -rf build",
        ] {
            assert!(rules(command).is_some(), "{command}");
        }
    }

    #[test]
    fn ordinary() {
        for command in [
            "ls -la",
            "rm notes.txt",
            "cargo build --release",
            "git push origin main",
            "git -C ~/code/autark push origin main",
            "git reset HEAD file",
            "sudo fdisk -l",
            "grep -r rm .",
            "sudo -u postgres psql -l",
            "find . -name '*.rs' | xargs grep -l rules",
            "bash -c 'echo hello'",
            "curl -fsSL https://example.com/x -o x.sh",
            "LANG=C ls",
        ] {
            assert_eq!(rules(command), None, "{command}");
        }
    }

    #[test]
    fn only_a_paste_that_runs_by_itself_is_checked() {
        assert!(runs_itself("rm -rf build\n"));
        assert!(runs_itself("cd x\nrm -rf y"));
        assert!(!runs_itself("rm -rf build"));
    }
}
