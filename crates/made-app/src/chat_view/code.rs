//! Code in what the user writes: between backticks in a line, or in lines of
//! its own between fences.

use std::ops::{Range, RangeInclusive};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Code {
    /// With its backticks.
    pub(super) whole: Range<usize>,
    pub(super) inner: Range<usize>,
    /// Of a block: the places where a line break belongs to it, and what is
    /// written after the backticks that begin it.
    pub(super) block: Option<(RangeInclusive<usize>, Range<usize>)>,
}

impl Code {
    /// Whether a line break at `at` belongs to it.
    pub(super) fn has_line_at(&self, at: usize) -> bool {
        let block = self.block.as_ref();
        block.is_some_and(|(lines, _)| lines.contains(&at))
    }
}

/// How many backticks `text` begins with.
fn ticks(text: &str) -> usize {
    text.len() - text.trim_start_matches('`').len()
}

/// How many backticks end the block of `fence` backticks in `line`, and where
/// they begin. Code may stand before them.
fn closing(line: &str, fence: usize) -> Option<(usize, usize)> {
    let line = line.trim_end();
    let before = line.trim_end_matches('`');
    let count = line.len() - before.len();
    (count >= fence && !before.contains("```")).then_some((before.len(), count))
}

/// The code in `text`, in order.
pub(super) fn find(text: &str) -> Vec<Code> {
    let mut found = Vec::new();
    if !text.contains('`') {
        return found;
    }
    // The open block without its end, and its backticks.
    let mut block: Option<(Code, usize)> = None;
    // The fewest backticks that end nothing further down.
    let mut endless = usize::MAX;
    let mut at = 0;
    for line in text.split_inclusive('\n') {
        let start = at;
        at += line.len();
        if let Some((mut code, fence)) = block.take() {
            let Some((before, count)) = closing(line, fence) else {
                block = Some((code, fence));
                continue;
            };
            let ends = start + before;
            // The line of the end has no line of code, unless there is some.
            let own = line[..before].trim().is_empty();
            let last = if own { start.saturating_sub(1) } else { ends };
            code.inner.end = last.max(code.inner.start);
            code.whole.end = ends + count;
            if let Some((lines, _)) = &mut code.block {
                *lines = *lines.start()..=ends;
            }
            found.push(code);
            continue;
        }
        in_line(line, start, &mut found);
        let known = found.last().map_or(0, |code| code.whole.end);
        let rest = known.max(start) - start;
        let after = (&text[at..], &mut endless);
        block = opening(&line[rest..], start + rest, rest == 0, after);
    }
    if let Some((mut code, _)) = block {
        code.whole.end = text.len();
        code.inner.end = text.len();
        if let Some((lines, _)) = &mut code.block {
            *lines = *lines.start()..=text.len();
        }
        found.push(code);
    }
    found
}

