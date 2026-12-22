//! What an app asks of the file chooser portal (`org.freedesktop.impl.portal.FileChooser`: OpenFile, SaveFile and
//! SaveFiles) and what it is told back, with no window in sight.
//!
//! The options come from an app that may be sandboxed and wrong, or up to something. An option of the wrong type is
//! left out as if it had not been sent, and a name that would lead out of the folder chosen is refused.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};

use autark_common::files;
use gtk::glib;
use zbus::{OwnedVariant, Variant};

/// The `a{sv}` options of a request, and the results of an answer.
pub type Options = HashMap<String, OwnedVariant>;

/// How a request ended: the `u` before the results.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Response {
    Success = 0,
    /// The user said no.
    Cancelled = 1,
    /// It ended some other way, as when the request is refused.
    Other = 2,
}

/// What a filter lets through.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Rule {
    /// A shell pattern for the name, where case counts: `*.[pP][nN][gG]`.
    Glob(String),
    /// A MIME type, or a whole family of them: `image/*`.
    Mime(String),
}

/// A kind of file to show. A file passes when one of the rules lets it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Filter {
    pub name: String,
    pub rules: Vec<Rule>,
}

/// One more thing the app asks beside the files: a list to choose from or, with no options, a yes or no.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Choice {
    pub id: String,
    pub label: String,
    /// Each option's id and label. None: a check box, answered with "true" or "false".
    pub options: Vec<(String, String)>,
    /// The option to begin with: always one of `options`, or "true" or "false" for a check box.
    pub selected: String,
}

/// The options every request has.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Common {
    /// The button's words, `_` before its mnemonic.
    pub accept_label: Option<String>,
    pub modal: bool,
    /// The folder to begin in: absolute, though it may not be there.
    pub folder: Option<PathBuf>,
    pub choices: Vec<Choice>,
}

