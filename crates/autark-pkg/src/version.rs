//! Comparing package versions (`[epoch:]version-release`), so an upgrade never quietly goes backwards.

use std::cmp::Ordering;

/// How `a` compares with `b`, the way pacman's vercmp does: an epoch first, then runs of digits as numbers and runs
/// of letters as text, a number above letters, and more parts above fewer (`1.0.1` > `1.0`) unless the extra part is
/// letters (`1.0rc1` < `1.0`).
pub fn compare(a: &str, b: &str) -> Ordering {
    let (epoch_a, rest_a) = epoch(a);
    let (epoch_b, rest_b) = epoch(b);
    epoch_a.cmp(&epoch_b).then_with(|| {
        let (version_a, release_a) = rest_a.rsplit_once('-').unwrap_or((rest_a, ""));
        let (version_b, release_b) = rest_b.rsplit_once('-').unwrap_or((rest_b, ""));
        parts(version_a, version_b).then_with(|| parts(release_a, release_b))
    })
}

fn epoch(version: &str) -> (u64, &str) {
    match version.split_once(':') {
        Some((epoch, rest)) if epoch.chars().all(|c| c.is_ascii_digit()) => {
            (epoch.parse().unwrap_or(0), rest)
        }
        _ => (0, version),
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Part<'a> {
    // Letters sort below numbers.
    Letters(&'a str),
    Number(u128),
}

fn split(text: &str) -> Vec<Part<'_>> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        rest = rest.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
        let digits = rest.starts_with(|c: char| c.is_ascii_digit());
        let end = rest
            .find(|c: char| !c.is_ascii_alphanumeric() || c.is_ascii_digit() != digits)
            .unwrap_or(rest.len());
        if end == 0 {
            break;
        }
        let (run, after) = rest.split_at(end);
        out.push(if digits {
            Part::Number(run.trim_start_matches('0').parse().unwrap_or(0))
        } else {
            Part::Letters(run)
        });
        rest = after;
    }
    out
}

fn parts(a: &str, b: &str) -> Ordering {
    let (a, b) = (split(a), split(b));
    for (x, y) in a.iter().zip(&b) {
        match x.cmp(y) {
            Ordering::Equal => {}
            other => return other,
        }
    }
    // The longer one wins, unless what it has more of starts with letters (a pre-release).
    match a.len().cmp(&b.len()) {
        Ordering::Greater if matches!(a[b.len()], Part::Letters(_)) => Ordering::Less,
        Ordering::Less if matches!(b[a.len()], Part::Letters(_)) => Ordering::Greater,
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::compare;
    use std::cmp::Ordering::{Equal, Greater, Less};

    #[test]
    fn versions_compare_as_numbers_not_as_text() {
        assert_eq!(compare("3.10.0-1", "3.9.2-1"), Greater);
        assert_eq!(compare("3.4.1-1", "3.5.0-1"), Less);
        assert_eq!(compare("1.0-2", "1.0-10"), Less);
        assert_eq!(compare("1.0-1", "1.0-1"), Equal);
        assert_eq!(compare("1.01-1", "1.1-1"), Equal);
    }

    #[test]
    fn an_epoch_outranks_the_version() {
        assert_eq!(compare("1:1.0-1", "9.9-1"), Greater);
        assert_eq!(compare("9.9-1", "1:1.0-1"), Less);
    }

    #[test]
    fn a_longer_version_is_newer_but_a_pre_release_is_older() {
        assert_eq!(compare("1.0.1-1", "1.0-1"), Greater);
        assert_eq!(compare("1.0rc1-1", "1.0-1"), Less);
        assert_eq!(compare("1.0a-1", "1.0b-1"), Less);
        assert_eq!(compare("1.0-1", "1.0rc1-1"), Greater);
    }
}
