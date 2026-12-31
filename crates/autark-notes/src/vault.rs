//! A vault is any folder of Markdown files. Folders are folders on disk, a note's title is its
//! file name, and links use Obsidian's `[[note name]]`, so an Obsidian vault opens unchanged.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

pub struct Note {
    /// Relative to the vault, with `/` separators and the `.md` extension.
    pub path: String,
    pub title: String,
    /// The folder it's in, relative to the vault; empty for the top level.
    pub folder: String,
    pub modified: SystemTime,
    pub text: String,
    /// Link targets as written, without `#heading` or `|alias`.
    pub links: Vec<String>,
    /// Without the `#`.
    pub tags: Vec<String>,
    pub preview: String,
}

/// A note's file as listed: its entry, path, title and folder.
type Listed = (std::fs::DirEntry, String, String, String);

pub struct Vault {
    pub root: PathBuf,
    pub notes: Vec<Note>,
    /// Every folder, relative to the vault, sorted; the top level isn't listed.
    pub folders: Vec<String>,
}

impl Vault {
    /// The folder as it is before it is read: no notes and no folders.
    pub fn empty(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
            notes: Vec::new(),
            folders: Vec::new(),
        }
    }

    /// Every note in `root`; none if it can't be listed. The window reads off its thread, with `read`.
    #[cfg(test)]
    pub fn scan(root: &Path) -> Self {
        Self::read(root, &AtomicBool::new(false), |_, _, _| {})
            .ok()
            .flatten()
            .unwrap_or_else(|| Self::empty(root))
    }

    /// Reads `root`, telling `found` of each note as it is read, with the folders there are and how many notes. `None`
    /// once `stop` is set. An error means the folder itself can't be listed: what is inside it and can't be is left out.
    pub fn read(
        root: &Path,
        stop: &AtomicBool,
        mut found: impl FnMut(&[String], &Note, usize),
    ) -> std::io::Result<Option<Self>> {
        let top = std::fs::read_dir(root)?;
        let mut vault = Self::empty(root);
        // The whole list first, so that it can be said how far the reading is.
        let mut listed = Vec::new();
        vault.list(top, "", stop, &mut listed);
        vault.folders.sort_by_key(|folder| folder.to_lowercase());
        let of = listed.len();
        for (entry, path, title, folder) in listed {
            if stop.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let Ok(text) = read_text(&entry.path()) else {
                continue;
            };
            let modified = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            let note = Note::new(path, title, folder, modified, text);
            found(&vault.folders, &note, of);
            vault.notes.push(note);
        }
        Ok((!stop.load(Ordering::Relaxed)).then_some(vault))
    }

    /// Notes the folders under `entries`, and adds each note's file to `listed`.
    fn list(
        &mut self,
        entries: std::fs::ReadDir,
        rel: &str,
        stop: &AtomicBool,
        listed: &mut Vec<Listed>,
    ) {
        for entry in entries.flatten() {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            // Hidden folders hold app state: ours, Obsidian's, git's.
            if name.starts_with('.') {
                continue;
            }
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                self.folders.push(child.clone());
                if let Ok(inside) = std::fs::read_dir(entry.path()) {
                    self.list(inside, &child, stop, listed);
                }
            } else if let Some(title) = name.strip_suffix(".md") {
                listed.push((entry, child, title.to_owned(), rel.to_owned()));
            }
        }
    }

    pub fn get(&self, path: &str) -> Option<&Note> {
        self.notes.iter().find(|note| note.path == path)
    }

    pub fn get_mut(&mut self, path: &str) -> Option<&mut Note> {
        self.notes.iter_mut().find(|note| note.path == path)
    }

    pub fn full_path(&self, path: &str) -> PathBuf {
        self.root.join(path)
    }

    /// The note a link points at: a path match first (`folder/Name`), then a title match, both
    /// ignoring case; among equal titles the shallowest wins, as in Obsidian.
    pub fn resolve(&self, target: &str) -> Option<&Note> {
        let target = target.trim().trim_end_matches(".md").to_lowercase();
        if target.is_empty() {
            return None;
        }
        if let Some(note) = self
            .notes
            .iter()
            .find(|note| note.path.trim_end_matches(".md").to_lowercase() == target)
        {
            return Some(note);
        }
        self.notes
            .iter()
            .filter(|note| note.title.to_lowercase() == target)
            .min_by_key(|note| note.path.matches('/').count())
    }

    /// Notes with a link to `path`, by title.
    pub fn backlinks(&self, path: &str) -> Vec<&Note> {
        let mut found: Vec<&Note> =
            self.notes
                .iter()
                .filter(|note| {
                    note.path != path
                        && note.links.iter().any(|link| {
                            self.resolve(link).is_some_and(|target| target.path == path)
                        })
                })
                .collect();
        found.sort_by_key(|note| note.title.to_lowercase());
        found
    }

    /// Every tag with how many notes use it, sorted by name.
    pub fn tags(&self) -> Vec<(String, usize)> {
        let mut tags: Vec<(String, usize)> = Vec::new();
        for tag in self.notes.iter().flat_map(|note| &note.tags) {
            match tags
                .iter_mut()
                .find(|(name, _)| name.eq_ignore_ascii_case(tag))
            {
                Some((_, count)) => *count += 1,
                None => tags.push((tag.clone(), 1)),
            }
        }
        tags.sort_by_key(|(name, _)| name.to_lowercase());
        tags
    }

    /// A file name for a new note in `folder` that isn't taken: "Untitled", "Untitled 2", ….
    pub fn free_path(&self, folder: &str, title: &str) -> String {
        (1..)
            .map(|n| {
                if n == 1 {
                    title.to_owned()
                } else {
                    format!("{title} {n}")
                }
            })
            .map(|name| {
                if folder.is_empty() {
                    format!("{name}.md")
                } else {
                    format!("{folder}/{name}.md")
                }
            })
            .find(|path| self.get(path).is_none() && !self.full_path(path).exists())
            .expect("an unbounded range always finds a free name")
    }

    /// `text` with every link that goes to the note at `path` naming `title` instead, as it is to be renamed; `None`
    /// when none does. Call it before the rename, while the links still go there. A folder written in a link stays,
    /// as do its `#heading` and `|alias`; a title another note has too gets the folder, or the link would go there.
    pub fn relink(&self, text: &str, path: &str, title: &str) -> Option<String> {
        let folder = &self.get(path)?.folder;
        let shared = self
            .notes
            .iter()
            .any(|note| note.path != path && note.title.to_lowercase() == title.to_lowercase());
        // Links are looked for where there is no code, and rewritten in the text itself.
        let prose = without_code_blocks(text);
        let mut out = String::with_capacity(text.len());
        let (mut copied, mut from) = (0, 0);
        while let Some(found) = prose[from..].find("[[") {
            let start = from + found + 2;
            let line = prose[start..].split('\n').next().unwrap_or_default();
            let Some(length) = line.find("]]") else {
                from = start;
                continue;
            };
            from = start + length + 2;
            let inner = &text[start..start + length];
            let split = inner.find(['#', '|']).unwrap_or(inner.len());
            let target = inner[..split].trim();
            if self.resolve(target).is_some_and(|note| note.path == path) {
                out.push_str(&text[copied..start]);
                copied = start + split;
                let written = match target.rsplit_once('/') {
                    Some((written, _)) => written,
                    None if shared => folder,
                    None => "",
                };
                if !written.is_empty() {
                    out.push_str(written);
                    out.push('/');
                }
                out.push_str(title);
                if target.ends_with(".md") {
                    out.push_str(".md");
                }
            }
        }
        (copied > 0).then(|| out + &text[copied..])
    }
}

