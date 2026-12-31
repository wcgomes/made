//! UI-free companion contracts and remote runtime.
//!
//! The executable is `made-remote`. It does not probe, require, or fall back to tmux.
pub mod antigravity;
pub mod browser_host;
pub mod browser_link;
pub mod chat_agents;
pub mod chat_files;
pub mod chat_host;
pub mod chat_link;
pub mod chat_panel;
pub mod claude;
pub mod client;
pub mod clipboard;
pub mod codex;
pub mod discard_protocol;
pub mod discard_server;
pub mod filesystem;
pub mod folder_trust;
pub mod git;
pub mod git_branch;
pub mod git_diff;
pub mod git_discard;
pub mod git_history;
pub mod git_recoverable;
pub mod git_sync;
pub mod git_worktree;
pub mod grok;
pub mod grok_subagents;
pub mod integration;
pub mod kept;
pub mod launch;
pub mod protocol;
pub mod sanitize;
pub mod sessions;
pub mod supervisor;
mod sync_server;
pub use protocol::*;
