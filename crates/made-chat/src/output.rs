//! Output of a command or tool with a bound on what is kept.

use std::fmt;

use serde::{de::Error, Deserialize, Deserializer, Serialize};

/// The most output kept for one tool call or background command.
pub const MAX_OUTPUT: usize = 256 * 1024;

const HALF: usize = MAX_OUTPUT / 2;

/// How far the end may outgrow its half before it is cut back, so that a
/// steady stream of small pieces does not move the whole end for each.
const SLACK: usize = HALF / 2;

/// The beginning and the end of an output. What exceeds [`MAX_OUTPUT`] is
/// dropped from the middle, and [`Output::dropped`] says how much.
///
/// The text is as the agent sent it and may hold escape sequences.
#[derive(Clone, Default, PartialEq, Eq, Serialize)]
pub struct Output {
    head: String,
    tail: String,
    /// Bytes removed from between the two. Those the end still holds beyond
    /// its half are not in it.
    cut: usize,
}

impl Output {
    /// The beginning. With nothing dropped, the end follows it directly.
    pub fn head(&self) -> &str {
        &self.head
    }

    /// The end; empty while everything fits into the beginning.
    pub fn tail(&self) -> &str {
        &self.tail[self.hidden()..]
    }

    /// Bytes missing between the beginning and the end.
    pub fn dropped(&self) -> usize {
        self.cut + self.hidden()
    }

    /// Bytes kept.
    pub fn len(&self) -> usize {
        self.head.len() + self.tail().len()
    }

    pub fn is_empty(&self) -> bool {
        self.head.is_empty() && self.tail.is_empty()
    }

    /// Adds `text` at the end. False when some of the output is dropped, so
    /// that what was shown before did not merely grow.
    pub fn push(&mut self, text: &str) -> bool {
        let mut rest = text;
        if self.tail.is_empty() {
            let (fits, more) = rest.split_at(boundary_before(rest, HALF - self.head.len()));
            self.head.push_str(fits);
            rest = more;
        }
        if rest.len() > HALF {
            let start = boundary_after(rest, rest.len() - HALF);
            self.cut += self.tail.len() + start;
            self.tail.clear();
            rest = &rest[start..];
        }
        self.tail.push_str(rest);
        if self.tail.len() > HALF + SLACK {
            let hidden = self.hidden();
            self.tail.drain(..hidden);
            self.cut += hidden;
        }
        self.dropped() == 0
    }

    fn hidden(&self) -> usize {
        boundary_after(&self.tail, self.tail.len().saturating_sub(HALF))
    }
}

/// The limits hold for what another program sent too.
impl<'de> Deserialize<'de> for Output {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Sent {
            head: String,
            tail: String,
            cut: u64,
        }
        let Sent { head, tail, cut } = Sent::deserialize(from)?;
        if head.len() > HALF || tail.len() > HALF + SLACK {
            return Err(D::Error::custom("too much output"));
        }
        let cut = usize::try_from(cut.min(u64::from(u32::MAX))).unwrap_or(0);
        Ok(Self { head, tail, cut })
    }
}

impl From<&str> for Output {
    fn from(text: &str) -> Self {
        let mut output = Self::default();
        output.push(text);
        output
    }
}

impl fmt::Debug for Output {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Output(<{} bytes, {} dropped>)",
            self.len(),
            self.dropped()
        )
    }
}

/// The last character boundary at or before `at`.
fn boundary_before(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

/// The first character boundary at or after `at`.
fn boundary_after(text: &str, at: usize) -> usize {
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at += 1;
    }
    at
}
