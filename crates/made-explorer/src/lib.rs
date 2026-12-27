//! Explorer domain: lazy tree, filesystem watcher, path guard, preview loader,
//! document model, and guarded save.
//!
//! The explorer has no OpenCode dependency. It receives an active workspace root
//! and a root generation from `made-app` and reports tree and preview state
//! back. See `wiki/architecture.md` for the data flow.
//!
//! # Public API contract
//!
//! All entry points take owned or borrowed filesystem paths plus a
//! [`RootGeneration`], never app or OpenCode types. `PathGuard` canonicalizes
//! the active root and every target, rejects `..` traversal, and resolves
//! symlinks before containment checks. Extra roots can be granted explicitly;
//! v1's UI grants none.
//!
//! Loading is lazy. Creating a [`TreeModel`] or [`PreviewLoader`] does not scan
//! the workspace. Directory loads read exactly one directory, preview reads are
//! capped at 2 MiB and binary-guarded, highlighting is capped at
//! [`highlight::HIGHLIGHT_SIZE_LIMIT`] so it stays off the hot path for large
//! files. The workspace writes in this crate are [`save::save_file`], an
//! explicit, all-or-nothing save of one document, the guarded, explicit
//! create, rename and move operations of [`file_ops`], and the guarded
//! permanent delete of [`permanent_delete`], which removes an entry and its
//! contents and never follows a symlink. All of them act only behind the
//! owning root's guard, on an explicit user action; the preview loader, tree
//! and watcher never write.
//!
//! # Thread safety
//!
//! Public values own their data and contain no UI handles. [`TreeModel`] is
//! single-owner; [`PreviewLoader`] is cheap to clone and can be sent to a
//! background worker. [`highlight::Highlighter`] and preview loads are plain
//! value operations that can run off the UI thread. [`FsWatcher`] and
//! [`PreviewRefresher`] own their watcher/debounce threads and provide polling
//! APIs intended for the egui thread; their internal threads only publish
//! channel messages, and watcher queues are bounded with rescan/coalescing
//! behavior when they overflow.
//!
//! Results carry the root generation they were started with. Apply loads and
//! events through the model APIs so older work is rejected after a root switch.

mod code_theme;
pub mod document;
pub mod file_ops;
pub mod highlight;
#[cfg(feature = "markup")]
pub mod markup;
pub mod media;
pub mod paths;
pub mod permanent_delete;
pub mod preview;
pub mod preview_refresh;
pub mod root_switch;
pub mod save;
pub mod tree;
mod wake;
pub mod watch;

pub use document::{Document, LineEnding, LineEndingStyle, PreparedSave};
pub use file_ops::{
    validate_name, FileOpDone, FileOpError, FileOpOutcome, FileOps, NameError, NameRules,
};
pub use highlight::HIGHLIGHT_SIZE_LIMIT;
pub use paths::{PathError, PathGuard};
pub use permanent_delete::{
    PartialDelete, PermanentDelete, PermanentDeleteError, PermanentDeleteOutcome, Removed,
};
pub use preview::{Preview, PreviewKind, PreviewLoader, BINARY_SNIFF_LEN, PREVIEW_SIZE_LIMIT};
pub use preview_refresh::{
    pause_watches_under, watched_directories_under, DocumentState, PreviewError, PreviewRefresh,
    PreviewRefreshEvent, PreviewRefresher, PreviewSelection, RefreshOutcome, WatchPause,
};
pub use root_switch::{GenerationGate, RootGeneration, StaleGeneration};
pub use save::{
    save_file, DiskState, FileSaver, FileVersion, SaveError, SavedFile, SAVE_SIZE_LIMIT,
};
pub use tree::{
    DirListing, DirRequest, EntryKind, TreeEntry, TreeError, TreeModel, TreeRow, TreeUpdate,
    MAX_DIR_ENTRIES, MAX_TREE_DEPTH, MAX_TREE_ROWS,
};
pub use wake::Wake;
pub use watch::{FsWatcher, WatchError, WatchEvent, WatchEventKind, MAX_PENDING_EVENTS};

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send<T: Send>() {}
    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn public_values_honor_the_documented_threading_contract() {
        assert_send_sync::<PathGuard>();
        assert_send_sync::<PreviewLoader>();
        assert_send_sync::<FileSaver>();
        assert_send_sync::<Document>();
        assert_send_sync::<highlight::Highlighter>();
        assert_send_sync::<RootGeneration>();
        assert_send::<TreeModel>();
        assert_send::<FsWatcher>();
        assert_send::<PreviewRefresher>();
        assert_send_sync::<WatchEvent>();
    }
}