/// The filters offered, and the one to begin with.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Filters {
    pub list: Vec<Filter>,
    /// One of `list`; with an empty list, a filter that always applies.
    pub current: Option<Filter>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OpenFile {
    pub common: Common,
    pub filters: Filters,
    pub multiple: bool,
    /// Folders are chosen, not files.
    pub directory: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SaveFile {
    /// Its folder is the current file's, when the app gives one.
    pub common: Common,
    pub filters: Filters,
    /// The name to begin with.
    pub name: Option<OsString>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SaveFiles {
    pub common: Common,
    /// The names to save under, each one safe to put in a folder; never empty.
    pub files: Vec<OsString>,
}

impl OpenFile {
    pub fn parse(options: &Options) -> Self {
        Self {
            common: Common::parse(options),
            filters: Filters::parse(options),
            multiple: get(options, "multiple", flag).unwrap_or(false),
            directory: get(options, "directory", flag).unwrap_or(false),
        }
    }
}

impl SaveFile {
    pub fn parse(options: &Options) -> Self {
        let mut common = Common::parse(options);
        let mut name = get(options, "current_name", text)
            .map(OsString::from)
            .filter(|name| is_name(name));
        // The file being saved again says both.
        if let Some(file) = get(options, "current_file", absolute)
            && let (Some(folder), Some(own)) = (file.parent(), file.file_name())
        {
            common.folder = Some(folder.to_path_buf());
            name = Some(own.to_owned());
        }
        Self {
            common,
            filters: Filters::parse(options),
            name,
        }
    }
}

impl SaveFiles {
    /// `None` when the request is to be refused: there is nothing to save, or one of the names is no name for a file in
    /// a folder. The app matches the answer to its names by their order, so a bad one can't just be left out.
    pub fn parse(options: &Options) -> Option<Self> {
        let Some(Variant::Array(sent)) = options.get("files").map(|value| &**value) else {
            return None;
        };
        let mut files = sent
            .inner()
            .iter()
            .map(bytes)
            .collect::<Option<Vec<OsString>>>()?;
        // The list itself may end in an empty one, as each name does in a NUL.
        if files.last().is_some_and(|last| last.is_empty()) {
            files.pop();
        }
        (!files.is_empty() && files.iter().all(|name| is_name(name))).then(|| Self {
            common: Common::parse(options),
            files,
        })
    }

    /// Where each file goes in `folder`, in the order asked: under its own name, or a numbered one ("a 2.txt") when
    /// that is taken, on the disk or by a file before it.
    pub fn paths_in(&self, folder: &Path) -> Vec<PathBuf> {
        files::free_names(folder, &self.files)
    }
}

impl Common {
    fn parse(options: &Options) -> Self {
        Self {
            accept_label: get(options, "accept_label", text).filter(|label| !label.is_empty()),
            modal: get(options, "modal", flag).unwrap_or(true),
            folder: get(options, "current_folder", absolute),
            choices: get(options, "choices", |value| list(value, choice)).unwrap_or_default(),
        }
    }
}

impl Filters {
    fn parse(options: &Options) -> Self {
        let list = get(options, "filters", |value| list(value, filter)).unwrap_or_default();
        let current = get(options, "current_filter", filter)
            .filter(|current| list.is_empty() || list.contains(current));
        Self { list, current }
    }
}

/// What a request that went through is answered with.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Answer {
    pub paths: Vec<PathBuf>,
    /// The id of each `Choice` and of what was chosen in it.
    pub choices: Vec<(String, String)>,
    /// The filter that was on.
    pub filter: Option<Filter>,
    /// Whether the app may write to the files it opens.
    pub writable: bool,
}

impl Answer {
    /// `None` when there is no path, or one that has no URI: an app told of fewer files than were chosen would take
    /// one for another.
    pub fn results(&self) -> Option<Options> {
        let uris: Vec<String> = self
            .paths
            .iter()
            .map(|path| uri(path))
            .collect::<Option<_>>()?;
        if uris.is_empty() {
            return None;
        }
        let mut results = vec![
            ("uris", Variant::from(uris)),
            ("choices", Variant::from(self.choices.clone())),
        ];
        if let Some(filter) = &self.filter {
            let rules: Vec<(u32, String)> = filter
                .rules
                .iter()
                .map(|rule| match rule {
                    Rule::Glob(pattern) => (GLOB, pattern.clone()),
                    Rule::Mime(kind) => (MIME, kind.clone()),
                })
                .collect();
            results.push((
                "current_filter",
                Variant::from((filter.name.clone(), rules)),
            ));
        }
        if self.writable {
            results.push(("writable", Variant::from(true)));
        }
        results
            .into_iter()
            // Only a file descriptor can fail to be owned, and there is none.
            .map(|(key, value)| Some((key.to_owned(), value.try_into_owned().ok()?)))
            .collect()
    }
}

/// `path` as a `file://` URI, whatever bytes are in it; `None` for one that isn't absolute.
pub fn uri(path: &Path) -> Option<String> {
    glib::filename_to_uri(path, None).ok().map(Into::into)
}

/// Whether `name` names a file in a folder, and can't lead anywhere else.
pub fn is_name(name: &OsStr) -> bool {
    let bytes = name.as_bytes();
    !matches!(bytes, b"" | b"." | b"..") && !bytes.contains(&b'/') && !bytes.contains(&0)
}

/// A rule's number in the protocol.
const GLOB: u32 = 0;
const MIME: u32 = 1;

// Each reads a value of one type, and gives nothing for any other. Structures are taken apart by hand: turning one
// into a tuple panics in zbus when it has fewer fields than the tuple.

fn get<T>(options: &Options, key: &str, read: impl Fn(&Variant) -> Option<T>) -> Option<T> {
    read(options.get(key)?)
}

fn flag(value: &Variant) -> Option<bool> {
    match value {
        Variant::Bool(value) => Some(*value),
        _ => None,
    }
}

fn text(value: &Variant) -> Option<String> {
    match value {
        Variant::Str(text) => Some(text.as_str().to_owned()),
        _ => None,
    }
}

/// The items of an array that `read` can read.
fn list<T>(value: &Variant, read: impl Fn(&Variant) -> Option<T>) -> Option<Vec<T>> {
    match value {
        Variant::Array(items) => Some(items.inner().iter().filter_map(read).collect()),
        _ => None,
    }
}

fn fields<'v, 'a>(value: &'v Variant<'a>) -> Option<&'v [Variant<'a>]> {
    match value {
        Variant::Structure(structure) => Some(structure.fields()),
        _ => None,
    }
}

