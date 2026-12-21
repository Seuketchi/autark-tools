//! What the launcher finds: apps by name, open windows, text snippets, emoji, files by name, unit conversions and system
//! actions, ranked with how often each app was opened from here.

use std::collections::HashMap;
use std::path::PathBuf;

use gtk::gio;
use gtk::prelude::*;

use crate::actions::{self, Action};
use crate::snippets::Snippet;
use crate::windows::Window;
use crate::{convert, emoji, finder, snippets, windows};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Group {
    Convert,
    Applications,
    Windows,
    Snippets,
    Emoji,
    Files,
    Actions,
    Clipboard,
}

impl Group {
    pub fn heading(self) -> &'static str {
        match self {
            Group::Convert => "CONVERSION",
            Group::Applications => "APPLICATIONS",
            Group::Windows => "WINDOWS",
            Group::Snippets => "SNIPPETS",
            Group::Emoji => "EMOJI",
            Group::Files => "FILES",
            Group::Actions => "ACTIONS",
            Group::Clipboard => "CLIPBOARD",
        }
    }
}

pub enum Target {
    App(gio::AppInfo),
    File(String),
    Action(Action),
    /// An earlier copy (its id in the clipboard history), to put back on the clipboard.
    Clip(String),
    /// An open window (Wayfire's id for it), to bring up.
    Window(i64),
    /// Text to put on the clipboard, such as the answer of a conversion.
    Copy(String),
    /// Text to put on the clipboard and paste where the person was typing: an emoji, or a snippet (whose `{date}`,
    /// `{time}` and `{clipboard}` are filled in when it is picked).
    Insert {
        text: String,
        template: bool,
    },
}

pub enum Icon {
    Gicon(gio::Icon),
    /// A symbolic icon shown on a grey tile.
    Glyph(&'static str),
    /// A character on the tile, such as an emoji.
    Text(String),
}

pub struct Hit {
    pub group: Group,
    pub title: String,
    pub detail: String,
    pub icon: Icon,
    pub target: Target,
}

const MAX_APPS: usize = 6;
const MAX_FILES: usize = 4;

const MAX_WINDOWS: usize = 5;
const MAX_SNIPPETS: usize = 4;

pub struct Index {
    apps: Vec<gio::AppInfo>,
    /// The open windows and the snippets, read each time the launcher opens (nothing watches them).
    windows: Vec<Window>,
    snippets: Vec<Snippet>,
    /// Opens per app ID, kept in `$XDG_STATE_HOME/autark/launcher-history`.
    history: HashMap<String, u32>,
}

impl Index {
    pub fn load() -> Self {
        let history = std::fs::read_to_string(history_path())
            .unwrap_or_default()
            .lines()
            .filter_map(|line| {
                let (count, id) = line.split_once('\t')?;
                Some((id.to_owned(), count.parse().ok()?))
            })
            .collect();
        Self {
            apps: Vec::new(),
            windows: Vec::new(),
            snippets: Vec::new(),
            history,
        }
    }

    /// Re-reads installed apps; cheap enough to do each time the launcher opens.
    pub fn refresh(&mut self) {
        self.apps = gio::AppInfo::all()
            .into_iter()
            .filter(|app| app.should_show())
            .collect();
        self.windows = windows::list();
        self.snippets = snippets::load();
    }

    /// Every app that shows in menus, by name.
    pub fn all_apps(&self) -> Vec<gio::AppInfo> {
        let mut apps = self.apps.clone();
        apps.sort_by_key(|app| app.display_name().to_lowercase());
        apps
    }

    pub fn opened(&mut self, app: &gio::AppInfo) {
        let Some(id) = app.id() else {
            return;
        };
        *self.history.entry(id.to_string()).or_default() += 1;
        let text: String = self
            .history
            .iter()
            .map(|(id, count)| format!("{count}\t{id}\n"))
            .collect();
        let path = history_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(err) = std::fs::write(&path, text) {
            eprintln!("launcher: {}: {err}", path.display());
        }
    }

