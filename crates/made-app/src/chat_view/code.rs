//! Code in what the user writes: between backticks in a line, or in lines of
//! its own between fences.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Code {
    /// With its backticks.
    pub(super) whole: Range<usize>,
    pub(super) inner: Range<usize>,
    /// It has lines of its own.
    pub(super) block: bool,
    /// Its end is not written yet.
    pub(super) open: bool,
}

impl Code {
    /// Whether a line break at `at` belongs to it.
    pub(super) fn has_line_at(&self, at: usize) -> bool {
        let begins = self.inner.start.saturating_sub(1);
        self.block && at >= begins && (self.open || at <= self.inner.end)
    }
}

/// How many backticks `text` begins with.
fn ticks(text: &str) -> usize {
    text.len() - text.trim_start_matches('`').len()
}

/// The code in `text`, in order.
pub(super) fn find(text: &str) -> Vec<Code> {
    let mut found = Vec::new();
    if !text.contains('`') {
        return found;
    }
    // Where the open block begins, where its lines do, and its backticks.
    let mut block: Option<(usize, usize, usize)> = None;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        let words = line.trim();
        let count = ticks(words);
        match block {
            Some((begins, inner, fence)) => {
                if count >= fence && count == words.len() {
                    let end = start.saturating_sub(1).max(inner);
                    let ends = start + line.trim_end().len();
                    found.push(Code {
                        whole: begins..ends,
                        inner: inner..end,
                        block: true,
                        open: false,
                    });
                    block = None;
                }
            }
            None if count >= 3 && !words[count..].contains('`') => {
                block = Some((start, at, count));
            }
            None => in_line(line, start, &mut found),
        }
    }
    if let Some((begins, inner, _)) = block {
        found.push(Code {
            whole: begins..text.len(),
            inner: inner..text.len(),
            block: true,
            open: true,
        });
    }
    found
}

fn in_line(line: &str, start: usize, found: &mut Vec<Code>) {
    let mut at = 0;
    while let Some(next) = line[at..].find('`') {
        let begins = at + next;
        let count = ticks(&line[begins..]);
        let inner = begins + count;
        // As many of them end it.
        let mut look = inner;
        let end = loop {
            let Some(next) = line[look..].find('`') else {
                break None;
            };
            let here = look + next;
            let ends = ticks(&line[here..]);
            if ends == count {
                break Some(here);
            }
            look = here + ends;
        };
        at = match end.filter(|end| !line[inner..*end].trim().is_empty()) {
            Some(end) => {
                found.push(Code {
                    whole: start + begins..start + end + count,
                    inner: start + inner..start + end,
                    block: false,
                    open: false,
                });
                end + count
            }
            None => inner,
        };
    }
}

/// A piece of a message as it is shown once it was sent.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Piece {
    /// Words, and the parts of them that are code.
    Words(String, Vec<Range<usize>>),
    Lines(String),
}

/// `text` without the backticks of its code.
pub(super) fn pieces(text: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut words = String::new();
    let mut parts = Vec::new();
    let mut at = 0;
    let end = |words: &mut String, parts: &mut Vec<_>, pieces: &mut Vec<_>| {
        let shown = words.trim_end().len();
        words.truncate(shown);
        if !words.is_empty() {
            let parts = std::mem::take(parts);
            pieces.push(Piece::Words(std::mem::take(words), parts));
        }
        parts.clear();
    };
    for code in find(text) {
        words.push_str(&text[at..code.whole.start]);
        at = code.whole.end;
        let inner = &text[code.inner.clone()];
        if !code.block {
            let start = words.len();
            words.push_str(inner);
            parts.push(start..words.len());
            continue;
        }
        end(&mut words, &mut parts, &mut pieces);
        let inner = inner.trim_end();
        if !inner.is_empty() {
            pieces.push(Piece::Lines(inner.to_owned()));
        }
        // It has room around it already.
        at += text[at..].len() - text[at..].trim_start_matches('\n').len();
    }
    words.push_str(&text[at..]);
    end(&mut words, &mut parts, &mut pieces);
    if pieces.is_empty() && !text.is_empty() {
        // Only empty code.
        pieces.push(Piece::Words(text.to_owned(), Vec::new()));
    }
    pieces
}

/// `text` as it is read on screen.
pub(super) fn readable(text: &str) -> String {
    let pieces = pieces(text).into_iter().map(|piece| match piece {
        Piece::Words(words, _) => words,
        Piece::Lines(lines) => lines,
    });
    pieces.collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(text: &str) -> Vec<(&str, bool, bool)> {
        let found = find(text).into_iter();
        found
            .map(|code| (&text[code.inner], code.block, code.open))
            .collect()
    }

    #[test]
    fn code_ends_where_its_backticks_do() {
        assert_eq!(
            shown("run `cargo test` now"),
            [("cargo test", false, false)]
        );
        assert_eq!(
            shown("``a ` b`` and `c`"),
            [("a ` b", false, false), ("c", false, false)]
        );
        for plain in [
            "no code",
            "one ` alone",
            "`` ` ``x",
            "a `` b",
            "`over\nlines`",
        ] {
            let expected: &[_] = if plain.starts_with("`` ") {
                &[(" ` ", false, false)]
            } else {
                &[]
            };
            assert_eq!(shown(plain), expected, "{plain}");
        }
    }

    #[test]
    fn a_block_goes_to_its_fence_or_to_the_end() {
        let text = "See\n```rust\nlet a = `1`;\n\n```\nand `b`";
        assert_eq!(
            shown(text),
            [("let a = `1`;\n", true, false), ("b", false, false)]
        );
        assert_eq!(shown("```\none\ntwo"), [("one\ntwo", true, true)]);
        assert_eq!(shown("```"), [("", true, true)]);
        assert_eq!(shown("```\n```"), [("", true, false)]);
        assert_eq!(shown("```a``` b"), [("a", false, false)]);
    }

    #[test]
    fn a_line_break_belongs_to_the_block_around_it() {
        let has = |text: &str, at: usize| find(text).iter().any(|code| code.has_line_at(at));
        assert!(has("```", 3) && has("```\nab", 6) && !has("a\n```", 1));
        let closed = "```\nab\n```";
        assert!(has(closed, 3) && has(closed, 6));
        assert!(!has(closed, closed.len()) && !has("`ab`", 2));
    }

    #[test]
    fn a_message_is_shown_without_its_backticks() {
        assert_eq!(
            pieces("Run `a é` twice:\n```sh\nls\n```\n\nthen stop"),
            [
                Piece::Words("Run a é twice:".to_owned(), std::iter::once(4..8).collect()),
                Piece::Lines("ls".to_owned()),
                Piece::Words("then stop".to_owned(), Vec::new()),
            ]
        );
        assert_eq!(
            pieces("plain"),
            [Piece::Words("plain".to_owned(), Vec::new())]
        );
        assert_eq!(pieces(""), []);
        let empty = "```\n```";
        assert_eq!(pieces(empty), [Piece::Words(empty.to_owned(), Vec::new())]);
    }
}
