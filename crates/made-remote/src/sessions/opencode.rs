//! OpenCode: the `session` table of its database.
use super::sqlite::{listable_directory, read_database, text, valid_id};
use super::{FoundSession, FoundSessions, ReadContext, SourceFailure};

pub(super) fn read(context: &ReadContext) -> Result<FoundSessions, SourceFailure> {
    let directory = context
        .data_directory("XDG_DATA_HOME", ".local/share")
        .join("opencode");
    let query = format!(
        "SELECT id, {title}, directory, time_created, time_updated
         FROM session
         WHERE parent_id IS NULL AND time_archived IS NULL AND {valid_id}
           AND {listable}
         ORDER BY time_updated DESC",
        title = text("title"),
        valid_id = valid_id("id"),
        listable = listable_directory("directory"),
    );
    let rows = read_database(context, &directory, "opencode.db", &query, |row| {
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
