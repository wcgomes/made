//! Decoding, filtering, path resolution, and record formatting for the
//! native `made-antigravity-status` hook.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use made_hook_common::{field_text, format_timestamp, json_string, text_of};
pub use made_hook_common::{Chunk, POLL_SLICE, READ_DEADLINE};
use serde_json::{Map, Value};

/// Maximum serialized JSONL record size (including trailing newline).
pub const MAX_LINE_BYTES: usize = 4 * 1024;
/// Active event log rotation threshold (1 MiB).
pub const MAX_LOG_BYTES: u64 = 1024 * 1024;
/// Maximum process ancestry depth recorded per event.
pub const MAX_PIDS: usize = 32;
/// Maximum bytes accepted from standard input before stopping reads.
pub const MAX_INPUT_BYTES: usize = 256 * 1024;
/// Maximum length of a conversation id.
const MAX_ID_BYTES: usize = 128;
/// Maximum length of a recorded directory string.
const MAX_CWD_BYTES: usize = 1024;

/// Metadata-only fields extracted from an Antigravity CLI hook payload.
///
/// Unknown and sensitive fields (`lastUserInput`, `transcriptPath`,
/// `artifactDirectoryPath`, `modelName`, tool arguments/results) are dropped
/// during decoding and never reach a write call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookInput {
    pub event: String,
    pub conversation_id: String,
    pub root_conversation_id: String,
    pub cwd: String,
    pub workspace_paths: Vec<String>,
}

impl HookInput {
    pub fn from_event(event: &Map<String, Value>) -> Self {
        let workspace_paths = match event.get("workspacePaths") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= MAX_CWD_BYTES)
                .take(8)
                .map(str::to_owned)
                .collect(),
            _ => Vec::new(),
        };
        Self {
            event: text_of(event, &["hookEventName", "hook_event_name"]),
            conversation_id: text_of(event, &["conversationId", "conversation_id"]),
            root_conversation_id: text_of(event, &["rootConversationId", "root_conversation_id"]),
            cwd: field_text(event, "cwd").to_owned(),
            workspace_paths,
        }
    }

    /// Preferred directory: non-empty `cwd`, else first non-empty `workspacePaths`.
    pub fn directory(&self) -> Option<&str> {
        if !self.cwd.is_empty() {
            return Some(self.cwd.as_str());
        }
        self.workspace_paths
            .iter()
            .map(String::as_str)
            .find(|s| !s.is_empty())
    }
}

