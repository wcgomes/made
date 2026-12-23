//! Antigravity CLI: the summary table of its conversations, and the small
//! annotation file that tells an archived one.
use std::io;
use std::path::Path;

use rusqlite::types::{Type, ValueRef};
use url::Url;

use super::sqlite::{data_root, parse_time, read_database, read_small, text, valid_id};
use super::{FoundSession, FoundSessions, ReadContext, SourceFailure};

/// Largest annotation file read.
const MAX_ANNOTATION_BYTES: u64 = 64 * 1024;
/// Whole numbers from here on are milliseconds, below it seconds.
const FIRST_MILLISECONDS: i64 = 100_000_000_000;

pub(super) fn read(context: &ReadContext) -> Result<FoundSessions, SourceFailure> {
    let directory = context.home.join(".gemini").join("antigravity-cli");
    let query = format!(
        "SELECT conversation_id, {title}, {preview}, workspace_uris, last_modified_time
         FROM conversation_summaries
         WHERE coalesce(parent_conversation_id, '') = '' AND killed IS NOT 1
           AND octet_length(workspace_uris) <= {MAX_ANNOTATION_BYTES} AND {valid_id}
         ORDER BY last_modified_time DESC",
        title = text("title"),
        preview = text("preview"),
        valid_id = valid_id("conversation_id"),
    );
    let name = "conversation_summaries.db";
    let rows = read_database(context, &directory, name, &[&query], |row| {
        let updated_ms = match row.get_ref(4)? {
            ValueRef::Integer(time) if time >= FIRST_MILLISECONDS => Some(time),
            ValueRef::Integer(time) => time.checked_mul(1000),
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
            // One without a folder is left out below.
            directory: first_folder(&uris).unwrap_or_default(),
            branch: None,
            created_ms: None,
            updated_ms: updated_ms.ok_or_else(|| {
                unknown(4, "last_modified_time", row.get_ref_unwrap(4).data_type())
            })?,
        })
    })?;
    let Some(root) = data_root(&directory)? else {
        return Ok(FoundSessions::default());
    };
    let mut found = FoundSessions {
        more: rows.more,
        ..FoundSessions::default()
    };
    for session in rows.sessions {
        context.check_time()?;
        if !archived(&root, &session.id) && !found.add(session) {
            break;
        }
    }
    Ok(found)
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
