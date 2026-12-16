//! Links in the terminal grid that the user can open with Cmd+click
//! (Ctrl+click off macOS): an explicit OSC 8 hyperlink of the cell, or an
//! `http`/`https` URL in the text of its line, soft wraps included.
//!
//! Finding a link opens nothing: the URL goes to the pane's confirmation
//! card, which validates it like any other request.

use made_terminal::TerminalSnapshot;

/// A link under a cell: its URL and the cells it covers, as one
/// `(row, first column, last column)` run per viewport row, inclusive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalLink {
    pub url: String,
    pub runs: Vec<(usize, usize, usize)>,
}

/// The link under the viewport cell `(row, col)`. `hyperlink` gives a cell's
/// OSC 8 hyperlink as `(id, uri)`; it wins over a URL in the text.
pub fn link_at(
    snapshot: &TerminalSnapshot,
    row: usize,
    col: usize,
    hyperlink: impl Fn(usize, usize) -> Option<(String, String)>,
) -> Option<TerminalLink> {
    let rows = snapshot.size.rows;
    let cols = snapshot.size.cols;
    if row >= rows || col >= cols {
        return None;
    }
    // The trailing half of a wide character belongs to its leading cell.
    let col = if col > 0 && snapshot.cell(row, col).is_some_and(|cell| cell.wide_spacer) {
        col - 1
    } else {
        col
    };
    if let Some(link) = hyperlink(row, col) {
        return Some(hyperlink_span(
            rows,
            cols,
            row * cols + col,
            link,
            &hyperlink,
        ));
    }
    text_url_at(snapshot, row, col)
}

/// The cells around `at` (a row-major viewport index) that carry the same
/// hyperlink, in reading order.
fn hyperlink_span(
    rows: usize,
    cols: usize,
    at: usize,
    link: (String, String),
    hyperlink: &impl Fn(usize, usize) -> Option<(String, String)>,
) -> TerminalLink {
    let same = |index: usize| hyperlink(index / cols, index % cols).as_ref() == Some(&link);
    let mut first = at;
    while first > 0 && same(first - 1) {
        first -= 1;
    }
    let mut last = at;
    while last + 1 < rows * cols && same(last + 1) {
        last += 1;
    }
    let runs = (first / cols..=last / cols)
        .map(|row| {
            let start = if row == first / cols { first % cols } else { 0 };
            let end = if row == last / cols {
                last % cols
            } else {
                cols - 1
            };
            (row, start, end)
        })
        .collect();
    TerminalLink { url: link.1, runs }
}

/// A character that can be part of a URL found in text. Quotes, angle
/// brackets and the like delimit URLs in prose and are left out. Other
/// characters outside ASCII are kept, so such a URL is refused whole with a
/// notice rather than offered cut short.
fn url_char(ch: char) -> bool {
    if !ch.is_ascii() {
        return !ch.is_whitespace() && !ch.is_control();
    }
    ch.is_ascii_graphic()
        && !matches!(
            ch,
            '<' | '>' | '"' | '\'' | '`' | '{' | '}' | '|' | '\\' | '^'
        )
}

/// The `http`/`https` URL in the text of the logical line of `(row, col)`
/// that covers the cell.
fn text_url_at(snapshot: &TerminalSnapshot, row: usize, col: usize) -> Option<TerminalLink> {
    let rows = snapshot.size.rows;
    let cols = snapshot.size.cols;
    let wraps = |row: usize| {
        snapshot
            .cell(row, cols - 1)
            .is_some_and(|cell| cell.wrapped)
    };
    let mut top = row;
    while top > 0 && wraps(top - 1) {
        top -= 1;
    }
    let mut bottom = row;
    while bottom + 1 < rows && wraps(bottom) {
        bottom += 1;
    }
    // One entry per character: the character and the cells it covers. A cell
    // with combining marks can never be part of a URL.
    let mut chars: Vec<(char, usize, usize, usize)> = Vec::new();
    for line in top..=bottom {
        for at in 0..cols {
            let Some(cell) = snapshot.cell(line, at) else {
                continue;
            };
            if cell.wide_spacer {
                continue;
            }
            let ch = if cell.combining.is_empty() {
                cell.ch
            } else {
                '\0'
            };
            let end = if cell.wide { at + 1 } else { at };
            chars.push((ch, line, at, end.min(cols - 1)));
        }
    }
    let target = chars
        .iter()
        .position(|&(_, line, start, end)| line == row && (start..=end).contains(&col))?;
    let (start, end) = url_bounds(
        &chars.iter().map(|entry| entry.0).collect::<Vec<_>>(),
        target,
    )?;
    let url: String = chars[start..end].iter().map(|entry| entry.0).collect();
    let mut runs: Vec<(usize, usize, usize)> = Vec::new();
    for &(_, line, first, last) in &chars[start..end] {
        match runs.last_mut() {
            Some(run) if run.0 == line => run.2 = last,
            _ => runs.push((line, first, last)),
        }
    }
    Some(TerminalLink { url, runs })
}

