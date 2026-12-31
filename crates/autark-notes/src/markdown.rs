//! Live preview: where each Markdown style applies, as character offsets into the note. Syntax
//! markers are hidden except on the line being edited, as in Obsidian.

#[derive(Clone, Debug, PartialEq)]
pub enum Style {
    Heading(u8),
    Bold,
    Italic,
    Code,
    Quote,
    /// `[[target]]`: the visible name.
    Link(String),
    /// `[text](https://…)` or a bare address: the visible text, and where it goes.
    Url(String),
    Tag,
    /// Syntax shown dimmed, on the line being edited.
    Marker,
    /// Syntax hidden everywhere else.
    Hidden,
    Bullet,
    /// `[ ]` or `[x]` of a checklist item.
    Checkbox(bool),
    /// The `- [ ]` or `- [x]` of an item off the editing line: the text stays, unseen, under the real check box the
    /// editor draws over it.
    Drawn(bool),
    /// The text of a checked item.
    Done,
    /// A row of a table off the editing line: unseen, under the table the editor draws over it.
    Table,
    /// The `|---|---|` row of such a table.
    Rule,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
    pub style: Style,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Left,
    Centre,
    Right,
}

/// A table: a header row, a `|---|---|` row, and the rows under them.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    /// The first line of the table and the last, counting from 0.
    pub first: usize,
    pub last: usize,
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub align: Vec<Align>,
}

/// The tables in `text` that are drawn as tables: all but one whose line holds the cursor (`editing`), which shows its
/// source to be edited.
#[cfg(test)]
pub fn tables(text: &str, editing: Option<usize>) -> Vec<Table> {
    let lines: Vec<&str> = text.split('\n').collect();
    tables_in(&lines, &fenced_lines(&lines), editing)
}

fn tables_in(lines: &[&str], fenced: &[bool], editing: Option<usize>) -> Vec<Table> {
    let mut found = Vec::new();
    let mut i = 0;
    while i + 1 < lines.len() {
        if fenced[i] || fenced[i + 1] || !lines[i].contains('|') {
            i += 1;
            continue;
        }
        let header = cells(lines[i]);
        let Some(align) = rule(lines[i + 1]).filter(|align| align.len() == header.len()) else {
            i += 1;
            continue;
        };
        let mut last = i + 1;
        let mut rows = Vec::new();
        while let Some(line) = lines.get(last + 1) {
            if fenced[last + 1] || line.trim().is_empty() || !line.contains('|') {
                break;
            }
            let mut row = cells(line);
            row.resize(header.len(), String::new());
            rows.push(row);
            last += 1;
        }
        if !editing.is_some_and(|line| (i..=last).contains(&line)) {
            found.push(Table {
                first: i,
                last,
                header: header.iter().map(|cell| plain(cell)).collect(),
                rows: rows
                    .iter()
                    .map(|row| row.iter().map(|cell| plain(cell)).collect())
                    .collect(),
                align,
            });
        }
        i = last + 1;
    }
    found
}

/// Which lines are a fence or inside one.
fn fenced_lines(lines: &[&str]) -> Vec<bool> {
    let mut fenced = false;
    lines
        .iter()
        .map(|line| {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
                true
            } else {
                fenced
            }
        })
        .collect()
}

/// The cells of a table row: split at the pipes that aren't escaped, without the pipes at either end.
fn cells(line: &str) -> Vec<String> {
    let line = line.trim();
    let line = line.strip_prefix('|').unwrap_or(line);
    let mut cells = vec![String::new()];
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'|') => {
                chars.next();
                cells.last_mut().unwrap().push_str("\\|");
            }
            '|' => cells.push(String::new()),
            _ => cells.last_mut().unwrap().push(c),
        }
    }
    if cells.len() > 1 && cells.last().is_some_and(|cell| cell.trim().is_empty()) {
        cells.pop();
    }
    cells.iter().map(|cell| cell.trim().to_owned()).collect()
}

