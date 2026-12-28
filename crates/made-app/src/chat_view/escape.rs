//! Untrusted text made safe to look at: visible escapes where the user decides
//! about it, and plain text where it is only read.

use std::ops::Range;
use std::path::Path;

use crate::sanitize::{sanitize_display, sanitize_text};

/// Text with every hidden character written out.
#[derive(Default, Clone, PartialEq, Eq)]
pub(super) struct Shown {
    pub(super) text: String,
    /// Where the escapes are, so that they look different from the same
    /// characters written by hand.
    pub(super) marks: Vec<Range<usize>>,
}

/// Whether `character` shows as nothing, as a space that is none, or changes
/// how its neighbors are read. Line breaks and tabs are laid out instead.
pub(super) fn is_hidden(character: char) -> bool {
    if matches!(character, '\n' | '\t') {
        return false;
    }
    character.is_control()
        || made_remote::sanitize::is_format_control(character)
        || (character.is_whitespace() && character != ' ')
        || matches!(character,
            // Fillers and blanks that are letters or symbols by their class.
            '\u{034F}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}' | '\u{2800}'
            | '\u{3164}' | '\u{FFA0}' | '\u{FFFC}' | '\u{2065}'
            // Variation selectors, tags and what else is ignorable by default.
            | '\u{180B}'..='\u{180F}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}'
            | '\u{FFF0}'..='\u{FFF8}' | '\u{1BCA0}'..='\u{1BCA3}' | '\u{E0000}'..='\u{E0FFF}')
}

/// `text` with each hidden character as a visible escape in its place. Nothing
/// is left out.
pub(super) fn reveal(text: &str) -> Shown {
    let mut shown = Shown {
        text: String::with_capacity(text.len()),
        marks: Vec::new(),
    };
    for character in text.chars() {
        if !is_hidden(character) {
            shown.text.push(character);
            continue;
        }
        let start = shown.text.len();
        if character == '\r' {
            shown.text.push_str("\\r");
        } else {
            shown
                .text
                .push_str(&format!("\\u{{{:02X}}}", u32::from(character)));
        }
        shown.marks.push(start..shown.text.len());
    }
    shown
}

/// Program output as text: without the sequences that color and move, and with
/// a line that was written over showing what it ended as.
pub(super) fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut line = 0;
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\u{1b}' => skip_sequence(&mut chars),
            '\n' => {
                out.push('\n');
                line = out.len();
            }
            '\t' => out.push('\t'),
            '\r' => {
                // The break of another system, or a line that starts again.
                if chars.peek().is_some_and(|next| *next != '\n') {
                    out.truncate(line);
                }
            }
            '\u{8}' => {
                if out.len() > line {
                    out.pop();
                }
            }
            _ if character.is_control()
                || made_remote::sanitize::is_format_control(character)
                || matches!(character, '\u{2028}' | '\u{2029}') => {}
            _ => out.push(character),
        }
    }
    out
}

fn skip_sequence(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match chars.next() {
        Some('[') => {
            for character in chars.by_ref() {
                if matches!(character, '@'..='~') {
                    return;
                }
            }
        }
        Some(']' | 'P' | '_' | '^' | 'X') => {
            while let Some(character) = chars.next() {
                match character {
                    '\u{7}' => return,
                    '\u{1b}' => {
                        chars.next();
                        return;
                    }
                    '\n' => return,
                    _ => {}
                }
            }
        }
        Some('(' | ')' | '*' | '+' | '#' | '%') => {
            chars.next();
        }
        _ => {}
    }
}

/// The first line of `text` that says something, at most `max` characters.
pub(super) fn one_line(text: &str, max: usize) -> String {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let first = lines.next().unwrap_or_default().trim();
    // What does not fit is not worth walking.
    let cut = first
        .char_indices()
        .nth(max + 1)
        .map_or(first.len(), |(at, _)| at);
    let mut line = sanitize_display(&first[..cut], max);
    if lines.next().is_some() && !line.ends_with('…') {
        line.push_str(" …");
    }
    line
}

/// Lines of the user or the agent, without hidden characters.
pub(super) fn readable(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        let line = line.strip_suffix('\r').unwrap_or(line);
        for (index, part) in line.split('\t').enumerate() {
            if index > 0 {
                out.push('\t');
            }
            out.push_str(&sanitize_text(part));
        }
    }
    out
}

/// A path as shown: from `folder` on when it is inside.
pub(super) fn path(path: &Path, folder: &Path) -> String {
    sanitize_text(&whole_path(path, folder))
}

/// [`path`] with its hidden characters, for [`reveal`].
pub(super) fn whole_path(path: &Path, folder: &Path) -> String {
    let inside = path
        .strip_prefix(folder)
        .ok()
        .filter(|rest| !rest.as_os_str().is_empty());
    inside.unwrap_or(path).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_characters_become_escapes_in_their_place() {
        let shown = reveal("rm\u{202e} -rf\u{200b} /\u{1b}[2K\n\tok\r\u{a0}é");
        assert_eq!(
            shown.text,
            "rm\\u{202E} -rf\\u{200B} /\\u{1B}[2K\n\tok\\r\\u{A0}é"
        );
        let marked: Vec<&str> = shown
            .marks
            .iter()
            .map(|mark| &shown.text[mark.clone()])
            .collect();
        assert_eq!(
            marked,
            ["\\u{202E}", "\\u{200B}", "\\u{1B}", "\\r", "\\u{A0}"]
        );
        // The same characters written by hand are no escape.
        assert!(reveal("\\u{202E}").marks.is_empty());
    }

    #[test]
    fn output_is_read_as_a_terminal_would_end_up() {
        assert_eq!(
            plain("\u{1b}[31mred\u{1b}[0m\r\n10%\r100%\nend"),
            "red\n100%\nend"
        );
        assert_eq!(plain("\u{1b}]0;title\u{7}a\u{202e}b"), "ab");
        assert_eq!(plain("half \u{1b}[3"), "half ");
    }

    #[test]
    fn a_line_is_bounded_and_says_that_there_is_more() {
        assert_eq!(one_line("\n  ls -la  \nsecond", 40), "ls -la …");
        assert_eq!(one_line(&"x".repeat(1000), 10).chars().count(), 10);
    }
}
