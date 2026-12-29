//! What the agent tabs of a window share about their modes: the one the user
//! last chose (CV-02), the folders trusted in the chat (CV-11), which tab has
//! which conversation open, so that none runs in two processes (CV-03), and the
//! conversations begun in the chat, for the session list (CV-14).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use made_chat::{BranchOf, Connection, OptionKind, UserMessage, ValueId};
use made_remote::protocol::AuthorityId;
use made_remote::sessions::{records_chat_as_run, Conversation};

use crate::folder_trust::{Coverage, TrustedFolder};
use crate::preferences::PreferenceStore;
use crate::wake::AppWake;

/// How an agent tab shows its conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabMode {
    /// The agent's own interface in the terminal.
    Terminal,
    /// Made's own view of the conversation.
    Chat,
}

impl TabMode {
    pub fn other(self) -> Self {
        match self {
            Self::Terminal => Self::Chat,
            Self::Chat => Self::Terminal,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Terminal => "terminal",
            Self::Chat => "chat",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        [Self::Terminal, Self::Chat]
            .into_iter()
            .find(|mode| mode.name() == name)
    }
}

/// How long the processes of a chat have to end on their own. With what the
/// force takes after it, they are gone 5 seconds after their tab.
pub(crate) const CLOSE_LIMIT: Duration = Duration::from_secs(4);
/// When a window that closes no longer waits for them.
pub(crate) const CLOSED_BY: Duration = Duration::from_secs(5);

/// A conversation as the agent names it.
pub(crate) type Key = Conversation;

/// Where a conversation or a folder is: this computer, or a saved server.
pub(crate) type Host = Option<AuthorityId>;

/// Shared by the window and its tabs; clones are the same. What it says of
/// folders and conversations is about those of one host.
#[derive(Clone)]
pub struct TabModes {
    shared: Arc<Shared>,
    host: Host,
}

struct Shared {
    state: Mutex<State>,
    /// A connection has closed.
    closed: Condvar,
    store: Option<PreferenceStore>,
    home: Option<PathBuf>,
}

struct State {
    mode: Option<TabMode>,
    trusted: HashMap<Host, Vec<TrustedFolder>>,
    /// Begun in the chat since Made started, as far as the list needs them.
    begun: HashSet<(Host, Key)>,
    /// The originals of the branches that were made since Made started.
    branches: HashMap<(Host, Key), BranchOf>,
    /// Branches whose tab is about to open.
    arriving: HashMap<(Host, Key), NewBranch>,
    /// The conversations each tab has open.
    open: HashMap<String, Vec<(Host, Key)>>,
    /// Those whose processes are still ending.
    ending: Vec<(Host, Key)>,
    /// Connections whose processes are still ending.
    closing: usize,
    /// What the last chat with each agent showed about all of them: the
    /// version, or in fixed words why there can be none.
    known: HashMap<(Host, &'static str), Result<String, String>>,
    /// Read-only outside-workspace folders answered for this Made session:
    /// local canonical folders and remote server folders, and whether each
    /// was allowed or declined.
    outside_local: HashMap<PathBuf, bool>,
    outside_remote: HashMap<(AuthorityId, Vec<u8>), bool>,
    /// Bumped when a local outside-folder answer changes, so open local panes
    /// know to take the allowed folders into their read-only roots.
    outside_local_revision: u64,
}

/// How the chat of a new branch begins.
#[derive(Default)]
pub(crate) struct NewBranch {
    /// Those of the chat that it comes from.
    pub(crate) options: Vec<(OptionKind, ValueId)>,
    /// The message before which it begins, for the message field.
    pub(crate) message: Option<UserMessage>,
}

/// Whether a conversation may be opened in a tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Claim {
    Free,
    /// Another tab has it.
    Elsewhere,
    /// Its earlier process is still ending; the window wakes when it is gone.
    Ending,
}

impl Default for TabModes {
    fn default() -> Self {
        Self::always(TabMode::Terminal)
    }
}

impl TabModes {
    /// Agent tabs open in `mode` without a question, and nothing is stored.
    pub fn always(mode: TabMode) -> Self {
        Self::new(Some(mode), HashMap::new(), None)
    }

