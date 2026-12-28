//! A change to a file as lines with their numbers and marks.
//!
//! Nothing of what the agent sent is left out: text that is not a well-formed
//! patch shows as it is, colored by the first character of its lines.

use std::path::Path;
use std::sync::mpsc::{self, Receiver};

use made_chat::Diff;

use super::escape::reveal;
use super::text_block::{Colors, Style, TextBlock};
use crate::diff_view::CellKind;

/// Unchanged lines around a change that is computed here.
const CONTEXT: usize = 3;
/// Lines that may differ for the shortest change to be searched. With more, the
/// old text shows as removed and the new one as added.
const MAX_EDITS: usize = 1000;

pub(super) struct Changed {
    pub(super) block: TextBlock,
    pub(super) added: usize,
    pub(super) removed: usize,
}

struct Builder {
    block: TextBlock,
    added: usize,
    removed: usize,
}

impl Builder {
    fn line(&mut self, kind: CellKind, numbers: [Option<u32>; 2], text: &str) {
        match kind {
            CellKind::Added => self.added += 1,
            CellKind::Removed => self.removed += 1,
            _ => {}
        }
        self.block.push_shown(kind, numbers, reveal(text));
    }
}

/// The lines of `diff`, or `None` when the agent did not say what changed.
pub(super) fn build(diff: &Diff) -> Option<Changed> {
    let mut to = Builder {
        block: TextBlock::new(Style::change()),
        added: 0,
        removed: 0,
    };
    match diff {
        Diff::Patch(text) => patch(text, &mut to),
        Diff::Texts { before, after } => texts(before, after, &mut to),
        Diff::Unknown => return None,
    }
    Some(Changed {
        block: to.block,
        added: to.added,
        removed: to.removed,
    })
}

/// Finds the colors of the code in `block` in this thread.
pub(super) fn color_here(block: &mut TextBlock, path: &Path) {
    if made_explorer::highlight::can_highlight(block.text()) {
        let parts: Vec<_> = block.parts().collect();
        let colors = find_colors(block.text(), &parts, path);
        block.color(colors);
    }
}

/// Finds the colors of the code in `block`, a change to the file `path`, on a
/// thread of its own: the text shows without them until they come. `None` when
/// it stays so.
pub(super) fn color(block: &TextBlock, path: &Path) -> Option<Receiver<Colors>> {
    if !made_explorer::highlight::can_highlight(block.text()) {
        return None;
    }
    let text = block.text().to_owned();
    let parts: Vec<_> = block.parts().collect();
    let path = path.to_path_buf();
    let (sender, colors) = mpsc::channel();
    let wake = crate::wake::ambient();
    std::thread::Builder::new()
        .name("made-chat-colors".to_owned())
        .spawn(move || {
            // The change may be closed already.
            let _ = sender.send(find_colors(&text, &parts, &path));
            wake.wake();
        })
        .ok()?;
    Some(colors)
}

fn find_colors(text: &str, parts: &[(CellKind, std::ops::Range<usize>)], path: &Path) -> Colors {
    let mut colors = Colors::new();
    // The file as it was and as it is are each read by themselves.
    for (now, other) in [(true, CellKind::Removed), (false, CellKind::Added)] {
        let side: Vec<_> = parts
            .iter()
            .filter(|(kind, _)| *kind != other && *kind != CellKind::Hunk)
            .collect();
        let code: Vec<&str> = side.iter().map(|(_, at)| &text[at.clone()]).collect();
        let file = crate::editor_view::shared_highlighter().highlight(path, &code.join("\n"));
        for (line, (kind, at)) in file.lines.iter().zip(&side) {
            // What both have is colored once.
            if *kind == CellKind::Context && !now {
                continue;
            }
            let mut from = at.start;
            for (length, color) in crate::rendered_view::line_colors(line) {
                let end = (from + length as usize).min(at.end);
                if from < end && text.is_char_boundary(from) && text.is_char_boundary(end) {
                    colors.push((from..end, color));
                }
                from = end;
            }
        }
    }
    colors.sort_by_key(|(at, _)| at.start);
    colors
}

/// Lines added and removed, without building anything.
pub(super) fn counts(diff: &Diff) -> Option<(usize, usize)> {
    match diff {
        // Counting is as cheap as reading the text once.
        Diff::Patch(text) => {
            let (mut added, mut removed) = (0, 0);
            for line in text.lines() {
                if line.starts_with('+') && !line.starts_with("+++ ") {
                    added += 1;
                } else if line.starts_with('-') && !line.starts_with("--- ") {
                    removed += 1;
                }
            }
            Some((added, removed))
        }
        Diff::Texts { before, after } if before.is_empty() => Some((after.lines().count(), 0)),
        Diff::Texts { .. } => build(diff).map(|changed| (changed.added, changed.removed)),
        Diff::Unknown => None,
    }
}

