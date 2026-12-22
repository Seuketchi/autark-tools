//! The commands of one terminal, as its shell tells of them: where each was typed, where its output ends, what it
//! returned and how long it took. A place is a line number that counts a wrapped line once, so it holds when the width
//! changes; turning it back into a row is done here too, over any `Rows`, so that it is all tested without a terminal.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How many commands are remembered.
const KEPT: usize = 1000;
/// Past this a command's time is worth showing.
const LONG: Duration = Duration::from_secs(5);

/// The rows a terminal holds, numbered as `cursor_position` numbers them.
pub trait Rows {
    /// The first one still held.
    fn oldest(&self) -> i64;
    /// The column and row of the cursor.
    fn cursor(&self) -> (i64, i64);
    fn columns(&self) -> i64;
    /// The text of the rows from `from` up to `to`: a newline where a line ends, nothing where it only wraps.
    fn text(&self, from: i64, to: i64) -> String;
}

/// What the shell's integration said since it was last heard. More than one thing can be said at once.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Said {
    /// A command started: its number.
    pub started: Option<u64>,
    /// A command ended: its number and exit status.
    pub finished: Option<(u64, u8)>,
    /// A prompt is drawn: its number, the same each time it is drawn again, and how many lines tall it is.
    pub prompt: Option<(u64, u32)>,
}

/// A command to show beside its row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mark {
    pub row: i64,
    /// None when it runs, or nothing told how it ended.
    pub status: Option<u8>,
    /// None while it runs.
    pub took: Option<Duration>,
}

impl Mark {
    pub fn failed(&self) -> bool {
        self.status.is_some_and(|status| status != 0)
    }

    pub fn long(&self) -> bool {
        self.took.is_some_and(|took| took > LONG)
    }

    /// Whether it is drawn: most commands go well and quickly, and have nothing to add.
    pub fn shown(&self) -> bool {
        self.failed() || self.long()
    }
}

/// A line that was typed at: its number, what it reads (it may have grown since), and its first row when that is known.
#[derive(Clone, Debug)]
struct Place {
    line: i64,
    text: String,
    row: Option<i64>,
}

#[derive(Debug)]
struct Command {
    number: u64,
    /// The line it was typed on; None when it was typed ahead of its prompt, or that line is gone.
    at: Option<Place>,
    /// How many lines its prompt had, `at` being the last of them.
    prompt: u32,
    /// The first line of its output, and the first line after it.
    output: Option<i64>,
    end: Option<i64>,
    status: Option<u8>,
    started: Instant,
    took: Option<Duration>,
    /// The width changed before its output's end was known, so its line has been looked for by what it reads.
    moved: bool,
}

#[derive(Debug, Default)]
pub struct Marks {
    commands: VecDeque<Command>,
    /// The line of the last Enter at a prompt. Every other line is counted from it.
    anchor: Option<Place>,
    /// The Enters at the prompt that is up: the command's line, and the last one's number (a command can take several).
    entered: Option<(Place, i64)>,
    running: Option<u64>,
    /// How tall the prompt that is up is; 0 before the shell has shown one.
    prompt: u32,
    /// The line that prompt left the cursor on: where the command is typed.
    command_line: Option<i64>,
    /// Enter was pressed at this prompt, though not on that line.
    elsewhere: bool,
    /// The number of that prompt.
    drawn: Option<u64>,
    /// The line breaks the app has pasted at it, which the shell holds until Enter.
    pasted: i64,
    /// How the last command ended and how long it took; kept when its mark is gone, as after `clear`.
    last: Option<(u8, Duration)>,
    columns: i64,
}

impl Marks {
    /// The app pasted this many line breaks in a bracketed paste. At a prompt they are part of what is typed, and the
    /// Enter that runs it can be as many lines below the prompt's.
    pub fn pasted(&mut self, breaks: usize) {
        if self.running.is_none() {
            self.pasted += i64::try_from(breaks).unwrap_or(0);
        }
    }

    /// Enter was pressed. At a prompt that notes where; while a command runs it is that command's business.
    ///
    /// The first Enter of a command counts only on the line the prompt left the cursor on, or no further below it than
    /// what was pasted there reaches. A key binding's search reads Enter too, on rows of its own or on the other screen,
    /// and what is there says nothing of where the command's output will start: so nothing here changes what is known.
    pub fn enter(&mut self, rows: &impl Rows) {
        self.sync(rows);
        if self.prompt == 0 || self.running.is_some() {
            return;
        }
        let row = start(rows, rows.cursor().1);
        let line = self.line_of(rows, row);
        // A further line of the same command.
        if let Some((_, last)) = &mut self.entered {
            if let Some(mut line) = line {
                if self.pasted > 0 {
                    line = last_typed(rows, *last + 1, line, line);
                }
                *last = line.max(*last);
            }
            return;
        }
        let typed = self
            .command_line
            .zip(line)
            .filter(|&(at, line)| (at..=at + self.pasted).contains(&line));
        let Some((at, row, line)) =
            typed.and_then(|(at, line)| Some((at, self.row_of(rows, at)?, line)))
        else {
            self.elsewhere = true;
            return;
        };
        let place = Place {
            line: at,
            text: line_at(rows, row),
            row: Some(row),
        };
        let last = last_typed(rows, at, line, at + self.pasted);
        self.anchor = Some(place.clone());
        self.entered = Some((place, last));
    }

