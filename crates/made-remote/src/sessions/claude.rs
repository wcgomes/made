//! Claude Code: one conversation file per session, read only at its ends.
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use serde::Deserialize;

use super::sqlite::{
    confined, data_root, open_file, parse_time, read_small, stored_files, FileTally, StoredFile,
};
use super::{
    Conversation as ChatConversation, FoundSession, FoundSessions, ReadContext, SessionDeletion,
    SessionProgram, SourceFailure,
};

/// Part of a conversation file read from its start.
const HEAD_BYTES: u64 = 1024 * 1024;
/// Part of a conversation file read from its end.
const TAIL_BYTES: u64 = 128 * 1024;
/// Largest archived marker read.
const MAX_MARKER_BYTES: u64 = 64 * 1024;

/// Starts of user messages that the program wrote, not the user.
const PROGRAM_TEXT: [&str; 12] = [
    "<command-name>",
    "<command-message>",
    "<command-args>",
    "<local-command-",
    "<bash-input>",
    "<bash-stdout>",
    "<bash-stderr>",
    "<ide_opened_file>",
    "<ide_selection>",
    "<system-reminder>",
    "<task-notification>",
    "[Request interrupted by user",
];

/// The metadata of one line. Its message is not taken.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    #[serde(rename = "type")]
    kind: String,
    cwd: Option<String>,
    git_branch: Option<String>,
    timestamp: Option<String>,
    entrypoint: Option<String>,
    is_sidechain: Option<bool>,
    is_meta: Option<bool>,
    is_compact_summary: Option<bool>,
    custom_title: Option<String>,
    ai_title: Option<String>,
    relocated_cwd: Option<String>,
}

impl Line {
    fn is_message(&self) -> bool {
        self.kind == "user" || self.kind == "assistant"
    }

    /// A user message that neither the program nor a subagent wrote.
    fn is_from_user(&self) -> bool {
        self.kind == "user"
            && self.is_meta != Some(true)
            && self.is_compact_summary != Some(true)
            && self.is_sidechain != Some(true)
    }

    fn time(&self) -> Option<i64> {
        self.timestamp.as_deref().and_then(parse_time)
    }
}

/// The text of a user message, parsed only while the label is looked for.
#[derive(Deserialize)]
struct Prompt {
    message: PromptMessage,
}

#[derive(Deserialize)]
struct PromptMessage {
    content: PromptContent,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PromptContent {
    Text(String),
    Blocks(Vec<PromptBlock>),
}

#[derive(Deserialize)]
struct PromptBlock {
    #[serde(rename = "type")]
    kind: String,
    text: Option<String>,
}

/// What the lines read so far say, the newest value of each.
#[derive(Default)]
struct Metadata {
    custom_title: Option<String>,
    ai_title: Option<String>,
    relocated: Option<String>,
    branch: Option<String>,
    /// Folder of the first message that has one.
    first_cwd: Option<String>,
    first_message_ms: Option<i64>,
    newest_message_ms: Option<i64>,
    newest_user_ms: Option<i64>,
    label: Option<String>,
    entrypoint: Option<String>,
    has_message: bool,
    sidechain: bool,
    has_line: bool,
}

impl Metadata {
    fn take(&mut self, line: Line) {
        self.has_line = true;
        if line.is_message() {
            let time = line.time();
            if !self.has_message {
                self.has_message = true;
                self.sidechain = line.is_sidechain == Some(true);
                self.first_message_ms = time;
            }
            self.newest_message_ms = self.newest_message_ms.max(time);
            if line.is_from_user() {
                self.newest_user_ms = self.newest_user_ms.max(time);
            }
            self.first_cwd = self.first_cwd.take().or(line.cwd);
            self.entrypoint = self.entrypoint.take().or(line.entrypoint);
            self.branch = line.git_branch.or(self.branch.take());
        }
        self.custom_title = line.custom_title.or(self.custom_title.take());
        self.ai_title = line.ai_title.or(self.ai_title.take());
        self.relocated = line.relocated_cwd.or(self.relocated.take());
    }

