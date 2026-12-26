//! Whose conversation a Grok subagent works for. It has a session of its own,
//! and Grok keeps `sessions/<folder>/<parent>/subagents/<subagent>/` for it.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use made_platform::Environment;

use crate::grok::GrokFiles;

/// Subagents can start others.
const MAX_DEPTH: usize = 8;
/// A summary has a few hundred bytes.
const MAX_SUMMARY: u64 = 256 * 1024;
const LIMIT: Duration = Duration::from_secs(1);

/// The conversation that session `id` belongs to: itself, unless it is a
/// subagent's. `None` when Grok has not stored it.
pub fn root_session(environment: &Environment, id: &str) -> Option<String> {
    let sessions = GrokFiles::from_environment(environment)?
        .home
        .join("sessions");
    root_in(&sessions, id, Instant::now() + LIMIT)
}

fn root_in(sessions: &Path, id: &str, deadline: Instant) -> Option<String> {
    // It comes from an agent's command and becomes part of a path.
    let plain =
        |id: &str| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let mut id = plain(id).then(|| id.to_owned())?;
    for _ in 0..MAX_DEPTH {
        let session = folders(sessions, deadline)
            .map(|folder| folder.join(&id))
            .find(|session| is_folder(session))?;
        if !is_subagent(&session.join("summary.json"))? {
            return Some(id);
        }
        // The subagent may work in another folder than its parent.
        let parent = folders(sessions, deadline)
            .flat_map(|folder| folders(&folder, deadline))
            .find(|session| is_folder(&session.join("subagents").join(&id)))?;
        id = parent.file_name()?.to_str()?.to_owned();
    }
    None
}

/// Whether a session is a subagent's. Nothing else of its summary is kept.
fn is_subagent(summary: &Path) -> Option<bool> {
    #[derive(serde::Deserialize)]
    struct Summary {
        session_kind: Option<String>,
    }
    let file = std::fs::symlink_metadata(summary).ok()?;
    if !file.is_file() || file.len() > MAX_SUMMARY {
        return None;
    }
    let mut text = Vec::new();
    let file = std::fs::File::open(summary).ok()?;
    file.take(MAX_SUMMARY).read_to_end(&mut text).ok()?;
    let summary: Summary = serde_json::from_slice(&text).ok()?;
    Some(summary.session_kind.as_deref() == Some("subagent"))
}

/// Links do not count: they could lead out of Grok's own folder.
fn is_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|entry| entry.is_dir())
}

fn folders(path: &Path, deadline: Instant) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .take_while(move |_| Instant::now() < deadline)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_subagent_belongs_to_the_conversation_that_started_it() {
        let temp = tempfile::tempdir().unwrap();
        let session = |folder: &str, id: &str, summary: &str| {
            let path = temp.path().join(folder).join(id);
            std::fs::create_dir_all(&path).unwrap();
            std::fs::write(path.join("summary.json"), summary).unwrap();
            path
        };
        let subagent = r#"{"session_kind": "subagent"}"#;
        let root = session("%2Fwork", "root-1", r#"{"agent_id": "x"}"#);
        std::fs::create_dir_all(root.join("subagents/child-1")).unwrap();
        let child = session("%2Fwork%2Ftree", "child-1", subagent);
        std::fs::create_dir_all(child.join("subagents/child-2")).unwrap();
        session("%2Fwork", "child-2", subagent);
        session("%2Fwork", "lost", subagent);

        let huge = " ".repeat(MAX_SUMMARY as usize) + "{}";
        session("%2Fwork", "huge", &huge);

        let soon = Instant::now() + Duration::from_secs(60);
        let root_in = |id: &str| root_in(temp.path(), id, soon);
        for id in ["root-1", "child-1", "child-2"] {
            assert_eq!(root_in(id).as_deref(), Some("root-1"), "{id}");
        }
        assert_eq!(super::root_in(temp.path(), "root-1", Instant::now()), None);
        for id in ["lost", "huge", "unknown", "", "../%2Fwork/root-1"] {
            assert_eq!(root_in(id), None, "{id}");
        }
    }
}