/// Fallback activity status derived from the native Antigravity hook event.
pub fn status_of(event: &str) -> Option<&'static str> {
    match event {
        "SessionStart" | "Stop" => Some("idle"),
        "PreInvocation" | "PostInvocation" | "PreToolUse" | "PostToolUse" => Some("working"),
        _ => None,
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_ID_BYTES
        && !id.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Build one bounded metadata JSONL record ending in `\n`.
///
/// Returns `None` when the conversation id is missing/invalid, the directory
/// is too long, or the serialized line would exceed [`MAX_LINE_BYTES`].
pub fn build_record(
    input: &HookInput,
    status: &str,
    pids: &[u32],
    unix_seconds: u64,
) -> Option<String> {
    if !valid_id(&input.conversation_id) {
        return None;
    }
    let root_id = if valid_id(&input.root_conversation_id) {
        input.root_conversation_id.as_str()
    } else {
        input.conversation_id.as_str()
    };
    let cwd = input.directory().unwrap_or("");
    if cwd.len() > MAX_CWD_BYTES {
        return None;
    }
    let ts = format_timestamp(unix_seconds);
    let mut pid_list = String::from("[");
    for (idx, pid) in pids.iter().take(MAX_PIDS).enumerate() {
        if idx > 0 {
            pid_list.push(',');
        }
        pid_list.push_str(&pid.to_string());
    }
    pid_list.push(']');
    let line = format!(
        "{{\"ts\":{},\"conversation_id\":{},\"root_conversation_id\":{},\"event\":{},\"status\":{},\"cwd\":{},\"pids\":{pid_list}}}\n",
        json_string(&ts),
        json_string(&input.conversation_id),
        json_string(root_id),
        json_string(&input.event),
        json_string(status),
        json_string(cwd),
    );
    (line.len() <= MAX_LINE_BYTES).then_some(line)
}

/// Read the first complete JSON object from `next` within `deadline`.
pub fn read_event_with(
    mut next: impl FnMut(Duration) -> Chunk,
    deadline: Duration,
) -> Option<Map<String, Value>> {
    let start = Instant::now();
    let mut buffer = Vec::new();
    loop {
        if let Ok(Value::Object(map)) = serde_json::from_slice::<Value>(&buffer) {
            return Some(map);
        }
        let elapsed = start.elapsed();
        if elapsed >= deadline {
            return None;
        }
        let wait = (deadline - elapsed).min(POLL_SLICE);
        match next(wait) {
            Chunk::Data(bytes) => {
                if buffer.len().saturating_add(bytes.len()) > MAX_INPUT_BYTES {
                    return None;
                }
                buffer.extend_from_slice(&bytes);
            }
            Chunk::Eof => {
                return match serde_json::from_slice::<Value>(&buffer) {
                    Ok(Value::Object(map)) => Some(map),
                    _ => None,
                };
            }
            Chunk::Idle => {}
        }
    }
}

/// Shared per-user Antigravity CLI hook event log path:
/// `<data_dir>/antigravity/status.jsonl`, matching `AppPaths::data_dir()`.
pub fn log_path_from(
    home: Option<&Path>,
    xdg_data_home: Option<&OsStr>,
    appdata: Option<&OsStr>,
) -> Option<PathBuf> {
    let data_dir = if cfg!(target_os = "macos") {
        home?
            .join("Library")
            .join("Application Support")
            .join("Made")
    } else if cfg!(windows) {
        let base = appdata.filter(|v| !v.is_empty()).map(PathBuf::from)?;
        if !base.is_absolute() {
            return None;
        }
        base.join("Made")
    } else {
        if let Some(xdg) = xdg_data_home.filter(|v| !v.is_empty()).map(PathBuf::from) {
            if xdg.is_absolute() {
                xdg.join("made")
            } else {
                home?.join(".local").join("share").join("made")
            }
        } else {
            home?.join(".local").join("share").join("made")
        }
    };
    Some(data_dir.join("antigravity").join("status.jsonl"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hook_drops_sensitive_and_unknown_fields() {
        let payload = json!({
            "hookEventName": "PreInvocation",
            "conversationId": "conv-123",
            "rootConversationId": "root-456",
            "cwd": "/work/api",
            "workspacePaths": ["/work/api", "/work/shared"],
            "lastUserInput": "SECRET PROMPT TEXT",
            "transcriptPath": "/home/user/.private/transcript.jsonl",
            "artifactDirectoryPath": "/home/user/.private/artifacts",
            "modelName": "secret-model",
            "toolArgs": { "command": "rm -rf /" },
            "futureUnknownField": "ignored"
        });
        let input = HookInput::from_event(payload.as_object().unwrap());
        let status = status_of(&input.event).unwrap();
        let line = build_record(&input, status, &[100, 50], 1_700_000_000).unwrap();
        assert!(line.ends_with('\n'));
        assert!(line.len() <= MAX_LINE_BYTES);
        assert!(!line.contains("SECRET PROMPT TEXT"));
        assert!(!line.contains("transcript.jsonl"));
        assert!(!line.contains("artifacts"));
        assert!(!line.contains("secret-model"));
        assert!(!line.contains("rm -rf"));
        assert!(!line.contains("futureUnknownField"));
        let parsed: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(parsed["conversation_id"], "conv-123");
        assert_eq!(parsed["root_conversation_id"], "root-456");
        assert_eq!(parsed["event"], "PreInvocation");
        assert_eq!(parsed["status"], "working");
        assert_eq!(parsed["cwd"], "/work/api");
        assert_eq!(parsed["pids"], json!([100, 50]));
    }

    #[test]
    fn directory_falls_back_to_first_workspace_path() {
        let payload = json!({
            "hookEventName": "SessionStart",
            "conversationId": "conv-1",
            "cwd": "",
            "workspacePaths": ["/work/app", "/work/shared"]
        });
        let input = HookInput::from_event(payload.as_object().unwrap());
        assert_eq!(input.directory(), Some("/work/app"));
        let line = build_record(&input, "idle", &[42], 1_700_000_000).unwrap();
        let parsed: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(parsed["cwd"], "/work/app");
        assert_eq!(parsed["root_conversation_id"], "conv-1");
    }

    #[test]
    fn oversized_record_is_dropped() {
        let long_cwd = format!("/{}", "a".repeat(MAX_CWD_BYTES + 10));
        let input = HookInput {
            event: "PreToolUse".to_owned(),
            conversation_id: "c1".to_owned(),
            root_conversation_id: "c1".to_owned(),
            cwd: long_cwd,
            workspace_paths: Vec::new(),
        };
        assert!(build_record(&input, "working", &[1], 1_700_000_000).is_none());
    }

    #[test]
    fn status_mapping_covers_all_native_events() {
        assert_eq!(status_of("SessionStart"), Some("idle"));
        assert_eq!(status_of("Stop"), Some("idle"));
        assert_eq!(status_of("PreInvocation"), Some("working"));
        assert_eq!(status_of("PostInvocation"), Some("working"));
        assert_eq!(status_of("PreToolUse"), Some("working"));
        assert_eq!(status_of("PostToolUse"), Some("working"));
        assert_eq!(status_of("UserPromptSubmit"), None);
        assert_eq!(status_of("Unknown"), None);
    }

    #[test]
    fn read_event_handles_chunked_input_without_eof() {
        let mut chunks = vec![
            Chunk::Data(b"{\"hookEventName\":\"Stop\",".to_vec()),
            Chunk::Data(b"\"conversationId\":\"abc\"}".to_vec()),
            Chunk::Idle,
        ]
        .into_iter();
        let parsed = read_event_with(|_| chunks.next().unwrap_or(Chunk::Idle), READ_DEADLINE)
            .expect("parsed object");
        assert_eq!(parsed["conversationId"], "abc");
    }

    #[test]
    fn line_limit_drops_record_with_escaped_bytes() {
        // Even when cwd is under MAX_CWD_BYTES, heavy JSON escaping can exceed MAX_LINE_BYTES.
        let escaped = "\u{0007}".repeat(700);
        let input = HookInput {
            event: "Stop".to_owned(),
            conversation_id: "c1".to_owned(),
            root_conversation_id: "c1".to_owned(),
            cwd: escaped,
            workspace_paths: Vec::new(),
        };
        assert!(build_record(&input, "idle", &[1, 2, 3], 1_700_000_000).is_none());
    }
}