fn patch(text: &str, to: &mut Builder) {
    let mut numbers = None;
    let text = text.strip_suffix('\n').unwrap_or(text);
    for line in text.split('\n') {
        if let Some((old, new)) = header(line) {
            numbers = Some((old, new));
            to.line(CellKind::Hunk, [None, None], line);
            continue;
        }
        // Before the first hunk stand the names of the files.
        let named = numbers.is_none() && (line.starts_with("--- ") || line.starts_with("+++ "));
        let (old, new) = numbers.unwrap_or_default();
        let known = |number: u32| numbers.map(|_| number);
        match line.as_bytes().first() {
            _ if named => to.line(CellKind::Hunk, [None, None], line),
            Some(b'+') => {
                to.line(CellKind::Added, [None, known(new)], &line[1..]);
                numbers = numbers.map(|(old, new)| (old, new.saturating_add(1)));
            }
            Some(b'-') => {
                to.line(CellKind::Removed, [known(old), None], &line[1..]);
                numbers = numbers.map(|(old, new)| (old.saturating_add(1), new));
            }
            Some(b' ') => {
                to.line(CellKind::Context, [known(old), known(new)], &line[1..]);
                numbers = numbers.map(|(old, new)| (old.saturating_add(1), new.saturating_add(1)));
            }
            _ => to.line(CellKind::Hunk, [None, None], line),
        }
    }
}

