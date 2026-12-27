//! One hunk of a diff, byte for byte, and taking it or one line of it out of a file.
//!
//! The lines are compared with the file and with what it was, so a file that is not what the diff says is
//! never written. Git converts some files before it compares them. Other line ends are understood, and the
//! file keeps those it has. Anything else, such as another encoding, does not fit.

/// `@@ -<old>,<count> +<new>,<count> @@` with its lines.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Hunk<'a> {
    header: &'a [u8],
    old: Lines,
    new: Lines,
    /// Each with its first letter and its end, as they are in the diff.
    lines: Vec<&'a [u8]>,
}

/// Where the lines of a hunk begin on one side, counted from 1, and how many they are. With none, `first`
/// is the line before them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Lines {
    first: usize,
    count: usize,
}

impl Lines {
    fn before(self) -> usize {
        match self.count {
            0 => self.first,
            _ => self.first.saturating_sub(1),
        }
    }
}

/// Begins the note that the line before it has no end.
const NO_END: u8 = b'\\';

/// The hunks of the diff of one file. `None` when it is not one that this reads: of a file that became a
/// link, or of a merge.
pub(super) fn hunks(diff: &[u8]) -> Option<Vec<Hunk<'_>>> {
    let mut hunks: Vec<Hunk<'_>> = Vec::new();
    let mut files = 0;
    for line in diff.split_inclusive(|byte| *byte == b'\n') {
        if line.starts_with(b"diff ") {
            files += 1;
        } else if line.starts_with(b"@@") {
            let (old, new) = ranges(line)?;
            hunks.push(Hunk {
                header: line,
                old,
                new,
                lines: Vec::new(),
            });
        } else if let Some(hunk) = hunks.last_mut() {
            hunk.lines.push(line);
        }
    }
    (files == 1).then_some(hunks)
}

fn ranges(header: &[u8]) -> Option<(Lines, Lines)> {
    // A line of the file follows, which need not be UTF-8.
    let header = String::from_utf8_lossy(header);
    let mut words = header.strip_prefix("@@ ")?.split(' ');
    let old = range(words.next()?.strip_prefix('-')?)?;
    let new = range(words.next()?.strip_prefix('+')?)?;
    (words.next()?.trim_end() == "@@").then_some((old, new))
}

fn range(text: &str) -> Option<Lines> {
    let (first, count) = text.split_once(',').unwrap_or((text, "1"));
    Some(Lines {
        first: first.parse().ok()?,
        count: count.parse().ok()?,
    })
}

/// The diff of one file with only this hunk of it.
pub(super) fn patch(diff: &[u8], hunk: &Hunk<'_>) -> Vec<u8> {
    let lines = diff.split_inclusive(|byte| *byte == b'\n');
    let above = lines.take_while(|line| !line.starts_with(b"@@"));
    let hunk = std::iter::once(hunk.header).chain(hunk.lines.iter().copied());
    above.chain(hunk).flatten().copied().collect()
}

/// How the line of a file ends that the diff shows as `shown`. `None` when it is another line.
fn end_of<'a>(line: &'a [u8], shown: Shown<'_>) -> Option<&'a [u8]> {
    let end = line.strip_prefix(shown.text)?;
    let fits = match shown.has_end {
        // Without the CR where Git takes it off.
        true => matches!(end, b"\n" | b"\r\n"),
        false => end.is_empty(),
    };
    fits.then_some(end)
}

/// A line of a hunk: its place in that, what it is, and its text.
#[derive(Clone, Copy)]
struct Shown<'a> {
    at: usize,
    kind: u8,
    text: &'a [u8],
    has_end: bool,
}

impl<'a> Hunk<'a> {
    /// Whether it leads to the same lines at the same place, whatever the file was before the hunk.
    pub fn is_same_as(&self, other: &Self) -> bool {
        self.new == other.new && self.lines == other.lines
    }

    /// Without the notes that a line has no end.
    fn shown(&self) -> Option<Vec<Shown<'a>>> {
        let mut shown: Vec<Shown<'a>> = Vec::new();
        for (at, line) in self.lines.iter().enumerate() {
            match line.split_first()? {
                (&NO_END, _) => shown.last_mut()?.has_end = false,
                (&kind @ (b' ' | b'+' | b'-'), text) => shown.push(Shown {
                    at,
                    kind,
                    text: text.strip_suffix(b"\n").unwrap_or(text),
                    has_end: true,
                }),
                _ => return None,
            }
        }
        Some(shown)
    }
}