/// The text of the file at `path`, or through the link there. Only a regular file is read, never a FIFO or a
/// device, which may have no end; and one holding a NUL is not text, which no widget would take.
pub fn read_text(path: &Path) -> std::io::Result<String> {
    if !std::fs::metadata(path)?.is_file() {
        return Err(std::io::Error::other("it isn't a file"));
    }
    let text = std::fs::read_to_string(path)?;
    if text.contains('\0') {
        return Err(std::io::Error::other("it isn't text"));
    }
    Ok(text)
}

impl Note {
    pub fn new(
        path: String,
        title: String,
        folder: String,
        modified: SystemTime,
        text: String,
    ) -> Self {
        let mut note = Self {
            path,
            title,
            folder,
            modified,
            text: String::new(),
            links: Vec::new(),
            tags: Vec::new(),
            preview: String::new(),
        };
        note.set_text(text);
        note
    }

    pub fn set_text(&mut self, text: String) {
        self.links = links(&text);
        self.tags = tags(&text);
        self.preview = preview(&text, &self.title);
        self.text = text;
    }

    /// True when every word of `query` is in the title or the text, ignoring case.
    pub fn matches(&self, query: &str) -> bool {
        let title = self.title.to_lowercase();
        let text = self.text.to_lowercase();
        query
            .split_whitespace()
            .map(str::to_lowercase)
            .all(|word| title.contains(&word) || text.contains(&word))
    }
}