    /// What matches `query`. `found` is what a search of the home folder for the same query has turned up so far (see
    /// `finder`).
    pub fn search(&self, query: &str, found: &[finder::Found]) -> Vec<Hit> {
        let typed = query.trim();
        let query = typed.to_lowercase();
        // One letter matches too much outside app names.
        let long = query.chars().count() >= 2;
        let mut hits = Vec::new();
        for group in order(&query) {
            match group {
                Group::Convert => {
                    if let Some(answer) =
                        convert::convert(typed).or_else(|| convert::calculate(typed))
                    {
                        hits.push(Hit {
                            group: Group::Convert,
                            title: answer.answer.clone(),
                            detail: answer.detail,
                            icon: Icon::Glyph("accessories-calculator-symbolic"),
                            target: Target::Copy(answer.answer),
                        });
                    }
                }
                Group::Applications => hits.extend(self.apps(&query)),
                Group::Windows => hits.extend(window_hits(&self.apps, &self.windows, &query)),
                Group::Snippets => hits.extend(snippet_hits(&self.snippets, &query)),
                Group::Files if long => hits.extend(files(&query, found)),
                Group::Actions if long => hits.extend(actions(&query)),
                Group::Emoji if long => hits.extend(emoji_hits(&query)),
                _ => {}
            }
        }
        hits
    }

    /// The app of the window used last, the one a paste goes to; empty without Wayfire's IPC.
    pub fn front_app(&self) -> String {
        self.windows
            .first()
            .map(|window| window.app_id.clone())
            .unwrap_or_default()
    }

    /// Apps whose name starts with, has a word starting with, or contains the query; with no
    /// query, the ones opened most.
    fn apps(&self, query: &str) -> Vec<Hit> {
        let mut scored: Vec<(u32, u32, &gio::AppInfo)> = self
            .apps
            .iter()
            .filter_map(|app| {
                let name = app.display_name().to_lowercase();
                let score = if query.is_empty() {
                    1
                } else if name.starts_with(query) {
                    4
                } else if name.split_whitespace().any(|word| word.starts_with(query)) {
                    3
                } else if name.contains(query) {
                    2
                } else if app
                    .description()
                    .is_some_and(|text| text.to_lowercase().contains(query))
                    || app
                        .executable()
                        .to_string_lossy()
                        .to_lowercase()
                        .contains(query)
                {
                    1
                } else {
                    return None;
                };
                let opened = app
                    .id()
                    .and_then(|id| self.history.get(id.as_str()).copied())
                    .unwrap_or(0);
                (!query.is_empty() || opened > 0).then_some((score, opened, app))
            })
            .collect();
        scored.sort_by(|a, b| {
            (b.0, b.1)
                .cmp(&(a.0, a.1))
                .then_with(|| a.2.display_name().cmp(&b.2.display_name()))
        });
        scored
            .into_iter()
            .take(MAX_APPS)
            .map(|(_, _, app)| Hit {
                group: Group::Applications,
                title: crate::apps::app_title(app),
                detail: "Application".to_owned(),
                icon: app
                    .icon()
                    .map(Icon::Gicon)
                    .unwrap_or(Icon::Glyph("application-x-executable-symbolic")),
                target: Target::App(app.clone()),
            })
            .collect()
    }
}

/// The order the kinds of result come in for a lower-cased `query`. A system word ("lock", "sleep", "reboot") puts its
/// action first, so Enter does what it says; emoji always come last, below the actions.
pub fn order(query: &str) -> Vec<Group> {
    let leads = query.chars().count() >= 2
        && actions::ALL.into_iter().any(|action| {
            action.title().to_lowercase().starts_with(query)
                || action.keywords().iter().any(|word| word.starts_with(query))
        });
    let mut order = vec![Group::Convert];
    if leads {
        order.push(Group::Actions);
    }
    order.extend([
        Group::Applications,
        Group::Windows,
        Group::Snippets,
        Group::Files,
    ]);
    if !leads {
        order.push(Group::Actions);
    }
    order.push(Group::Emoji);
    order
}

/// Where the hit that was selected is among `new` (the same kind, title and detail), so a selection stays on its item when
/// rows turn up above it.
pub fn follow(selected: Option<&Hit>, new: &[Hit]) -> Option<usize> {
    let selected = selected?;
    new.iter().position(|hit| {
        hit.group == selected.group && hit.title == selected.title && hit.detail == selected.detail
    })
}

/// Files whose name matches the query: the recently used ones first, then what a search of the home folder found.
fn files(query: &str, found: &[finder::Found]) -> Vec<Hit> {
    let home = std::env::var("HOME").unwrap_or_default();
    let in_home = |folder: String| match folder.strip_prefix(&home) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => folder,
    };
    let mut hits: Vec<Hit> = gtk::RecentManager::default()
        .items()
        .into_iter()
        // The name first: checking that a file is still there can wait on a slow disk or a dead network folder.
        .filter(|item| item.display_name().to_lowercase().contains(query) && item.exists())
        .take(MAX_FILES)
        .map(|item| {
            let uri = item.uri().to_string();
            let folder = gio::File::for_uri(&uri)
                .parent()
                .and_then(|parent| parent.path())
                .map(|path| path.display().to_string())
                .unwrap_or_default();
            Hit {
                group: Group::Files,
                title: item.display_name().to_string(),
                detail: in_home(folder),
                icon: Icon::Gicon(
                    item.gicon()
                        .unwrap_or_else(|| gio::ThemedIcon::new("text-x-generic").upcast()),
                ),
                target: Target::File(uri),
            }
        })
        .collect();
    for file in found {
        let uri = gio::File::for_path(&file.path).uri().to_string();
        if hits
            .iter()
            .any(|hit| matches!(&hit.target, Target::File(shown) if *shown == uri))
        {
            continue;
        }
        let folder = file
            .path
            .parent()
            .map(|parent| parent.display().to_string())
            .unwrap_or_default();
        hits.push(Hit {
            group: Group::Files,
            title: file
                .path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            detail: in_home(folder),
            icon: Icon::Glyph(if file.folder {
                "folder-symbolic"
            } else {
                "text-x-generic-symbolic"
            }),
            target: Target::File(uri),
        });
    }
    hits
}