/// An `ay` as the bytes of a name or path: up to the NUL that ends it, which some apps leave out. One with a NUL
/// inside is no path.
fn bytes(value: &Variant) -> Option<OsString> {
    let Variant::Array(items) = value else {
        return None;
    };
    let mut bytes = items
        .inner()
        .iter()
        .map(|item| match item {
            Variant::U8(byte) => Some(*byte),
            _ => None,
        })
        .collect::<Option<Vec<u8>>>()?;
    if bytes.last() == Some(&0) {
        bytes.pop();
    }
    (!bytes.contains(&0)).then(|| OsString::from_vec(bytes))
}

/// An absolute path, without the "." and "//" in it. One with ".." is refused: where that leads depends on the links on
/// the way, so it can't be cleaned from the text alone.
fn absolute(value: &Variant) -> Option<PathBuf> {
    let path = PathBuf::from(bytes(value)?);
    let up = path.components().any(|part| part == Component::ParentDir);
    (path.is_absolute() && !up).then(|| path.components().collect())
}

/// `(sa(us))`. One with no rule we know would show nothing at all, so it is left out.
fn filter(value: &Variant) -> Option<Filter> {
    let [name, rules] = fields(value)? else {
        return None;
    };
    let rules = list(rules, |rule| {
        let [Variant::U32(kind), pattern] = fields(rule)? else {
            return None;
        };
        let pattern = text(pattern)?;
        match *kind {
            GLOB => Some(Rule::Glob(pattern)),
            MIME => Some(Rule::Mime(pattern)),
            _ => None,
        }
    })?;
    (!rules.is_empty()).then_some(Filter {
        name: text(name)?,
        rules,
    })
}

