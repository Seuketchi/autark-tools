//! Text snippets: `~/.config/autark/snippets.toml`, read when the launcher opens. Picking one puts its text on the clipboard,
//! with `{date}`, `{time}` and `{clipboard}` filled in, and pastes it where a paste can be typed.
//!
//! ```toml
//! [[snippet]]
//! name = "Email sign-off"
//! keyword = "sig"        # optional: typing it finds the snippet
//! text = "Best regards,\nAda"
//! ```

use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snippet {
    pub name: String,
    pub keyword: String,
    pub text: String,
}

pub fn path() -> PathBuf {
    autark_common::config::paths("snippets")
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// The snippets of the user's file (a missing file has none; one that does not parse is said so on stderr).
pub fn load() -> Vec<Snippet> {
    let path = path();
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    parse(&text).unwrap_or_else(|why| {
        eprintln!("launcher: {}: {why}", path.display());
        Vec::new()
    })
}

/// The snippets of `text`. Entries with no name or no text are left out, a name may repeat.
pub fn parse(text: &str) -> Result<Vec<Snippet>, String> {
    let document: toml_edit::DocumentMut = text.parse().map_err(|why| format!("{why}"))?;
    let Some(item) = document.get("snippet") else {
        return Ok(Vec::new());
    };
    let tables: Vec<&dyn toml_edit::TableLike> = if let Some(tables) = item.as_array_of_tables() {
        tables
            .iter()
            .map(|table| table as &dyn toml_edit::TableLike)
            .collect()
    } else if let Some(array) = item.as_array() {
        array
            .iter()
            .filter_map(|value| value.as_inline_table())
            .map(|table| table as &dyn toml_edit::TableLike)
            .collect()
    } else {
        return Err("`snippet` should be a list of [[snippet]] tables".to_owned());
    };
    Ok(tables
        .into_iter()
        .filter_map(|table| {
            let field = |key: &str| {
                table
                    .get(key)
                    .and_then(toml_edit::Item::as_str)
                    .map(str::to_owned)
            };
            let text = field("text").filter(|text| !text.is_empty())?;
            let name = field("name").filter(|name| !name.trim().is_empty())?;
            Some(Snippet {
                name,
                keyword: field("keyword").unwrap_or_default(),
                text,
            })
        })
        .collect())
}

/// What the placeholders stand for.
pub struct Vars<'a> {
    pub date: &'a str,
    pub time: &'a str,
    pub clipboard: &'a str,
}

/// `text` with `{date}`, `{time}` and `{clipboard}` replaced. Other braces stay as typed, and what is put in is not
/// looked at again, so a clipboard that holds `{date}` stays `{date}`.
pub fn expand(text: &str, vars: &Vars) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let tail = &rest[open..];
        let replaced = [
            ("{date}", vars.date),
            ("{time}", vars.time),
            ("{clipboard}", vars.clipboard),
        ]
        .into_iter()
        .find(|(placeholder, _)| tail.starts_with(placeholder));
        match replaced {
            Some((placeholder, value)) => {
                out.push_str(value);
                rest = &tail[placeholder.len()..];
            }
            None => {
                out.push('{');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const VARS: Vars = Vars {
        date: "2026-11-03",
        time: "18:59",
        clipboard: "copied {date}",
    };

    #[test]
    fn placeholders_are_filled_and_what_is_put_in_is_left_alone() {
        assert_eq!(
            expand("On {date} at {time}: {clipboard}!", &VARS),
            "On 2026-11-03 at 18:59: copied {date}!"
        );
        assert_eq!(expand("{date}{date}", &VARS), "2026-11-032026-11-03");
    }

    #[test]
    fn other_braces_stay_as_they_are() {
        assert_eq!(expand("fn f() { {x} }", &VARS), "fn f() { {x} }");
        assert_eq!(expand("{", &VARS), "{");
        assert_eq!(expand("{dat", &VARS), "{dat");
        assert_eq!(expand("", &VARS), "");
    }

    #[test]
    fn a_file_of_tables_is_read_and_the_incomplete_are_left_out() {
        let snippets = parse(
            "[[snippet]]\nname = \"Sign-off\"\nkeyword = \"sig\"\ntext = \"Best,\\nT\"\n\n\
             [[snippet]]\nname = \"No text\"\n\n\
             [[snippet]]\ntext = \"No name\"\n\n\
             [[snippet]]\nname = \"Date\"\ntext = \"{date}\"\n",
        )
        .unwrap();
        assert_eq!(
            snippets,
            [
                Snippet {
                    name: "Sign-off".into(),
                    keyword: "sig".into(),
                    text: "Best,\nT".into()
                },
                Snippet {
                    name: "Date".into(),
                    keyword: String::new(),
                    text: "{date}".into()
                },
            ]
        );
    }

    #[test]
    fn no_snippets_is_an_empty_list_and_a_broken_file_says_why() {
        assert_eq!(parse("").unwrap(), []);
        assert_eq!(parse("other = 1").unwrap(), []);
        assert!(parse("[[snippet\nname = 1").is_err());
        assert!(parse("snippet = 3").is_err());
    }
}