/// How well `text` matches the typed `query`: 4 starts with it, 3 a word of it does, 2 contains it, and nothing otherwise.
/// One letter only counts at the start of a word.
pub fn rank(text: &str, query: &str) -> u32 {
    let text = text.to_lowercase();
    if query.is_empty() {
        0
    } else if text.starts_with(query) {
        4
    } else if text
        .split(|c: char| !c.is_alphanumeric())
        .any(|word| word.starts_with(query))
    {
        3
    } else if query.chars().count() >= 2 && text.contains(query) {
        2
    } else {
        0
    }
}

/// The open windows whose title or app matches, the best first and, among equals, the one used last.
pub fn matching_windows<'a>(windows: &'a [Window], query: &str) -> Vec<&'a Window> {
    let mut scored: Vec<(u32, usize, &Window)> = windows
        .iter()
        .enumerate()
        .filter_map(|(order, window)| {
            let score = rank(&window.title, query).max(rank(&window.app_id, query));
            (score > 0).then_some((score, order, window))
        })
        .collect();
    scored.sort_by_key(|(score, order, _)| (std::cmp::Reverse(*score), *order));
    scored
        .into_iter()
        .take(MAX_WINDOWS)
        .map(|(_, _, window)| window)
        .collect()
}

/// The app a window belongs to, by the desktop entry its app ID names (as Wayfire gives it, in either case).
fn app_of<'a>(apps: &'a [gio::AppInfo], app_id: &str) -> Option<&'a gio::AppInfo> {
    if app_id.is_empty() {
        return None;
    }
    let wanted = format!("{}.desktop", app_id.to_lowercase());
    apps.iter()
        .find(|app| app.id().is_some_and(|id| id.to_lowercase() == wanted))
}

