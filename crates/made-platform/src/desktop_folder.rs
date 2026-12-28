//! The folder where `agent-desktop` keeps its state for this user's Mades: one
//! session for each conversation that used it.
use crate::browser_endpoint::{instances, Tool};
use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
};

/// The tool keeps the state of a session in a folder of this one.
const SESSIONS: &str = "sessions";
const PREFIX: &str = "made-";

#[derive(Debug, Clone)]
pub struct Folder(PathBuf);

impl Folder {
    #[must_use]
    pub const fn new(home: PathBuf) -> Self {
        Self(home)
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.0
    }

    /// A new name for the session of a conversation, which says nothing about
    /// it except that this process has it.
    ///
    /// # Errors
    ///
    /// Fails when the system has no randomness.
    pub fn new_session() -> io::Result<String> {
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(|_| io::Error::other("no system randomness"))?;
        let number = u64::from_be_bytes(nonce);
        Ok(format!("{PREFIX}{}-{number:016x}", std::process::id()))
    }

    /// The variables for a command of `session`, with the folder made.
    ///
    /// # Errors
    ///
    /// Fails when the folder cannot be made private.
    pub fn env(&self, session: &str) -> io::Result<Vec<(OsString, OsString)>> {
        crate::ensure_app_directory(&self.0).map_err(io::Error::other)?;
        Ok(vec![
            ("AGENT_DESKTOP_HOME".into(), self.0.clone().into()),
            ("AGENT_DESKTOP_SESSION".into(), session.into()),
        ])
    }

    /// Remove the state of `session`.
    pub fn discard(&self, session: &str) {
        let _ = std::fs::remove_dir_all(self.0.join(SESSIONS).join(session));
    }

    /// Remove what Mades that no longer run left.
    pub fn discard_left(&self) {
        self.discard_of(|owner| !crate::process::is_running(owner));
    }

    /// Remove all that this process has here and, when no other Made runs, the
    /// folder itself. One with another `data_dir` is known by its sessions.
    pub fn discard_all(&self, data_dir: &Path) {
        // Unknown is not nobody.
        let published = instances(data_dir, Tool::Desktop)
            .ok()
            .map(|all| all.iter().map(|made| made.process).collect::<Vec<_>>());
        self.discard_beside(published.as_deref());
    }

    fn discard_beside(&self, published: Option<&[u32]>) {
        let own = std::process::id();
        let mut shared = false;
        self.discard_of(|owner| {
            shared |= owner != own && crate::process::is_running(owner);
            owner == own
        });
        let ended = |made: &u32| *made == own || !crate::process::is_running(*made);
        if !shared && published.is_some_and(|published| published.iter().all(ended)) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn discard_of(&self, mut ends: impl FnMut(u32) -> bool) {
        let entries = std::fs::read_dir(self.0.join(SESSIONS));
        for entry in entries.into_iter().flatten().flatten() {
            let name = entry.file_name();
            let owner = name
                .to_str()
                .and_then(|name| name.strip_prefix(PREFIX)?.split_once('-'))
                .and_then(|(owner, _)| owner.parse().ok());
            if owner.is_some_and(&mut ends) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser_endpoint::Endpoint;

    /// No process has this number.
    const ENDED: u32 = 2_000_000_000;

    fn names(folder: &Folder) -> Vec<String> {
        let entries = std::fs::read_dir(folder.path().join(SESSIONS)).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn only_what_ended_is_removed() {
        let temp = tempfile::tempdir().unwrap();
        let (folder, data) = (Folder::new(temp.path().join("home")), temp.path());
        folder.discard_left();
        let (one, two) = (
            Folder::new_session().unwrap(),
            Folder::new_session().unwrap(),
        );
        assert_ne!(one, two);
        let env = folder.env(&one).unwrap();
        assert_eq!(env[0].1, folder.path());
        assert_eq!(env[1].1, one.as_str());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(folder.path()).unwrap().permissions();
            assert_eq!(mode.mode() & 0o777, 0o700);
        }
        let left = format!("made-{ENDED}-0123456789abcdef");
        for name in [&one, &two, &left, "other"] {
            std::fs::create_dir_all(folder.path().join(SESSIONS).join(name).join("refs")).unwrap();
        }
        folder.discard_left();
        assert_eq!(names(&folder).len(), 3);
        folder.discard(&one);
        assert_eq!(names(&folder), [two.as_str(), "other"]);

        // Nobody else runs here, whoever published before.
        let endpoint = Endpoint::publish(data, Tool::Desktop, Path::new("cli")).unwrap();
        folder.discard_all(data);
        assert!(!folder.path().exists());
        drop(endpoint);
    }

    #[test]
    fn the_folder_stays_while_another_made_runs() {
        let temp = tempfile::tempdir().unwrap();
        let folder = Folder::new(temp.path().join("home"));
        let own = Folder::new_session().unwrap();
        // Its parent runs as long as this test does.
        let parent = crate::process_parent(std::process::id()).unwrap();
        let others = format!("made-{parent}-0123456789abcdef");
        for name in [&own, &others] {
            std::fs::create_dir_all(folder.path().join(SESSIONS).join(name)).unwrap();
        }
        folder.discard_beside(Some(&[ENDED, parent]));
        assert_eq!(names(&folder), [others.as_str()]);
        folder.discard_beside(None);
        assert_eq!(names(&folder), [others.as_str()]);
        // Known only by its session, not by what it published.
        folder.discard_beside(Some(&[ENDED]));
        assert_eq!(names(&folder), [others.as_str()]);
        folder.discard(&others);
        folder.discard_beside(Some(&[ENDED]));
        assert!(!folder.path().exists());
    }
}