    pub fn hear(&mut self, rows: &impl Rows, said: Said, now: Instant) {
        self.sync(rows);
        let Said {
            started,
            finished,
            prompt,
        } = said;
        // The end of the command that was running, then a start, then the end of the one that just started.
        if let Some(finished) = finished {
            self.finish(finished, now);
        }
        if let Some(number) = started {
            self.start(rows, number, now);
        }
        if let Some(finished) = finished {
            self.finish(finished, now);
        }
        if let Some((number, lines)) = prompt {
            self.prompt = lines.max(1);
            if self.drawn.replace(number) == Some(number) {
                // The same prompt drawn again: by a key binding, a cleared screen, or as a history search is left.
                // The cursor is surely still on its line only while no Enter was pressed there and nothing runs.
                if self.entered.is_none() && self.running.is_none() {
                    self.place_prompt(rows);
                }
                return;
            }
            self.stop(None, now);
            self.pasted = 0;
            // An Enter that started nothing (an empty line, a syntax error): its line may read otherwise by now.
            if started.is_none() {
                self.elsewhere = false;
                if self.entered.take().is_some() {
                    self.reread(rows);
                }
            }
            // With a command after the one that ended already under way, the cursor has gone on past this prompt.
            if started.is_some_and(|number| finished.is_none_or(|(ended, _)| ended != number)) {
                self.command_line = None;
                return;
            }
            self.end_output(rows);
            self.place_prompt(rows);
        }
    }

    /// Notes the line the prompt that is up left the cursor on.
    fn place_prompt(&mut self, rows: &impl Rows) {
        let row = start(rows, rows.cursor().1);
        if self.line_of(rows, row).is_none() {
            self.reread(rows);
        }
        let line = self.line_of(rows, row).unwrap_or_else(|| {
            // Nothing was marked yet, or what was has gone from the terminal: cleared away, or out of the scrollback.
            let line = self.anchor.as_ref().map_or(0, |anchor| anchor.line + 1);
            self.commands.clear();
            self.anchor = Some(Place {
                line,
                text: line_at(rows, row),
                row: Some(row),
            });
            line
        });
        self.command_line = Some(line);
    }

    /// Whether the shell has shown a prompt: a shell without the integration never does.
    pub fn heard(&self) -> bool {
        self.prompt > 0
    }

    pub fn last(&self) -> Option<(u8, Duration)> {
        self.last
    }

    /// The output of the last command that has ended, if it is known where that is.
    pub fn last_output(&mut self, rows: &impl Rows) -> Option<String> {
        self.sync(rows);
        let command = self.commands.iter().rev().find(|c| c.took.is_some())?;
        let (from, to) = (command.output?, command.end?);
        // Output taken to start past where it ends is not to be had.
        if from > to {
            return None;
        }
        Some(rows.text(self.row_of(rows, from)?, self.row_of(rows, to)?))
    }

    /// The first row of every prompt still held, oldest first.
    pub fn prompts(&mut self, rows: &impl Rows) -> Vec<i64> {
        self.sync(rows);
        self.find_rows(rows);
        let mut prompts: Vec<i64> = self
            .commands
            .iter()
            .filter_map(|command| {
                let at = command.at.as_ref()?;
                let row = at.row.filter(|&row| reads(rows, row, &at.text))?;
                Some(above(rows, row, command.prompt - 1))
            })
            .collect();
        if self.prompt > 0 && self.running.is_none() {
            prompts.push(above(rows, start(rows, rows.cursor().1), self.prompt - 1));
        }
        prompts.sort_unstable();
        prompts.dedup();
        prompts
    }

    /// Whether any command has a mark that is drawn.
    pub fn any_shown(&self) -> bool {
        self.commands.iter().any(|command| {
            command.at.is_some()
                && Mark {
                    row: 0,
                    status: command.status,
                    took: command.took,
                }
                .shown()
        })
    }

    /// The commands typed on the rows from `from` to `to`.
    pub fn marks(&mut self, rows: &impl Rows, from: i64, to: i64) -> Vec<Mark> {
        self.sync(rows);
        self.find_rows(rows);
        self.commands
            .iter()
            .filter_map(|command| {
                let at = command.at.as_ref()?;
                let row = at.row.filter(|row| (from..=to).contains(row))?;
                reads(rows, row, &at.text).then_some(Mark {
                    row,
                    status: command.status,
                    took: command.took,
                })
            })
            .collect()
    }

    /// A new width moves every line to other rows. Told of each as it comes, so that rows kept from one width are not
    /// read at it again after others.
    pub fn width(&mut self, columns: i64) {
        if self.columns == columns {
            return;
        }
        self.columns = columns;
        if let Some(command) = self.commands.back_mut() {
            command.moved |= command.end.is_none();
        }
        let places = self.commands.iter_mut().filter_map(|c| c.at.as_mut());
        let entered = self.entered.as_mut().map(|(place, _)| place);
        for place in places.chain(&mut self.anchor).chain(entered) {
            place.row = None;
        }
    }

    fn sync(&mut self, rows: &impl Rows) {
        self.width(rows.columns());
    }

    /// The anchor's line may read otherwise than it did: a history search or a suggestion was on it at Enter, or a
    /// program wrote over it. While its row is there it is the same line, and counting goes on from it.
    fn reread(&mut self, rows: &impl Rows) {
        if let Some(anchor) = &mut self.anchor
            && let Some(row) = anchor.row.filter(|&row| holds(rows, row))
        {
            anchor.text = line_at(rows, row);
        }
    }

    fn start(&mut self, rows: &impl Rows, number: u64, now: Instant) {
        if self.commands.back().is_some_and(|c| c.number == number) {
            return;
        }
        self.stop(None, now);
        self.pasted = 0;
        let entered = self.entered.take();
        let output = entered.as_ref().map(|(_, last)| last + 1);
        // Started by an Enter that was elsewhere: the command is on the prompt's line, for its mark, and where its
        // output starts is not known.
        let elsewhere = std::mem::take(&mut self.elsewhere) && entered.is_none();
        let at = entered.map(|(mut place, _)| {
            // The line is as it stays by now: at Enter its echo may not have been all in, or a history search or a
            // suggestion was still on it. So it is read where it was typed, whatever it read then.
            let row = place.row.filter(|&row| holds(rows, row));
            if let Some(row) = row.or_else(|| self.find(rows, &place)) {
                place.row = Some(row);
                place.text = line_at(rows, row);
            }
            self.anchor = Some(place.clone());
            place
        });
        let at = at.or_else(|| {
            let line = self.command_line.filter(|_| elsewhere)?;
            let row = self.row_of(rows, line)?;
            let place = Place {
                line,
                text: line_at(rows, row),
                row: Some(row),
            };
            self.anchor = Some(place.clone());
            Some(place)
        });
        self.commands.push_back(Command {
            number,
            at,
            prompt: self.prompt.max(1),
            output,
            end: None,
            status: None,
            started: now,
            took: None,
            moved: false,
        });
        if self.commands.len() > KEPT {
            self.commands.pop_front();
        }
        self.running = Some(number);
    }