fn window_hits(apps: &[gio::AppInfo], windows: &[Window], query: &str) -> Vec<Hit> {
    matching_windows(windows, query)
        .into_iter()
        .map(|window| {
            let app = app_of(apps, &window.app_id);
            let name = app
                .map(|app| app.display_name().to_string())
                .unwrap_or_else(|| window.app_id.clone());
            Hit {
                group: Group::Windows,
                title: if window.title.is_empty() {
                    name.clone()
                } else {
                    window.title.clone()
                },
                detail: if name.is_empty() {
                    "Window".to_owned()
                } else {
                    format!("Window · {name}")
                },
                icon: app
                    .and_then(|app| app.icon())
                    .map(Icon::Gicon)
                    .unwrap_or(Icon::Glyph("window-symbolic")),
                target: Target::Window(window.id),
            }
        })
        .collect()
}

/// The snippets whose name matches, or whose keyword is what was typed (one letter is enough for that).
pub fn matching_snippets<'a>(snippets: &'a [Snippet], query: &str) -> Vec<&'a Snippet> {
    let mut scored: Vec<(u32, usize, &Snippet)> = snippets
        .iter()
        .enumerate()
        .filter_map(|(order, snippet)| {
            let keyword = snippet.keyword.to_lowercase();
            let score = if !keyword.is_empty() && keyword == query {
                5
            } else if !keyword.is_empty()
                && query.chars().count() >= 2
                && keyword.starts_with(query)
            {
                4
            } else {
                rank(&snippet.name, query)
            };
            (score > 0).then_some((score, order, snippet))
        })
        .collect();
    scored.sort_by_key(|(score, order, _)| (std::cmp::Reverse(*score), *order));
    scored
        .into_iter()
        .take(MAX_SNIPPETS)
        .map(|(_, _, snippet)| snippet)
        .collect()
}

fn snippet_hits(snippets: &[Snippet], query: &str) -> Vec<Hit> {
    matching_snippets(snippets, query)
        .into_iter()
        .map(|snippet| Hit {
            group: Group::Snippets,
            title: snippet.name.clone(),
            detail: crate::clipboard::title(&snippet.text, 80),
            icon: Icon::Glyph("insert-text-symbolic"),
            target: Target::Insert {
                text: snippet.text.clone(),
                template: true,
            },
        })
        .collect()
}