/// The file `now`, which was `old`, without this hunk of its changes, or without the line `only` of that.
/// `None` when the hunk does not fit both, or that line is not a change.
pub(super) fn without(
    now: &[u8],
    old: &[u8],
    hunk: &Hunk<'_>,
    only: Option<usize>,
) -> Option<Vec<u8>> {
    let split = |file| -> Vec<&[u8]> { <[u8]>::split_inclusive(file, |b| *b == b'\n').collect() };
    let (now, old) = (split(now), split(old));
    let shown = hunk.shown()?;
    let is_change = |at| shown.iter().any(|line| line.at == at && line.kind != b' ');
    if only.is_some_and(|only| !is_change(only)) {
        return None;
    }
    let side = |file: &[&[u8]], lines: Lines, other: u8| -> Option<Vec<Vec<u8>>> {
        let mut there = file.iter().skip(lines.before());
        let of_it = shown.iter().filter(|line| line.kind != other);
        of_it
            .map(|line| end_of(there.next()?, *line).map(<[u8]>::to_vec))
            .collect()
    };
    let in_now = side(&now, hunk.new, b'-')?;
    side(&old, hunk.old, b'+')?;
    // A line that comes back ends like those around it.
    let end = in_now.into_iter().find(|end| !end.is_empty());

    let (above, mut rest) = now.split_at_checked(hunk.new.before())?;
    let mut were = old.iter().skip(hunk.old.before());
    let mut lines: Vec<Vec<u8>> = above.iter().map(|line| line.to_vec()).collect();
    for line in &shown {
        let is_chosen = only.is_none_or(|only| only == line.at);
        let was = match line.kind {
            b'+' => None,
            _ => were.next(),
        };
        if line.kind == b'-' {
            if is_chosen {
                lines.push(match &end {
                    Some(end) if line.has_end => [line.text, end].concat(),
                    _ => was?.to_vec(),
                });
            }
            continue;
        }
        let (first, others) = rest.split_first()?;
        rest = others;
        if line.kind == b' ' || !is_chosen {
            lines.push(first.to_vec());
        }
    }
    lines.extend(rest.iter().map(|line| line.to_vec()));
    let end = end.unwrap_or_else(|| b"\n".to_vec());
    Some(joined(lines, &end))
}

/// Only the last line of a file can be without an end.
fn joined(mut lines: Vec<Vec<u8>>, end: &[u8]) -> Vec<u8> {
    let last = lines.len().saturating_sub(1);
    for line in &mut lines[..last] {
        if !line.ends_with(b"\n") {
            line.extend_from_slice(end);
        }
    }
    lines.concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO_END_NOTE: &str = "\\ No newline at end of file\n";

    fn diff(hunk: &str) -> Vec<u8> {
        format!("diff --git a/a b/a\n--- a/a\n+++ b/a\n{hunk}").into_bytes()
    }

    #[track_caller]
    fn check(old: &str, now: &str, hunk: &str, only: Option<usize>, back: &str) {
        let diff = diff(hunk);
        let hunks = hunks(&diff).unwrap();
        let found = without(now.as_bytes(), old.as_bytes(), &hunks[0], only);
        assert_eq!(
            found.map(|b| String::from_utf8(b).unwrap()).as_deref(),
            Some(back)
        );
    }

    #[test]
    fn a_line_that_comes_back_ends_like_the_others() {
        let hunk = "@@ -1,2 +1,2 @@\n-one\n+two\n same\n";
        // Git stores LF, writes CRLF and shows LF. The file has the one or the other.
        check(
            "one\r\nsame\r\n",
            "two\r\nsame\r\n",
            hunk,
            None,
            "one\r\nsame\r\n",
        );
        check("one\r\nsame\r\n", "two\nsame\n", hunk, None, "one\nsame\n");
        // Nothing converts it, and the line had a CR of its own.
        let hunk = "@@ -1,2 +1,2 @@\n-one\r\n+two\n same\n";
        check("one\r\nsame\n", "two\nsame\n", hunk, None, "one\r\nsame\n");
    }

    #[test]
    fn a_line_without_an_end_gets_one_when_another_follows() {
        let hunk = format!("@@ -1 +1,2 @@\n-one\n{NO_END_NOTE}+one\n+two\n");
        check("one", "one\ntwo\n", &hunk, None, "one");
        check("one", "one\ntwo\n", &hunk, Some(0), "one\none\ntwo\n");
        check("one", "one\ntwo\n", &hunk, Some(3), "one\n");
        // In a file that is empty now, there is nothing to go by.
        let hunk = "@@ -1,2 +0,0 @@\n-one\n-two\n";
        check("one\r\ntwo\r\n", "", hunk, Some(1), "two\r\n");
        check("one\r\ntwo\r\n", "", hunk, None, "one\r\ntwo\r\n");
    }

    #[test]
    fn a_file_that_is_not_what_the_diff_says_does_not_fit() {
        let diff = diff("@@ -1,2 +1,2 @@\n-one\n+two\n same\n");
        let hunks = hunks(&diff).unwrap();
        let fits = |old: &str, now: &str, only| {
            without(now.as_bytes(), old.as_bytes(), &hunks[0], only).is_some()
        };
        assert!(fits("one\nsame\n", "two\nsame\n", None));
        assert!(!fits("one\nsame\n", "three\nsame\n", None));
        assert!(!fits("one\nsame\n", "two\nother\n", None));
        assert!(!fits("other\nsame\n", "two\nsame\n", None));
        assert!(!fits("one\nsame\n", "two\n", None), "a line is missing");
        assert!(!fits("one\nsame\n", "two\nsame\n", Some(2)), "not a change");
        assert!(!fits("one\nsame\n", "two\nsame\n", Some(9)));
    }

    #[test]
    fn a_file_that_became_a_link_is_not_read_as_one_diff() {
        let two = [diff("@@ -1 +0,0 @@\n-one\n"), diff("@@ -0,0 +1 @@\n+to\n")].concat();
        assert_eq!(hunks(&two), None);
        assert_eq!(hunks(b"diff --cc a\n@@@ -1,1 -1,1 +1,2 @@@\n"), None);
    }
}
