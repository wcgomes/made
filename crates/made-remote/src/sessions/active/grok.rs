//! Grok Build: its own list of open sessions, with the status that the
//! grok-made plugin reported.
use std::collections::HashSet;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use super::super::grok::subagents;
use super::super::sqlite::{data_root, open_file, parse_time, read_small};
use super::super::{ReadContext, SourceFailure};
use super::{ActiveStatus, FoundActive};
use crate::grok::{parse_inventory, reported_activities, GrokFiles};
use crate::protocol::GrokActivity;

/// Largest list of open sessions read.
const MAX_LIST_BYTES: u64 = 1024 * 1024;
/// Part of the plugin's log read from its end.
const LOG_TAIL_BYTES: u64 = 256 * 1024;

pub(super) fn read(context: &ReadContext) -> Result<Vec<FoundActive>, SourceFailure> {
    let Some(home) = data_root(&context.data_directory("GROK_HOME", ".grok"))? else {
        return Ok(Vec::new());
    };
    let files = GrokFiles { home };
    let list = match read_small(&files.home, &files.sessions_file(), MAX_LIST_BYTES) {
        Ok(Some(list)) => list,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        _ => return Err(SourceFailure::Unreadable),
    };
    let list = String::from_utf8_lossy(&list);
    let records = parse_inventory(&list);
    // A list with fields of which none is understood.
    if records.is_empty() && list.contains('"') {
        return Err(SourceFailure::UnrecognizedFormat);
    }
    // Without the plugin there is no log, and no status.
    let log = read_tail(&files.home, &files.status_log()).unwrap_or_default();
    let reported = reported_activities(&log);
    let mut found = Vec::new();
    for record in records {
        context.check_time()?;
        if record.pid == 0 || made_platform::process_parent(record.pid).is_none() {
            continue;
        }
        let status = match reported.get(&(record.session_id.clone(), record.pid)) {
            // The process goes on without that session.
            Some(None) => continue,
            Some(Some(GrokActivity::Working)) => ActiveStatus::Running,
            Some(Some(GrokActivity::Attention | GrokActivity::Error)) => ActiveStatus::Attention,
            Some(Some(GrokActivity::Idle)) => ActiveStatus::Idle,
            None => ActiveStatus::Open,
        };
        found.push(FoundActive {
            directory: Some(record.cwd),
            since_ms: parse_time(&record.opened_at),
            ..FoundActive::new(record.session_id, status)
        });
    }
    // The list does not say which sessions are subagents'; the store does.
    let ids: HashSet<&str> = found.iter().map(|session| session.id.as_str()).collect();
    if !ids.is_empty() {
        let subagents = subagents(context, &files.home, &ids)?;
        for session in &mut found {
            session.child = subagents.contains(&session.id);
        }
    }
    Ok(found)
}

/// The end of the log. Its first line may be cut, and is skipped as damaged.
fn read_tail(root: &Path, path: &Path) -> io::Result<Vec<u8>> {
    let mut log = open_file(root, path)?;
    let start = log.metadata()?.len().saturating_sub(LOG_TAIL_BYTES);
    log.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    log.take(LOG_TAIL_BYTES).read_to_end(&mut tail)?;
    if start > 0 {
        let line = tail.iter().position(|byte| *byte == b'\n');
        tail.drain(..line.map_or(tail.len(), |end| end + 1));
    }
    Ok(tail)
}