    fn finish(&mut self, (number, status): (u64, u8), now: Instant) {
        if self.running == Some(number) {
            self.stop(Some(status), now);
        }
    }

    /// Whatever is running has ended.
    fn stop(&mut self, status: Option<u8>, now: Instant) {
        if self.running.take().is_some()
            && let Some(command) = self.commands.back_mut()
        {
            let took = now.duration_since(command.started);
            command.status = status;
            command.took = Some(took);
            self.last = status.map(|status| (status, took));
        }
    }

    /// The last command's output ends where the prompt that is up starts.
    fn end_output(&mut self, rows: &impl Rows) {
        let Some(command) = self.commands.back() else {
            return;
        };
        if command.took.is_none() || command.end.is_some() || command.output.is_none() {
            return;
        }
        let row = start(rows, rows.cursor().1);
        // The shell says of its prompt as it draws it, so the cursor is on its last line.
        let taller = i64::from(self.prompt - 1);
        let missing = command.moved && !self.all_there(rows);
        let line = self.line_of(rows, row);
        let oldest = rows.oldest();
        let dropped = self
            .anchor
            .as_ref()
            .is_some_and(|anchor| anchor.row.is_some_and(|row| row < oldest));
        // When the command's line can't be told for sure, where its output starts can't either: better none to copy
        // than one with an earlier command's in it.
        if missing || (line.is_none() && !dropped) {
            if let Some(command) = self.commands.back_mut() {
                command.output = None;
            }
            return;
        }
        if let Some(line) = line {
            if let Some(command) = self.commands.back_mut() {
                command.end = Some(line - taller);
            }
            return;
        }
        // The scrollback dropped the command's line (more output than it holds), and so every line before it: what
        // is held starts in this command's output.
        let Some(mut command) = self.commands.pop_back() else {
            return;
        };
        self.commands.clear();
        let line = self.anchor.as_ref().map_or(0, |anchor| anchor.line + 1);
        self.anchor = Some(Place {
            line,
            text: line_at(rows, oldest),
            row: Some(oldest),
        });
        command.at = None;
        command.output = Some(line);
        command.end = Some(line + (between(rows, oldest, row) - taller).max(0));
        self.commands.push_back(command);
    }

    /// Whether there are as many lines above the cursor's reading as the last command's did as there are commands
    /// that read so. One fewer, and that command wrote over its own line.
    fn all_there(&self, rows: &impl Rows) -> bool {
        let Some(last) = self.commands.back().and_then(|c| c.at.as_ref()) else {
            return false;
        };
        let places = self.commands.iter().filter_map(|c| c.at.as_ref());
        let mut wanted = places.filter(|at| at.text == last.text).count();
        let mut row = start(rows, rows.cursor().1);
        while wanted > 0 && row > rows.oldest() {
            row = above(rows, row, 1);
            wanted -= usize::from(line_at(rows, row) == last.text);
        }
        wanted == 0
    }

    /// The first row of a place's line, if it is still there.
    fn find(&self, rows: &impl Rows, place: &Place) -> Option<i64> {
        let oldest = rows.oldest();
        // A row that is known is where the line is, or it is nowhere: looking further would find an earlier command
        // that reads the same, and what is counted from there would take in its output.
        if let Some(row) = place.row {
            return (row >= oldest && reads(rows, row, &place.text)).then_some(row);
        }
        let mut row = start(rows, rows.cursor().1);
        // At a prompt the cursor's own line can read the same: a command recalled and not yet entered.
        if self.running.is_none() && self.command_line != Some(place.line) {
            row = above(rows, row, 1);
        }
        loop {
            if reads(rows, row, &place.text) {
                return Some(row);
            }
            if row <= oldest {
                return None;
            }
            row = above(rows, row, 1);
        }
    }

    /// The number of the line that starts at `row`.
    fn line_of(&self, rows: &impl Rows, row: i64) -> Option<i64> {
        let anchor = self.anchor.as_ref()?;
        let at = self.find(rows, anchor)?;
        Some(if row >= at {
            anchor.line + between(rows, at, row)
        } else {
            anchor.line - between(rows, row, at)
        })
    }

    /// The first row of the line with this number.
    fn row_of(&self, rows: &impl Rows, line: i64) -> Option<i64> {
        let anchor = self.anchor.as_ref()?;
        let mut row = self.find(rows, anchor)?;
        for _ in line..anchor.line {
            if row <= rows.oldest() {
                return None;
            }
            row = above(rows, row, 1);
        }
        for _ in anchor.line..line {
            row = below(rows, row);
        }
        Some(row)
    }

    /// Finds the rows of the commands that have lost them, in one walk up from the anchor.
    fn find_rows(&mut self, rows: &impl Rows) {
        let lost = |c: &Command| c.at.as_ref().is_some_and(|at| at.row.is_none());
        let Some(anchor) = self.anchor.clone() else {
            return;
        };
        if !self.commands.iter().any(lost) {
            return;
        }
        let Some(mut row) = self.find(rows, &anchor) else {
            return;
        };
        let (mut line, oldest) = (anchor.line, rows.oldest());
        if let Some(place) = &mut self.anchor {
            place.row = Some(row);
        }
        for at in self.commands.iter_mut().rev().filter_map(|c| c.at.as_mut()) {
            while line > at.line && row > oldest {
                row = above(rows, row, 1);
                line -= 1;
            }
            if line == at.line && reads(rows, row, &at.text) {
                at.row = Some(row);
            }
        }
    }
}

