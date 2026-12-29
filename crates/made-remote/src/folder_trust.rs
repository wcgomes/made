//! The folders in which the user lets agents run in the chat (CV-11).
//!
//! An answer covers a repository with the worktrees that it lists itself, or,
//! outside a repository, a folder with those below it. In both cases another
//! repository inside is not covered. The user's home folder, and those above
//! it, are covered by themselves only, and only until Made ends.
//!
//! Every comparison is between resolved paths. What a folder says of itself is
//! never believed alone: a worktree belongs to a repository when each names
//! the other.
//!
//! It is here because a folder is looked at where it is: for an SSH tab the
//! companion does it, and the desktop compares the answer with what the user
//! said about that server.

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// What an answer about a folder covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reach {
    /// The repository whose git folder this is, with its linked worktrees.
    Repository,
    /// The folder and those below it, without repositories inside.
    Folder,
    /// The folder alone, and only until Made ends.
    FolderAlone,
}

impl Reach {
    pub fn name(self) -> &'static str {
        match self {
            Self::Repository => "repository",
            Self::Folder => "folder",
            Self::FolderAlone => "folder-alone",
        }
    }

    /// The reach of a stored answer.
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Repository, Self::Folder]
            .into_iter()
            .find(|reach| reach.name() == name)
    }
}

/// A folder that the user trusts.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedFolder {
    /// The git folder of a repository, otherwise the folder; resolved.
    pub path: PathBuf,
    pub reach: Reach,
}

/// What an answer about a folder would cover, before it is given.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Coverage {
    /// The folder that the question names.
    pub shown: PathBuf,
    pub answer: TrustedFolder,
}

impl Coverage {
    pub fn reach(&self) -> Reach {
        self.answer.reach
    }

    /// What the answer covers for a session in `folder`. `None` when the
    /// folder cannot be resolved.
    pub fn of(folder: &Path, home: Option<&Path>) -> Option<Self> {
        let folder = fs::canonicalize(folder).ok()?;
        let home = home.and_then(|home| fs::canonicalize(home).ok());
        let holds_home = |path: &Path| home.as_deref().is_some_and(|home| home.starts_with(path));
        if holds_home(&folder) {
            return Some(Self {
                shown: folder.clone(),
                answer: TrustedFolder {
                    path: folder,
                    reach: Reach::FolderAlone,
                },
            });
        }
        // A repository at the home folder or above would cover all of it.
        let top = folder
            .ancestors()
            .take_while(|path| !holds_home(path))
            .find(|path| fs::symlink_metadata(path.join(".git")).is_ok());
        let Some(top) = top else {
            return Some(Self {
                shown: folder.clone(),
                answer: TrustedFolder {
                    path: folder,
                    reach: Reach::Folder,
                },
            });
        };
        let (shown, path) = linked_to(top)
            .map(|git_folder| match git_folder.parent() {
                Some(main) if git_folder.ends_with(".git") => (main.to_path_buf(), git_folder),
                _ => (git_folder.clone(), git_folder),
            })
            .filter(|(main, _)| !holds_home(main))
            // The git folder of a repository by its own place: resolving it
            // would let a link stand for another repository.
            .unwrap_or_else(|| (top.to_path_buf(), top.join(".git")));
        Some(Self {
            shown,
            answer: TrustedFolder {
                path,
                reach: Reach::Repository,
            },
        })
    }

    /// Whether `trusted` covers what this is about.
    fn is_covered_by(&self, trusted: &TrustedFolder) -> bool {
        match (trusted.reach, self.answer.reach) {
            (Reach::Folder, Reach::Folder) => self.answer.path.starts_with(&trusted.path),
            (trusted_reach, reach) => trusted_reach == reach && trusted.path == self.answer.path,
        }
    }

    pub fn is_covered(&self, trusted: &[TrustedFolder]) -> bool {
        trusted.iter().any(|trusted| self.is_covered_by(trusted))
    }
}

/// The git folder of the repository that lists the worktree at `top` as its
/// own. `None` when `top` is no linked worktree, or only claims to be one.
fn linked_to(top: &Path) -> Option<PathBuf> {
    let own = top.join(".git");
    let named = small_file(&own)?;
    let entry = named.strip_prefix("gitdir:")?.trim();
    let entry = fs::canonicalize(top.join(entry)).ok()?;
    let list = entry.parent()?;
    if list.file_name()? != "worktrees" {
        return None;
    }
    let listed = small_file(&entry.join("gitdir"))?;
    let listed = entry.join(listed.trim());
    if listed.file_name()? != ".git" || fs::canonicalize(listed.parent()?).ok()? != top {
        return None;
    }
    Some(list.parent()?.to_path_buf())
}

