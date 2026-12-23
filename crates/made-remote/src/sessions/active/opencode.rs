//! OpenCode: what its background service runs, asked through its own command.
//! It tells identifiers alone; the stored list has the rest.
use std::path::Path;
use std::thread;

use serde_json::Value;

use super::super::{valid_session_id, ReadContext, SourceFailure};
use super::{run, ActiveStatus, FoundActive, Wanted, MAX_ACTIVE};

/// Most runs of the program at a time.
const MAX_RUNS: usize = 8;

pub(super) fn read(
    executable: &Path,
    wanted: Wanted,
    context: &ReadContext,
) -> Result<Vec<FoundActive>, SourceFailure> {
    // The next question could start a service that is off; this one does not.
    let Some(printed) = run(executable, &["service", "status"], context)? else {
        return Ok(Vec::new());
    };
    match String::from_utf8_lossy(&printed).trim() {
        "stopped" => return Ok(Vec::new()),
        address if address.starts_with("http://") || address.starts_with("https://") => {}
        _ => return Err(SourceFailure::UnrecognizedFormat),
    }
    let Some(answer) = get(executable, "/api/session/active", context)? else {
        return Ok(Vec::new());
    };
    let running = answer
        .get("data")
        .and_then(Value::as_object)
        .ok_or(SourceFailure::UnrecognizedFormat)?;
    let mut found: Vec<_> = running
        .iter()
        .filter(|(id, _)| valid_session_id(id))
        .map(|(id, state)| {
            let status = match state.get("type").and_then(Value::as_str) {
                Some("running") => ActiveStatus::Running,
                _ => ActiveStatus::Open,
            };
            FoundActive::in_service(id.clone(), status)
        })
        .collect();
    if wanted == Wanted::Rows {
        found.truncate(MAX_ACTIVE);
        find_waiting(executable, &mut found, context)?;
    }
    Ok(found)
}

/// Mark the sessions with a permission or a question to answer.
fn find_waiting(
    executable: &Path,
    found: &mut [FoundActive],
    context: &ReadContext,
) -> Result<(), SourceFailure> {
    let share = found.len().div_ceil(MAX_RUNS).max(1);
    thread::scope(|scope| {
        let asking: Vec<_> = found
            .chunks_mut(share)
            .map(|sessions| {
                scope.spawn(move || {
                    for session in sessions {
                        if is_waiting(executable, &session.id, context)? {
                            session.status = ActiveStatus::Attention;
                        }
                    }
                    Ok(())
                })
            })
            .collect();
        asking
            .into_iter()
            .try_for_each(|asked| asked.join().unwrap_or(Err(SourceFailure::Unreadable)))
    })
}

/// Whether something of session `id` is pending. An answer without a list, as
/// for a session that just ended, has nothing pending.
fn is_waiting(executable: &Path, id: &str, context: &ReadContext) -> Result<bool, SourceFailure> {
    for pending in ["permission", "form"] {
        let answer = get(executable, &format!("/api/session/{id}/{pending}"), context)?;
        let list = answer.as_ref().and_then(|answer| answer.get("data"));
        if list
            .and_then(Value::as_array)
            .is_some_and(|list| !list.is_empty())
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The service's answer for `path`; `None` when it refuses.
fn get(
    executable: &Path,
    path: &str,
    context: &ReadContext,
) -> Result<Option<Value>, SourceFailure> {
    run(executable, &["api", "get", path], context)?
        .map(|printed| serde_json::from_slice(&printed))
        .transpose()
        .map_err(|_| SourceFailure::UnrecognizedFormat)
}