/// YAML front matter, if any, and the body after it.
fn split_front_matter(text: &str) -> (&str, &str) {
    if let Some(rest) = text.strip_prefix("---\n")
        && let Some(end) = rest.find("\n---")
    {
        let body = &rest[end + 4..];
        return (&rest[..end], body.strip_prefix('\n').unwrap_or(body));
    }
    ("", text)
}

/// Lines outside fenced code blocks.
fn prose_lines(text: &str) -> impl Iterator<Item = &str> {
    let mut fenced = false;
    text.lines().filter(move |line| {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
            return false;
        }
        !fenced
    })
}

/// A line with inline code spans blanked out, so links and tags inside them don't count. It stays as long, byte for
/// byte, and keeps its line break.
fn without_code(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_code = false;
    for (at, c) in line.char_indices() {
        // One that nothing closes is a letter like any other, as the editor has it.
        if c == '`' && (in_code || line[at + 1..].contains('`')) {
            in_code = !in_code;
        }
        if (in_code || c == '`') && c != '\n' {
            out.extend(std::iter::repeat_n(' ', c.len_utf8()));
        } else {
            out.push(c);
        }
    }
    out
}

/// `text` with its code blanked the same way: the fenced blocks and inline spans after any front matter.
fn without_code_blocks(text: &str) -> String {
    let body = split_front_matter(text).1;
    let mut out = text[..text.len() - body.len()].to_owned();
    let mut fenced = false;
    for line in body.split_inclusive('\n') {
        let fence = line.trim_start().starts_with("```");
        fenced ^= fence;
        if fence || fenced {
            // All of it, byte for byte, whatever it holds.
            out.extend(line.bytes().map(|b| if b == b'\n' { '\n' } else { ' ' }));
        } else {
            out.push_str(&without_code(line));
        }
    }
    out
}

fn links(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for line in prose_lines(split_front_matter(text).1) {
        let line = without_code(line);
        let mut rest = line.as_str();
        while let Some(start) = rest.find("[[") {
            rest = &rest[start + 2..];
            let Some(end) = rest.find("]]") else {
                break;
            };
            let inner = &rest[..end];
            let target = inner[..inner.find(['#', '|']).unwrap_or(inner.len())].trim();
            if !target.is_empty() && !found.iter().any(|link| link.eq_ignore_ascii_case(target)) {
                found.push(target.to_owned());
            }
            rest = &rest[end + 2..];
        }
    }
    found
}

pub fn is_tag_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '/')
}

fn tags(text: &str) -> Vec<String> {
    let (front, body) = split_front_matter(text);
    let mut found: Vec<String> = Vec::new();
    let mut add = |tag: &str| {
        let tag = tag.trim().trim_start_matches('#');
        if !tag.is_empty()
            && tag.chars().all(is_tag_char)
            && !tag.chars().all(|c| c.is_ascii_digit())
            && !found.iter().any(|t| t.eq_ignore_ascii_case(tag))
        {
            found.push(tag.to_owned());
        }
    };
    // Front matter: `tags: [a, b]`, `tags: a, b`, or a `- a` list under `tags:`.
    let mut in_list = false;
    for line in front.lines() {
        if let Some(value) = line.strip_prefix("tags:") {
            value
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .split([',', ' '])
                .for_each(&mut add);
            in_list = value.trim().is_empty();
        } else if in_list && let Some(item) = line.trim_start().strip_prefix("- ") {
            add(item);
        } else {
            in_list = false;
        }
    }
    for line in prose_lines(body) {
        let line = without_code(line);
        for (i, c) in line.char_indices() {
            let starts_word = line[..i]
                .chars()
                .next_back()
                .is_none_or(char::is_whitespace);
            if c == '#' && starts_word {
                let tag: String = line[i + 1..]
                    .chars()
                    .take_while(|&c| is_tag_char(c))
                    .collect();
                add(&tag);
            }
        }
    }
    found
}