/// The text of a small regular file. Never waits, as a pipe would make it.
fn small_file(path: &Path) -> Option<String> {
    const LIMIT: u64 = 8 * 1024;
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(LIMIT)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Place {
        _dir: tempfile::TempDir,
        home: PathBuf,
    }

    impl Place {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let home = fs::canonicalize(dir.path()).unwrap().join("home");
            fs::create_dir(&home).unwrap();
            Self { _dir: dir, home }
        }

        fn folder(&self, name: &str) -> PathBuf {
            let path = self.home.join(name);
            fs::create_dir_all(&path).unwrap();
            path
        }

        fn repository(&self, name: &str) -> PathBuf {
            self.folder(&format!("{name}/.git"));
            self.home.join(name)
        }

        /// What `git worktree add` writes, on both sides.
        fn worktree(&self, main: &Path, name: &str) -> PathBuf {
            let path = self.folder(name);
            let entry = main.join(".git/worktrees").join(name);
            fs::create_dir_all(&entry).unwrap();
            fs::write(path.join(".git"), format!("gitdir: {}\n", entry.display())).unwrap();
            fs::write(
                entry.join("gitdir"),
                format!("{}\n", path.join(".git").display()),
            )
            .unwrap();
            path
        }

        fn coverage(&self, folder: &Path) -> Coverage {
            Coverage::of(folder, Some(&self.home)).unwrap()
        }

        fn covers(&self, asked: &Path, later: &Path) -> bool {
            let answer = self.coverage(asked).answer;
            self.coverage(later).is_covered(&[answer])
        }
    }

    #[test]
    fn a_repository_is_covered_with_the_worktrees_it_lists() {
        let place = Place::new();
        let main = place.repository("app");
        let below = place.folder("app/src/deep");
        let linked = place.worktree(&main, "app-feature");
        assert_eq!(place.coverage(&below).shown, main);
        assert_eq!(place.coverage(&linked).shown, main);
        for (asked, later) in [
            (&main, &below),
            (&below, &main),
            (&main, &linked),
            (&linked, &main),
        ] {
            assert!(place.covers(asked, later));
        }
        assert!(!place.covers(&main, &place.repository("other")));
    }

    #[test]
    fn a_folder_that_only_claims_to_be_a_worktree_is_asked_about() {
        let place = Place::new();
        let main = place.repository("app");
        let linked = place.worktree(&main, "app-feature");
        let copy = place.folder("stranger");
        fs::copy(linked.join(".git"), copy.join(".git")).unwrap();
        assert!(!place.covers(&main, &copy));

        let unlisted = place.folder("unlisted");
        fs::write(
            unlisted.join(".git"),
            format!("gitdir: {}\n", main.join(".git/worktrees/none").display()),
        )
        .unwrap();
        assert!(!place.covers(&main, &unlisted));
        assert_eq!(place.coverage(&unlisted).shown, unlisted);
    }

    #[test]
    fn a_repository_that_lists_a_foreign_folder_does_not_cover_it() {
        let place = Place::new();
        let main = place.repository("app");
        let victim = place.repository("victim");
        let entry = main.join(".git/worktrees/victim");
        fs::create_dir_all(&entry).unwrap();
        fs::write(
            entry.join("gitdir"),
            victim.join(".git").display().to_string(),
        )
        .unwrap();
        assert!(!place.covers(&main, &victim));
    }

    #[test]
    fn a_folder_covers_those_below_it_but_no_repository_inside() {
        let place = Place::new();
        let notes = place.folder("notes");
        let below = place.folder("notes/2026/june");
        let clone = place.repository("notes/clone");
        assert_eq!(place.coverage(&notes).reach(), Reach::Folder);
        assert!(place.covers(&notes, &below));
        assert!(!place.covers(&below, &notes));
        assert!(!place.covers(&notes, &clone));
        assert!(!place.covers(&notes, &place.folder("notes-2")));
        let nested = place.repository("app/vendor/library");
        assert!(!place.covers(&place.repository("app"), &nested));
    }

    #[test]
    fn the_home_folder_and_those_above_it_are_covered_alone() {
        let place = Place::new();
        // Also when the home folder is a repository of its own.
        place.folder(".git");
        let home = place.home.clone();
        let below = place.folder("work");
        assert_eq!(place.coverage(&home).reach(), Reach::FolderAlone);
        assert!(place.covers(&home, &home));
        assert!(!place.covers(&home, &below));
        assert_eq!(place.coverage(&below).reach(), Reach::Folder);
        assert_eq!(place.coverage(&below).shown, below);
        let above = home.parent().unwrap();
        assert_eq!(place.coverage(above).reach(), Reach::FolderAlone);
        assert!(!place.covers(above, &home));
        // A worktree of that repository must not bring the home folder along.
        let linked = place.worktree(&home, "dotfiles");
        assert_eq!(place.coverage(&linked).shown, linked);
        assert!(!place.covers(&linked, &below));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_does_not_extend_the_answer() {
        use std::os::unix::fs::symlink;
        let place = Place::new();
        let trusted = place.folder("trusted");
        let outside = place.folder("outside");
        symlink(&outside, trusted.join("link")).unwrap();
        assert!(!place.covers(&trusted, &trusted.join("link")));

        let main = place.repository("app");
        let posing = place.folder("posing");
        symlink(main.join(".git"), posing.join(".git")).unwrap();
        assert!(!place.covers(&main, &posing));
        symlink(&main, place.home.join("app-link")).unwrap();
        assert!(place.covers(&main, &place.home.join("app-link")));
    }
}
