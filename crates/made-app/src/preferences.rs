//! Persistent user preferences (REL-10, CV-02, CV-11, CV-14).
//!
//! They are whether automatic update checks run, the mode in which agent tabs
//! open, and the folders that the user trusts in the chat. A second file has
//! the identifiers of conversations begun in the chat, and of the originals of
//! branches made there. They live in private, user-writable app data beside
//! the SSH server registry, never in the install directory, so installing or
//! updating Made never resets them.
//!
//! Each choice is read by itself. A missing file means a new install (checks
//! on, no mode, no folder); of an unreadable or corrupt file the same holds,
//! reported once through [`UpdatePreference::diagnostic`]. A write keeps every
//! other value of the file, also those that this version does not know.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use made_chat::BranchOf;
use made_remote::protocol::AuthorityId;
use made_remote::sessions::Conversation;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::folder_trust::{Reach, TrustedFolder};
use crate::tab_mode::{Host, TabMode};

/// File name inside the private app-data directory.
pub const PREFERENCES_FILE: &str = "preferences.json";
/// Room for more than a thousand trusted folders.
const MAX_PREFERENCES_BYTES: usize = 256 * 1024;
/// The identifiers of conversations. Made writes them by itself, so they stay
/// apart from what the user chose.
pub const CONVERSATIONS_FILE: &str = "chat-conversations.json";

const SCHEMA: &str = "schema";
const AUTOMATIC_CHECKS: &str = "automatic_update_checks";
const TAB_MODE: &str = "agent_tab_mode";
const TRUSTED: &str = "chat_trusted_folders";
/// Apart from those of this computer, which an earlier version of Made reads.
const TRUSTED_THERE: &str = "chat_trusted_folders_on_servers";
const SERVER: &str = "server";
const CHATS: &str = "chat_conversations";
const CHATS_THERE: &str = "chat_conversations_on_servers";
/// Most conversations kept of all servers.
const MAX_CHATS_THERE: usize = 500;
/// Most conversations kept, the latest: five times what the list shows.
const MAX_CHATS: usize = 1000;
const BRANCHES: &str = "chat_branches";
const MAX_BRANCHES: usize = 200;

/// Where a branch comes from, for an agent that makes it only when it opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredBranch {
    /// Where it is, unless on this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server: Host,
    branch: Conversation,
    original: String,
    until: Option<String>,
}

/// A conversation on a server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct StoredThere {
    server: AuthorityId,
    conversation: Conversation,
}

/// The loaded update preference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatePreference {
    /// Whether automatic update checks run at launch and every 24 hours.
    pub automatic_checks: bool,
    /// Why the stored choice could not be read, when it was treated as on.
    pub diagnostic: Option<String>,
}

/// Reads and writes the preference file in one private directory.
#[derive(Debug, Clone)]
pub struct PreferenceStore {
    directory: PathBuf,
}

/// What an entry of the trusted folders says. The path of a server is not one
/// of this computer's form.
fn trusted_entry(entry: &Value, there: bool) -> Option<(Host, TrustedFolder)> {
    let path = PathBuf::from(entry.get("path")?.as_str()?);
    let reach = Reach::from_name(entry.get("covers")?.as_str()?)?;
    let (host, whole) = if there {
        let server = serde_json::from_value(entry.get(SERVER)?.clone()).ok()?;
        (Some(server), path.has_root())
    } else {
        (None, path.is_absolute())
    };
    whole.then_some((host, TrustedFolder { path, reach }))
}

impl PreferenceStore {
    /// A store in `directory` (the private app-data directory).
    pub fn new(directory: impl Into<PathBuf>) -> Self {
        Self {
            directory: directory.into(),
        }
    }

    /// The store in the host app-data directory, beside the SSH registry.
    pub fn from_app_paths() -> Option<Self> {
        use made_platform::Platform;
        made_platform::host_platform()
            .app_paths()
            .ok()
            .map(|paths| Self::new(paths.data_dir))
    }

    /// Directory holding the preference file.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Load the update preference; never fails.
    pub fn load(&self) -> UpdatePreference {
        let on = |diagnostic: Option<&str>| UpdatePreference {
            automatic_checks: true,
            diagnostic: diagnostic.map(str::to_owned),
        };
        match self.read(PREFERENCES_FILE) {
            Ok(None) => on(None),
            Ok(Some(document)) => match document.get(AUTOMATIC_CHECKS) {
                None => on(None),
                Some(Value::Bool(automatic_checks)) => UpdatePreference {
                    automatic_checks: *automatic_checks,
                    diagnostic: None,
                },
                Some(_) => on(Some(UNREADABLE)),
            },
            Err(diagnostic) => on(Some(diagnostic)),
        }
    }

