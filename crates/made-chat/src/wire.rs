//! Reading messages that an agent writes one per line.

use std::io::{self, BufRead};

/// The most bytes of one message from an agent, whatever carries it.
pub const MAX_MESSAGE: usize = 8 * 1024 * 1024;

/// How much of each end of a longer message is kept.
const EDGE: usize = 4 * 1024;

#[derive(Clone, PartialEq, Eq)]
pub enum Message {
    Whole(Vec<u8>),
    /// Longer than [`MAX_MESSAGE`]. Its two ends usually hold the method and
    /// the identifier, so that a connection can still show that something was
    /// too large, and refuse it when it was a request.
    TooLong {
        start: Vec<u8>,
        end: Vec<u8>,
    },
}

impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Whole(bytes) => write!(f, "Whole(<{} bytes>)", bytes.len()),
            Self::TooLong { .. } => f.write_str("TooLong"),
        }
    }
}

/// Takes one message after the other from the output of an agent and never
/// holds more than [`MAX_MESSAGE`] of one.
pub struct MessageReader<R> {
    input: R,
}

impl<R: BufRead> MessageReader<R> {
    pub fn new(input: R) -> Self {
        Self { input }
    }

    /// Waits for the next message. `None` when the agent closed its output;
    /// a message without its end is dropped then.
    pub fn read(&mut self) -> io::Result<Option<Message>> {
        let mut message = Message::Whole(Vec::new());
        loop {
            let chunk = match self.input.fill_buf() {
                Ok(chunk) => chunk,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            if chunk.is_empty() {
                return Ok(None);
            }
            let end = chunk.iter().position(|byte| *byte == b'\n');
            message = message.with(&chunk[..end.unwrap_or(chunk.len())]);
            let used = end.map_or(chunk.len(), |end| end + 1);
            self.input.consume(used);
            let blank = matches!(&message, Message::Whole(bytes) if bytes.trim_ascii().is_empty());
            if end.is_some() && !blank {
                return Ok(Some(message));
            }
        }
    }
}

impl Message {
    fn with(self, more: &[u8]) -> Self {
        match self {
            Self::Whole(mut bytes) if bytes.len() + more.len() <= MAX_MESSAGE => {
                bytes.extend_from_slice(more);
                Self::Whole(bytes)
            }
            Self::Whole(bytes) => {
                let mut start = bytes[..bytes.len().min(EDGE)].to_vec();
                start.extend_from_slice(&more[..more.len().min(EDGE - start.len())]);
                let end = bytes[bytes.len().saturating_sub(EDGE)..].to_vec();
                Self::TooLong { start, end }.with(more)
            }
            Self::TooLong { start, mut end } => {
                end.extend_from_slice(&more[more.len().saturating_sub(EDGE)..]);
                end.drain(..end.len().saturating_sub(EDGE));
                Self::TooLong { start, end }
            }
        }
    }
}
