//! Grok Build: one `summary.json` per session.
use std::collections::HashSet;
use std::path::Path;

use serde::Deserialize;

use super::sqlite::{data_root, parse_time, read_small, stored_files, FileTally};
use super::{FoundSession, FoundSessions, ReadContext, SourceFailure};

/// Largest summary file read.
const MAX_SUMMARY_BYTES: u64 = 1024 * 1024;

#[derive(Deserialize)]
struct Summary {
    info: Info,
    generated_title: Option<String>,
    session_summary: Option<String>,
    head_branch: Option<String>,
    created_at: Option<String>,
    updated_at: Option<String>,
    last_active_at: Option<String>,
    session_kind: Option<String>,
    num_messages: Option<u64>,
}

impl Summary {
    fn is_subagent(&self) -> bool {
        let kind = self.session_kind.as_deref();
        matches!(kind, Some("subagent" | "subagent_resume"))
    }
}

/// Which of the sessions `ids` are stored as a subagent's.
pub(super) fn subagents(
    context: &ReadContext,
    root: &Path,
    ids: &HashSet<&str>,
) -> Result<HashSet<String>, SourceFailure> {
    let files = stored_files(context, root, "sessions", |session| {
        let id = session.file_name()?.to_str()?;
        let wanted = ids.contains(id);
        wanted.then(|| (id.to_owned(), session.join("summary.json")))
    })?;
    let mut found = HashSet::new();
    for file in files {
        context.check_time()?;
        let content = read_small(root, &file.path, MAX_SUMMARY_BYTES)
            .ok()
            .flatten();
        let summary = content.and_then(|content| serde_json::from_slice::<Summary>(&content).ok());
        if summary.is_some_and(|summary| summary.is_subagent()) {
            found.insert(file.id);
        }
    }
    Ok(found)
}

#[derive(Deserialize)]
struct Info {
    id: String,
    cwd: String,
}

pub(super) fn read(context: &ReadContext) -> Result<FoundSessions, SourceFailure> {
    context.check_time()?;
    let mut found = FoundSessions::default();
    let Some(root) = data_root(&context.data_directory("GROK_HOME", ".grok"))? else {
        return Ok(found);
    };
    let files = stored_files(context, &root, "sessions", |session| {
        let id = session.file_name()?.to_str()?.to_owned();
        Some((id, session.join("summary.json")))
    })?;
    let mut seen = HashSet::new();
    let mut tally = FileTally::default();
    for file in files {
        context.check_time()?;
        let Ok(content) = read_small(&root, &file.path, MAX_SUMMARY_BYTES) else {
            tally.unreadable = true;
            continue;
        };
        let Some(summary) =
            content.and_then(|content| serde_json::from_slice::<Summary>(&content).ok())
        else {
            tally.malformed = true;
            continue;
        };
        tally.recognized = true;
        let time = |text: &Option<String>| text.as_deref().and_then(parse_time);
        if summary.is_subagent()
            || summary.session_kind.as_deref() == Some("headless")
            || summary.num_messages == Some(0)
            // Grok finds a session by its folder's name.
            || summary.info.id != file.id
            || !seen.insert(file.id)
        {
            continue;
        }
        let wanted = found.add(FoundSession {
            id: summary.info.id,
            directory: summary.info.cwd,
            branch: summary.head_branch,
            created_ms: time(&summary.created_at),
            updated_ms: time(&summary.last_active_at)
                .or_else(|| time(&summary.updated_at))
                .unwrap_or(file.modified_ms),
            title: summary.generated_title,
            label: summary.session_summary,
        });
        if !wanted {
            break;
        }
    }
    tally.verdict()?;
    Ok(found)
}
