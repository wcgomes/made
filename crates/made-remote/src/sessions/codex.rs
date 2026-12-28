//! Codex: the `threads` table of its state database.
use super::sqlite::{first_text, listable_directory, read_database, text, valid_id};
use super::{FoundSession, FoundSessions, ReadContext, SourceFailure};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// When the latest turn of thread `id`, a valid identifier, began, if the user
/// runs it in a terminal of Made and no other thread began one within
/// `apart`. Codex names the terminal program as the thread's originator.
pub(super) fn turn_in_made(
    context: &ReadContext,
    id: &str,
    apart: Duration,
) -> Result<Option<SystemTime>, SourceFailure> {
    let directory = context.data_directory("CODEX_HOME", ".codex");
    let query = format!(
        "SELECT recency_at_ms FROM threads AS mine
         WHERE id = '{id}' AND thread_source = 'user' AND lower(originator) = 'made'
           AND NOT EXISTS (
             SELECT 1 FROM threads AS other
             WHERE other.id <> mine.id AND other.thread_source = 'user'
               AND abs(other.recency_at_ms - mine.recency_at_ms) <= {apart})",
        apart = apart.as_millis(),
    );
    let found = read_database(context, &directory, "state_5.sqlite", &[&query], |row| {
        row.get::<_, i64>(0)
    })?;
    let began = found.rows.into_iter().next();
    let began = began.and_then(|began| u64::try_from(began).ok());
    Ok(began.and_then(|began| UNIX_EPOCH.checked_add(Duration::from_millis(began))))
}

pub(super) fn read(context: &ReadContext) -> Result<FoundSessions, SourceFailure> {
    let directory = context.data_directory("CODEX_HOME", ".codex");
    // A title can be the whole first prompt; the database itself compares the
    // two, so the prompt is never read. Threads from before `thread_source`
    // have none, and only those of the interactive program are surely the
    // user's. A thread is stored before its first message, also when none
    // follows.
    let query = format!(
        "SELECT id, {name}, {title},
           octet_length(title) = octet_length(first_user_message)
             AND title = first_user_message,
           {preview}, cwd, {branch}, created_at_ms,
           coalesce(nullif(recency_at_ms, 0), updated_at_ms) AS active
         FROM threads
         WHERE archived IS NOT 1 AND source IS NOT 'exec'
           AND (thread_source = 'user' OR (thread_source IS NULL AND source = 'cli'))
           AND (first_user_message IS NOT '' OR coalesce(preview, '') <> '')
           AND {valid_id} AND {listable}
         ORDER BY active DESC",
        name = text("name"),
        title = text("title"),
        preview = text("preview"),
        branch = text("git_branch"),
        valid_id = valid_id("id"),
        listable = listable_directory("cwd"),
    );
    let rows = read_database(context, &directory, "state_5.sqlite", &[&query], |row| {
        let mut title: Option<String> = row.get(2)?;
        let is_prompt = row.get::<_, Option<bool>>(3)?.unwrap_or(false);
        let prompt = if is_prompt { title.take() } else { None };
        Ok(FoundSession {
            id: row.get(0)?,
            title: first_text([row.get(1)?, title]),
            label: first_text([prompt, row.get(4)?]),
            directory: row.get(5)?,
            branch: row.get(6)?,
            created_ms: row.get(7)?,
            updated_ms: row.get(8)?,
        })
    })?;
    Ok(rows.into_found())
}