/// `(ssa(ss)s)`.
fn choice(value: &Variant) -> Option<Choice> {
    let [id, label, options, selected] = fields(value)? else {
        return None;
    };
    // A list whose options can't be read must not turn into a check box.
    let Variant::Array(sent) = options else {
        return None;
    };
    let options = sent
        .inner()
        .iter()
        .map(|option| match fields(option)? {
            [id, label] => Some((text(id)?, text(label)?)),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    let id = text(id).filter(|id| !id.is_empty())?;
    let asked = text(selected)?;
    let selected = match options.first() {
        None if asked == "true" => asked,
        None => "false".to_owned(),
        Some(_) if options.iter().any(|(id, _)| *id == asked) => asked,
        Some((first, _)) => first.clone(),
    };
    Some(Choice {
        id,
        label: text(label)?,
        options,
        selected,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options<const N: usize>(sent: [(&str, Variant<'static>); N]) -> Options {
        sent.into_iter()
            .map(|(key, value)| (key.to_owned(), value.try_into_owned().unwrap()))
            .collect()
    }

    fn ay(bytes: &[u8]) -> Variant<'static> {
        Variant::from(bytes.to_vec())
    }

    fn aay(names: &[&[u8]]) -> Variant<'static> {
        Variant::from(names.iter().map(|name| name.to_vec()).collect::<Vec<_>>())
    }

    fn s(text: &str) -> String {
        text.to_owned()
    }

    /// The specification's own example.
    fn filters() -> Vec<(String, Vec<(u32, String)>)> {
        vec![
            (s("Images"), vec![(0, s("*.ico")), (1, s("image/png"))]),
            (s("Text"), vec![(0, s("*.txt"))]),
        ]
    }

    #[test]
    fn open_file_reads_every_option() {
        let open = OpenFile::parse(&options([
            ("accept_label", Variant::from("_Attach")),
            ("modal", Variant::from(false)),
            ("multiple", Variant::from(true)),
            ("directory", Variant::from(true)),
            ("current_folder", ay(b"/srv/share\0")),
            ("filters", Variant::from(filters())),
            ("current_filter", Variant::from(filters().remove(1))),
            (
                "choices",
                Variant::from(vec![
                    (
                        s("encoding"),
                        s("Encoding"),
                        vec![(s("utf8"), s("Unicode")), (s("latin15"), s("Western"))],
                        s("latin15"),
                    ),
                    (s("reencode"), s("Reencode"), vec![], s("false")),
                ]),
            ),
        ]));
        let text = Filter {
            name: s("Text"),
            rules: vec![Rule::Glob(s("*.txt"))],
        };
        let images = Filter {
            name: s("Images"),
            rules: vec![Rule::Glob(s("*.ico")), Rule::Mime(s("image/png"))],
        };
        assert_eq!(
            open,
            OpenFile {
                common: Common {
                    accept_label: Some(s("_Attach")),
                    modal: false,
                    folder: Some("/srv/share".into()),
                    choices: vec![
                        Choice {
                            id: s("encoding"),
                            label: s("Encoding"),
                            options: vec![(s("utf8"), s("Unicode")), (s("latin15"), s("Western"))],
                            selected: s("latin15"),
                        },
                        Choice {
                            id: s("reencode"),
                            label: s("Reencode"),
                            options: vec![],
                            selected: s("false"),
                        },
                    ],
                },
                filters: Filters {
                    list: vec![images, text.clone()],
                    current: Some(text),
                },
                multiple: true,
                directory: true,
            }
        );
    }

    #[test]
    fn a_path_ends_at_its_nul_and_need_not_have_one() {
        let folder = |sent: &[u8]| {
            OpenFile::parse(&options([("current_folder", ay(sent))]))
                .common
                .folder
        };
        assert_eq!(folder(b"/a b\0"), Some("/a b".into()));
        assert_eq!(folder(b"/a b"), Some("/a b".into()));
        assert_eq!(
            folder(b"/caf\xe9\0"),
            Some(PathBuf::from(OsStr::from_bytes(b"/caf\xe9")))
        );
        for clean in [&b"/a/./b\0"[..], b"/./a//b/.\0", b"/a/b/\0"] {
            let found = folder(clean).unwrap();
            assert_eq!(found.as_os_str(), "/a/b", "{clean:?}");
        }
        for bad in [
            &b"/a\0b\0"[..],
            b"/a\0\0",
            b"\0",
            b"",
            b"a/b\0",
            b"/a/../b\0",
            b"/..\0",
        ] {
            assert_eq!(folder(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_wrong_type_is_as_if_it_was_not_sent() {
        let wrong = || {
            vec![
                Variant::from(7u8),
                Variant::from(-7i64),
                Variant::from(1.5f64),
                Variant::from(vec![1u32, 2]),
                Variant::from(vec![s("a")]),
                Variant::from(Vec::<String>::new()),
                Variant::from(vec![vec![1u32]]),
                Variant::from((s("too short"),)),
                Variant::from(vec![(s("too short"),)]),
                Variant::from((s("a"), s("b"))),
                Variant::from(vec![(s("a"), s("b"))]),
                Variant::from((s("too long"), vec![(0u32, s("*"))], true)),
                Variant::from((s("rule of one"), vec![(0u32,)])),
                Variant::from(vec![(s("rule of one"), vec![(0u32,)])]),
                Variant::from((s("numbers for patterns"), vec![(0u32, 0u32)])),
                Variant::from(vec![(s("a"), s("b"), vec![(s("option of one"),)], s("c"))]),
                Variant::from(vec![(s("a"), s("b"), vec![(1u32, 2u32)], s("c"))]),
                Variant::from(vec![(s("a"), s("b"), s("no list"), s("c"))]),
                Variant::from(HashMap::from([(s("a"), 1u32)])),
                Variant::Variant(Box::new(Variant::from((s("a"),)))),
            ]
        };
        let none = Options::new();
        for key in [
            "accept_label",
            "modal",
            "multiple",
            "directory",
            "filters",
            "current_filter",
            "choices",
            "current_name",
            "current_folder",
            "current_file",
        ] {
            for value in wrong() {
                let shown = format!("{key}: {value}");
                let sent = options([(key, value)]);
                assert_eq!(OpenFile::parse(&sent), OpenFile::parse(&none), "{shown}");
                assert_eq!(SaveFile::parse(&sent), SaveFile::parse(&none), "{shown}");
            }
        }
        for value in wrong() {
            let shown = format!("files: {value}");
            assert_eq!(
                SaveFiles::parse(&options([("files", value)])),
                None,
                "{shown}"
            );
        }
        let open = OpenFile::parse(&none);
        assert!(open.common.modal && !open.multiple && !open.directory);
        assert_eq!(open.common.folder, None);
        assert_eq!(open.filters, Filters::default());
    }

    #[test]
    fn a_filter_of_rules_we_do_not_know_is_left_out_and_the_others_stay() {
        let sent = vec![
            (s("New"), vec![(9u32, s("x"))]),
            (s("Empty"), vec![]),
            (s("Half"), vec![(9, s("x")), (1, s("audio/*"))]),
        ];
        let half = Filter {
            name: s("Half"),
            rules: vec![Rule::Mime(s("audio/*"))],
        };
        let open = OpenFile::parse(&options([("filters", Variant::from(sent))]));
        assert_eq!(open.filters.list, [half]);
    }

    #[test]
    fn the_filter_to_begin_with_is_one_of_the_list_or_stands_alone() {
        let other = || Variant::from((s("Other"), vec![(0u32, s("*.x"))]));
        let listed = OpenFile::parse(&options([
            ("filters", Variant::from(filters())),
            ("current_filter", other()),
        ]));
        assert_eq!(listed.filters.current, None);
        assert_eq!(listed.filters.list.len(), 2);
        let alone = OpenFile::parse(&options([("current_filter", other())]));
        assert_eq!(alone.filters.current.unwrap().name, "Other");
    }

    #[test]
    fn a_choice_always_begins_with_something_it_offers() {
        let selected = |options_: Vec<(String, String)>, asked: &str| {
            let sent = vec![(s("id"), s("Label"), options_, s(asked))];
            OpenFile::parse(&options([("choices", Variant::from(sent))]))
                .common
                .choices
                .remove(0)
                .selected
        };
        let two = || vec![(s("a"), s("A")), (s("b"), s("B"))];
        assert_eq!(selected(two(), "b"), "b");
        assert_eq!(selected(two(), ""), "a");
        assert_eq!(selected(two(), "gone"), "a");
        assert_eq!(selected(vec![], "true"), "true");
        assert_eq!(selected(vec![], ""), "false");
        assert_eq!(selected(vec![], "yes"), "false");
    }

    #[test]
    fn a_name_that_leads_out_of_the_folder_is_refused() {
        let name =
            |sent: &str| SaveFile::parse(&options([("current_name", Variant::from(s(sent)))])).name;
        assert_eq!(name("a..b.txt"), Some("a..b.txt".into()));
        assert_eq!(name("..."), Some("...".into()));
        for bad in [
            "",
            ".",
            "..",
            "/",
            "a/b",
            "../a",
            "/etc/passwd",
            "a/",
            "a\0b",
        ] {
            assert_eq!(name(bad), None, "{bad:?}");
        }
        let files = |sent: &[&[u8]]| {
            SaveFiles::parse(&options([("files", aay(sent))])).map(|save| save.files)
        };
        assert_eq!(files(&[b"a\0", b"b"]), Some(vec!["a".into(), "b".into()]));
        assert_eq!(files(&[b"a\0", b"\0"]), Some(vec!["a".into()]));
        for bad in [
            &b"..\0"[..],
            b".\0",
            b"a/b\0",
            b"/a\0",
            b"../../a\0",
            b"a\0b\0",
            b"\0",
        ] {
            // One bad name refuses them all.
            assert_eq!(files(&[bad, b"good\0"]), None, "{bad:?}");
        }
        assert_eq!(files(&[]), None);
        assert_eq!(files(&[b"\0"]), None);
    }

    #[test]
    fn the_file_being_saved_again_gives_the_folder_and_the_name() {
        let save = SaveFile::parse(&options([
            ("current_name", Variant::from("other.txt")),
            ("current_folder", ay(b"/other\0")),
            ("current_file", ay(b"/srv/caf\xe9.txt\0")),
        ]));
        assert_eq!(save.common.folder, Some("/srv".into()));
        assert_eq!(save.name, Some(OsString::from_vec(b"caf\xe9.txt".to_vec())));
        // One that is no file changes nothing.
        for bad in [&b"/\0"[..], b"/srv/..\0", b"srv/a\0"] {
            let save = SaveFile::parse(&options([
                ("current_name", Variant::from("other.txt")),
                ("current_file", ay(bad)),
            ]));
            assert_eq!(save.name, Some("other.txt".into()), "{bad:?}");
            assert_eq!(save.common.folder, None);
        }
    }

    #[test]
    fn save_files_gives_free_names_in_the_order_asked() {
        let dir = std::env::temp_dir().join(format!("autark-proto-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("b.txt"), "").unwrap();
        // A link to nothing takes its name too.
        std::os::unix::fs::symlink("gone", dir.join("c")).unwrap();
        let save = SaveFiles::parse(&options([(
            "files",
            aay(&[
                b"z.txt\0",
                b"b.txt\0",
                b"a.txt\0",
                b"a.txt\0",
                b"a 2.txt\0",
                b"a.txt\0",
                b"c\0",
                b"\xff.tar.gz\0",
                b"\xff.tar.gz\0",
            ]),
        )]))
        .unwrap();
        let names: Vec<Vec<u8>> = save
            .paths_in(&dir)
            .iter()
            .map(|path| {
                assert_eq!(path.parent(), Some(dir.as_path()));
                path.file_name().unwrap().as_bytes().to_vec()
            })
            .collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            names,
            [
                &b"z.txt"[..],
                b"b 2.txt",
                b"a.txt",
                b"a 2.txt",
                b"a 2 2.txt",
                b"a 3.txt",
                b"c 2",
                b"\xff.tar.gz",
                b"\xff 2.tar.gz",
            ]
        );
    }

    #[test]
    fn any_path_comes_back_from_its_uri() {
        for path in [
            &b"/home/me/plan.md"[..],
            b"/a b/100%/#1?.txt",
            b"/caf\xc3\xa9",
            b"/caf\xe9/\xff\xfe\n",
        ] {
            let path = Path::new(OsStr::from_bytes(path));
            let uri = uri(path).unwrap();
            assert!(uri.starts_with("file:///") && uri.is_ascii(), "{uri}");
            assert_eq!(glib::filename_from_uri(&uri).unwrap(), (path.into(), None));
        }
        assert_eq!(uri(Path::new("a/b")), None);
    }

    #[test]
    fn an_answer_has_the_types_the_portal_reads() {
        let filter = Filter {
            name: s("Images"),
            rules: vec![Rule::Glob(s("*.ico")), Rule::Mime(s("image/png"))],
        };
        let results = Answer {
            paths: vec!["/a b".into()],
            choices: vec![(s("encoding"), s("utf8"))],
            filter: Some(filter.clone()),
            writable: true,
        }
        .results()
        .unwrap();
        let signature = |results: &Options, key: &str| {
            results
                .get(key)
                .map(|value| value.value_signature().to_string())
        };
        for (key, wanted) in [
            ("uris", "as"),
            ("choices", "a(ss)"),
            ("current_filter", "(sa(us))"),
            ("writable", "b"),
        ] {
            assert_eq!(signature(&results, key).as_deref(), Some(wanted), "{key}");
        }
        assert_eq!(
            get(&results, "uris", |value| list(value, text)),
            Some(vec![s("file:///a%20b")])
        );
        // What is sent back reads as what was asked.
        assert_eq!(get(&results, "current_filter", super::filter), Some(filter));
        // The type holds with nothing in it, and nothing else is said.
        let of = |paths: &[&str]| {
            Answer {
                paths: paths.iter().map(PathBuf::from).collect(),
                ..Answer::default()
            }
            .results()
        };
        let plain = of(&["/a"]).unwrap();
        assert_eq!(signature(&plain, "choices").as_deref(), Some("a(ss)"));
        assert_eq!(plain.len(), 2);
        // One path that can't be told, or none, is no answer at all.
        assert!(of(&["/a", "relative"]).is_none());
        assert!(of(&[]).is_none());
    }
}