/// The first lines that a hunk is about.
fn header(line: &str) -> Option<(u32, u32)> {
    let (ranges, _) = line.strip_prefix("@@ -")?.split_once(" @@")?;
    let (old, new) = ranges.split_once(" +")?;
    let first = |range: &str| range.split(',').next()?.parse().ok();
    Some((first(old)?, first(new)?))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Edit {
    Keep,
    Remove,
    Add,
}

fn texts(before: &str, after: &str, to: &mut Builder) {
    let split = |text: &str| -> Vec<String> {
        if text.is_empty() {
            return Vec::new();
        }
        let text = text.strip_suffix('\n').unwrap_or(text);
        text.split('\n').map(str::to_owned).collect()
    };
    let (old, new) = (split(before), split(after));
    let edits = edits(&old, &new);
    let near = |index: usize| {
        let from = index.saturating_sub(CONTEXT);
        let end = (index + CONTEXT + 1).min(edits.len());
        edits[from..end].iter().any(|edit| *edit != Edit::Keep)
    };
    let (mut a, mut b) = (0, 0);
    let mut skipped = 0;
    for (index, edit) in edits.iter().enumerate() {
        if *edit == Edit::Keep && !near(index) {
            skipped += 1;
            a += 1;
            b += 1;
            continue;
        }
        if skipped > 0 {
            let lines = if skipped == 1 { "line" } else { "lines" };
            to.line(
                CellKind::Hunk,
                [None, None],
                &format!("{skipped} unchanged {lines}"),
            );
            skipped = 0;
        }
        // The text may be a part of the file, which nothing tells: only a new
        // file has its lines counted for sure.
        let number = |at: usize| before.is_empty().then_some(at as u32 + 1);
        let (number_a, number_b) = (number(a), number(b));
        match edit {
            Edit::Keep => {
                to.line(CellKind::Context, [number_a, number_b], &old[a]);
                a += 1;
                b += 1;
            }
            Edit::Remove => {
                to.line(CellKind::Removed, [number_a, None], &old[a]);
                a += 1;
            }
            Edit::Add => {
                to.line(CellKind::Added, [None, number_b], &new[b]);
                b += 1;
            }
        }
    }
    if before.ends_with('\n') != after.ends_with('\n') && !before.is_empty() && !after.is_empty() {
        let text = if after.ends_with('\n') {
            "Line break added at the end"
        } else {
            "Line break removed from the end"
        };
        to.line(CellKind::Hunk, [None, None], text);
    }
}

/// The shortest way from `old` to `new`, by the algorithm of Myers.
fn edits(old: &[String], new: &[String]) -> Vec<Edit> {
    let same = |(a, b): &(&String, &String)| a == b;
    let head = old.iter().zip(new).take_while(same).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(same)
        .count();
    let (a, b) = (&old[head..old.len() - tail], &new[head..new.len() - tail]);
    let mut all = vec![Edit::Keep; head];
    match shortest(a, b) {
        Some(middle) => all.extend(middle),
        None => {
            all.extend(std::iter::repeat_n(Edit::Remove, a.len()));
            all.extend(std::iter::repeat_n(Edit::Add, b.len()));
        }
    }
    all.extend(std::iter::repeat_n(Edit::Keep, tail));
    all
}

fn shortest(a: &[String], b: &[String]) -> Option<Vec<Edit>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    if n == 0 || m == 0 {
        return None;
    }
    let most = ((n + m) as usize).min(MAX_EDITS);
    let middle = most as isize + 1;
    let mut reach = vec![0_isize; 2 * most + 3];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let from = |reach: &[isize], k: isize, d: isize, base: isize| {
        k == -d || (k != d && reach[(base + k - 1) as usize] < reach[(base + k + 1) as usize])
    };
    let mut found = false;
    'search: for d in 0..=most as isize {
        trace.push(reach[(middle - d - 1) as usize..=(middle + d + 1) as usize].to_vec());
        for k in (-d..=d).step_by(2) {
            let mut x = if from(&reach, k, d, middle) {
                reach[(middle + k + 1) as usize]
            } else {
                reach[(middle + k - 1) as usize] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            reach[(middle + k) as usize] = x;
            if x >= n && y >= m {
                found = true;
                break 'search;
            }
        }
    }
    if !found {
        return None;
    }
    let mut edits = Vec::new();
    let (mut x, mut y) = (n, m);
    for (d, reach) in trace.iter().enumerate().rev() {
        let d = d as isize;
        let base = d + 1;
        let k = x - y;
        let down = from(reach, k, d, base);
        let before_k = if down { k + 1 } else { k - 1 };
        let before_x = reach[(base + before_k) as usize];
        let before_y = before_x - before_k;
        while x > before_x.max(0) && y > before_y.max(0) {
            edits.push(Edit::Keep);
            x -= 1;
            y -= 1;
        }
        if d > 0 {
            edits.push(if down { Edit::Add } else { Edit::Remove });
            (x, y) = (before_x, before_y);
        }
    }
    edits.reverse();
    Some(edits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn the_shortest_change_is_found_and_leads_from_one_text_to_the_other() {
        for (old, new, length) in [
            ("a b c a b b a", "c b a b a c", 5),
            ("a", "b", 2),
            ("a b", "a x b", 1),
            ("x a y b z", "a b", 3),
            ("", "a b", 2),
        ] {
            let (old, new) = (lines(old), lines(new));
            let edits = edits(&old, &new);
            let changed = edits.iter().filter(|edit| **edit != Edit::Keep).count();
            assert_eq!(changed, length);
            let (mut a, mut out) = (0, Vec::new());
            for edit in edits {
                match edit {
                    Edit::Keep => {
                        assert_eq!(old[a], new[out.len()]);
                        out.push(old[a].clone());
                        a += 1;
                    }
                    Edit::Remove => a += 1,
                    Edit::Add => out.push(new[out.len()].clone()),
                }
            }
            assert_eq!((a, out), (old.len(), new));
        }
    }

    #[test]
    fn texts_too_different_still_show_completely() {
        let old: Vec<String> = (0..2000).map(|n| format!("a{n}")).collect();
        let new: Vec<String> = (0..2000).map(|n| format!("b{n}")).collect();
        assert_eq!(edits(&old, &new).len(), 4000);
    }

    #[test]
    fn a_malformed_patch_loses_no_line() {
        let text = "*** Update File: x\n@@\n-old\n+new\nodd line\n";
        let changed = build(&Diff::Patch(text.into())).expect("a change");
        assert_eq!(changed.block.lines(), 5);
        assert_eq!((changed.added, changed.removed), (1, 1));
        for part in ["*** Update File: x", "old", "new", "odd line"] {
            assert!(changed.block.text().contains(part));
        }
    }

    #[test]
    fn unchanged_lines_far_from_a_change_are_counted_instead() {
        let old: String = (0..40).map(|n| format!("line {n}\n")).collect();
        let new = old.replace("line 20\n", "line twenty\n");
        let changed = build(&Diff::Texts {
            before: old.as_str().into(),
            after: new.as_str().into(),
        })
        .expect("a change");
        assert_eq!((changed.added, changed.removed), (1, 1));
        assert!(changed.block.text().starts_with("17 unchanged lines"));
        assert!(changed.block.lines() < 12);
        assert!(!changed.block.has_numbers(), "where it is in the file");
    }
}
