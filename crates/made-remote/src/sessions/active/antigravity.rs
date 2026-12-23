//! Antigravity CLI: the marker that the process with a conversation open keeps
//! locked, and the state in the conversation's summary. The marker stays on
//! disk afterwards, so only its lock counts.
use std::collections::HashMap;
use std::{fs, io};

use super::super::antigravity::{columns, decode, directory, DATABASE, MAX_ANNOTATION_BYTES};
use super::super::sqlite::{confined, data_root, open_file, read_database};
use super::super::{valid_session_id, FoundSession, ReadContext, SourceFailure};
use super::{ActiveStatus, FoundActive, Wanted};

pub(super) fn read(
    wanted: Wanted,
    context: &ReadContext,
) -> Result<Vec<FoundActive>, SourceFailure> {
    let open = open_conversations(context)?;
    if open.is_empty() || wanted == Wanted::Ids {
        let found = open.into_iter();
        return Ok(found
            .map(|id| FoundActive::new(id, ActiveStatus::Open))
            .collect());
    }
    let mut summaries = summaries(&open, context)?;
    let found = open.into_iter().map(|id| {
        let Some((summary, status, child)) = summaries.remove(&id) else {
            return FoundActive::new(id, ActiveStatus::Open);
        };
        let status = match status.as_deref() {
            Some("CASCADE_RUN_STATUS_RUNNING") => ActiveStatus::Running,
            Some("CASCADE_RUN_STATUS_IDLE") => ActiveStatus::Idle,
            _ => ActiveStatus::Open,
        };
        FoundActive {
            child,
            title: summary.title,
            label: summary.label,
            directory: Some(summary.directory),
            since_ms: Some(summary.updated_ms),
            ..FoundActive::new(id, status)
        }
    });
    Ok(found.collect())
}

/// The conversations whose marker another process has locked. None where the
/// system cannot tell.
fn open_conversations(context: &ReadContext) -> Result<Vec<String>, SourceFailure> {
    let mut open = Vec::new();
    let Some(root) = data_root(&directory(context))? else {
        return Ok(open);
    };
    let markers = match confined(&root, &root.join("presence")).and_then(fs::read_dir) {
        Ok(markers) => markers,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(open),
        Err(_) => return Err(SourceFailure::Unreadable),
    };
    for marker in markers.flatten() {
        context.check_time()?;
        let name = marker.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".lock"))
            .filter(|id| valid_session_id(id))
        else {
            continue;
        };
        let locked = open_file(&root, &marker.path())
            .and_then(|marker| made_platform::locked_by_another(&marker));
        match locked {
            Ok(true) => open.push(id.to_owned()),
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if error.kind() == io::ErrorKind::Unsupported => return Ok(Vec::new()),
            Err(_) => return Err(SourceFailure::Unreadable),
        }
    }
    Ok(open)
}

/// A conversation's summary, its run status and whether it has a parent.
type Summary = (FoundSession, Option<String>, bool);

fn summaries(
    ids: &[String],
    context: &ReadContext,
) -> Result<HashMap<String, Summary>, SourceFailure> {
    // Valid identifiers have nothing to escape.
    let query = format!(
        "SELECT {columns}, status, coalesce(parent_conversation_id, '') != ''
         FROM conversation_summaries
         WHERE conversation_id IN ('{ids}')
           AND coalesce(octet_length(workspace_uris), 0) <= {MAX_ANNOTATION_BYTES}
         ORDER BY last_modified_time DESC",
        columns = columns(),
        ids = ids.join("','"),
    );
    let rows = read_database(context, &directory(context), DATABASE, &[&query], |row| {
        Ok((decode(row)?, row.get(5)?, row.get(6)?))
    })?;
    let by_id = |summary: Summary| (summary.0.id.clone(), summary);
    Ok(rows.rows.into_iter().map(by_id).collect())
}
