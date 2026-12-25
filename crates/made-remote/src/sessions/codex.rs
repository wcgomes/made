//! Codex: the `threads` table of its state database.
use super::sqlite::{first_text, listable_directory, read_database, text, valid_id};
use super::{ConversationStart, FoundSession, FoundSessions, ReadContext, SourceFailure};
use std::time::{Duration, UNIX_EPOCH};

/// Where and when the user began thread `id`, a valid identifier, in a terminal
/// of Made. Codex names the terminal program as the thread's originator.
pub(super) fn start_in_made(
    context: &ReadContext,
    id: &str,
) -> Result<Option<ConversationStart>, SourceFailure> {
    let directory = context.data_directory("CODEX_HOME", ".codex");
    let query = format!(
        "SELECT cwd, created_at_ms FROM threads
         WHERE id = '{id}' AND thread_source = 'user' AND lower(originator) = 'made'
           AND {listable}",
        listable = listable_directory("cwd"),
    );
    let found = read_database(context, &directory, "state_5.sqlite", &[&query], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    Ok(found
        .rows
        .into_iter()
        .next()
        .map(|(directory, created)| ConversationStart {
            directory: directory.into(),
            created: UNIX_EPOCH + Duration::from_millis(created.unsigned_abs()),
        }))
}

pub(super) fn read(context: &ReadContext) -> Result<FoundSessions, SourceFailure> {
    let directory = context.data_directory("CODEX_HOME", ".codex");
    // A title can be the whole first prompt; the database itself compares the
    // two, so the prompt is never read. Threads from before `thread_source`
    // have none, and only those of the interactive program are surely the
    // user's.
    let query = format!(
        "SELECT id, {name}, {title},
           octet_length(title) = octet_length(first_user_message)
             AND title = first_user_message,
           {preview}, cwd, {branch}, created_at_ms,
           coalesce(nullif(recency_at_ms, 0), updated_at_ms) AS active
         FROM threads
         WHERE archived IS NOT 1 AND source IS NOT 'exec'
           AND (thread_source = 'user' OR (thread_source IS NULL AND source = 'cli'))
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