    /// Store the automatic-check choice.
    pub fn set_automatic_checks(&self, enabled: bool) -> Result<(), String> {
        self.change(PREFERENCES_FILE, |document| {
            document.insert(AUTOMATIC_CHECKS.to_owned(), Value::Bool(enabled));
        })
        .map_err(|()| "the update preference could not be saved".to_owned())
    }

    /// The mode in which agent tabs open; `None` when the user has not chosen
    /// one, or the choice cannot be read.
    pub fn tab_mode(&self) -> Option<TabMode> {
        let document = self.read(PREFERENCES_FILE).ok()??;
        TabMode::from_name(document.get(TAB_MODE)?.as_str()?)
    }

    /// Store the mode in which agent tabs open.
    pub fn set_tab_mode(&self, mode: TabMode) -> Result<(), String> {
        self.change(PREFERENCES_FILE, |document| {
            document.insert(TAB_MODE.to_owned(), Value::from(mode.name()));
        })
        .map_err(|()| "the chosen mode could not be saved".to_owned())
    }

    /// The folders that the user trusts in the chat on this computer. An entry
    /// that cannot be read is left out, so that its folder is asked about again.
    pub fn trusted_folders(&self) -> Vec<TrustedFolder> {
        self.trusted_by_host().remove(&None).unwrap_or_default()
    }

    /// The same of every computer.
    pub(crate) fn trusted_by_host(&self) -> HashMap<Host, Vec<TrustedFolder>> {
        let mut trusted: HashMap<Host, Vec<TrustedFolder>> = HashMap::new();
        let Ok(Some(document)) = self.read(PREFERENCES_FILE) else {
            return trusted;
        };
        for list in [TRUSTED, TRUSTED_THERE] {
            let entries = document.get(list).and_then(Value::as_array);
            for entry in entries.into_iter().flatten() {
                if let Some((host, folder)) = trusted_entry(entry, list == TRUSTED_THERE) {
                    trusted.entry(host).or_default().push(folder);
                }
            }
        }
        trusted
    }

    /// Add a folder of this computer that the user trusts in the chat.
    pub fn add_trusted_folder(&self, folder: &TrustedFolder) -> Result<(), String> {
        self.add_trusted_folder_of(None, folder)
    }

    pub(crate) fn add_trusted_folder_of(
        &self,
        host: Host,
        folder: &TrustedFolder,
    ) -> Result<(), String> {
        const FAILED: &str = "the trusted folder could not be saved";
        let path = folder.path.to_str().ok_or_else(|| FAILED.to_owned())?;
        let mut entry = serde_json::json!({ "path": path, "covers": folder.reach.name() });
        let list = match host {
            None => TRUSTED,
            Some(server) => {
                let server = serde_json::to_value(server).map_err(|_| FAILED.to_owned())?;
                entry[SERVER] = server;
                TRUSTED_THERE
            }
        };
        self.change(PREFERENCES_FILE, |document| {
            let entries = document
                .entry(list)
                .or_insert_with(|| Value::Array(Vec::new()));
            if !entries.is_array() {
                *entries = Value::Array(Vec::new());
            }
            if let Some(entries) = entries.as_array_mut() {
                if !entries.contains(&entry) {
                    entries.push(entry);
                }
            }
        })
        .map_err(|()| FAILED.to_owned())
    }

    /// The conversations begun in the chat that the session list has to be
    /// told about. An entry that cannot be read is left out.
    pub fn chat_conversations(&self) -> Vec<Conversation> {
        self.entries(CHATS)
    }

    pub(crate) fn chat_conversations_of(&self, host: Host) -> Vec<Conversation> {
        let Some(server) = host else {
            return self.chat_conversations();
        };
        let mut kept: Vec<StoredThere> = self.entries(CHATS_THERE);
        kept.retain(|known| known.server == server);
        kept.into_iter().map(|known| known.conversation).collect()
    }

    /// Add a conversation of this computer begun in the chat.
    pub fn add_chat_conversation(&self, conversation: &Conversation) -> Result<(), String> {
        self.add_chat_conversation_of(None, conversation)
    }

