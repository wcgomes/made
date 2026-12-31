//! Antigravity: the summary table of its conversations, and the small
//! annotation file that tells an archived one.
use std::io;
use std::path::{Path, PathBuf};

use rusqlite::types::{Type, ValueRef};
use rusqlite::Row;
use url::Url;

use super::sqlite::{data_root, parse_time, read_database, read_small, text, valid_id, whole_time};
use super::{FoundSession, FoundSessions, ReadContext, SourceFailure};

/// Largest annotation file, or list of folders, read.
pub(super) const MAX_ANNOTATION_BYTES: u64 = 64 * 1024;
/// The database of the conversations.
pub(super) const DATABASE: &str = "conversation_summaries.db";

/// The folder of the program's data.
pub(super) fn directory(context: &ReadContext) -> PathBuf {
    context.home.join(".gemini").join("antigravity-cli")
}

/// SQL for the columns [`decode`] takes, which come first in a query.
pub(super) fn columns() -> String {
    format!(
        "conversation_id, {title}, {preview},
         coalesce(nullif(workspace_uris, ''), '[]'), last_modified_time",
        title = text("title"),
        preview = text("preview"),
    )
}

/// The program stores with each answer how it began.
pub(super) fn answers(context: &ReadContext, id: &str) -> Result<(u64, bool), SourceFailure> {
    let query = "SELECT (SELECT count(*) FROM executor_metadata),
           instr(data, CAST('jetski_mode_auto' AS BLOB)) > 0
           AND instr(data, CAST('jetski_mode_default' AS BLOB)) = 0
         FROM executor_metadata
         WHERE idx = (SELECT max(idx) FROM executor_metadata)";
    let conversations = directory(context).join("conversations");
    let name = format!("{id}.db");
    let last = |row: &Row| Ok((row.get::<_, u32>(0)?.into(), row.get(1)?));
    let rows = read_database(context, &conversations, &name, &[query], last)?;
    Ok(rows.rows.first().copied().unwrap_or((0, false)))
}

pub(super) fn read(context: &ReadContext) -> Result<FoundSessions, SourceFailure> {
    let directory = directory(context);
    let query = format!(
        "SELECT {columns}
         FROM conversation_summaries
         WHERE coalesce(parent_conversation_id, '') = '' AND killed IS NOT 1
           AND octet_length(workspace_uris) <= {MAX_ANNOTATION_BYTES} AND {valid_id}
         ORDER BY last_modified_time DESC",
        columns = columns(),
        valid_id = valid_id("conversation_id"),
    );
    let rows = read_database(context, &directory, DATABASE, &[&query], decode)?;
    let Some(root) = data_root(&directory)? else {
        return Ok(FoundSessions::default());
    };
    let mut found = FoundSessions {
        more: rows.more,
        ..FoundSessions::default()
    };
    for session in rows.newest_first() {
        context.check_time()?;
        if !archived(&root, &session.id) && !found.add(session) {
            break;
        }
    }
    Ok(found)
}

/// The conversation of a row that starts with [`columns`]. One without a
/// folder has an empty one, which cannot be listed.
pub(super) fn decode(row: &Row) -> rusqlite::Result<FoundSession> {
    let updated_ms = match row.get_ref(4)? {
        ValueRef::Integer(time) => whole_time(time),
        ValueRef::Text(time) => std::str::from_utf8(time).ok().and_then(parse_time),
        _ => None,
    };
    let unknown = |column, name: &str, kind| {
        rusqlite::Error::InvalidColumnType(column, name.to_owned(), kind)
    };
    let uris: String = row.get(3)?;
    let uris: Vec<String> =
        serde_json::from_str(&uris).map_err(|_| unknown(3, "workspace_uris", Type::Text))?;
    Ok(FoundSession {
        id: row.get(0)?,
        title: row.get(1)?,
        label: row.get(2)?,
        directory: first_folder(&uris).unwrap_or_default(),
        branch: None,
        created_ms: None,
        updated_ms: updated_ms
            .ok_or_else(|| unknown(4, "last_modified_time", row.get_ref_unwrap(4).data_type()))?,
    })
}

/// The folder of the first `file:` entry.
fn first_folder(uris: &[String]) -> Option<String> {
    let uri = uris.iter().find(|uri| uri.starts_with("file://"))?;
    let path = Url::parse(uri).ok()?.to_file_path().ok()?;
    path.into_os_string().into_string().ok()
}

/// Whether the user archived conversation `id`. An annotation file that
/// cannot be read counts as archived: the list promises to leave those out.
fn archived(root: &Path, id: &str) -> bool {
    let path = root.join("annotations").join(format!("{id}.pbtxt"));
    match read_small(root, &path, MAX_ANNOTATION_BYTES) {
        Ok(Some(content)) => says_archived(&String::from_utf8_lossy(&content)),
        Ok(None) => true,
        // A broken link is reported as not found too; it says nothing.
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

/// Whether a text-format protobuf message sets `archived` to true. Quoted
/// text and comments are skipped.
fn says_archived(message: &str) -> bool {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut characters = message.chars();
    while let Some(character) = characters.next() {
        if character.is_ascii_alphanumeric() || character == '_' {
            word.push(character);
            continue;
        }
        if !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
        match character {
            '"' | '\'' => {
                while let Some(quoted) = characters.next() {
                    if quoted == '\\' {
                        characters.next();
                    } else if quoted == character {
                        break;
                    }
                }
                words.push(String::new());
            }
            '#' => {
                characters.by_ref().find(|c| *c == '\n');
            }
            _ => {}
        }
    }
    words.push(word);
    words.windows(2).any(|pair| {
        pair[0] == "archived" && matches!(pair[1].as_str(), "true" | "True" | "t" | "1")
    })
}