/// How many rows under the cursor's are read for the rest of a paste.
const BELOW: i64 = 500;

/// The line the output comes after, Enter having been pressed on `line` of what starts on `first`, with pasted lines
/// reaching no further than `limit`.
fn last_typed(rows: &impl Rows, first: i64, line: i64, limit: i64) -> i64 {
    let row = rows.cursor().1;
    // The cursor moved up in what was pasted: the shell goes past all of it.
    let further = usize::try_from(limit - line).unwrap_or(0);
    if further > 0 {
        let text = rows.text(row + 1, row + 1 + BELOW);
        // The cursor's own line may go on past its row.
        let under = text.split('\n').skip(usize::from(wraps(rows, row)));
        let written = under.take(further).zip(line + 1..);
        if let Some((_, end)) = written.filter(|(text, _)| !text.trim().is_empty()).last() {
            return end;
        }
    }
    // Readline goes no further down for an empty last line, as a paste ending in a line break leaves: the output
    // starts on it.
    let empty = line > first && line_at(rows, start(rows, row)).is_empty();
    line - i64::from(empty)
}

/// Whether `row` goes on into the next one.
fn wraps(rows: &impl Rows, row: i64) -> bool {
    !rows.text(row, row + 1).ends_with('\n')
}

/// The first row of the line that `row` is part of.
fn start(rows: &impl Rows, mut row: i64) -> i64 {
    let oldest = rows.oldest();
    while row > oldest && wraps(rows, row - 1) {
        row -= 1;
    }
    row
}

/// The first row of the line `lines` above the one that starts at `row`, or the oldest.
fn above(rows: &impl Rows, mut row: i64, lines: u32) -> i64 {
    let oldest = rows.oldest();
    for _ in 0..lines {
        if row <= oldest {
            break;
        }
        row = start(rows, row - 1);
    }
    row
}

/// The first row of the line after the one that starts at `row`.
fn below(rows: &impl Rows, mut row: i64) -> i64 {
    while wraps(rows, row) {
        row += 1;
    }
    row + 1
}

/// Whether a line still starts at `row`, among those written.
fn holds(rows: &impl Rows, row: i64) -> bool {
    let oldest = rows.oldest();
    (oldest..=rows.cursor().1).contains(&row) && (row == oldest || !wraps(rows, row - 1))
}

/// What the line that starts at `row` reads.
fn line_at(rows: &impl Rows, row: i64) -> String {
    let text = rows.text(row, below(rows, row));
    text.trim_end_matches('\n').to_owned()
}

/// Whether a line starts at `row` and begins with `text`.
fn reads(rows: &impl Rows, row: i64, text: &str) -> bool {
    (row == rows.oldest() || !wraps(rows, row - 1)) && line_at(rows, row).starts_with(text)
}