    pub(crate) fn add_chat_conversation_of(
        &self,
        host: Host,
        conversation: &Conversation,
    ) -> Result<(), String> {
        let conversation = conversation.clone();
        let added = match host {
            None => self.add_entry(CHATS, conversation, MAX_CHATS, |a, b| a == b),
            Some(server) => {
                let there = StoredThere {
                    server,
                    conversation,
                };
                self.add_entry(CHATS_THERE, there, MAX_CHATS_THERE, |a, b| a == b)
            }
        };
        added.map_err(|()| "the identifier of the conversation could not be saved".to_owned())
    }

    /// The original of each branch that was opened in a tab, latest last.
    pub(crate) fn chat_branches(&self, host: Host) -> Vec<(Conversation, BranchOf)> {
        let stored: Vec<StoredBranch> = self.entries(BRANCHES);
        stored
            .into_iter()
            .filter(|stored| stored.server == host)
            .map(|stored| {
                let of = BranchOf {
                    conversation: stored.original.into(),
                    until: stored.until.map(Into::into),
                    // The user wrote it: it is not stored.
                    name: None,
                };
                (stored.branch, of)
            })
            .collect()
    }

    /// Keep where `branch` comes from.
    pub(crate) fn add_chat_branch(
        &self,
        host: Host,
        branch: &Conversation,
        of: &BranchOf,
    ) -> Result<(), String> {
        let stored = StoredBranch {
            server: host,
            branch: branch.clone(),
            original: of.conversation.as_str().to_owned(),
            until: of.until.as_ref().map(|until| until.to_string()),
        };
        let same =
            |a: &StoredBranch, b: &StoredBranch| a.server == b.server && a.branch == b.branch;
        self.add_entry(BRANCHES, stored, MAX_BRANCHES, same)
            .map_err(|()| "the origin of the branch could not be saved".to_owned())
    }

    /// What `list` of the conversations holds. An entry that cannot be read is
    /// left out.
    fn entries<T: serde::de::DeserializeOwned>(&self, list: &str) -> Vec<T> {
        let Ok(Some(document)) = self.read(CONVERSATIONS_FILE) else {
            return Vec::new();
        };
        let entries = document.get(list).and_then(Value::as_array);
        let entries = entries.into_iter().flatten();
        entries
            .filter_map(|entry| serde_json::from_value(entry.clone()).ok())
            .collect()
    }

    /// Put `entry` at the end of `list` in the place of the `same` one, and
    /// keep the last `most`.
    fn add_entry<T: Serialize + serde::de::DeserializeOwned>(
        &self,
        list: &str,
        entry: T,
        most: usize,
        same: fn(&T, &T) -> bool,
    ) -> Result<(), ()> {
        let mut kept: Vec<T> = self.entries(list);
        kept.retain(|known| !same(known, &entry));
        kept.push(entry);
        kept.drain(..kept.len().saturating_sub(most));
        let kept = serde_json::to_value(kept).map_err(|_| ())?;
        self.change(CONVERSATIONS_FILE, |document| {
            document.insert(list.to_owned(), kept);
        })
    }

    /// The stored document, `None` when there is no file, or why it cannot be
    /// used.
    fn read(&self, file: &str) -> Result<Option<Map<String, Value>>, &'static str> {
        let bytes =
            made_platform::read_private_metadata(&self.directory, file, MAX_PREFERENCES_BYTES)
                .map_err(|_| {
                    "the stored update preference cannot be read safely; automatic checks are on"
                })?;
        let Some(bytes) = bytes else {
            return Ok(None);
        };
        match serde_json::from_slice(&bytes) {
            Ok(Value::Object(document)) if document.get(SCHEMA) == Some(&Value::from(1)) => {
                Ok(Some(document))
            }
            _ => Err(UNREADABLE),
        }
    }

    /// Changes the stored document and keeps the rest of it. One that cannot
    /// be read is replaced.
    fn change(&self, file: &str, edit: impl FnOnce(&mut Map<String, Value>)) -> Result<(), ()> {
        let mut document = self.read(file).ok().flatten().unwrap_or_default();
        document.insert(SCHEMA.to_owned(), Value::from(1));
        edit(&mut document);
        let bytes = serde_json::to_vec_pretty(&document).map_err(|_| ())?;
        made_platform::write_private_metadata_atomic(
            &self.directory,
            file,
            &bytes,
            MAX_PREFERENCES_BYTES,
        )
        .map_err(|_| ())
    }
}

const UNREADABLE: &str = "the stored update preference is unreadable; automatic checks are on";
