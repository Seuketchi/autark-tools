//! The little of Markdown that Notes and the pinned-note widget must read alike: what of a note is its text,
//! and which of those lines are tasks.

/// The note's lines without its front matter and its code blocks, each with where it is, counting from 0.
pub fn body(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut lines = text.lines();
    let front = lines
        .next()
        .filter(|first| first.trim_end() == "---")
        .and_then(|_| lines.position(|line| line.trim_end() == "---"))
        .map_or(0, |end| end + 2);
    let mut fenced = false;
    text.lines()
        .enumerate()
        .skip(front)
        .filter(move |(_, line)| {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
                return false;
            }
            !fenced
        })
}

/// A checklist item's mark and words, as the editor reads one: `- [ ]` or `- [x]` at any indent.
pub fn task(line: &str) -> Option<(bool, &str)> {
    let rest = line.trim_start().strip_prefix("- [")?;
    let done = match rest.chars().next()? {
        ' ' => false,
        'x' | 'X' => true,
        _ => return None,
    };
    Some((done, rest[1..].strip_prefix(']')?.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_of_the_body_keeps_its_place_in_the_note() {
        let text = "---\r\na: b\r\n--- \r\n```\r\n- [ ] code\r\n```\r\n  - [x] one\r\n";
        let tasks: Vec<_> = body(text)
            .filter_map(|(number, line)| Some((number, task(line)?)))
            .collect();
        assert_eq!(tasks, [(6, (true, "one"))]);
    }
}
