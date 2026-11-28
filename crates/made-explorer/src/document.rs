//! Editable document model that keeps exact text and line-ending facts.
//!
//! A [`Document`] is the text of one file open for editing. It stores the edit
//! text with every line break normalized to a single `\n` and no byte-order
//! mark, because an editor cursor must never land inside a `\r\n` pair. The
//! facts the normalization would otherwise destroy are kept beside it: whether
//! the file began with a byte-order mark, the line ending of every line break
//! the file had, and the predominant ending used for line breaks the user
//! types. [`Document::encode`] puts them back, so opening a file and saving it
//! without edits is byte-identical, and an edit changes only the lines it
//! touches.
//!
//! Tabs, trailing whitespace, a lone `\r` and the presence or absence of a final
//! newline need no extra bookkeeping: they stay in the text as written.
//!
//! The model does no filesystem access. Reading goes through the preview
//! loader and writing through [`crate::save`], both behind the path guard.

use std::collections::HashMap;
use std::fmt;

/// Upper bound on the work (diagonal and line comparisons) the line alignment
/// of one save may spend. A larger rewrite is not aligned: the lines the search
/// had no budget for are paired by position (from the end of their region)
/// instead of by content.
const ALIGNMENT_WORK_BUDGET: usize = 25_000_000;

const BOM: char = '\u{feff}';

/// One line ending as it appears in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineEnding {
    /// `\n`.
    Lf,
    /// `\r\n`.
    CrLf,
}

impl LineEnding {
    /// The characters this ending writes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
        }
    }
}

/// The line endings a file had when it was last read or saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LineEndingStyle {
    /// No line break at all.
    None,
    /// Only `\n`.
    Lf,
    /// Only `\r\n`.
    CrLf,
    /// Both.
    Mixed,
}

/// The exact bytes of one save and the document state they correspond to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedSave {
    text: String,
    /// The bytes to write to the file.
    pub bytes: Vec<u8>,
    separators: Vec<LineEnding>,
}

/// Editable text with the facts needed to write it back exactly.
#[derive(Clone, PartialEq, Eq)]
pub struct Document {
    /// Current edit text: LF-only, no byte-order mark.
    text: String,
    /// Edit text as of the last read or save, to tell whether edits remain.
    baseline: String,
    /// The file began with a byte-order mark.
    bom: bool,
    /// The ending of each line break of the baseline, in order.
    separators: Vec<LineEnding>,
    /// The ending written for a line break the baseline does not account for.
    predominant: LineEnding,
}

impl fmt::Debug for Document {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Document")
            .field("bytes", &self.text.len())
            .field("bom", &self.bom)
            .field("style", &self.line_ending_style())
            .field("modified", &self.is_modified())
            .finish()
    }
}

impl Document {
    /// Builds a document from file text as read, optionally starting with a
    /// byte-order mark.
    #[must_use]
    pub fn parse(content: &str) -> Self {
        let (bom, content) = match content.strip_prefix(BOM) {
            Some(rest) => (true, rest),
            None => (false, content),
        };
        let mut text = String::with_capacity(content.len());
        let mut separators = Vec::new();
        let mut remaining = content;
        while let Some(index) = remaining.find('\n') {
            let (line, rest) = remaining.split_at(index);
            match line.strip_suffix('\r') {
                Some(without_cr) => {
                    text.push_str(without_cr);
                    separators.push(LineEnding::CrLf);
                }
                None => {
                    text.push_str(line);
                    separators.push(LineEnding::Lf);
                }
            }
            text.push('\n');
            remaining = &rest[1..];
        }
        text.push_str(remaining);
        let predominant = predominant_ending(&separators);
        Self {
            baseline: text.clone(),
            text,
            bom,
            separators,
            predominant,
        }
    }

    /// The current edit text: line breaks are `\n` and there is no byte-order
    /// mark.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Mutable edit text for an editor widget.
    pub fn text_mut(&mut self) -> &mut String {
        &mut self.text
    }