/// The first line of text worth showing in the list, with Markdown markers dropped and links
/// shown as their names.
fn preview(text: &str, title: &str) -> String {
    let line = prose_lines(split_front_matter(text).1)
        .map(str::trim)
        .find(|line| {
            !line.is_empty() && line.trim_start_matches('#').trim() != title && *line != "---"
        })
        .unwrap_or("");
    let line = line.trim_start_matches(['#', '>', ' ']);
    let line = line
        .strip_prefix("- [ ] ")
        .or_else(|| line.strip_prefix("- [x] "))
        .or_else(|| line.strip_prefix("- "))
        .unwrap_or(line);
    let mut out = String::new();
    let mut rest = line;
    while let Some(start) = rest.find("[[") {
        out.push_str(&rest[..start]);
        rest = &rest[start + 2..];
        let Some(end) = rest.find("]]") else {
            break;
        };
        let inner = &rest[..end];
        out.push_str(inner.rsplit('|').next().unwrap_or(inner));
        rest = &rest[end + 2..];
    }
    out.push_str(rest);
    let out: String = out.chars().filter(|c| !matches!(c, '*' | '`')).collect();
    out.chars().take(140).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(path: &str, text: &str) -> Note {
        let title = path.rsplit('/').next().unwrap().trim_end_matches(".md");
        let folder = path
            .rsplit_once('/')
            .map(|(folder, _)| folder)
            .unwrap_or("");
        Note::new(
            path.to_owned(),
            title.to_owned(),
            folder.to_owned(),
            SystemTime::UNIX_EPOCH,
            text.to_owned(),
        )
    }

    #[test]
    fn what_is_not_text_is_not_a_note() {
        let root = std::env::temp_dir().join(format!("autark-notes-binary-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("Good.md"), "good").unwrap();
        std::fs::write(root.join("Bin.md"), "a\0b").unwrap();
        std::os::unix::fs::symlink("/dev/null", root.join("Null.md")).unwrap();
        std::os::unix::fs::symlink(root.join("Good.md"), root.join("Linked.md")).unwrap();
        let mut read: Vec<_> = Vault::scan(&root)
            .notes
            .iter()
            .map(|note| note.path.clone())
            .collect();
        read.sort();
        assert_eq!(read, ["Good.md", "Linked.md"]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_read_tells_of_each_note_and_how_many_there_are_and_can_be_stopped() {
        let root = std::env::temp_dir().join(format!("autark-notes-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("Garden")).unwrap();
        std::fs::create_dir_all(root.join(".autark-notes")).unwrap();
        for file in [
            "Garden/Beds.md",
            "Shopping.md",
            "picture.png",
            ".autark-notes/x.md",
        ] {
            std::fs::write(root.join(file), "text").unwrap();
        }
        let stop = AtomicBool::new(false);
        let mut told = Vec::new();
        let vault = Vault::read(&root, &stop, |folders, note, of| {
            assert_eq!(folders, ["Garden"]);
            told.push((note.path.clone(), of));
        })
        .unwrap()
        .expect("not stopped");
        told.sort();
        assert_eq!(
            told,
            [
                ("Garden/Beds.md".to_owned(), 2),
                ("Shopping.md".to_owned(), 2)
            ]
        );
        assert_eq!(vault.notes.len(), 2);

        // Stopped at the first note, it gives nothing: half a folder is never taken for one.
        let mut heard = 0;
        let stopped = Vault::read(&root, &stop, |_, _, _| {
            heard += 1;
            stop.store(true, Ordering::Relaxed);
        });
        assert!(stopped.unwrap().is_none());
        assert_eq!(heard, 1);

        std::fs::remove_dir_all(&root).unwrap();
        assert!(Vault::read(&root, &AtomicBool::new(false), |_, _, _| {}).is_err());
        assert!(!root.exists());
    }

    #[test]
    fn links_and_tags() {
        let n = note(
            "Kith.md",
            "---\ntags: [kith, autark]\n---\nRuns on [[Hermes]] and [[Memory rules|rules]].\nSee [[roadmap#M7]], #weekly #2026 `[[not a link]] #notag`\n```\n[[fenced]] #fenced\n```\n# Heading",
        );
        assert_eq!(n.links, ["Hermes", "Memory rules", "roadmap"]);
        assert_eq!(n.tags, ["kith", "autark", "weekly"]);
        assert_eq!(n.preview, "Runs on Hermes and rules.");
    }

    #[test]
    fn resolve_and_backlinks() {
        let vault = Vault {
            root: PathBuf::new(),
            notes: vec![
                note("Autark/Kith.md", "[[hermes]]"),
                note("Hermes.md", "[[Kith]]"),
                note("Old/Hermes.md", ""),
                note("Roadmap.md", "[[Autark/Kith]] [[nowhere]]"),
            ],
            folders: vec![],
        };
        assert_eq!(vault.resolve("hermes").unwrap().path, "Hermes.md");
        assert_eq!(vault.resolve("Old/Hermes").unwrap().path, "Old/Hermes.md");
        let back: Vec<&str> = vault
            .backlinks("Autark/Kith.md")
            .iter()
            .map(|n| n.path.as_str())
            .collect();
        assert_eq!(back, ["Hermes.md", "Roadmap.md"]);
    }

    #[test]
    fn relink_keeps_headings_and_aliases() {
        let text = "[[Kith]] and [[kith#Memory]] and [[Kith|the assistant]] but not [[Kithara]]";
        let mut vault = Vault::empty(Path::new("/notes"));
        vault.notes = vec![note("Kith.md", ""), note("Other.md", "")];
        assert_eq!(
            vault.relink(text, "Kith.md", "Assistant").unwrap(),
            "[[Assistant]] and [[Assistant#Memory]] and [[Assistant|the assistant]] but not [[Kithara]]"
        );
        assert_eq!(vault.relink("[[Other]]", "Kith.md", "X"), None);
    }

    #[test]
    fn relink_leaves_code_as_it_is() {
        let mut vault = Vault::empty(Path::new("/notes"));
        vault.notes = vec![note("Old.md", "")];
        let text = |name: &str| {
            format!(
                "---\nup: \"[[{name}]]\"\n---\n[[{name}]]\r\n```\n[[Old]]\n```\nécrit `é [[Old]]` puis [[{name}|the `old` one]]\n\
                 ``` sh\n[[Old]]"
            )
        };
        assert_eq!(
            vault.relink(&text("Old"), "Old.md", "New").unwrap(),
            text("New")
        );
        assert_eq!(
            vault.relink("`[[Old]]`\n```\n[[Old]]\n```\n", "Old.md", "New"),
            None
        );
    }

    #[test]
    fn a_backtick_nothing_closes_is_a_letter_and_none_in_a_fence_ends_it() {
        let text = |name: &str| {
            format!(
                "[[{name}]]\npress the ` key, see [[{name}]]\n```\nwrite `[[Old]]` here\nlet a = `x; [[Old]]\n```\n"
            )
        };
        let mut vault = Vault::empty(Path::new("/notes"));
        vault.notes = vec![
            note("Old.md", ""),
            note("L.md", "press the ` key, see [[Old]]"),
        ];
        // Such a link counts, so the note it is in is one a rename looks at.
        assert_eq!(vault.notes[1].links, ["Old"]);
        assert_eq!(
            vault.relink(&text("Old"), "Old.md", "New").unwrap(),
            text("New")
        );
    }

    #[test]
    fn search_needs_every_word() {
        let n = note("Build log.md", "Kernel config done");
        assert!(n.matches("kernel BUILD"));
        assert!(!n.matches("kernel wifi"));
    }
}