    /// What the user chose before, from `store`, which also keeps what the
    /// user chooses from now on.
    pub fn stored(store: Option<PreferenceStore>) -> Self {
        let mode = store.as_ref().and_then(PreferenceStore::tab_mode);
        let trusted = store
            .as_ref()
            .map(PreferenceStore::trusted_by_host)
            .unwrap_or_default();
        Self::new(mode, trusted, store)
    }

    fn new(
        mode: Option<TabMode>,
        trusted: HashMap<Host, Vec<TrustedFolder>>,
        store: Option<PreferenceStore>,
    ) -> Self {
        use made_platform::Platform;
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                mode,
                trusted,
                begun: HashSet::new(),
                branches: HashMap::new(),
                arriving: HashMap::new(),
                open: HashMap::new(),
                ending: Vec::new(),
                closing: 0,
                known: HashMap::new(),
                outside_local: HashMap::new(),
                outside_remote: HashMap::new(),
                outside_local_revision: 0,
            }),
            closed: Condvar::new(),
            store,
            home: made_platform::host_platform().home_dir().ok(),
        });
        Self { shared, host: None }
    }

    /// The same, about the conversations and folders of `host`.
    pub(crate) fn on(&self, host: Host) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            host,
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The mode in which the next agent tab opens; `None` asks the user.
    pub fn next(&self) -> Option<TabMode> {
        self.state().mode
    }

    /// The user chose a mode. An error says that it holds only until Made ends.
    pub(crate) fn choose(&self, mode: TabMode) -> Result<(), String> {
        let changed = self.state().mode.replace(mode) != Some(mode);
        match &self.shared.store {
            Some(store) if changed => store.set_tab_mode(mode),
            _ => Ok(()),
        }
    }

    /// What the user has to be asked before an agent runs in `folder` in the
    /// chat. `None` when an earlier answer covers it.
    pub(crate) fn untrusted(&self, folder: &Path) -> Result<Option<Coverage>, String> {
        let coverage = Coverage::of(folder, self.shared.home.as_deref())
            .ok_or_else(|| "The folder of this conversation cannot be read.".to_owned())?;
        Ok(self.uncovered(coverage))
    }

    /// `coverage`, unless an earlier answer covers it.
    pub(crate) fn uncovered(&self, coverage: Coverage) -> Option<Coverage> {
        let state = self.state();
        let trusted = state.trusted.get(&self.host);
        let covered = trusted.is_some_and(|trusted| coverage.is_covered(trusted));
        (!covered).then_some(coverage)
    }

    /// The user trusts what `coverage` covers. An error says that it holds
    /// only until Made ends.
    pub(crate) fn trust(&self, coverage: &Coverage) -> Result<(), String> {
        use crate::folder_trust::Reach;
        let mut state = self.state();
        let trusted = state.trusted.entry(self.host).or_default();
        trusted.push(coverage.answer.clone());
        drop(state);
        match &self.shared.store {
            Some(store) if coverage.reach() != Reach::FolderAlone => {
                store.add_trusted_folder_of(self.host, &coverage.answer)
            }
            _ => Ok(()),
        }
    }

    /// The remembered read-only outside-folder answer for a local canonical
    /// folder, if the user answered for this Made session. An answer covers
    /// every subfolder.
    pub(crate) fn outside_local(&self, folder: &Path) -> Option<bool> {
        let state = self.state();
        state
            .outside_local
            .iter()
            .filter(|(known, _)| folder.starts_with(known))
            .max_by_key(|(known, _)| known.components().count())
            .map(|(_, allow)| *allow)
    }

    /// Every local folder allowed read-only during this Made session.
    pub(crate) fn allowed_local_outside(&self) -> Vec<PathBuf> {
        self.state()
            .outside_local
            .iter()
            .filter(|(_, allow)| **allow)
            .map(|(folder, _)| folder.clone())
            .collect()
    }

    /// Remember the user's answer for a local outside folder until Made ends.
    pub(crate) fn remember_outside_local(&self, folder: &Path, allow: bool) {
        let mut state = self.state();
        state.outside_local.insert(folder.to_path_buf(), allow);
        state.outside_local_revision = state.outside_local_revision.wrapping_add(1);
    }

    /// Changes whenever a local outside-folder answer changes.
    pub(crate) fn outside_local_revision(&self) -> u64 {
        self.state().outside_local_revision
    }

    /// The remembered read-only outside-folder answer for a folder on this
    /// clone's server, if the user answered for this Made session. An answer
    /// covers every subfolder.
    pub(crate) fn outside_remote(&self, folder: &[u8]) -> Option<bool> {
        let host = self.host?;
        let folder = made_remote::protocol::RemotePath::new(folder.to_vec()).ok()?;
        let state = self.state();
        state
            .outside_remote
            .iter()
            .filter(|((other, known), _)| {
                *other == host
                    && made_remote::protocol::RemotePath::new(known.clone()).is_ok_and(|known| {
                        folder == known || folder.is_within(&known)
                    })
            })
            .max_by_key(|((_, known), _)| known.len())
            .map(|(_, allow)| *allow)
    }

    /// Remember the user's answer for a folder on this clone's server until
    /// Made ends.
    pub(crate) fn remember_outside_remote(&self, folder: &[u8], allow: bool) {
        let Some(host) = self.host else {
            return;
        };
        self.state()
            .outside_remote
            .insert((host, folder.to_vec()), allow);
    }

    /// Every folder allowed read-only on this clone's server this session.
    pub(crate) fn allowed_remote_outside(&self) -> Vec<Vec<u8>> {
        let Some(host) = self.host else {
            return Vec::new();
        };
        self.state()
            .outside_remote
            .iter()
            .filter(|((other, _), allow)| *other == host && **allow)
            .map(|((_, folder), _)| folder.clone())
            .collect()
    }

    /// Keeps a conversation that began in the chat when the session list could
    /// not tell it from a run without an interface. An error says that it
    /// holds only until Made ends.
    pub(crate) fn note_begun(&self, key: Key) -> Result<(), String> {
        if !records_chat_as_run(key.0) {
            return Ok(());
        }
        let is_new = self.state().begun.insert((self.host, key.clone()));
        match &self.shared.store {
            Some(store) if is_new => store.add_chat_conversation_of(self.host, &key),
            _ => Ok(()),
        }
    }

    /// The conversations of [`Self::note_begun`], also of earlier runs of
    /// Made. Reads a file.
    pub(crate) fn begun(&self) -> HashSet<Key> {
        let state = self.state();
        let of_host = state.begun.iter().filter(|(host, _)| *host == self.host);
        let mut begun: HashSet<Key> = of_host.map(|(_, key)| key.clone()).collect();
        drop(state);
        let store = self.shared.store.iter();
        begun.extend(store.flat_map(|store| store.chat_conversations_of(self.host)));
        begun
    }

    /// Keeps where a branch comes from: its agent needs it whenever the branch
    /// opens before it has a message. An error says that it holds only until
    /// Made ends.
    pub(crate) fn note_branch(&self, key: &Key, of: BranchOf) -> Result<(), String> {
        let stored = match &self.shared.store {
            Some(store) => store.add_chat_branch(self.host, key, &of),
            None => Ok(()),
        };
        self.state().branches.insert((self.host, key.clone()), of);
        stored
    }

    /// The original of [`Self::note_branch`], also from an earlier run of
    /// Made. Reads a file.
    pub(crate) fn branch_of(&self, key: &Key) -> Option<BranchOf> {
        if let Some(of) = self.state().branches.get(&(self.host, key.clone())) {
            return Some(of.clone());
        }
        let stored = self.shared.store.as_ref()?.chat_branches(self.host);
        let mut stored = stored.into_iter().rev();
        stored.find(|(known, _)| known == key).map(|(_, of)| of)
    }

    /// The next tab that opens `key` is the one of a new branch.
    pub(crate) fn expect_branch(&self, key: Key, branch: NewBranch) {
        self.state().arriving.insert((self.host, key), branch);
    }

    /// Whether `key` is a new branch, which opens in the chat.
    pub(crate) fn is_arriving(&self, key: &Key) -> bool {
        self.state()
            .arriving
            .contains_key(&(self.host, key.clone()))
    }

    pub(crate) fn take_arriving(&self, key: &Key) -> Option<NewBranch> {
        self.state().arriving.remove(&(self.host, key.clone()))
    }

    pub(crate) fn note_chat(&self, agent: &'static str, state: Result<String, String>) {
        self.state().known.insert((self.host, agent), state);
    }

    pub(crate) fn known_chat(&self, agent: &'static str) -> Option<Result<String, String>> {
        self.state().known.get(&(self.host, agent)).cloned()
    }

    /// Records the conversations that `tab` has open.
    pub(crate) fn publish(&self, tab: &str, open: Vec<Key>) {
        let open: Vec<_> = open.into_iter().map(|key| (self.host, key)).collect();
        let mut state = self.state();
        if open.is_empty() {
            state.open.remove(tab);
        } else if state.open.get(tab) != Some(&open) {
            state.open.insert(tab.to_owned(), open);
        }
    }

    /// Whether `tab` could open `key`.
    pub(crate) fn check(&self, tab: &str, key: &Key) -> Claim {
        Self::check_in(&self.state(), tab, &(self.host, key.clone()))
    }

    fn check_in(state: &State, tab: &str, key: &(Host, Key)) -> Claim {
        let elsewhere = state
            .open
            .iter()
            .any(|(other, keys)| other != tab && keys.contains(key));
        if elsewhere {
            Claim::Elsewhere
        } else if state.ending.contains(key) {
            Claim::Ending
        } else {
            Claim::Free
        }
    }

    /// Reserves `key` for `tab`, before its process starts.
    pub(crate) fn claim(&self, tab: &str, key: &Key) -> Claim {
        let key = (self.host, key.clone());
        let mut state = self.state();
        let claim = Self::check_in(&state, tab, &key);
        if claim == Claim::Free {
            state.open.insert(tab.to_owned(), vec![key]);
        }
        claim
    }

    /// Runs `end`, which waits for processes of `key` to end, on a thread of
    /// its own, and wakes the window after it.
    pub(crate) fn end(
        &self,
        key: Option<Key>,
        wake: AppWake,
        end: impl FnOnce() + Send + 'static,
    ) -> Ended {
        let key = key.map(|key| (self.host, key));
        {
            let mut state = self.state();
            state.closing += 1;
            state.ending.extend(key.clone());
        }
        let ended = Ended::default();
        let guard = Ending {
            modes: self.clone(),
            key,
            wake,
            ended: ended.clone(),
        };
        // A thread that cannot start drops the closure, and with it the
        // connection, which ends its processes at once, and the guard.
        let _ = thread::Builder::new()
            .name("made-tab-end".to_owned())
            .spawn(move || {
                let _guard = guard;
                end();
            });
        ended
    }

    /// [`Self::end`] for a connection of a chat.
    pub(crate) fn close(
        &self,
        key: Option<Key>,
        wake: AppWake,
        connection: Box<dyn Connection>,
    ) -> Ended {
        self.end(key, wake, move || connection.close(CLOSE_LIMIT))
    }

    /// Waits until everything that was given to [`Self::end`] has ended, and
    /// no longer than `deadline`. Whether it has.
    pub(crate) fn await_ends(&self, deadline: Instant) -> bool {
        let mut state = self.state();
        while state.closing > 0 {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            state = self
                .shared
                .closed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }
}