    /// Replaces the edit text.
    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
    }

    /// Whether the edit text differs from the text last read or saved.
    #[must_use]
    pub fn is_modified(&self) -> bool {
        self.text != self.baseline
    }

    /// Whether the file began with a byte-order mark.
    #[must_use]
    pub const fn has_bom(&self) -> bool {
        self.bom
    }

    /// Whether the current text ends with a line break.
    #[must_use]
    pub fn has_final_newline(&self) -> bool {
        self.text.ends_with('\n')
    }

    /// The line endings the file had when it was last read or saved.
    #[must_use]
    pub fn line_ending_style(&self) -> LineEndingStyle {
        let lf = self.separators.contains(&LineEnding::Lf);
        let crlf = self.separators.contains(&LineEnding::CrLf);
        match (lf, crlf) {
            (false, false) => LineEndingStyle::None,
            (true, false) => LineEndingStyle::Lf,
            (false, true) => LineEndingStyle::CrLf,
            (true, true) => LineEndingStyle::Mixed,
        }
    }

    /// The ending a typed line break is written with: the file's predominant
    /// ending, `\n` when the file has none or the two are tied.
    #[must_use]
    pub const fn typed_line_ending(&self) -> LineEnding {
        self.predominant
    }

    /// The exact file text for the current edit text.
    ///
    /// Lines the edit left alone keep their original ending; every other line
    /// break is written with [`Document::typed_line_ending`].
    #[must_use]
    pub fn encode(&self) -> String {
        let (encoded, _) = self.encode_with_separators();
        encoded
    }

    /// The exact file bytes for the current edit text.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.encode().into_bytes()
    }

    /// Records that the current text was written: it becomes the baseline and
    /// the line endings it was written with become the file's.
    pub fn mark_saved(&mut self) {
        let prepared = self.prepare_save();
        self.apply_saved(prepared);
    }

    /// Captures what a save of the current text writes, so the document can be
    /// saved off the editing thread and the user can keep typing meanwhile.
    ///
    /// Pass the result to [`Document::apply_saved`] once the bytes are on disk.
    #[must_use]
    pub fn prepare_save(&self) -> PreparedSave {
        let (encoded, separators) = self.encode_with_separators();
        PreparedSave {
            text: self.text.clone(),
            bytes: encoded.into_bytes(),
            separators,
        }
    }

    /// Makes a [`PreparedSave`] that reached the disk the document's baseline.
    ///
    /// Text typed after [`Document::prepare_save`] stays an unsaved edit.
    pub fn apply_saved(&mut self, saved: PreparedSave) {
        self.predominant = predominant_ending(&saved.separators);
        self.separators = saved.separators;
        self.baseline = saved.text;
    }

    /// Drops the edits and returns to the text last read or saved.
    pub fn discard_edits(&mut self) {
        self.text.clone_from(&self.baseline);
    }

    fn encode_with_separators(&self) -> (String, Vec<LineEnding>) {
        let old_lines: Vec<&str> = self.baseline.split('\n').collect();
        let new_lines: Vec<&str> = self.text.split('\n').collect();
        let separators =
            assign_separators(&old_lines, &self.separators, &new_lines, self.predominant);
        let mut encoded = String::with_capacity(self.text.len() + separators.len() + 3);
        if self.bom {
            encoded.push(BOM);
        }
        for (index, line) in new_lines.iter().enumerate() {
            encoded.push_str(line);
            if let Some(ending) = separators.get(index) {
                encoded.push_str(ending.as_str());
            }
        }
        (encoded, separators)
    }
}

fn predominant_ending(separators: &[LineEnding]) -> LineEnding {
    let crlf = separators
        .iter()
        .filter(|ending| **ending == LineEnding::CrLf)
        .count();
    if crlf > separators.len() - crlf {
        LineEnding::CrLf
    } else {
        LineEnding::Lf
    }
}

/// Picks the ending of every line break of `new_lines` (one fewer than the
/// lines).
///
/// A line that is unchanged keeps the ending its original counterpart had. The
/// unchanged lines are found by a minimal line diff (see [`Aligner`]), which
/// needs memory linear in the file whatever the size of the edit. Between two
/// unchanged lines, the changed lines are paired from the end: an ending
/// belongs to the end of its line, so a line that was edited keeps its ending,
/// a line split in two leaves the original ending on the second half, and two
/// lines joined keep the second one's. A region the diff gave up on after
/// spending [`ALIGNMENT_WORK_BUDGET`] is one such range: its lines are paired
/// the same way, which is exact when it has as many lines as it had. Every line
/// break left without a counterpart takes `fallback`.
fn assign_separators(
    old_lines: &[&str],
    old_separators: &[LineEnding],
    new_lines: &[&str],
    fallback: LineEnding,
) -> Vec<LineEnding> {
    let mut ids: HashMap<&str, u32> = HashMap::new();
    let old_ids = intern(&mut ids, old_lines);
    let new_ids = intern(&mut ids, new_lines);

    let mut aligner = Aligner {
        old: &old_ids,
        new: &new_ids,
        work_left: ALIGNMENT_WORK_BUDGET,
        anchors: Vec::new(),
    };
    aligner.align(0..old_ids.len(), 0..new_ids.len());
    let anchors = aligner.anchors;

    let mut result = vec![fallback; new_lines.len().saturating_sub(1)];
    let mut copy = |old: usize, new: usize| {
        if let (Some(ending), Some(slot)) = (old_separators.get(old), result.get_mut(new)) {
            *slot = *ending;
        }
    };
    let mut next_old = 0;
    let mut next_new = 0;
    for &(old, new) in &anchors {
        pair_from_the_end(next_old..old, next_new..new, &mut copy);
        copy(old, new);
        next_old = old + 1;
        next_new = new + 1;
    }
    pair_from_the_end(
        next_old..old_lines.len(),
        next_new..new_lines.len(),
        &mut copy,
    );
    result
}

