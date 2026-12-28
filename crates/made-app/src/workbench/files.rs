//! Files for the `@` of the message field: one walk of the conversation's
//! folder on a thread of its own, bounded in entries and time.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::wake::AppWake;

/// Entries that a walk keeps. The nearest to the folder come first.
const MAX_ENTRIES: usize = 50_000;
const MAX_WALK: Duration = Duration::from_secs(2);
/// How long a walk answers queries before the next one looks again.
const FRESH: Duration = Duration::from_secs(10);
const MAX_FOUND: usize = 50;
/// Folders that hold what tools make, never what a message is about.
const SKIPPED: [&str; 5] = [".git", "node_modules", "target", ".venv", "__pycache__"];

/// The files that answer a query, best first and relative to the folder. A
/// folder ends with a separator.
pub(super) struct Found {
    pub query: String,
    pub files: Vec<PathBuf>,
}

pub(super) struct Finder {
    folder: PathBuf,
    queries: Sender<String>,
    found: Receiver<Found>,
}

impl Finder {
    pub(super) fn start(folder: PathBuf, wake: AppWake) -> Option<Self> {
        let (queries, asked) = mpsc::channel::<String>();
        let (answer, found) = mpsc::channel();
        let root = folder.clone();
        thread::Builder::new()
            .name("made-chat-files".to_owned())
            .spawn(move || {
                let mut walked: Option<(Instant, Vec<String>)> = None;
                while let Ok(mut query) = asked.recv() {
                    while let Ok(newer) = asked.try_recv() {
                        query = newer;
                    }
                    let listed = match walked.take().filter(|(at, _)| at.elapsed() < FRESH) {
                        Some(known) => known,
                        None => (Instant::now(), walk(&root)),
                    };
                    let files = search(&listed.1, &query);
                    walked = Some(listed);
                    if answer.send(Found { query, files }).is_err() {
                        break;
                    }
                    wake.wake();
                }
            })
            .ok()?;
        Some(Self {
            folder,
            queries,
            found,
        })
    }

    pub(super) fn folder(&self) -> &Path {
        &self.folder
    }

    pub(super) fn ask(&self, query: String) {
        let _ = self.queries.send(query);
    }

    /// The latest answer, once.
    pub(super) fn take(&self) -> Option<Found> {
        self.found.try_iter().last()
    }
}

/// What is below `root`, level by level. Links are listed and not followed.
fn walk(root: &Path) -> Vec<String> {
    let started = Instant::now();
    let mut found = Vec::new();
    let mut folders = VecDeque::from([(root.to_path_buf(), String::new())]);
    while let Some((folder, prefix)) = folders.pop_front() {
        let Ok(entries) = std::fs::read_dir(&folder) else {
            continue;
        };
        let mut here = Vec::new();
        for entry in entries.flatten() {
            if found.len() + here.len() >= MAX_ENTRIES || started.elapsed() > MAX_WALK {
                break;
            }
            // A name that is no text could not stand in a message.
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
            if folder && SKIPPED.contains(&name.as_str()) {
                continue;
            }
            here.push((name, folder));
        }
        here.sort();
        for (name, is_folder) in here {
            let path = format!("{prefix}{name}");
            if is_folder {
                let inside = format!("{path}{}", std::path::MAIN_SEPARATOR);
                folders.push_back((folder.join(&name), inside.clone()));
                found.push(inside);
            } else {
                found.push(path);
            }
        }
        if found.len() >= MAX_ENTRIES || started.elapsed() > MAX_WALK {
            break;
        }
    }
    found
}

/// The paths that hold `query`, those whose own name begins with it first.
fn search(paths: &[String], query: &str) -> Vec<PathBuf> {
    let query = query.trim_start_matches("./").to_lowercase();
    let mut found: Vec<(u8, usize, &String)> = paths
        .iter()
        .filter_map(|path| {
            let lower = path.to_lowercase();
            let bare = lower.trim_end_matches(std::path::MAIN_SEPARATOR);
            let name = bare
                .rsplit(std::path::MAIN_SEPARATOR)
                .next()
                .unwrap_or_default();
            let rank = if query.is_empty() || name.starts_with(&query) {
                0
            } else if name.contains(&query) {
                1
            } else if lower.contains(&query) {
                2
            } else {
                return None;
            };
            let depth = bare.matches(std::path::MAIN_SEPARATOR).count();
            Some((rank, depth, path))
        })
        .collect();
    found.sort();
    found
        .into_iter()
        .take(MAX_FOUND)
        .map(|(_, _, path)| PathBuf::from(path))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_by_name_first_and_leaves_out_what_tools_make() {
        let folder = tempfile::tempdir().unwrap();
        for path in [
            "src/view.rs",
            "view/other.rs",
            "node_modules/view.js",
            ".git/view",
        ] {
            let path = folder.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        let listed = walk(folder.path());
        let names: Vec<String> = search(&listed, "VIEW")
            .iter()
            .map(|path| path.display().to_string().replace('\\', "/"))
            .collect();
        assert_eq!(names, ["view/", "src/view.rs", "view/other.rs"]);
        assert_eq!(search(&listed, "").len(), 4);
        assert!(search(&listed, "nothing").is_empty());
    }
}
