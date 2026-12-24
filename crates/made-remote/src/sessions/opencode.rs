//! OpenCode: the session table of its database.
use super::sqlite::{listable_directory, read_database, text, valid_id};
use super::{FoundSession, FoundSessions, ReadContext, SourceFailure};

/// Most steps from a subagent's session to the one the user started.
const MAX_PARENTS: usize = 16;

/// The session that `id`, a valid identifier, belongs to: the first of its
/// parents, or itself. `None` when the store does not hold it.
pub(super) fn root_of(context: &ReadContext, id: &str) -> Result<Option<String>, SourceFailure> {
    let query = |table: &str| {
        format!(
            "WITH RECURSIVE line(id, parent, step) AS (
               SELECT id, parent_id, 0 FROM {table} WHERE id = '{id}'
               UNION ALL
               SELECT {table}.id, {table}.parent_id, step + 1
               FROM {table} JOIN line ON {table}.id = line.parent
               WHERE step < {MAX_PARENTS})
             SELECT id FROM line WHERE {valid_id} ORDER BY step DESC",
            valid_id = valid_id("id"),
        )
    };
    let queries = [query("session_v2"), query("session")];
    let queries = [queries[0].as_str(), queries[1].as_str()];
    let found = read_database(context, &store(context), "opencode.db", &queries, |row| {
        row.get(0)
    })?;
    Ok(found.rows.into_iter().next())
}

fn store(context: &ReadContext) -> std::path::PathBuf {
    context
        .data_directory("XDG_DATA_HOME", ".local/share")
        .join("opencode")
}

pub(super) fn read(context: &ReadContext) -> Result<FoundSessions, SourceFailure> {
    let directory = store(context);
    let query = |table: &str| {
        format!(
            "SELECT id, {title}, directory, time_created, time_updated
         FROM {table}
         WHERE parent_id IS NULL AND time_archived IS NULL AND {valid_id}
           AND {listable}
         ORDER BY time_updated DESC",
            title = text("title"),
            valid_id = valid_id("id"),
            listable = listable_directory("directory"),
        )
    };
    // OpenCode 2 copied `session` to `session_v2` and leaves the old one as it
    // was, so that one counts only in a database without the new one.
    let queries = [query("session_v2"), query("session")];
    let queries = [queries[0].as_str(), queries[1].as_str()];
    let rows = read_database(context, &directory, "opencode.db", &queries, |row| {
        Ok(FoundSession {
            id: row.get(0)?,
            title: row.get(1)?,
            label: None,
            directory: row.get(2)?,
            branch: None,
            created_ms: row.get(3)?,
            updated_ms: row.get(4)?,
        })
    })?;
    Ok(rows.into_found())
}