/// Numbers the distinct lines so the diff compares integers.
fn intern<'a>(ids: &mut HashMap<&'a str, u32>, lines: &[&'a str]) -> Vec<u32> {
    lines
        .iter()
        .map(|line| {
            let next = u32::try_from(ids.len()).unwrap_or(u32::MAX);
            *ids.entry(line).or_insert(next)
        })
        .collect()
}

/// Pairs the last lines of two changed ranges, then the ones before them, until
/// one range runs out.
fn pair_from_the_end(
    old: std::ops::Range<usize>,
    new: std::ops::Range<usize>,
    copy: &mut dyn FnMut(usize, usize),
) {
    for back in 1..=old.len().min(new.len()) {
        copy(old.end - back, new.end - back);
    }
}

/// A minimal line diff in memory linear in the file: common head and tail are
/// trimmed, and what lies between is split at the middle snake of Myers'
/// shortest-edit-script search, recursively. The time is proportional to the
/// size of the file times the size of the edit, so a handful of edits in a
/// large file is cheap and only a large rewrite can reach the work budget.
struct Aligner<'a> {
    old: &'a [u32],
    new: &'a [u32],
    work_left: usize,
    /// Lines found unchanged, `(index in old, index in new)`, in order.
    anchors: Vec<(usize, usize)>,
}

/// What a search for the middle snake of two line ranges found.
enum Middle {
    /// Both ranges split at these offsets.
    Split(usize, usize),
    /// The ranges have nothing in common, or the work budget ran out first:
    /// they hold no anchors.
    NoAnchors,
}