/// The bounds `[start, end)` of the URL in `text` that covers `target`.
fn url_bounds(text: &[char], target: usize) -> Option<(usize, usize)> {
    let starts_with = |at: usize, prefix: &str| {
        prefix.len() <= text.len() - at
            && text[at..at + prefix.len()]
                .iter()
                .zip(prefix.chars())
                .all(|(ch, expected)| ch.eq_ignore_ascii_case(&expected))
    };
    let mut at = 0;
    while at <= target {
        let scheme = ["https://", "http://"]
            .into_iter()
            .find(|prefix| starts_with(at, prefix));
        let glued = at > 0 && text[at - 1].is_ascii_alphanumeric();
        let Some(scheme) = scheme.filter(|_| !glued) else {
            at += 1;
            continue;
        };
        let mut end = at + scheme.len();
        while end < text.len() && url_char(text[end]) {
            end += 1;
        }
        end = trim_trailing(text, at + scheme.len(), end);
        if end > at + scheme.len() && (at..end).contains(&target) {
            return Some((at, end));
        }
        at = end.max(at + 1);
    }
    None
}

/// Leave out what ends a sentence after a URL: trailing punctuation and a
/// closing bracket the URL did not open.
fn trim_trailing(text: &[char], body: usize, mut end: usize) -> usize {
    let count = |ch: char, end: usize| text[body..end].iter().filter(|&&c| c == ch).count();
    while end > body {
        let last = text[end - 1];
        let unbalanced = match last {
            ')' => count('(', end) < count(')', end),
            ']' => count('[', end) < count(']', end),
            '.' | ',' | ':' | ';' | '!' | '?' => true,
            _ => false,
        };
        if !unbalanced {
            break;
        }
        end -= 1;
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use made_terminal::{TerminalCore, TerminalSize};

    fn core(rows: usize, cols: usize, bytes: &[u8]) -> TerminalCore {
        let mut core = TerminalCore::with_size(TerminalSize { rows, cols }, 10);
        core.feed(bytes);
        core
    }

    fn at(core: &TerminalCore, row: usize, col: usize) -> Option<TerminalLink> {
        link_at(&core.snapshot(), row, col, |row, col| {
            core.hyperlink_at(row, col)
        })
    }

    #[test]
    fn a_url_in_text_is_found_under_any_of_its_cells() {
        let core = core(3, 60, b"see https://example.com/a?b=1#c, then more");
        let link = at(&core, 0, 4).unwrap();
        assert_eq!(link.url, "https://example.com/a?b=1#c");
        assert_eq!(link.runs, vec![(0, 4, 30)]);
        assert_eq!(at(&core, 0, 30).unwrap().url, link.url);
        assert_eq!(at(&core, 0, 31), None, "the comma is not part of it");
        assert_eq!(at(&core, 0, 2), None);
    }

    #[test]
    fn a_url_soft_wrapped_over_rows_is_one_link() {
        let core = core(4, 10, b"x http://example.com/long/path y");
        let link = at(&core, 2, 1).unwrap();
        assert_eq!(link.url, "http://example.com/long/path");
        assert_eq!(link.runs, vec![(0, 2, 9), (1, 0, 9), (2, 0, 9)]);
        assert_eq!(at(&core, 0, 3).unwrap(), link);
    }

    #[test]
    fn hard_line_breaks_end_a_url() {
        let core = core(3, 40, b"https://example.com/a\r\nb/c");
        assert_eq!(at(&core, 0, 0).unwrap().url, "https://example.com/a");
        assert_eq!(at(&core, 1, 0), None);
    }

    #[test]
    fn delimiters_and_unopened_brackets_are_left_out() {
        let core = core(
            4,
            80,
            b"(see https://en.wikipedia.org/wiki/Rust_(language)) and <https://a.example/x>.\r\n'https://b.example/q'\r\nhttps://c.example/[x]] end",
        );
        assert_eq!(
            at(&core, 0, 6).unwrap().url,
            "https://en.wikipedia.org/wiki/Rust_(language)"
        );
        assert_eq!(at(&core, 0, 60).unwrap().url, "https://a.example/x");
        assert_eq!(at(&core, 1, 3).unwrap().url, "https://b.example/q");
        assert_eq!(at(&core, 2, 3).unwrap().url, "https://c.example/[x]");
    }

    #[test]
    fn a_scheme_glued_to_a_word_or_without_a_body_is_no_link() {
        let core = core(2, 40, b"xhttps://example.com https:// ftp://e.x");
        assert_eq!(at(&core, 0, 3), None);
        assert_eq!(at(&core, 0, 22), None);
        assert_eq!(at(&core, 0, 36), None);
    }

    #[test]
    fn the_url_under_the_cell_is_chosen_among_several() {
        let core = core(2, 60, b"https://a.example https://b.example/x");
        assert_eq!(at(&core, 0, 2).unwrap().url, "https://a.example");
        assert_eq!(at(&core, 0, 20).unwrap().url, "https://b.example/x");
        assert_eq!(at(&core, 0, 17), None);
    }

    #[test]
    fn an_osc8_hyperlink_wins_over_its_text() {
        let core = core(
            4,
            10,
            b"\x1b]8;id=1;https://target.example/\x1b\\click here now\x1b]8;;\x1b\\ https://x.example",
        );
        let link = at(&core, 1, 2).unwrap();
        assert_eq!(link.url, "https://target.example/");
        assert_eq!(link.runs, vec![(0, 0, 9), (1, 0, 3)]);
        assert_eq!(at(&core, 2, 3).unwrap().url, "https://x.example");
    }

    #[test]
    fn a_wide_character_cell_maps_to_its_whole_width() {
        let core = core(2, 40, "日 https://example.com/日本 x".as_bytes());
        assert_eq!(at(&core, 0, 1), None);
        let link = at(&core, 0, 24).unwrap();
        assert_eq!(
            link.url, "https://example.com/日本",
            "kept whole, for the notice"
        );
        assert_eq!(link.runs, vec![(0, 3, 26)]);
        assert_eq!(at(&core, 0, 3).unwrap(), link);
    }
}
