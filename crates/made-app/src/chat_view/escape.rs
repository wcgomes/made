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

/// The colors that a program writes in.
#[derive(Default, Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) struct Ink {
    pub(super) text: Option<[u8; 3]>,
    pub(super) ground: Option<[u8; 3]>,
    /// The two change places.
    pub(super) inverse: bool,
}

impl Ink {
    /// Takes the parameters of a sequence that sets how text looks. Only its
    /// colors count.
    fn take(&mut self, parameters: &str) {
        // Others are private to a terminal and set something else.
        if parameters.starts_with(['<', '=', '>', '?']) {
            return;
        }
        let palette = crate::theme::terminal_palette();
        let color = |parts: &[Option<u8>]| match *parts {
            [Some(5), Some(index), ..] => Some(palette.indexed(index)),
            [Some(2), Some(r), Some(g), Some(b), ..] => Some([r, g, b]),
            _ => None,
        };
        let mut codes = parameters.split(';');
        while let Some(code) = codes.next() {
            // A color may be in one parameter, with a color space that may be
            // empty before its three numbers.
            if let Some((code, rest)) = code.split_once(':') {
                let mut parts: Vec<_> = rest.split(':').map(|part| part.parse().ok()).collect();
                if parts.first() == Some(&Some(2)) && parts.len() > 4 {
                    parts.remove(1);
                }
                match code {
                    "38" => self.text = color(&parts).or(self.text),
                    "48" => self.ground = color(&parts).or(self.ground),
                    _ => {}
                }
                continue;
            }
            let code = if code.is_empty() { Ok(0) } else { code.parse() };
            let Ok(code) = code else { continue };
            match code {
                0_u8 => *self = Self::default(),
                7 => self.inverse = true,
                27 => self.inverse = false,
                30..=37 => self.text = Some(palette.indexed(code - 30)),
                39 => self.text = None,
                40..=47 => self.ground = Some(palette.indexed(code - 40)),
                49 => self.ground = None,
                90..=97 => self.text = Some(palette.indexed(code - 90 + 8)),
                100..=107 => self.ground = Some(palette.indexed(code - 100 + 8)),
                // The last is the color of a line under the text.
                38 | 48 | 58 => {
                    let mut parts = vec![codes.next().and_then(|part| part.parse().ok())];
                    let more = match parts[0] {
                        Some(5) => 1,
                        Some(2) => 3,
                        _ => 0,
                    };
                    parts.extend(codes.by_ref().take(more).map(|part| part.parse().ok()));
                    let place = match code {
                        38 => &mut self.text,
                        48 => &mut self.ground,
                        _ => continue,
                    };
                    *place = color(&parts).or(*place);
                }
                _ => {}
            }
        }
    }

    /// The colors in use after `text`, which began in these.
    pub(super) fn after(mut self, text: &str) -> Self {
        let mut rest = text;
        while let Some(at) = rest.find('\u{1b}') {
            let mut chars = rest[at + 1..].chars();
            if let Some(parameters) = skip_sequence(&mut chars) {
                self.take(parameters);
            }
            rest = chars.as_str();
        }
        self
    }
}

/// Program output as it reads, and the parts that have colors, in order.
#[derive(Default)]
pub(super) struct Printed {
    pub(super) text: String,
    pub(super) inks: Vec<(Range<usize>, Ink)>,
}

impl Printed {
    fn push(&mut self, character: char, ink: Ink) {
        let start = self.text.len();
        self.text.push(character);
        if ink == Ink::default() {
            return;
        }
        let end = self.text.len();
        match self.inks.last_mut() {
            Some((range, last)) if range.end == start && *last == ink => range.end = end,
            _ => self.inks.push((start..end, ink)),
        }
    }

    pub(super) fn truncate(&mut self, end: usize) {
        self.text.truncate(end);
        cut(&mut self.inks, end);
    }
}

/// Leaves out what `parts` has after `end`.
pub(super) fn cut<T>(parts: &mut Vec<(Range<usize>, T)>, end: usize) {
    parts.truncate(parts.partition_point(|(range, _)| range.start < end));
    if let Some((range, _)) = parts.last_mut() {
        range.end = range.end.min(end);
    }
}

/// Program output as text: without the sequences that color and move, and with
/// a line that was written over showing what it ended as.
pub(super) fn plain(text: &str) -> String {
    printed(text, Ink::default()).text
}

