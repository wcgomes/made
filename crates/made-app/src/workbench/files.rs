//! Files for the `@` of the message field: one walk of the conversation's
//! folder on a thread of its own.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use made_remote::chat_files::FolderFiles;

use crate::wake::AppWake;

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
                let mut walked = FolderFiles::new(root);
                while let Ok(mut query) = asked.recv() {
                    while let Ok(newer) = asked.try_recv() {
                        query = newer;
                    }
                    let files = walked.find(&query);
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