impl Aligner<'_> {
    fn align(&mut self, old: std::ops::Range<usize>, new: std::ops::Range<usize>) {
        let head = (0..old.len().min(new.len()))
            .take_while(|&offset| self.old[old.start + offset] == self.new[new.start + offset])
            .count();
        self.anchors
            .extend((0..head).map(|offset| (old.start + offset, new.start + offset)));
        let (old_start, new_start) = (old.start + head, new.start + head);
        let shortest = (old.end - old_start).min(new.end - new_start);
        let tail = (0..shortest)
            .take_while(|&back| self.old[old.end - 1 - back] == self.new[new.end - 1 - back])
            .count();
        let (old_end, new_end) = (old.end - tail, new.end - tail);

        if old_start < old_end && new_start < new_end {
            if let Middle::Split(x, y) = self.middle_snake(old_start..old_end, new_start..new_end) {
                let (split_old, split_new) = (old_start + x, new_start + y);
                // A split that makes no progress would recurse forever.
                if (x, y) != (0, 0) && (split_old, split_new) != (old_end, new_end) {
                    self.align(old_start..split_old, new_start..split_new);
                    self.align(split_old..old_end, split_new..new_end);
                }
            }
        }
        self.anchors.extend(
            (0..tail)
                .rev()
                .map(|back| (old.end - 1 - back, new.end - 1 - back)),
        );
    }

    /// Bidirectional search for the point where a forward and a reverse
    /// shortest-edit path meet.
    fn middle_snake(
        &mut self,
        old_range: std::ops::Range<usize>,
        new_range: std::ops::Range<usize>,
    ) -> Middle {
        if self.work_left == 0 {
            return Middle::NoAnchors;
        }
        let a = &self.old[old_range];
        let b = &self.new[new_range];
        let n = a.len() as isize;
        let m = b.len() as isize;
        let max_d = (n + m + 1) / 2;
        let offset = max_d;
        let size = (2 * max_d + 2) as usize;
        let mut forward = vec![-1_isize; size];
        let mut reverse = vec![-1_isize; size];
        forward[(offset + 1) as usize] = 0;
        reverse[(offset + 1) as usize] = 0;
        let delta = n - m;
        let front = delta % 2 != 0;
        let (mut k1_start, mut k1_end, mut k2_start, mut k2_end) = (0, 0, 0, 0);
        let mut spent = 0_usize;

        for d in 0..max_d {
            let mut k1 = -d + k1_start;
            while k1 <= d - k1_end {
                let at = (offset + k1) as usize;
                let mut x1 = if k1 == -d || (k1 != d && forward[at - 1] < forward[at + 1]) {
                    forward[at + 1]
                } else {
                    forward[at - 1] + 1
                };
                let mut y1 = x1 - k1;
                while x1 < n && y1 < m && a[x1 as usize] == b[y1 as usize] {
                    x1 += 1;
                    y1 += 1;
                    spent += 1;
                }
                spent += 1;
                forward[at] = x1;
                if x1 > n {
                    k1_end += 2;
                } else if y1 > m {
                    k1_start += 2;
                } else if front {
                    let other = offset + delta - k1;
                    if (0..size as isize).contains(&other) && reverse[other as usize] != -1 {
                        let x2 = n - reverse[other as usize];
                        if x1 >= x2 {
                            self.work_left = self.work_left.saturating_sub(spent);
                            return Middle::Split(x1 as usize, y1 as usize);
                        }
                    }
                }
                k1 += 2;
            }
            let mut k2 = -d + k2_start;
            while k2 <= d - k2_end {
                let at = (offset + k2) as usize;
                let mut x2 = if k2 == -d || (k2 != d && reverse[at - 1] < reverse[at + 1]) {
                    reverse[at + 1]
                } else {
                    reverse[at - 1] + 1
                };
                let mut y2 = x2 - k2;
                while x2 < n && y2 < m && a[(n - x2 - 1) as usize] == b[(m - y2 - 1) as usize] {
                    x2 += 1;
                    y2 += 1;
                    spent += 1;
                }
                spent += 1;
                reverse[at] = x2;
                if x2 > n {
                    k2_end += 2;
                } else if y2 > m {
                    k2_start += 2;
                } else if !front {
                    let other = offset + delta - k2;
                    if (0..size as isize).contains(&other) && forward[other as usize] != -1 {
                        let x1 = forward[other as usize];
                        let y1 = x1 - (other - offset);
                        if x1 >= n - x2 {
                            self.work_left = self.work_left.saturating_sub(spent);
                            return Middle::Split(x1 as usize, y1 as usize);
                        }
                    }
                }
                k2 += 2;
            }
            if spent >= self.work_left {
                self.work_left = 0;
                return Middle::NoAnchors;
            }
        }
        self.work_left = self.work_left.saturating_sub(spent);
        Middle::NoAnchors
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Length of the longest common subsequence, by the textbook table.
    fn lcs_length(old: &[u32], new: &[u32]) -> usize {
        let mut table = vec![vec![0_usize; new.len() + 1]; old.len() + 1];
        for i in (0..old.len()).rev() {
            for j in (0..new.len()).rev() {
                table[i][j] = if old[i] == new[j] {
                    table[i + 1][j + 1] + 1
                } else {
                    table[i + 1][j].max(table[i][j + 1])
                };
            }
        }
        table[0][0]
    }

    #[test]
    fn the_aligner_finds_a_longest_common_subsequence() {
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        let mut next = move |bound: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % bound
        };
        for _ in 0..3000 {
            let alphabet = 1 + next(6) as u32;
            let old: Vec<u32> = (0..next(14))
                .map(|_| next(u64::from(alphabet)) as u32)
                .collect();
            let new: Vec<u32> = (0..next(14))
                .map(|_| next(u64::from(alphabet)) as u32)
                .collect();
            let mut aligner = Aligner {
                old: &old,
                new: &new,
                work_left: ALIGNMENT_WORK_BUDGET,
                anchors: Vec::new(),
            };
            aligner.align(0..old.len(), 0..new.len());
            assert!(
                aligner
                    .anchors
                    .windows(2)
                    .all(|pair| pair[0].0 < pair[1].0 && pair[0].1 < pair[1].1),
                "anchors keep their order: {old:?} {new:?} {:?}",
                aligner.anchors
            );
            assert!(aligner.anchors.iter().all(|&(o, n)| old[o] == new[n]));
            assert_eq!(
                aligner.anchors.len(),
                lcs_length(&old, &new),
                "{old:?} {new:?} {:?}",
                aligner.anchors
            );
        }
    }
}