/// [`plain`] with the colors that the program gave it, from `ink` on.
pub(super) fn printed(text: &str, mut ink: Ink) -> Printed {
    let mut out = Printed::default();
    out.text.reserve(text.len());
    let mut line = 0;
    let mut chars = text.chars();
    while let Some(character) = chars.next() {
        match character {
            '\u{1b}' => {
                if let Some(parameters) = skip_sequence(&mut chars) {
                    ink.take(parameters);
                }
            }
            '\n' => {
                out.push('\n', ink);
                line = out.text.len();
            }
            '\t' => out.push('\t', ink),
            '\r' => {
                // The break of another system, or a line that starts again.
                if chars.clone().next().is_some_and(|next| next != '\n') {
                    out.truncate(line);
                }
            }
            '\u{8}' => {
                if let Some((last, _)) = out.text[line..].char_indices().next_back() {
                    out.truncate(line + last);
                }
            }
            _ if character.is_control()
                || made_remote::sanitize::is_format_control(character)
                || matches!(character, '\u{2028}' | '\u{2029}') => {}
            _ => out.push(character, ink),
        }
    }
    out
}

/// Skips a sequence after its first character. Returns the parameters of one
/// that sets how text looks.
fn skip_sequence<'a>(chars: &mut std::str::Chars<'a>) -> Option<&'a str> {
    match chars.next() {
        Some('[') => {
            let rest = chars.as_str();
            let end = chars.position(|character| matches!(character, '@'..='~'))?;
            // What is before the end may be of several bytes.
            let (at, last) = rest.char_indices().nth(end)?;
            return (last == 'm').then_some(&rest[..at]);
        }
        Some(']' | 'P' | '_' | '^' | 'X') => {
            while let Some(character) = chars.next() {
                match character {
                    '\u{7}' => return None,
                    '\u{1b}' => {
                        chars.next();
                        return None;
                    }
                    '\n' => return None,
                    _ => {}
                }
            }
        }
        Some('(' | ')' | '*' | '+' | '#' | '%') => {
            chars.next();
        }
        _ => {}
    }
    None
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
    fn output_keeps_the_colors_that_it_was_written_in() {
        let palette = crate::theme::terminal_palette();
        let parts = |text: &str| {
            let printed = printed(text, Ink::default());
            let part =
                |(range, ink): &(Range<usize>, Ink)| (printed.text[range.clone()].to_owned(), *ink);
            printed.inks.iter().map(part).collect::<Vec<_>>()
        };
        let text = |color| Ink {
            text: Some(color),
            ..Ink::default()
        };
        assert_eq!(
            parts("a\u{1b}[1;32mok\u{1b}[0m b \u{1b}[91mno\u{1b}[39m c\u{1b}[34md\u{1b}[me"),
            [
                ("ok".to_owned(), text(palette.ansi[2])),
                ("no".to_owned(), text(palette.ansi[9])),
                ("d".to_owned(), text(palette.ansi[4])),
            ]
        );
        for sequence in ["38;2;1;2;3", "38:2:1:2:3", "38:2::1:2:3", "1;38;2;1;2;3;4"] {
            let found = parts(&format!("\u{1b}[{sequence}mx"));
            assert_eq!(found, [("x".to_owned(), text([1, 2, 3]))], "{sequence}");
        }
        let badge = Ink {
            text: Some(palette.ansi[0]),
            ground: Some(palette.indexed(208)),
            inverse: true,
        };
        assert_eq!(
            parts("\u{1b}[30;48;5;208;7m PASS "),
            [(" PASS ".to_owned(), badge)]
        );
        for sequence in ["58;5;34", "4:3;58;2;255;0;0", ">4;0"] {
            let found = parts(&format!("\u{1b}[31m\u{1b}[{sequence}mx"));
            assert_eq!(
                found,
                [("x".to_owned(), text(palette.ansi[1]))],
                "{sequence}"
            );
        }
        // What was written over takes its colors along.
        assert_eq!(parts("\u{1b}[31mlong\u{1b}[0m\rab"), []);
        // Other sequences, and ones that are wrong, color nothing.
        for sequence in [
            "[>4;2m", "[38;5m", "[38;2;1m", "[999m", "[31K", "[é31m", "[31",
        ] {
            assert_eq!(parts(&format!("\u{1b}{sequence}x")), [], "{sequence}");
        }
        let long = "a\u{1b}[31mb\u{1b}[44mc";
        assert_eq!(Ink::default().after(long), parts(long)[1].1);
    }

    #[test]
    fn output_is_read_as_a_terminal_would_end_up() {
        assert_eq!(
            plain("\u{1b}[31mred\u{1b}[0m\r\n10%\r100%\nend"),
            "red\n100%\nend"
        );
        assert_eq!(plain("\u{1b}]0;title\u{7}a\u{202e}b"), "ab");
        assert_eq!(plain("half \u{1b}[3"), "half ");
        assert_eq!(plain("aé\u{8}b"), "ab");
    }

    #[test]
    fn a_line_is_bounded_and_says_that_there_is_more() {
        assert_eq!(one_line("\n  ls -la  \nsecond", 40), "ls -la …");
        assert_eq!(one_line(&"x".repeat(1000), 10).chars().count(), 10);
    }
}