    /// Whether the session is one no user resumes from this list. One begun
    /// in Made's chat has the entrypoint of a run without an interface.
    fn left_out(&self, in_chat: bool) -> bool {
        self.sidechain
            || !in_chat
                && self
                    .entrypoint
                    .as_deref()
                    .is_some_and(|entrypoint| entrypoint.starts_with("sdk-"))
    }
}

enum Conversation {
    Listed(FoundSession),
    LeftOut,
    /// No message in the parts read.
    Empty,
    Malformed,
}

pub(super) fn read(
    context: &ReadContext,
    chats: &HashSet<ChatConversation>,
) -> Result<FoundSessions, SourceFailure> {
    context.check_time()?;
    let mut found = FoundSessions::default();
    let Some(root) = data_root(&context.data_directory("CLAUDE_CONFIG_DIR", ".claude"))? else {
        return Ok(found);
    };
    let files = stored_files(context, &root, "projects", |path| {
        let id = path.file_name()?.to_str()?.strip_suffix(".jsonl")?;
        Some((id.to_owned(), path))
    })?;
    let mut seen = HashSet::new();
    let mut tally = FileTally::default();
    for file in files {
        context.check_time()?;
        if seen.contains(&file.id) {
            continue;
        }
        let in_chat = chats.contains(&(SessionProgram::Claude, file.id.clone()));
        let session = match read_conversation(&root, &file, in_chat) {
            Ok(Conversation::Listed(session)) => session,
            Ok(Conversation::LeftOut) => {
                tally.recognized = true;
                seen.insert(file.id);
                continue;
            }
            Ok(Conversation::Empty) => {
                tally.recognized = true;
                continue;
            }
            Ok(Conversation::Malformed) => {
                tally.malformed = true;
                continue;
            }
            Err(_) => {
                tally.unreadable = true;
                continue;
            }
        };
        tally.recognized = true;
        seen.insert(file.id);
        if !found.add(session) {
            break;
        }
    }
    tally.verdict()?;
    Ok(found)
}

/// Remove session `id`: the folder of its name and the conversation file beside
/// it, in every project folder that holds that file. These are what
/// `deleteSession` of Anthropic's Agent SDK removes, as Claude Code has no
/// command for it. The file, which lists the session, goes last, so that a
/// removal cut short can be asked for again. No link is followed or removed.
pub(super) fn delete(context: &ReadContext, id: &str) -> SessionDeletion {
    let Ok(Some(root)) = data_root(&context.data_directory("CLAUDE_CONFIG_DIR", ".claude")) else {
        return SessionDeletion::Failed;
    };
    let Ok(projects) = confined(&root, &root.join("projects")).and_then(fs::read_dir) else {
        return SessionDeletion::Failed;
    };
    let mut removed = false;
    let mut left = false;
    for project in projects.flatten() {
        if !project.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let conversation = project.path().join(format!("{id}.jsonl"));
        if !fs::symlink_metadata(&conversation).is_ok_and(|at| at.is_file()) {
            continue;
        }
        let data = project.path().join(id);
        if fs::symlink_metadata(&data).is_ok_and(|at| at.is_dir()) {
            // A failure may come after part of it is gone.
            removed = true;
            left |= fs::remove_dir_all(&data).is_err();
        }
        match fs::remove_file(&conversation) {
            Ok(()) => removed = true,
            Err(_) => left = true,
        }
    }
    match (removed, left) {
        (true, false) => SessionDeletion::Deleted,
        (true, true) => SessionDeletion::Incomplete,
        (false, _) => SessionDeletion::Failed,
    }
}

fn read_conversation(root: &Path, file: &StoredFile, in_chat: bool) -> io::Result<Conversation> {
    let mut content = open_file(root, &file.path)?;
    let bytes = content.metadata()?.len();
    if bytes == 0 {
        return Ok(Conversation::Empty);
    }
    let mut head = Metadata::default();
    // The first message alone tells most sessions that are left out.
    let read = read_head(&content, 0, &mut head, |head, _| !head.has_message)?;
    if head.left_out(in_chat) {
        return Ok(Conversation::LeftOut);
    }
    let tail = read_tail(&mut content, bytes)?;
    if !head.has_message && tail.left_out(in_chat) {
        return Ok(Conversation::LeftOut);
    }
    let shown = |title: &Option<String>| title.as_ref().is_some_and(|t| !t.trim().is_empty());
    let titled = shown(&tail.custom_title) || shown(&tail.ai_title);
    content.seek(SeekFrom::Start(read))?;
    // The rest of the head matters only for what the tail did not say.
    read_head(&content, read, &mut head, |head, line| {
        head.first_cwd.is_none()
            || head.entrypoint.is_none()
            || (head.label.is_none() && !titled)
            || tail.branch.is_none()
            || std::str::from_utf8(line)
                .is_ok_and(|line| line.contains("-title\"") || line.contains("\"relocated"))
    })?;
    if head.left_out(in_chat) {
        return Ok(Conversation::LeftOut);
    }
    if !head.has_message && !tail.has_message {
        return Ok(if head.has_line || tail.has_line || bytes > HEAD_BYTES {
            Conversation::Empty
        } else {
            Conversation::Malformed
        });
    }
    let newest_user_ms = tail.newest_user_ms.max(head.newest_user_ms);
    if archived(root, &file.path, newest_user_ms) {
        return Ok(Conversation::LeftOut);
    }
    let Some(directory) = tail
        .relocated
        .or(head.relocated)
        .or(head.first_cwd)
        .or(tail.first_cwd)
    else {
        return Ok(Conversation::Empty);
    };
    let named = |title: Option<String>| title.filter(|title| !title.trim().is_empty());
    Ok(Conversation::Listed(FoundSession {
        id: file.id.clone(),
        title: named(tail.custom_title.or(head.custom_title))
            .or_else(|| named(tail.ai_title.or(head.ai_title))),
        label: head.label,
        directory,
        branch: tail.branch.or(head.branch),
        created_ms: head.first_message_ms,
        updated_ms: tail.newest_message_ms.unwrap_or(file.modified_ms),
    }))
}

/// Read lines from `start`, where `content` stands, up to the end of the head.
/// A line is parsed while `wanted` asks for it, and reading stops after the
/// first message when only that one is wanted. Returns where it stopped.
fn read_head(
    content: &File,
    start: u64,
    head: &mut Metadata,
    wanted: impl Fn(&Metadata, &[u8]) -> bool,
) -> io::Result<u64> {
    let mut lines = BufReader::new(content.take(HEAD_BYTES.saturating_sub(start)));
    let first_only = start == 0;
    let mut position = start;
    let mut line = Vec::new();
    loop {
        line.clear();
        let read = lines.read_until(b'\n', &mut line)? as u64;
        if read == 0 {
            break;
        }
        position += read;
        if wanted(head, &line) {
            take_head_line(head, &line);
        }
        if first_only && head.has_message {
            break;
        }
    }
    Ok(position)
}

/// Take a line of the head; one that is cut or damaged is skipped.
fn take_head_line(head: &mut Metadata, text: &[u8]) {
    let Ok(line) = serde_json::from_slice::<Line>(text) else {
        return;
    };
    if head.label.is_none() && line.is_from_user() {
        head.label = serde_json::from_slice::<Prompt>(text)
            .ok()
            .and_then(|prompt| prompt_text(prompt.message.content));
    }
    head.take(line);
}

/// The text the user wrote in a message, if it has one.
fn prompt_text(content: PromptContent) -> Option<String> {
    let written = |text: &String| {
        let text = text.trim_start();
        !text.is_empty() && !PROGRAM_TEXT.iter().any(|start| text.starts_with(start))
    };
    match content {
        PromptContent::Text(text) => Some(text).filter(written),
        PromptContent::Blocks(blocks) => blocks
            .into_iter()
            .filter(|block| block.kind == "text")
            .filter_map(|block| block.text)
            .find(written),
    }
}

fn read_tail(content: &mut File, bytes: u64) -> io::Result<Metadata> {
    let start = bytes.saturating_sub(TAIL_BYTES);
    content.seek(SeekFrom::Start(start))?;
    let mut text = Vec::new();
    content.take(TAIL_BYTES).read_to_end(&mut text)?;
    let mut tail = Metadata::default();
    for line in text.split(|byte| *byte == b'\n') {
        // The first line may be cut at its start, the last while written.
        if let Ok(line) = serde_json::from_slice(line) {
            tail.take(line);
        }
    }
    Ok(tail)
}

#[derive(Deserialize)]
struct ArchivedMarker {
    archived: bool,
    at: Option<ArchivedAt>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ArchivedAt {
    Milliseconds(i64),
    Text(String),
}

/// Whether the session of `conversation` is archived: its marker says so and
/// the user wrote nothing since. A marker that cannot be read counts, because
/// the list promises to leave archived sessions out.
fn archived(root: &Path, conversation: &Path, newest_user_ms: Option<i64>) -> bool {
    let path = conversation.with_extension("").join("archived.json");
    let content = match read_small(root, &path, MAX_MARKER_BYTES) {
        Ok(Some(content)) => content,
        Ok(None) => return true,
        Err(error) => return error.kind() != io::ErrorKind::NotFound,
    };
    let Ok(marker) = serde_json::from_slice::<ArchivedMarker>(&content) else {
        return true;
    };
    let at = marker.at.and_then(|at| match at {
        ArchivedAt::Milliseconds(at) => Some(at),
        ArchivedAt::Text(at) => parse_time(&at),
    });
    let written_since = at.is_some_and(|at| newest_user_ms.is_some_and(|newest| newest > at));
    marker.archived && !written_since
}