/// Tells when what [`TabModes::end`] runs is over.
#[derive(Clone, Default)]
pub(crate) struct Ended(Arc<std::sync::atomic::AtomicBool>);

impl Ended {
    pub(crate) fn is_over(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire)
    }
}

struct Ending {
    modes: TabModes,
    key: Option<(Host, Key)>,
    wake: AppWake,
    ended: Ended,
}

impl Drop for Ending {
    fn drop(&mut self) {
        {
            let mut state = self.modes.state();
            state.closing -= 1;
            if let Some(key) = &self.key {
                if let Some(at) = state.ending.iter().position(|ending| ending == key) {
                    state.ending.swap_remove(at);
                }
            }
        }
        self.ended
            .0
            .store(true, std::sync::atomic::Ordering::Release);
        self.modes.shared.closed.notify_all();
        self.wake.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use made_remote::sessions::SessionProgram;

    fn key(id: &str) -> Key {
        (SessionProgram::Codex, id.to_owned())
    }

    #[test]
    fn a_conversation_belongs_to_one_tab_until_its_process_ended() {
        let modes = TabModes::default();
        assert_eq!(modes.claim("one", &key("a")), Claim::Free);
        assert_eq!(modes.claim("two", &key("a")), Claim::Elsewhere);
        assert_eq!(modes.claim("two", &key("b")), Claim::Free);
        assert_eq!(modes.claim("one", &key("a")), Claim::Free);

        let (go, wait) = std::sync::mpsc::channel::<()>();
        modes.publish("one", Vec::new());
        let ended = modes.end(Some(key("a")), AppWake::new(), move || {
            let _ = wait.recv();
        });
        assert_eq!(modes.claim("two", &key("a")), Claim::Ending);
        assert!(!modes.await_ends(Instant::now() + Duration::from_millis(20)));
        assert!(!ended.is_over());
        drop(go);
        assert!(modes.await_ends(Instant::now() + CLOSED_BY));
        assert_eq!(modes.claim("two", &key("a")), Claim::Free);
    }

    #[test]
    fn what_is_known_of_one_host_says_nothing_of_another() {
        let directory = tempfile::tempdir().unwrap();
        let store = || Some(PreferenceStore::new(directory.path().join("preferences")));
        let server = Some(AuthorityId([1; 16]));
        let hosts = [None, server, Some(AuthorityId([2; 16]))];
        let coverage = |folder: &str| Coverage {
            shown: folder.into(),
            answer: TrustedFolder {
                path: folder.into(),
                reach: crate::folder_trust::Reach::Folder,
            },
        };
        let known = (SessionProgram::Claude, "a".to_owned());
        let of = BranchOf {
            conversation: "b".into(),
            until: None,
            name: None,
        };
        let modes = TabModes::stored(store());
        let there = modes.on(server);
        there.trust(&coverage("/srv/work")).unwrap();
        there.note_begun(known.clone()).unwrap();
        there.note_branch(&known, of.clone()).unwrap();
        there.choose(TabMode::Chat).unwrap();
        assert_eq!(there.claim("one", &known), Claim::Free);

        // The same after a start of Made.
        for modes in [modes, TabModes::stored(store())] {
            assert_eq!(modes.next(), Some(TabMode::Chat), "one choice for all");
            for host in hosts {
                let on = modes.on(host);
                let own = host == server;
                assert_eq!(on.uncovered(coverage("/srv/work/src")).is_none(), own);
                assert_eq!(on.begun().contains(&known), own);
                assert_eq!(on.branch_of(&known).is_some(), own);
            }
        }
        assert_eq!(there.check("two", &known), Claim::Elsewhere);
        assert_eq!(there.on(None).check("two", &known), Claim::Free);
    }
}