fn capitalised(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

fn emoji_hits(query: &str) -> Vec<Hit> {
    emoji::search(query)
        .into_iter()
        .map(|found| Hit {
            group: Group::Emoji,
            title: capitalised(&found.name),
            detail: if found.also.is_empty() {
                "Emoji".to_owned()
            } else {
                format!("Emoji · {}", found.also)
            },
            icon: Icon::Text(found.emoji.to_owned()),
            target: Target::Insert {
                text: found.emoji.to_owned(),
                template: false,
            },
        })
        .collect()
}

fn actions(query: &str) -> Vec<Hit> {
    actions::ALL
        .into_iter()
        .filter(|action| {
            action.title().to_lowercase().contains(query)
                || action.keywords().iter().any(|word| word.contains(query))
        })
        .map(|action| Hit {
            group: Group::Actions,
            title: action.title().to_owned(),
            detail: action.detail().to_owned(),
            icon: Icon::Glyph(action.icon()),
            target: Target::Action(action),
        })
        .collect()
}

fn history_path() -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
        .unwrap_or_default()
        .join("autark/launcher-history")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: i64, title: &str, app: &str) -> Window {
        Window {
            id,
            title: title.into(),
            app_id: app.into(),
        }
    }

    fn snippet(name: &str, keyword: &str) -> Snippet {
        Snippet {
            name: name.into(),
            keyword: keyword.into(),
            text: "text".into(),
        }
    }

    #[test]
    fn a_match_is_better_at_the_start_than_at_a_word_than_inside() {
        assert_eq!(rank("Firefox", "fire"), 4);
        assert_eq!(rank("Mozilla Firefox", "fire"), 3);
        assert_eq!(rank("Campfire", "fire"), 2);
        assert_eq!(rank("Editor", "fire"), 0);
        // One letter counts only at the start of a word.
        assert_eq!(rank("Campfire", "f"), 0);
        assert_eq!(rank("Mozilla Firefox", "f"), 3);
        assert_eq!(rank("anything", ""), 0);
    }

    #[test]
    fn windows_match_by_title_or_app_best_first_and_the_latest_used_first_among_equals() {
        let windows = [
            window(1, "notes.txt - Editor", "gedit"),
            window(2, "Inbox - Mail", "thunderbird"),
            window(3, "Editor settings", "gedit"),
            window(4, "Terminal", "foot"),
        ];
        let ids = |query: &str| {
            matching_windows(&windows, query)
                .into_iter()
                .map(|w| w.id)
                .collect::<Vec<_>>()
        };
        // "gedit" starts the app of 1 and 3 (equal, so the order they are given in), and nothing else has it.
        assert_eq!(ids("gedit"), [1, 3]);
        // "editor" starts the title of 3; it is a later word in the title of 1.
        assert_eq!(ids("editor"), [3, 1]);
        assert_eq!(ids("mail"), [2]);
        assert!(ids("zzz").is_empty());
        assert!(ids("").is_empty());
    }

    fn action_hit(action: Action) -> Hit {
        Hit {
            group: Group::Actions,
            title: action.title().to_owned(),
            detail: action.detail().to_owned(),
            icon: Icon::Glyph(action.icon()),
            target: Target::Action(action),
        }
    }

    #[test]
    fn a_system_word_puts_its_action_before_everything_and_emoji_go_last() {
        // "lock" and Enter locks; it used to copy a padlock emoji.
        for word in ["lock", "sleep", "reboot", "log out", "shut"] {
            let order = order(word);
            assert_eq!(order[..2], [Group::Convert, Group::Actions], "{word}");
            assert_eq!(order.last(), Some(&Group::Emoji), "{word}");
        }
        // A word no action starts with keeps the actions after the files, and the emoji below them.
        let order = order("fire");
        let at = |group| order.iter().position(|g| *g == group).unwrap();
        assert!(at(Group::Applications) < at(Group::Files));
        assert!(at(Group::Files) < at(Group::Actions));
        assert!(at(Group::Actions) < at(Group::Emoji));
    }

    #[test]
    fn actions_match_by_a_word_inside_too() {
        let titles = |query: &str| {
            actions(query)
                .into_iter()
                .map(|hit| hit.title)
                .collect::<Vec<_>>()
        };
        assert_eq!(titles("lock"), ["Lock screen"]);
        assert_eq!(titles("off"), ["Shut down"]);
    }

    #[test]
    fn the_selection_follows_its_item_when_rows_arrive_above_it() {
        let before = [action_hit(Action::Lock), action_hit(Action::Sleep)];
        let file = Hit {
            group: Group::Files,
            title: "sleep.txt".into(),
            detail: "~".into(),
            icon: Icon::Glyph("text-x-generic-symbolic"),
            target: Target::File("file:///home/x/sleep.txt".into()),
        };
        let after = [file, action_hit(Action::Lock), action_hit(Action::Sleep)];
        // Sleep was row 1; files came in above it, so it is row 2 now.
        assert_eq!(follow(Some(&before[1]), &after), Some(2));
        assert_eq!(follow(None, &after), None);
        assert_eq!(follow(Some(&before[0]), &after[..1]), None);
    }

    #[test]
    fn snippets_match_by_keyword_first_and_by_name() {
        let snippets = [
            snippet("Email sign-off", "sig"),
            snippet("Signature block", ""),
            snippet("Meeting link", "meet"),
        ];
        let names = |query: &str| {
            matching_snippets(&snippets, query)
                .into_iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(names("sig"), ["Email sign-off", "Signature block"]);
        assert_eq!(names("meeting"), ["Meeting link"]);
        // One letter finds a name by the start of a word, and a keyword only by being typed whole.
        assert_eq!(names("m"), ["Meeting link"]);
        assert!(names("zzz").is_empty());
    }
}
