//! Metadata shared by the native Codex hook and its spool readers.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use made_hook_common::Chunk;
use serde::{Deserialize, Serialize};

/// Environment variable binding a Codex process to its Made tab.
pub const SPOOL_ENV: &str = "MADE_CODEX_SPOOL";
/// Maximum spool record size, including the line ending.
pub const MAX_RECORD: usize = 4 * 1024;
/// Maximum size of a tab's spool before the hook drops new records.
pub const MAX_SPOOL: u64 = 1024 * 1024;
/// The number of hook-time ancestors stamped into a record.
pub const MAX_PIDS: usize = 32;

/// The status implied by a Codex lifecycle event.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Idle,
    Working,
    Ended,
}

/// A bounded, metadata-only report from the tab's hook.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Record {
    pub session_id: String,
    pub cwd: PathBuf,
    pub state: State,
    /// Hook-time parent chain, nearest first.
    pub pids: Vec<u32>,
}

impl Record {
    fn valid(&self) -> bool {
        !self.session_id.is_empty()
            && self.session_id.len() <= 128
            && self
                .session_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
            && self.cwd.is_absolute()
            && self
                .cwd
                .to_str()
                .is_some_and(|cwd| !cwd.chars().any(char::is_control))
            && !self.pids.is_empty()
            && self.pids.len() <= MAX_PIDS
            && !self.pids.contains(&0)
    }
}

/// Parse and validate one bounded spool record. The newline is optional.
pub fn parse_record(line: &[u8]) -> Option<Record> {
    if line.len() > MAX_RECORD {
        return None;
    }
    let record: Record = serde_json::from_slice(line).ok()?;
    record.valid().then_some(record)
}

#[derive(Deserialize)]
struct HookInput {
    session_id: String,
    cwd: PathBuf,
    hook_event_name: String,
}

/// Read one hook object within the deadline, discarding fields outside the
/// lifecycle metadata. Codex may leave the input open after the object.
pub fn read_record_with(
    mut read_chunk: impl FnMut(Duration) -> Chunk,
    deadline: Duration,
    pids: Vec<u32>,
) -> Option<Record> {
    const MAX_INPUT: usize = 8 * 1024 * 1024;
    let started = Instant::now();
    let mut input = Vec::new();
    let event = loop {
        let wait = deadline.checked_sub(started.elapsed())?;
        match read_chunk(wait) {
            Chunk::Idle => continue,
            Chunk::Eof => return None,
            Chunk::Data(bytes) if MAX_INPUT.saturating_sub(input.len()) >= bytes.len() => {
                input.extend(bytes);
            }
            Chunk::Data(_) => return None,
        }
        if input.iter().rfind(|byte| !byte.is_ascii_whitespace()) != Some(&b'}') {
            continue;
        }
        match serde_json::from_slice::<HookInput>(&input) {
            Ok(event) => break event,
            Err(error) if error.is_eof() => continue,
            Err(_) => return None,
        }
    };
    let state = match event.hook_event_name.as_str() {
        "SessionStart" | "Stop" | "Interrupt" => State::Idle,
        "UserPromptSubmit" => State::Working,
        "SessionEnd" => State::Ended,
        _ => return None,
    };
    let record = Record {
        session_id: event.session_id,
        cwd: event.cwd,
        state,
        pids,
    };
    record.valid().then_some(record)
}