/// How many lines end between two rows that each start one.
fn between(rows: &impl Rows, from: i64, to: i64) -> i64 {
    rows.text(from, to).matches('\n').count() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A terminal as far as the marks see one: lines, wrapped at a width, under a scrollback that can lose the oldest.
    struct Screen {
        lines: Vec<String>,
        width: usize,
        /// The number of the first row held.
        first: i64,
        /// How many rows above the last one the cursor is.
        up: i64,
    }

    impl Screen {
        /// Each row's text, with the newline where its line ends.
        fn rows(&self) -> Vec<String> {
            let mut rows = Vec::new();
            for line in &self.lines {
                let chars: Vec<char> = line.chars().collect();
                let mut parts: Vec<String> = chars
                    .chunks(self.width)
                    .map(|part| part.iter().collect())
                    .collect();
                if parts.is_empty() {
                    parts.push(String::new());
                }
                if let Some(last) = parts.last_mut() {
                    last.push('\n');
                }
                rows.append(&mut parts);
            }
            rows
        }

        fn print(&mut self, text: &str) {
            for (n, part) in text.split('\n').enumerate() {
                if n > 0 {
                    self.lines.push(String::new());
                }
                self.lines.last_mut().expect("a line").push_str(part);
            }
        }

        /// Drops the oldest lines, as a full scrollback does: the rows left keep their numbers.
        fn trim(&mut self, lines: usize) {
            let before = self.rows().len();
            self.lines.drain(..lines);
            self.first += (before - self.rows().len()) as i64;
        }

        /// Rewraps, which numbers the rows afresh, as VTE does.
        fn resize(&mut self, width: usize) {
            self.width = width;
            self.first = 0;
        }
    }

    impl Rows for Screen {
        fn oldest(&self) -> i64 {
            self.first
        }

        fn cursor(&self) -> (i64, i64) {
            let column = self.lines.last().map_or(0, |line| line.len() % self.width);
            (
                column as i64,
                self.first + self.rows().len() as i64 - 1 - self.up,
            )
        }

        fn columns(&self) -> i64 {
            self.width as i64
        }

        fn text(&self, from: i64, to: i64) -> String {
            let rows = self.rows();
            (from..to)
                .map(|row| {
                    let index = usize::try_from(row - self.first).ok();
                    index
                        .and_then(|index| rows.get(index))
                        .map_or("\n", String::as_str)
                })
                .collect()
        }
    }

    /// A shell with the integration, at its first prompt.
    struct Shell {
        screen: Screen,
        marks: Marks,
        number: u64,
        now: Instant,
    }

    impl Shell {
        fn new() -> Self {
            let mut shell = Self {
                screen: Screen {
                    lines: vec![String::new()],
                    width: 40,
                    first: 0,
                    up: 0,
                },
                marks: Marks::default(),
                number: 0,
                now: Instant::now(),
            };
            shell.prompt(None);
            shell
        }

        fn hear(&mut self, said: Said) {
            self.marks.hear(&self.screen, said, self.now);
        }

        /// The shell says what ended, if anything did, and shows its prompt.
        fn prompt(&mut self, status: Option<u8>) {
            self.screen.print("$ ");
            self.number += 1;
            self.hear(Said {
                started: None,
                finished: status.map(|status| (self.number - 1, status)),
                prompt: Some((self.number, 1)),
            });
        }

        fn enter(&mut self, typed: &str) {
            self.screen.print(typed);
            self.marks.enter(&self.screen);
            self.screen.print("\n");
        }

        /// Pastes `command` at the prompt as readline shows it, the Enter still to come.
        fn paste(&mut self, command: &str) {
            self.marks.pasted(command.matches('\n').count());
            self.screen.print(command);
        }

        /// Enter with the cursor `up` rows above the end of what is typed, which readline then goes past: to a new line,
        /// unless the last one is empty already.
        fn accept(&mut self, up: i64) {
            self.screen.up = up;
            self.marks.enter(&self.screen);
            self.screen.up = 0;
            if !self.screen.lines.last().is_some_and(String::is_empty) {
                self.screen.print("\n");
            }
        }

        fn run(&mut self, command: &str, output: &str, status: u8) {
            self.enter(command);
            self.started();
            self.screen.print(output);
            self.prompt(Some(status));
        }

        fn started(&mut self) {
            self.hear(Said {
                started: Some(self.number),
                ..Said::default()
            });
        }

        /// Enter on a line that reads `then` at the key and `after` once the shell has redrawn it.
        fn enter_redrawn(&mut self, then: &str, after: &str) {
            then.clone_into(self.screen.lines.last_mut().expect("a line"));
            self.marks.enter(&self.screen);
            after.clone_into(self.screen.lines.last_mut().expect("a line"));
            self.screen.print("\n");
        }

        fn statuses(&mut self) -> Vec<Option<u8>> {
            let marks = self.marks.marks(&self.screen, 0, i64::MAX);
            marks.iter().map(|mark| mark.status).collect()
        }

        fn rows_marked(&mut self) -> Vec<i64> {
            let marks = self.marks.marks(&self.screen, 0, i64::MAX);
            marks.iter().map(|mark| mark.row).collect()
        }

        fn output(&mut self) -> Option<String> {
            self.marks.last_output(&self.screen)
        }
    }

    fn numbers(to: u32) -> String {
        (1..=to).map(|n| format!("{n}\n")).collect()
    }

    #[test]
    fn each_command_keeps_its_row_status_and_output() {
        let mut shell = Shell::new();
        shell.run("true", "", 0);
        shell.run("false", "", 1);
        shell.run("make", "cc a.c\nerror\n", 7);
        assert_eq!(shell.statuses(), [Some(0), Some(1), Some(7)]);
        assert_eq!(shell.rows_marked(), [0, 1, 2]);
        assert_eq!(shell.output().as_deref(), Some("cc a.c\nerror\n"));
        assert_eq!(shell.marks.prompts(&shell.screen), [0, 1, 2, 5]);
        // A command that runs has no status yet, and the output asked for is the one before it.
        shell.enter("sleep 9");
        shell.hear(Said {
            started: Some(shell.number),
            ..Said::default()
        });
        assert_eq!(shell.statuses(), [Some(0), Some(1), Some(7), None]);
        assert_eq!(shell.output().as_deref(), Some("cc a.c\nerror\n"));
    }

    #[test]
    fn a_command_of_several_lines_is_marked_on_its_first_and_its_output_follows_its_last() {
        let mut shell = Shell::new();
        shell.enter("for i in 1 2; do");
        shell.screen.print("> ");
        shell.enter("echo $i; done");
        shell.hear(Said {
            started: Some(shell.number),
            ..Said::default()
        });
        shell.screen.print("1\n2\n");
        shell.prompt(Some(0));
        assert_eq!(shell.rows_marked(), [0]);
        assert_eq!(shell.output().as_deref(), Some("1\n2\n"));
    }

    #[test]
    fn a_tall_prompt_is_not_part_of_the_output_before_it() {
        let mut shell = Shell::new();
        shell.hear(Said {
            prompt: Some((shell.number, 2)),
            ..Said::default()
        });
        shell.enter("ls");
        shell.started();
        shell.screen.print("a\n~/src\n$ ");
        shell.hear(Said {
            finished: Some((shell.number, 0)),
            prompt: Some((shell.number + 1, 2)),
            ..Said::default()
        });
        assert_eq!(shell.output().as_deref(), Some("a\n"));
    }

    /// Enter read by a key binding's search drawn below the prompt, which then closes and puts `command` on the line.
    fn enter_in_a_search_below(shell: &mut Shell, command: &str) {
        let lines = shell.screen.lines.len();
        shell.screen.print("\n> an older command\n  search: ");
        shell.marks.enter(&shell.screen);
        shell.screen.lines.truncate(lines);
        shell.screen.print(command);
        shell.screen.print("\n");
    }

    /// The same, the search on a screen of its own, its rows numbered from anywhere.
    fn enter_on_the_other_screen(shell: &mut Shell, command: &str) {
        let lines = std::mem::replace(&mut shell.screen.lines, vec!["> search".to_owned()]);
        shell.marks.enter(&shell.screen);
        shell.screen.lines = lines;
        shell.screen.print(command);
        shell.screen.print("\n");
    }

    #[test]
    fn an_enter_read_away_from_the_prompts_line_gives_nothing_to_copy_and_keeps_every_mark() {
        for enter in [enter_in_a_search_below, enter_on_the_other_screen] {
            let mut shell = Shell::new();
            shell.run("cat key", "SECRET\n", 1);
            enter(&mut shell, "make");
            shell.started();
            shell.screen.print("cc\n");
            shell.prompt(Some(2));
            assert_eq!(shell.output(), None);
            assert_eq!(shell.statuses(), [Some(1), Some(2)]);
            assert_eq!(shell.rows_marked(), [0, 2]);
            // The next one typed at its prompt is as ever.
            shell.run("echo x", "x\n", 0);
            assert_eq!(shell.output().as_deref(), Some("x\n"));
            assert_eq!(shell.statuses(), [Some(1), Some(2), Some(0)]);
        }
    }

    #[test]
    fn a_search_that_only_fills_the_line_leaves_the_enter_that_runs_it_to_count() {
        let mut shell = Shell::new();
        shell.run("cat key", "SECRET\n", 0);
        enter_in_a_search_below(&mut shell, "");
        shell.screen.lines.pop();
        // The prompt drawn again where it was, then the Enter at it.
        shell.hear(Said {
            prompt: Some((shell.number, 1)),
            ..Said::default()
        });
        shell.run("make", "cc\n", 0);
        assert_eq!(shell.output().as_deref(), Some("cc\n"));
    }

    #[test]
    fn a_prompt_drawn_again_as_a_command_starts_does_not_end_it() {
        let mut shell = Shell::new();
        shell.enter("make");
        shell.hear(Said {
            started: Some(shell.number),
            prompt: Some((shell.number, 1)),
            ..Said::default()
        });
        assert_eq!(shell.statuses(), [None]);
        shell.screen.print("cc\n");
        shell.prompt(Some(3));
        assert_eq!(shell.statuses(), [Some(3)]);
        assert_eq!(shell.output().as_deref(), Some("cc\n"));
    }

    #[test]
    fn a_pasted_command_of_several_lines_is_marked_on_its_first_and_copies_its_output() {
        for (pasted, output) in [
            ("echo one\necho two", "one\ntwo\n"),
            // The line break at the end leaves the cursor on an empty line, where the output starts.
            ("seq 3\n", "1\n2\n3\n"),
            ("echo a \\\nb", "a b\n"),
            ("cat <<EOF\nhi\nEOF", "hi\n"),
        ] {
            for up in [0, 1] {
                let mut shell = Shell::new();
                shell.run("cat key", "SECRET\n", 0);
                shell.paste(pasted);
                shell.accept(up);
                shell.started();
                // bash says so again for each further command in the paste.
                shell.started();
                shell.screen.print(output);
                shell.prompt(Some(0));
                assert_eq!(shell.output().as_deref(), Some(output), "{pasted:?}, {up}");
                assert_eq!(shell.rows_marked(), [0, 2], "{pasted:?}, {up}");
            }
        }
    }

    #[test]
    fn a_paste_on_a_further_line_of_a_command_is_no_part_of_its_output() {
        let mut shell = Shell::new();
        shell.enter("for x in 1; do");
        shell.screen.print("> ");
        shell.paste("echo $x\ndone\n");
        shell.accept(0);
        shell.started();
        shell.screen.print("1\n");
        shell.prompt(Some(0));
        assert_eq!(shell.output().as_deref(), Some("1\n"));
    }

    #[test]
    fn what_a_paste_allows_ends_with_it_and_its_prompt() {
        // A search below a paste is further down than the paste reaches.
        let mut shell = Shell::new();
        shell.run("cat key", "SECRET\n", 0);
        shell.paste("echo a\necho b");
        enter_in_a_search_below(&mut shell, "make");
        shell.started();
        shell.screen.print("cc\n");
        shell.prompt(Some(0));
        assert_eq!(shell.output(), None);

        // A paste given up with Ctrl+C counts for nothing at the next prompt.
        let mut shell = Shell::new();
        shell.run("cat key", "SECRET\n", 0);
        shell.paste("a\nb\nc\nd");
        shell.screen.print("^C\n");
        shell.prompt(None);
        enter_in_a_search_below(&mut shell, "make");
        shell.started();
        shell.screen.print("cc\n");
        shell.prompt(Some(0));
        assert_eq!(shell.output(), None);

        // One drawn over a long paste can pass for its end. No more than the command's own output is had then.
        for output in ["1\n", "1\n2\n3\n4\n5\n6\n"] {
            let mut shell = Shell::new();
            shell.run("cat key", "SECRET\n", 0);
            let prompt = shell.screen.lines.len();
            shell.paste("a\nb\nc\nd");
            shell.screen.lines.truncate(prompt);
            shell.screen.print("\n> an older command\n  search: ");
            shell.marks.enter(&shell.screen);
            shell.screen.lines.truncate(prompt);
            shell.screen.print("make\n");
            shell.started();
            shell.screen.print(output);
            shell.prompt(Some(0));
            let copied = shell.output();
            assert!(
                copied.as_ref().is_none_or(|text| output.ends_with(text)),
                "{copied:?}"
            );
        }
    }

    #[test]
    fn how_the_last_command_ended_outlives_its_mark() {
        let mut shell = Shell::new();
        assert_eq!(shell.marks.last(), None);
        shell.run("false", "", 1);
        assert_eq!(shell.marks.last().map(|(status, _)| status), Some(1));
        shell.enter("clear");
        shell.started();
        shell.screen.lines = vec![String::new()];
        shell.screen.first = 0;
        shell.prompt(Some(0));
        assert_eq!(shell.statuses(), []);
        assert_eq!(shell.marks.last().map(|(status, _)| status), Some(0));
    }

    #[test]
    fn a_prompt_drawn_again_after_enter_leaves_that_enter_standing() {
        // A history search left with Enter: the prompt is drawn again, and that can be heard before the start.
        let mut shell = Shell::new();
        shell.run("true", "", 0);
        shell.enter("make");
        shell.hear(Said {
            prompt: Some((shell.number, 1)),
            ..Said::default()
        });
        shell.started();
        shell.screen.print("cc\n");
        shell.prompt(Some(0));
        assert_eq!(shell.output().as_deref(), Some("cc\n"));
    }

    #[test]
    fn what_is_said_at_once_is_taken_in_its_order_and_what_is_said_twice_once() {
        // A quick command: its start, end and the next prompt heard together.
        let mut shell = Shell::new();
        shell.enter("false");
        shell.screen.print("$ ");
        let all = Said {
            started: Some(1),
            finished: Some((1, 1)),
            prompt: Some((shell.number + 1, 1)),
        };
        shell.hear(all);
        shell.hear(all);
        assert_eq!(shell.statuses(), [Some(1)]);
        assert_eq!(shell.output().as_deref(), Some(""));
        shell.number += 1;

        // The end of one heard with the start of the next, which was typed ahead: neither gets the other's status.
        let mut shell = Shell::new();
        shell.enter("sleep 1");
        shell.hear(Said {
            started: Some(1),
            ..Said::default()
        });
        shell.screen.print("$ echo\n");
        shell.hear(Said {
            started: Some(2),
            finished: Some((1, 3)),
            prompt: Some((shell.number + 1, 1)),
        });
        assert_eq!(shell.statuses(), [Some(3)]);
        assert_eq!(shell.output(), None, "where it ended is past knowing");

        // Two ends heard as one, the last: the first command's status is not made up.
        let mut shell = Shell::new();
        shell.enter("a");
        shell.hear(Said {
            started: Some(1),
            ..Said::default()
        });
        shell.hear(Said {
            started: Some(2),
            finished: Some((2, 5)),
            prompt: Some((shell.number + 1, 1)),
        });
        assert_eq!(shell.statuses(), [None]);
    }

    #[test]
    fn a_command_typed_ahead_is_not_marked_and_never_borrows_anothers_output() {
        let mut shell = Shell::new();
        shell.run("echo first", "first\n", 0);
        shell.enter("sleep 5");
        shell.hear(Said {
            started: Some(shell.number),
            ..Said::default()
        });
        // Typed while it sleeps: the terminal echoes it into the output.
        shell.screen.print("echo ahead\n");
        shell.marks.enter(&shell.screen);
        shell.prompt(Some(0));
        assert_eq!(shell.output().as_deref(), Some("echo ahead\n"));
        // The shell reads it at once: no Enter at this prompt.
        shell.screen.print("echo ahead\n");
        shell.hear(Said {
            started: Some(shell.number),
            ..Said::default()
        });
        shell.screen.print("ahead\n");
        shell.prompt(Some(0));
        assert_eq!(shell.rows_marked(), [0, 2], "no mark in the output");
        assert_eq!(shell.output(), None);
        // The next one typed at its prompt is as ever.
        shell.run("echo after", "after\n", 0);
        assert_eq!(shell.output().as_deref(), Some("after\n"));
        assert_eq!(shell.statuses(), [Some(0), Some(0), Some(0)]);
    }

    #[test]
    fn an_empty_enter_marks_nothing() {
        let mut shell = Shell::new();
        shell.run("false", "", 1);
        shell.enter("");
        // The shell reports the last status again, under a number that started nothing.
        shell.prompt(Some(1));
        shell.enter("");
        shell.prompt(Some(1));
        assert_eq!(shell.statuses(), [Some(1)]);
        assert_eq!(shell.output().as_deref(), Some(""));
    }

    #[test]
    fn a_new_width_moves_the_rows_and_not_the_lines() {
        let mut shell = Shell::new();
        shell.run("echo one", "one\n", 0);
        shell.run(
            "seq 100 # and a comment long enough to wrap",
            &numbers(100),
            1,
        );
        assert_eq!(shell.output(), Some(numbers(100)));
        for width in [7, 120, 2, 40] {
            shell.screen.resize(width);
            assert_eq!(shell.output(), Some(numbers(100)), "{width} wide");
            assert_eq!(shell.statuses(), [Some(0), Some(1)], "{width} wide");
            let marked = shell.rows_marked();
            assert!(reads(&shell.screen, marked[0], "$ echo one"), "{width}");
            assert!(reads(&shell.screen, marked[1], "$ seq 100"), "{width}");
        }
        // The last command recalled but not entered reads like the line that ran.
        shell.run("make", "done\n", 2);
        shell.screen.print("make");
        shell.screen.resize(30);
        assert_eq!(shell.output().as_deref(), Some("done\n"));
    }

    #[test]
    fn lines_dropped_from_the_scrollback_take_their_commands_and_leave_the_rest() {
        let mut shell = Shell::new();
        shell.run("a", "1\n2\n", 1);
        shell.run("b", "3\n", 2);
        shell.screen.trim(3);
        assert_eq!(shell.statuses(), [Some(2)]);
        assert_eq!(shell.output().as_deref(), Some("3\n"));
        shell.run("c", "4\n", 3);
        assert_eq!(shell.statuses(), [Some(2), Some(3)]);

        // More output than is held: the command's own line goes, and what is left of its output can still be had.
        shell.enter("seq 9");
        shell.hear(Said {
            started: Some(shell.number),
            ..Said::default()
        });
        shell.screen.print(&numbers(9));
        shell.screen.trim(shell.screen.lines.len() - 4);
        shell.prompt(Some(0));
        assert_eq!(shell.statuses(), []);
        assert_eq!(shell.output().as_deref(), Some("7\n8\n9\n"));
        shell.run("d", "5\n", 4);
        assert_eq!(shell.statuses(), [Some(4)]);
        assert_eq!(shell.output().as_deref(), Some("5\n"));
    }

    #[test]
    fn a_cleared_screen_leaves_no_marks_behind() {
        let mut shell = Shell::new();
        shell.run("false", "", 1);
        shell.enter("clear");
        shell.hear(Said {
            started: Some(shell.number),
            ..Said::default()
        });
        shell.screen.lines = vec![String::new()];
        shell.screen.first = 0;
        shell.prompt(Some(0));
        assert_eq!(shell.statuses(), []);
        shell.run("true", "", 0);
        assert_eq!(shell.statuses(), [Some(0)]);
    }

    #[test]
    fn a_line_that_reads_otherwise_once_the_command_starts_is_still_its_line() {
        for (then, after) in [
            // Ctrl+R: the search is on the line at Enter, and the command it found after.
            ("(reverse-i-search)`se': seq 3", "$ seq 3"),
            // A suggestion past the cursor, as fish and zsh show them, gone at Enter.
            ("$ git commit -m 'the last message'", "$ git"),
            // The echo of a paste still on its way.
            ("$ se", "$ seq 3"),
        ] {
            let mut shell = Shell::new();
            shell.run("cat key", "SECRET\n", 1);
            shell.enter_redrawn(then, after);
            shell.started();
            shell.screen.print("1\n2\n3\n");
            shell.prompt(Some(0));
            assert_eq!(shell.output().as_deref(), Some("1\n2\n3\n"), "{then}");
            assert_eq!(shell.statuses(), [Some(1), Some(0)], "{then}");
            assert_eq!(shell.rows_marked(), [0, 2], "{then}");
            // The same when the Enter starts nothing: the next command's lines are counted from that one.
            shell.enter_redrawn(then, after);
            shell.prompt(Some(0));
            assert_eq!(shell.output().as_deref(), Some("1\n2\n3\n"), "{then}");
            shell.run("echo x", "x\n", 0);
            assert_eq!(shell.output().as_deref(), Some("x\n"), "{then}");
            assert_eq!(shell.statuses(), [Some(1), Some(0), Some(0)], "{then}");
        }
    }

    #[test]
    fn a_line_written_over_by_its_own_command_gives_nothing_to_copy_and_costs_no_other_mark() {
        let mut shell = Shell::new();
        shell.run("make", "SECRET\n", 1);
        shell.enter("make");
        shell.started();
        "done".clone_into(&mut shell.screen.lines[2]);
        shell.prompt(Some(0));
        assert_eq!(shell.output(), None);
        // A later prompt doesn't make an end up for it.
        shell.enter("");
        shell.prompt(Some(0));
        assert_eq!(shell.output(), None);
        assert_eq!(shell.statuses(), [Some(1)]);
        shell.run("echo x", "x\n", 2);
        assert_eq!(shell.output().as_deref(), Some("x\n"));
        assert_eq!(shell.statuses(), [Some(1), Some(2)]);
    }

    #[test]
    fn copying_never_gives_more_than_the_last_commands_output() {
        type Upset = fn(&mut Shell);
        type Enter = fn(&mut Shell, &str);
        let over: Upset = |shell| "gone".clone_into(&mut shell.screen.lines[2]);
        let upsets: [(&str, Upset, Upset); 7] = [
            ("its line written over", |_| {}, over),
            ("written over before the start is heard", over, |_| {}),
            (
                "written over, then another width",
                |_| {},
                |shell| {
                    "gone".clone_into(&mut shell.screen.lines[2]);
                    shell.screen.resize(7);
                },
            ),
            (
                "another width before the start is heard",
                |shell| shell.screen.resize(7),
                |_| {},
            ),
            (
                "cleared, the rows numbered afresh",
                |_| {},
                |shell| {
                    shell.screen.lines = vec![String::new()];
                    shell.screen.first = 0;
                },
            ),
            (
                "the lines before it dropped",
                |_| {},
                |shell| shell.screen.trim(2),
            ),
            ("its own line dropped", |_| {}, |shell| shell.screen.trim(4)),
        ];
        let enters: [Enter; 3] = [
            |shell, command| shell.enter(command),
            enter_in_a_search_below,
            enter_on_the_other_screen,
        ];
        for ((what, before_start, running), enter) in upsets
            .into_iter()
            .flat_map(|upset| enters.map(|enter| (upset, enter)))
        {
            let mut shell = Shell::new();
            shell.run("make", "SECRET\n", 1);
            enter(&mut shell, "make");
            before_start(&mut shell);
            shell.started();
            shell.screen.print("1\n2\n");
            running(&mut shell);
            shell.screen.print("3\n");
            shell.prompt(Some(0));
            for width in [40, 3, 40] {
                shell.screen.resize(width);
                let copied = shell.output();
                assert!(
                    copied
                        .as_ref()
                        .is_none_or(|text| "1\n2\n3\n".ends_with(text)),
                    "{what}, {width} wide: {copied:?}"
                );
            }
        }
    }

    #[test]
    fn a_repeated_commands_output_is_still_had_when_the_width_changed_as_it_ran() {
        let mut shell = Shell::new();
        shell.run("make", "one\n", 0);
        shell.enter("make");
        shell.started();
        shell.screen.resize(7);
        shell.screen.print("two\n");
        shell.prompt(Some(0));
        assert_eq!(shell.output().as_deref(), Some("two\n"));
    }

    #[test]
    fn rows_kept_from_one_width_are_not_read_at_it_again_after_another() {
        let mut shell = Shell::new();
        shell.run("a long enough command line", "1\n", 1);
        shell.run("b", "2\n", 0);
        shell.screen.trim(2);
        // Narrower and back with nothing asked of the marks in between: the rows are numbered afresh both times.
        for width in [7, 40] {
            shell.screen.resize(width);
            shell.marks.width(shell.screen.columns());
        }
        assert_eq!(shell.output().as_deref(), Some("2\n"));
        assert_eq!(shell.statuses(), [Some(0)]);
    }

    #[test]
    fn nothing_is_marked_before_the_shell_has_shown_a_prompt() {
        let mut shell = Shell::new();
        shell.marks = Marks::default();
        shell.enter("y");
        assert_eq!(shell.statuses(), []);
        assert!(shell.marks.prompts(&shell.screen).is_empty());
    }
}
