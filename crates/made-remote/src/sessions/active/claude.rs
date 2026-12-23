//! Claude Code: its documented listing of running sessions.
use std::path::Path;

use serde_json::Value;

use super::super::{ReadContext, SourceFailure};
use super::{run, text_of, time_of, ActiveStatus, FoundActive};

/// One entry of the listing.
pub(in crate::sessions) struct Listed {
    session: FoundActive,
    /// Whether a process runs it. A finished one can stay listed.
    pub live: bool,
}

impl Listed {
    pub fn id(&self) -> &str {
        &self.session.id
    }

    /// What names a background session to the program's own commands.
    pub fn short_id(&self) -> Option<&str> {
        self.session.attach.as_deref()
    }
}

/// Everything the program lists; `None` when it refuses, as a version without
/// that listing does.
pub(in crate::sessions) fn listing(
    executable: &Path,
    context: &ReadContext,
) -> Result<Option<Vec<Listed>>, SourceFailure> {
    let Some(printed) = run(executable, &["agents", "--json"], context)? else {
        return Ok(None);
    };
    let entries: Vec<Value> =
        serde_json::from_slice(&printed).map_err(|_| SourceFailure::UnrecognizedFormat)?;
    let found: Vec<_> = entries.iter().filter_map(listed).collect();
    if found.is_empty() && !entries.is_empty() {
        return Err(SourceFailure::UnrecognizedFormat);
    }
    Ok(Some(found))
}

pub(super) fn read(
    executable: &Path,
    context: &ReadContext,
) -> Result<Vec<FoundActive>, SourceFailure> {
    let listed = listing(executable, context)?.unwrap_or_default();
    let live = listed.into_iter().filter(|entry| entry.live);
    Ok(live.map(|entry| entry.session).collect())
}

fn listed(entry: &Value) -> Option<Listed> {
    let kind = entry.get("kind").and_then(Value::as_str);
    // Only a background session has this, and only it can be attached to and
    // stopped.
    let short_id = text_of(entry, "id").filter(|id| kind == Some("background") && is_short_id(id));
    let process = entry.get("pid").and_then(Value::as_u64);
    let live = process
        .and_then(|pid| u32::try_from(pid).ok())
        .is_some_and(|pid| pid != 0 && made_platform::process_parent(pid).is_some());
    let word = |field| entry.get(field).and_then(Value::as_str);
    let session = FoundActive {
        background: short_id.is_some(),
        attach: short_id,
        child: !matches!(kind, Some("interactive" | "background")),
        title: text_of(entry, "name"),
        directory: text_of(entry, "cwd"),
        since_ms: time_of(entry, "startedAt"),
        ..FoundActive::new(
            text_of(entry, "sessionId")?,
            status(word("status"), word("state")),
        )
    };
    Some(Listed { session, live })
}

fn is_short_id(id: &str) -> bool {
    id.len() == 8 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn status(status: Option<&str>, state: Option<&str>) -> ActiveStatus {
    match (status, state) {
        (Some("waiting"), _) | (_, Some("blocked")) => ActiveStatus::Attention,
        (Some("busy"), _) => ActiveStatus::Running,
        (Some("idle"), _) => ActiveStatus::Idle,
        (_, Some("working")) => ActiveStatus::Running,
        _ => ActiveStatus::Open,
    }
}