/// The alignment of each column, when `line` is the `|---|:-:|` row under a table's header.
fn rule(line: &str) -> Option<Vec<Align>> {
    if !line.contains('|') && !line.contains('-') {
        return None;
    }
    let cells = cells(line);
    cells
        .iter()
        .map(|cell| {
            let dashes = cell.trim_matches(':');
            if dashes.is_empty() || !dashes.chars().all(|c| c == '-') {
                return None;
            }
            Some(match (cell.starts_with(':'), cell.ends_with(':')) {
                (true, true) => Align::Centre,
                (false, true) => Align::Right,
                _ => Align::Left,
            })
        })
        .collect()
}

/// A table cell as it reads once drawn: no markers round bold, code and links.
pub fn plain(cell: &str) -> String {
    let chars: Vec<char> = cell.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let rest = &chars[i..];
        if rest.starts_with(&['[', '[']) {
            if let Some(end) = (i + 2..chars.len()).find(|&j| chars[j..].starts_with(&[']', ']'])) {
                let inner: String = chars[i + 2..end].iter().collect();
                out.push_str(inner.rsplit('|').next().unwrap_or(&inner));
                i = end + 2;
                continue;
            }
        } else if chars[i] == '['
            && let Some((text, end)) = web_link(&chars, i)
        {
            out.extend(&chars[text.0..text.1]);
            i = end;
            continue;
        } else if rest.starts_with(&['*', '*']) || chars[i] == '`' {
            i += if chars[i] == '`' { 1 } else { 2 };
            continue;
        } else if rest.starts_with(&['\\', '|']) {
            out.push('|');
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// The `[text](address)` at `i`: where its text is, and the offset after it. Only addresses a browser or mail
/// app can open count.
fn web_link(chars: &[char], i: usize) -> Option<((usize, usize), usize)> {
    let (text, address, end) = parse_web_link(chars, i)?;
    openable(&address).then_some((text, end))
}

fn parse_web_link(chars: &[char], i: usize) -> Option<((usize, usize), String, usize)> {
    if chars.get(i + 1) == Some(&'[') {
        return None;
    }
    let close = (i + 1..chars.len()).find(|&j| matches!(chars[j], '[' | ']'))?;
    if chars[close] != ']' || chars.get(close + 1) != Some(&'(') {
        return None;
    }
    let end = (close + 2..chars.len()).find(|&j| matches!(chars[j], ')' | '('))?;
    if chars[end] != ')' || end == close + 2 {
        return None;
    }
    let inside: String = chars[close + 2..end].iter().collect();
    let address = inside.split_whitespace().next()?.trim_matches(['<', '>']);
    Some(((i + 1, close), address.to_owned(), end + 1))
}

/// Whether `address` is one that opens in a browser or a mail app, not a file or another note.
pub fn openable(address: &str) -> bool {
    let lower = address.to_ascii_lowercase();
    lower.starts_with("https://") && lower.len() > 8
        || lower.starts_with("http://") && lower.len() > 7
        || lower.starts_with("mailto:") && lower.len() > 7 && !attaches(&lower[7..])
}

/// Whether a `mailto:` address (after the colon, in lower case) asks the mail app to attach a file, which a note
/// must not do by being clicked.
fn attaches(mailto: &str) -> bool {
    let Some((_, query)) = mailto.split_once('?') else {
        return false;
    };
    query.split(['&', ';']).any(|field| {
        let name = field.split('=').next().unwrap_or("");
        // `%61ttach` is `attach` too.
        let name = percent_decode(name);
        name.trim().starts_with("attach")
    })
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            )
        {
            out.push((high * 16 + low) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Every styled range in `text`. `editing` is the line holding the cursor, whose markers stay
/// visible. `title` is the note's name: a first heading that says the same is hidden, as the title is shown above it.
#[cfg(test)]
pub fn spans(text: &str, editing: Option<usize>, title: &str) -> Vec<Span> {
    analyse(text, editing, title).spans
}

/// What [`analyse`] finds in a note.
pub struct Analysis {
    pub spans: Vec<Span>,
    /// The tables drawn as tables.
    pub tables: Vec<Table>,
    /// The lines (in order) that are not shown at all: fences and a heading that repeats the title. Text typed or
    /// deleted next to one would change what the reader cannot see.
    pub concealed: Vec<usize>,
}

/// The styled ranges, tables and hidden lines of `text`, in one pass over it.
pub fn analyse(text: &str, editing: Option<usize>, title: &str) -> Analysis {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut starts = Vec::with_capacity(lines.len());
    let mut offset = 0;
    for line in &lines {
        starts.push(offset);
        offset += line.chars().count() + 1;
    }
    let tables = tables_in(&lines, &fenced_lines(&lines), editing);
    // Tables come in order, so the one a line is in is found by stepping along them with the lines.
    let mut next_table = 0;
    let mut concealed = Vec::new();
    let repeated = repeated_title(&lines, title).filter(|range| {
        !editing.is_some_and(|line| range.contains(&line)) && range.end < lines.len()
    });

    let mut spans = Vec::new();
    let mut fenced = false;
    for (number, line) in lines.iter().enumerate() {
        let offset = starts[number];
        let chars: Vec<char> = line.chars().collect();
        let marker = if editing == Some(number) {
            Style::Marker
        } else {
            Style::Hidden
        };
        let mut push = |start: usize, end: usize, style: Style| {
            if end > start {
                spans.push(Span {
                    start: offset + start,
                    end: offset + end,
                    style,
                });
            }
        };
        let trimmed = line.trim_start();
        let indent = chars.len() - trimmed.chars().count();
        while tables
            .get(next_table)
            .is_some_and(|table| table.last < number)
        {
            next_table += 1;
        }
        let table_at = tables.get(next_table).filter(|table| table.first <= number);
        if repeated
            .as_ref()
            .is_some_and(|range| range.contains(&number))
        {
            concealed.push(number);
            // The line and its line break, so no empty line is left at the top.
            push(0, chars.len() + 1, Style::Hidden);
        } else if trimmed.starts_with("```") {
            let opening = !fenced;
            fenced = !fenced;
            if editing == Some(number) {
                push(0, chars.len(), Style::Marker);
            } else if opening {
                concealed.push(number);
                // The fence and its line break; the last line has no break to hide.
                push(
                    0,
                    chars.len() + usize::from(number + 1 < lines.len()),
                    Style::Hidden,
                );
            } else if let Some(before) = offset.checked_sub(1) {
                concealed.push(number);
                // The line break before it, so the code ends on its own last line.
                spans.push(Span {
                    start: before,
                    end: offset + chars.len(),
                    style: Style::Hidden,
                });
            }
        } else if fenced {
            push(0, chars.len(), Style::Code);
        } else if let Some(table) = table_at {
            let style = if number == table.first + 1 {
                Style::Rule
            } else {
                Style::Table
            };
            push(0, chars.len(), style);
        } else {
            let mut body = 0;
            let hashes = line.chars().take_while(|&c| c == '#').count();
            if (1..=6).contains(&hashes) && chars.get(hashes) == Some(&' ') {
                push(0, chars.len(), Style::Heading(hashes.min(3) as u8));
                push(0, hashes + 1, marker.clone());
                body = hashes + 1;
            } else if let Some(rest) = trimmed.strip_prefix("- [") {
                let mark = rest.chars().next();
                if matches!(mark, Some(' ' | 'x' | 'X')) && rest.chars().nth(1) == Some(']') {
                    let checked = mark != Some(' ');
                    if editing == Some(number) {
                        push(indent, indent + 2, Style::Marker);
                    }
                    push(indent + 2, indent + 5, Style::Checkbox(checked));
                    if editing != Some(number) {
                        // The `- ` is not hidden: where hidden text is, the editor cannot tell where the
                        // check box goes.
                        push(indent, indent + 5, Style::Drawn(checked));
                    }
                    if checked {
                        push(indent + 5, chars.len(), Style::Done);
                    }
                    body = indent + 5;
                } else {
                    push(indent, indent + 1, Style::Bullet);
                    body = indent + 1;
                }
            } else if let Some(rest) = trimmed.strip_prefix(['-', '*', '+']) {
                if rest.starts_with(' ') {
                    push(indent, indent + 1, Style::Bullet);
                    body = indent + 1;
                }
            } else if trimmed.starts_with('>') {
                push(0, chars.len(), Style::Quote);
                push(indent, indent + 1, marker.clone());
                body = indent + 1;
            }
            inline(&chars, body, &marker, &mut push);
        }
    }
    Analysis {
        spans,
        tables,
        concealed,
    }
}

/// The lines of a first heading that repeats `title`, and the blank lines after it: what the title above the note
/// already says.
fn repeated_title(lines: &[&str], title: &str) -> Option<std::ops::Range<usize>> {
    let first = lines.iter().position(|line| !line.trim().is_empty())?;
    let line = lines[first];
    let hashes = line.chars().take_while(|&c| c == '#').count();
    if !(1..=6).contains(&hashes) || line.chars().nth(hashes) != Some(' ') {
        return None;
    }
    let heading = line[hashes..].trim().trim_end_matches('#').trim();
    if heading.is_empty() || heading.to_lowercase() != title.trim().to_lowercase() {
        return None;
    }
    let next = (first + 1..lines.len())
        .find(|&i| !lines[i].trim().is_empty())
        .unwrap_or(lines.len());
    Some(first..next)
}

/// Where the first line is that the text shows: past a heading hidden for repeating `title`.
pub fn first_shown_line(text: &str, title: &str) -> usize {
    let lines: Vec<&str> = text.split('\n').collect();
    repeated_title(&lines, title)
        .filter(|range| range.end < lines.len())
        .map_or(0, |range| range.end)
}

/// The space a line stands in, where it is not a plain line's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Space {
    /// The empty line between two blocks, drawn thin off the editing line.
    Gap,
    /// A task under a task.
    NextTask,
    /// A quote under a quote.
    NextQuote,
}

/// The characters whose line takes a [`Space`]. Only the first empty line after a block is thin: more of them are
/// meant.
pub fn spacing(text: &str, editing: Option<usize>) -> Vec<(usize, usize, Space)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let fenced = fenced_lines(&lines);
    let task = |line: &str| {
        line.trim_start().strip_prefix("- [").is_some_and(|rest| {
            matches!(rest.chars().next(), Some(' ' | 'x' | 'X')) && rest.chars().nth(1) == Some(']')
        })
    };
    let quote = |line: &str| line.trim_start().starts_with('>');
    let mut found = Vec::new();
    let mut start = 0;
    for (number, line) in lines.iter().enumerate() {
        let end = start + line.chars().count();
        let above = number.checked_sub(1).map(|above| lines[above]);
        if !fenced[number] {
            if line.trim().is_empty() {
                // The last line has no line break to make thin.
                if editing != Some(number)
                    && number + 1 < lines.len()
                    && above.is_some_and(|above| !above.trim().is_empty())
                {
                    found.push((start, end + 1, Space::Gap));
                }
            } else if task(line) && above.is_some_and(task) {
                found.push((start, end, Space::NextTask));
            } else if quote(line) && above.is_some_and(quote) {
                found.push((start, end, Space::NextQuote));
            }
        }
        start = end + 1;
    }
    found
}

/// The `[[` the cursor (a character offset) stands in: where it begins, and what has been typed of the name since.
/// Nothing in code, nor past the name (at `|` or `#`), nor once a `]` closes it.
pub fn open_link(text: &str, cursor: usize) -> Option<(usize, String)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let fenced = fenced_lines(&lines);
    let mut start = 0;
    for (number, line) in lines.iter().enumerate() {
        let chars: Vec<char> = line.chars().collect();
        if cursor > start + chars.len() {
            start += chars.len() + 1;
            continue;
        }
        if fenced[number] {
            return None;
        }
        let at = cursor - start;
        let open = (0..at.saturating_sub(1))
            .rev()
            .find(|&i| chars[i] == '[' && chars[i + 1] == '[')?;
        let typed: String = chars[open + 2..at].iter().collect();
        if typed.contains(['[', ']', '|', '#']) {
            return None;
        }
        let mut code = false;
        inline(&chars, 0, &Style::Marker, &mut |from, to, style| {
            code |= style == Style::Code && (from..to).contains(&open);
        });
        return (!code).then(|| (start + open, typed));
    }
    None
}

/// What putting the note `name` into the open `[[` at `cursor` replaces: from, to, and with what. A `]]` that
/// closes it already is taken in, its `|alias` or `#heading` kept.
pub fn completion(text: &str, cursor: usize, name: &str) -> Option<(usize, usize, String)> {
    let (start, _) = open_link(text, cursor)?;
    let after: String = text
        .chars()
        .skip(cursor)
        .take_while(|&c| c != '\n')
        .collect();
    let (through, kept) = match after.find("]]") {
        Some(close) if !after[..close].contains('[') => {
            let inside = &after[..close];
            let kept = inside.find(['|', '#']).map_or("", |at| &inside[at..]);
            (inside.chars().count() + 2, kept)
        }
        _ => (0, ""),
    };
    Some((start, cursor + through, format!("[[{name}{kept}]]")))
}

fn inline(chars: &[char], from: usize, marker: &Style, push: &mut impl FnMut(usize, usize, Style)) {
    let find = |start: usize, pattern: &[char]| {
        (start..chars.len()).find(|&i| chars[i..].starts_with(pattern))
    };
    let mut i = from;
    while i < chars.len() {
        let c = chars[i];
        let starts_word = i == 0 || chars[i - 1].is_whitespace();
        if c == '`'
            && let Some(end) = find(i + 1, &['`'])
        {
            push(i, i + 1, marker.clone());
            push(i + 1, end, Style::Code);
            push(end, end + 1, marker.clone());
            i = end + 1;
        } else if chars[i..].starts_with(&['[', '['])
            && let Some(end) = find(i + 2, &[']', ']'])
        {
            let inner: String = chars[i + 2..end].iter().collect();
            let target = inner[..inner.find(['#', '|']).unwrap_or(inner.len())]
                .trim()
                .to_owned();
            // `[[target|alias]]` shows only the alias.
            let shown = match inner.find('|') {
                Some(bar) => i + 2 + inner[..bar].chars().count() + 1,
                None => i + 2,
            };
            push(i, shown, marker.clone());
            push(shown, end, Style::Link(target));
            push(end, end + 2, marker.clone());
            i = end + 2;
        } else if c == '['
            && let Some((text, address, end)) = parse_web_link(chars, i)
            && openable(&address)
        {
            push(i, text.0, marker.clone());
            push(text.0, text.1, Style::Url(address));
            push(text.1, end, marker.clone());
            i = end;
        } else if starts_word
            && (chars[i..].starts_with(&['h', 't', 't', 'p', ':', '/', '/'])
                || chars[i..].starts_with(&['h', 't', 't', 'p', 's', ':', '/', '/']))
        {
            let mut end = (i..chars.len())
                .find(|&j| chars[j].is_whitespace() || matches!(chars[j], '<' | '>' | '"'))
                .unwrap_or(chars.len());
            while end > i
                && matches!(
                    chars[end - 1],
                    '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '*'
                )
            {
                end -= 1;
            }
            let address: String = chars[i..end].iter().collect();
            if openable(&address) {
                push(i, end, Style::Url(address));
            }
            i = end.max(i + 1);
        } else if chars[i..].starts_with(&['*', '*'])
            && let Some(end) = find(i + 2, &['*', '*']).filter(|&end| end > i + 2)
        {
            push(i, i + 2, marker.clone());
            push(i + 2, end, Style::Bold);
            push(end, end + 2, marker.clone());
            i = end + 2;
        } else if (c == '*' || c == '_')
            && starts_word
            && let Some(end) =
                find(i + 1, &[c]).filter(|&end| end > i + 1 && !chars[end - 1].is_whitespace())
        {
            push(i, i + 1, marker.clone());
            push(i + 1, end, Style::Italic);
            push(end, end + 1, marker.clone());
            i = end + 1;
        } else if c == '#' && starts_word {
            let len = chars[i + 1..]
                .iter()
                .take_while(|&&c| crate::vault::is_tag_char(c))
                .count();
            if len > 0 && !chars[i + 1..i + 1 + len].iter().all(char::is_ascii_digit) {
                push(i, i + 1 + len, Style::Tag);
            }
            i += 1 + len;
        } else {
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn styled(text: &str, editing: Option<usize>) -> Vec<(String, Style)> {
        let chars: Vec<char> = text.chars().collect();
        spans(text, editing, "")
            .into_iter()
            .map(|span| (chars[span.start..span.end].iter().collect(), span.style))
            .collect()
    }

    /// The cursor where `^` stands.
    fn at(marked: &str) -> (String, usize) {
        let (before, after) = marked.split_once('^').unwrap();
        (format!("{before}{after}"), before.chars().count())
    }

    #[test]
    fn an_open_link_is_what_has_been_typed_since_its_brackets() {
        for (marked, typed) in [
            ("See [[^", Some("")),
            ("See [[Kitchen gar^", Some("Kitchen gar")),
            ("é [[Comp^]] after", Some("Comp")),
            ("`code` then [[x^", Some("x")),
            ("an unclosed ` [[x^", Some("x")),
            ("See [[Compost]] and^", None),
            ("See [[a|ali^", None),
            ("See [[a#hea^", None),
            ("one [ bracket^", None),
            ("in `[[x^` code", None),
            ("```\n[[x^\n```", None),
            ("```[[x^", None),
            ("[[x\nnext^", None),
        ] {
            let (text, cursor) = at(marked);
            let open = open_link(&text, cursor);
            assert_eq!(
                open.as_ref().map(|(_, typed)| typed.as_str()),
                typed,
                "{marked:?}"
            );
        }
        let (text, cursor) = at("é\nSee [[Co^");
        assert_eq!(open_link(&text, cursor), Some((6, "Co".to_owned())));
    }

    #[test]
    fn completing_a_link_replaces_what_was_typed_and_takes_in_its_closing() {
        let done = |marked: &str| {
            let (text, cursor) = at(marked);
            let (from, to, with) = completion(&text, cursor, "Compost")?;
            let chars: Vec<char> = text.chars().collect();
            let mut new: String = chars[..from].iter().collect();
            new.push_str(&with);
            new.extend(&chars[to..]);
            Some(new)
        };
        assert_eq!(done("See [[Co^ now"), Some("See [[Compost]] now".into()));
        assert_eq!(done("See [[^]] now"), Some("See [[Compost]] now".into()));
        assert_eq!(
            done("See [[Co^st|the heap]]"),
            Some("See [[Compost|the heap]]".into())
        );
        assert_eq!(
            done("[[Co^ and [[Beans]]"),
            Some("[[Compost]] and [[Beans]]".into())
        );
        assert_eq!(done("no link^"), None);
    }

    #[test]
    fn one_empty_line_between_blocks_is_thin_and_tasks_and_quotes_keep_together() {
        let text = "a\n\n\n- [ ] one\n- [x] two\n> q\n> r\n\n```\n\nx\n```\n";
        let kinds = |editing| {
            spacing(text, editing)
                .into_iter()
                .map(|(from, _, space)| {
                    let line = text.chars().take(from).filter(|&c| c == '\n').count();
                    (line, space)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            kinds(None),
            [
                (1, Space::Gap),
                (4, Space::NextTask),
                (6, Space::NextQuote),
                (7, Space::Gap),
            ]
        );
        // The line being typed on is as high as any other.
        assert!(!kinds(Some(1)).contains(&(1, Space::Gap)));
    }

    #[test]
    fn heading_markers_hide_off_the_editing_line() {
        assert_eq!(
            styled("## Next", None),
            [
                ("## Next".into(), Style::Heading(2)),
                ("## ".into(), Style::Hidden)
            ]
        );
        assert_eq!(styled("## Next", Some(0))[1], ("## ".into(), Style::Marker));
    }

    #[test]
    fn links_bold_code_tags() {
        let found = styled("See [[kith|Kith]], **now** `x` #autark *a*", None);
        assert!(found.contains(&("Kith".into(), Style::Link("kith".into()))));
        assert!(found.contains(&("[[kith|".into(), Style::Hidden)));
        assert!(found.contains(&("now".into(), Style::Bold)));
        assert!(found.contains(&("x".into(), Style::Code)));
        assert!(found.contains(&("#autark".into(), Style::Tag)));
        assert!(found.contains(&("a".into(), Style::Italic)));
    }

    #[test]
    fn checklists() {
        let found = styled("- [x] Spec it\n- [ ] Build it", None);
        assert!(found.contains(&("[x]".into(), Style::Checkbox(true))));
        assert!(found.contains(&(" Spec it".into(), Style::Done)));
        assert!(found.contains(&("[ ]".into(), Style::Checkbox(false))));
        assert_eq!(
            spans("- [x] a\n- [ ] b", None, "")
                .iter()
                .find(|s| s.style == Style::Checkbox(false))
                .unwrap()
                .start,
            10
        );
    }

    #[test]
    fn fenced_code_is_left_alone() {
        let found = styled("```\n**not bold** [[no]]\n```", None);
        assert_eq!(found[1], ("**not bold** [[no]]".into(), Style::Code));
        assert_eq!(found.len(), 3);
    }

    #[test]
    fn a_task_off_the_editing_line_is_drawn_as_a_check_box() {
        let found = styled("- [x] Spec it\n- [ ] Build it", None);
        assert!(found.contains(&("- [x]".into(), Style::Drawn(true))));
        assert!(found.contains(&("- [ ]".into(), Style::Drawn(false))));
        // The line being edited shows its source, which the check box would hide.
        let editing = styled("- [x] Spec it\n- [ ] Build it", Some(1));
        assert!(editing.contains(&("- [x]".into(), Style::Drawn(true))));
        assert!(!editing.contains(&("- [ ]".into(), Style::Drawn(false))));
        assert!(editing.contains(&("[ ]".into(), Style::Checkbox(false))));
    }

    #[test]
    fn web_links_show_their_text_and_hide_the_address() {
        let found = styled("Read [the docs](https://example.org/a_b) now", None);
        let url = Style::Url("https://example.org/a_b".into());
        assert!(found.contains(&("the docs".into(), url)));
        assert!(found.contains(&("[".into(), Style::Hidden)));
        assert!(found.contains(&("](https://example.org/a_b)".into(), Style::Hidden)));
        // On the line being edited the markers are only dimmed.
        assert!(styled("[a](http://b.c)", Some(0)).contains(&("[".into(), Style::Marker)));
    }

    #[test]
    fn bare_addresses_are_links_without_the_full_stop_after_them() {
        let found = styled("See https://example.org/x, or http://a.b/c.", None);
        assert!(found.contains(&(
            "https://example.org/x".into(),
            Style::Url("https://example.org/x".into())
        )));
        assert!(found.contains(&("http://a.b/c".into(), Style::Url("http://a.b/c".into()))));
    }

    #[test]
    fn only_addresses_a_browser_or_mail_app_opens_are_links() {
        assert!(
            styled(
                "[x](file:///etc/passwd) [y](other.md) [z](javascript:1)",
                None
            )
            .iter()
            .all(|(_, style)| !matches!(style, Style::Url(_)))
        );
        assert!(openable("mailto:a@b.c"));
        assert!(!openable("https://"));
        // A wiki link is not mistaken for one.
        let found = styled("[[a]](https://x.y)", None);
        assert!(found.contains(&("a".into(), Style::Link("a".into()))));
    }

    const TABLE: &str =
        "| Item | Qty |\n|:--|--:|\n| Tea | 2 |\n| **Milk** \\| oat | [[Shop]] |\n\nafter";

    #[test]
    fn a_table_has_its_header_alignment_and_rows() {
        let found = tables(TABLE, None);
        assert_eq!(found.len(), 1);
        let table = &found[0];
        assert_eq!((table.first, table.last), (0, 3));
        assert_eq!(table.header, ["Item", "Qty"]);
        assert_eq!(table.align, [Align::Left, Align::Right]);
        assert_eq!(table.rows[0], ["Tea", "2"]);
        assert_eq!(table.rows[1], ["Milk | oat", "Shop"]);
    }

    #[test]
    fn a_table_off_the_editing_line_hides_its_pipes_for_the_grid() {
        let found = styled(TABLE, None);
        assert!(found.contains(&("| Item | Qty |".into(), Style::Table)));
        assert!(found.contains(&("|:--|--:|".into(), Style::Rule)));
        assert!(!found.iter().any(|(text, _)| text == "after"));
        // Editing any of its lines shows the source of all of them.
        assert!(tables(TABLE, Some(2)).is_empty());
        assert!(
            styled(TABLE, Some(2))
                .iter()
                .all(|(_, style)| !matches!(style, Style::Table | Style::Rule))
        );
        assert_eq!(tables(TABLE, Some(5)).len(), 1);
    }

    #[test]
    fn pipes_that_are_not_a_table_stay_text() {
        assert!(tables("a | b\nnot a rule\n", None).is_empty());
        assert!(
            tables("| a | b |\n|---|\n", None).is_empty(),
            "the rule must match the header"
        );
        assert!(tables("```\n| a |\n|---|\n```", None).is_empty());
        assert!(tables("| a |\n", None).is_empty());
    }

    #[test]
    fn code_fences_hide_off_the_editing_line() {
        let text = "before\n```rust\nlet a = 1;\n```\nafter";
        let found = spans(text, None, "");
        let chars: Vec<char> = text.chars().collect();
        let hidden: Vec<String> = found
            .iter()
            .filter(|span| span.style == Style::Hidden)
            .map(|span| chars[span.start..span.end].iter().collect())
            .collect();
        assert_eq!(hidden, ["```rust\n", "\n```"]);
        assert!(styled(text, None).contains(&("let a = 1;".into(), Style::Code)));
        assert!(styled(text, Some(1)).contains(&("```rust".into(), Style::Marker)));
    }

    #[test]
    fn a_first_heading_that_repeats_the_title_is_hidden() {
        let text = "# Shopping\n\nMilk";
        let chars: Vec<char> = text.chars().collect();
        let shown = |title: &str, editing| {
            spans(text, editing, title)
                .iter()
                .filter(|span| span.style == Style::Hidden)
                .map(|span| chars[span.start..span.end].iter().collect::<String>())
                .collect::<Vec<_>>()
        };
        assert_eq!(shown("shopping", None), ["# Shopping\n", "\n"]);
        assert!(!shown("Shopping list", None).contains(&"# Shopping\n".to_owned()));
        // Editing the heading brings it back, as does a note holding nothing else.
        assert!(shown("Shopping", Some(0)).is_empty());
        assert!(
            spans("# Shopping", None, "Shopping")
                .iter()
                .all(|s| s.style != Style::Hidden || s.end == 2)
        );
        assert_eq!(first_shown_line(text, "Shopping"), 2);
        assert_eq!(first_shown_line(text, "Other"), 0);
    }

    #[test]
    fn a_mailto_that_attaches_a_file_is_not_a_link() {
        assert!(openable("mailto:a@b.c?subject=Hi&body=Hello"));
        for address in [
            "mailto:a@b.c?attach=/etc/passwd",
            "mailto:a@b.c?subject=x&Attachment=/home/me/.ssh/id_rsa",
            "mailto:a@b.c?%61ttach=/etc/passwd",
            "MAILTO:a@b.c?ATTACH=x",
        ] {
            assert!(!openable(address), "{address}");
        }
        assert!(
            styled("[mail](mailto:a@b.c?attach=/etc/passwd)", None)
                .iter()
                .all(|(_, style)| !matches!(style, Style::Url(_)))
        );
    }

    #[test]
    fn the_lines_that_are_not_shown_are_listed() {
        let text = "# Shopping\n\nbefore\n```\ncode\n```\nafter";
        assert_eq!(analyse(text, None, "Shopping").concealed, [0, 1, 3, 5]);
        assert_eq!(analyse(text, None, "Other").concealed, [3, 5]);
        // The line being edited is shown, so it is not one of them.
        assert_eq!(analyse(text, Some(3), "Other").concealed, [5]);
        assert_eq!(analyse(text, Some(1), "Shopping").concealed, [3, 5]);
    }

    /// Restyling runs on every key, so a long note with many tables must cost no more than its length.
    #[test]
    fn a_long_note_with_many_tables_is_analysed_in_a_fraction_of_a_second() {
        let block = "| a | b |\n|---|---|\n| 1 | 2 |\n\n- [ ] task\n\n```\ncode\n```\n";
        let text = block.repeat(10_000);
        assert!(text.split('\n').count() > 80_000);
        let started = std::time::Instant::now();
        let found = analyse(&text, Some(3), "");
        let took = started.elapsed();
        assert_eq!(found.tables.len(), 10_000);
        assert_eq!(found.concealed.len(), 20_000);
        assert!(took.as_secs_f32() < 2.0, "{took:?} for 80,000 lines");
    }
}