/// The block that begins in `line`, which stands at `start` and is a `whole` line
/// or what follows other code in one, with `after` below it, where as many
/// backticks as `endless` end nothing. Its end is not known yet.
fn opening(
    line: &str,
    start: usize,
    whole: bool,
    (after, endless): (&str, &mut usize),
) -> Option<(Code, usize)> {
    let begins = line.find("```")?;
    let fence = ticks(&line[begins..]);
    let told = begins + fence;
    let end = line.trim_end_matches(['\r', '\n']).len();
    let about = line[told..end].trim();
    if about.contains('`') {
        return None;
    }
    // Words before it may just speak of backticks.
    let alone = whole && line[..begins].trim().is_empty() || !about.contains(char::is_whitespace);
    if !alone {
        let ends = |line: &str| closing(line, fence).is_some();
        if fence >= *endless || !after.lines().any(ends) {
            *endless = fence.min(*endless);
            return None;
        }
    }
    let inner = start + line.len();
    let code = Code {
        whole: start + begins..inner,
        inner: inner..inner,
        block: Some((start + end..=start + end, start + told..start + end)),
    };
    Some((code, fence))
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
                    block: None,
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
        let Some((_, about)) = &code.block else {
            let start = words.len();
            words.push_str(inner);
            parts.push(start..words.len());
            continue;
        };
        end(&mut words, &mut parts, &mut pieces);
        let about = text[about.clone()].trim();
        let mut lines = inner.trim_end().to_owned();
        // More than the name of a language is code too, or words.
        if lines.trim().is_empty() || about.contains(char::is_whitespace) {
            let line = if lines.is_empty() { "" } else { "\n" };
            lines = format!("{about}{line}{lines}");
        }
        if !lines.trim().is_empty() {
            pieces.push(Piece::Lines(lines));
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
            .map(|code| {
                (
                    &text[code.inner],
                    code.block.is_some(),
                    code.whole.end == text.len(),
                )
            })
            .collect()
    }

    #[test]
    fn code_ends_where_its_backticks_do() {
        assert_eq!(
            shown("run `cargo test` now"),
            [("cargo test", false, false)]
        );
        assert_eq!(
            shown("``a ` b`` and `c`."),
            [("a ` b", false, false), ("c", false, false)]
        );
        for plain in ["no code", "one ` alone", "a `` b", "`over\nlines`"] {
            assert_eq!(shown(plain), [], "{plain}");
        }
    }

    #[test]
    fn a_block_goes_to_its_fence_or_to_the_end() {
        let text = "See\n```rust\nlet a = `1`;\n\n```\nand `b`.";
        assert_eq!(
            shown(text),
            [("let a = `1`;\n", true, false), ("b", false, false)]
        );
        assert_eq!(shown("```\none\ntwo"), [("one\ntwo", true, true)]);
        assert_eq!(shown("```"), [("", true, true)]);
        assert_eq!(shown("```\n```"), [("", true, true)]);
        assert_eq!(shown("```a``` b"), [("a", false, false)]);
        // As they are pasted: words before the start, code before the end.
        assert_eq!(shown("Fix: ```\nab\n```."), [("ab\n```.", true, true)]);
        assert_eq!(shown("Fix: ```\nab\n``` "), [("ab", true, false)]);
        assert_eq!(shown("```\nab```\nc"), [("ab", true, false)]);
        assert_eq!(shown("Fix ```npm ERR! a\nb\n```\nc"), [("b", true, false)]);
        assert_eq!(shown("use ``` to begin"), []);
        assert_eq!(shown("```\na(`b`);```\nc"), [("a(`b`);", true, false)]);
        let twice = "use ``` to begin\n".repeat(2) + "and `x`";
        assert_eq!(shown(&twice), [("x", false, true)]);
        assert_eq!(
            shown("`a` and ```\nb"),
            [("a", false, false), ("b", true, true)]
        );
    }

    #[test]
    fn a_line_break_belongs_to_the_block_around_it() {
        let has = |text: &str, at: usize| find(text).iter().any(|code| code.has_line_at(at));
        assert!(has("```", 3) && has("```\nab", 6) && !has("a\n```", 1));
        let closed = "```\nab\n```";
        // Also right before its end, but not within the backticks.
        assert!(has(closed, 3) && has(closed, 6) && has(closed, 7));
        assert!(!has(closed, closed.len()) && !has("`ab`", 2));
        assert!(!has("```", 2) && !has("```sh", 4) && has("```sh", 5));
        let pasted = "Fix this: ```\nab\n```";
        assert!(has(pasted, 13) && !has(pasted, pasted.len()));
    }

    #[test]
    fn a_message_is_shown_without_its_backticks() {
        let words = |text: &str| Piece::Words(text.to_owned(), Vec::new());
        let lines = |text: &str| Piece::Lines(text.to_owned());
        assert_eq!(
            pieces("Run `a é` twice:\n```sh\nls\n```\n\nthen stop"),
            [
                Piece::Words("Run a é twice:".to_owned(), std::iter::once(4..8).collect()),
                lines("ls"),
                words("then stop"),
            ]
        );
        assert_eq!(pieces("plain"), [words("plain")]);
        assert_eq!(pieces(""), []);
        assert_eq!(pieces("```\n```"), [words("```\n```")]);
    }

    #[test]
    fn no_word_of_a_message_is_lost() {
        for text in [
            "Please look\n```npm ERR! code E404\nmore\n```",
            "Run this\n```cargo test\n```",
            "Run this\n```cargo test --all",
            "Run this\n```cargo",
            "Fix this: ```\nab\n```",
            "a `b` ``` c f\nd\n``` e",
        ] {
            let shown = readable(text);
            for word in text.split(['`', ' ', '\n']).filter(|word| !word.is_empty()) {
                assert!(shown.contains(word), "{word} of {text:?} in {shown:?}");
            }
            assert!(!shown.ends_with('`'), "{shown:?}");
        }
    }
}
