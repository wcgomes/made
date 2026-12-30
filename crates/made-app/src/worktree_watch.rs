//! Tells which worktrees of a repository changed, from file events.
//!
//! The metadata of the repository is watched on every system: it is small, and
//! says when a worktree comes or goes and when one gets a commit, staged files
//! or another branch. The files of the worktrees are watched only where one
//! subscription covers a whole tree ([`made_platform::WATCHES_TREES`]).

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use made_explorer::root_switch::RootGeneration;
use made_explorer::{FsWatcher, Wake};

use crate::worktree::WorktreeSectionItem;

/// What has to be read again. The list is read each time; it is cheap.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Changes {
    /// The list alone.
    pub(crate) list: bool,
    /// The counts of every worktree.
    pub(crate) all: bool,
    /// The counts of these.
    pub(crate) worktrees: BTreeSet<PathBuf>,
}

impl Changes {
    pub(crate) fn is_empty(&self) -> bool {
        !self.list && !self.all && self.worktrees.is_empty()
    }

    pub(crate) fn add(&mut self, other: Self) {
        self.list |= other.list;
        self.all |= other.all;
        self.worktrees.extend(other.worktrees);
    }
}

/// The folders of one repository that matter.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Layout {
    common: PathBuf,
    /// The Git directory of each worktree, with its top level.
    git_dirs: Vec<(PathBuf, PathBuf)>,
    tops: Vec<PathBuf>,
    /// The branch of each worktree that has one.
    branches: Vec<(String, PathBuf)>,
    /// There is more than one row, so that counts show.
    counts: bool,
    contents: bool,
}

impl Layout {
    fn of(target: &Path, items: &[WorktreeSectionItem], contents: bool) -> Option<Self> {
        let common = made_remote::git::resolve_git_dirs(target)?.common_dir;
        let tops: Vec<PathBuf> = items
            .iter()
            .filter(|item| !item.missing)
            .take(crate::worktree::MAX_WORKTREE_COUNTS)
            .map(|item| item.path.clone())
            .collect();
        let git_dirs = tops
            .iter()
            .filter_map(|top| {
                let dirs = made_remote::git::resolve_git_dirs(top)?;
                Some((dirs.git_dir, top.clone()))
            })
            .collect();
        let branches = items
            .iter()
            .filter(|item| !item.missing && !item.detached)
            .filter_map(|item| Some((item.head.clone()?, item.path.clone())))
            .collect();
        // One worktree shows no counts, so its files do not matter.
        let counts = items.len() > 1;
        Some(Self {
            common,
            git_dirs,
            tops,
            branches,
            counts,
            contents: contents && counts,
        })
    }

    /// The folders to subscribe to, and whether with all below them.
    fn targets(&self) -> Vec<(PathBuf, bool)> {
        let mut targets: Vec<(PathBuf, bool)> = Vec::new();
        if self.contents {
            let inner = |top: &PathBuf| {
                self.tops
                    .iter()
                    .any(|other| other != top && top.starts_with(other))
            };
            let outer = self.tops.iter().filter(|top| !inner(top));
            targets.extend(outer.map(|top| (top.clone(), true)));
        }
        // Not where `refs` links to another tree.
        let branches = made_remote::git::refs_directory(&self.common);
        let metadata = [
            Some((self.common.clone(), false)),
            Some((self.common.join("worktrees"), true)),
            branches.map(|refs| (refs.join("heads"), true)),
        ];
        for (path, below) in metadata.into_iter().flatten() {
            let covered = targets
                .iter()
                .any(|(known, all)| *all && path.starts_with(known));
            if !covered && path.is_dir() {
                targets.push((path, below));
            }
        }
        targets
    }

    fn worktree_of(&self, git_dir: &Path) -> Option<&PathBuf> {
        self.git_dirs
            .iter()
            .find(|(known, _)| known == git_dir)
            .map(|(_, top)| top)
    }

    /// What an event at `path` means.
    fn changes(&self, path: &Path) -> Changes {
        let mut changes = Changes::default();
        if let Ok(rest) = path.strip_prefix(&self.common) {
            let names: Vec<&str> = rest
                .components()
                .filter_map(|part| match part {
                    Component::Normal(name) => name.to_str(),
                    _ => None,
                })
                .collect();
            match names[..] {
                ["worktrees"] | ["worktrees", _] => changes.list = true,
                ["worktrees", name, "gitdir" | "locked"] if !name.is_empty() => {
                    changes.list = true;
                }
                ["worktrees", name, file] if tells_state(file) => {
                    match self.worktree_of(&self.common.join("worktrees").join(name)) {
                        Some(top) => {
                            changes.worktrees.insert(top.clone());
                        }
                        None => changes.list = true,
                    }
                }
                // A commit moves its branch last, after its hooks ran.
                ["refs", "heads", ref branch @ ..] => {
                    let branch = branch.join("/");
                    let on = self.branches.iter().find(|(name, _)| *name == branch);
                    changes.worktrees.extend(on.map(|(_, top)| top.clone()));
                }
                [file] if tells_state(file) => match self.worktree_of(&self.common) {
                    Some(top) => {
                        changes.worktrees.insert(top.clone());
                    }
                    None => changes.list = true,
                },
                _ => {}
            }
            return changes;
        }
        // Worktrees nest: the innermost one has the file.
        let top = self
            .tops
            .iter()
            .filter(|top| path.starts_with(top))
            .max_by_key(|top| top.components().count());
        if let Some(top) = top {
            changes.worktrees.insert(top.clone());
            changes.list = path == top.as_path();
        }
        changes
    }
}

/// Whether a file of a Git directory says what is checked out or staged.
fn tells_state(name: &str) -> bool {
    name == "index" || (name.ends_with("HEAD") && name != "FETCH_HEAD" && name != "ORIG_HEAD")
}

/// The subscriptions of one repository.
pub(crate) struct WorktreeWatcher {
    files: FsWatcher,
    layout: Layout,
    targets: Vec<(PathBuf, bool)>,
}

impl std::fmt::Debug for WorktreeWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorktreeWatcher")
            .field("targets", &self.targets)
            .finish_non_exhaustive()
    }
}

impl WorktreeWatcher {
    /// Watch the repository of `target`, whose worktrees are `items`. Falls
    /// back to its metadata alone when the files cannot be watched.
    fn start(layout: Layout, wake: &Wake) -> Option<Self> {
        let targets = layout.targets();
        let mut files = FsWatcher::new_detached(&layout.common, RootGeneration::INITIAL).ok()?;
        if files.watch_paths(&targets).is_err() {
            if !layout.contents {
                return None;
            }
            let layout = Layout {
                contents: false,
                ..layout
            };
            return Self::start(layout, wake);
        }
        files.set_wake(wake.clone());
        Some(Self {
            files,
            layout,
            targets,
        })
    }

    /// Whether nothing that shows is left to a timer: one worktree has no
    /// counts, and those of several change with their files.
    pub(crate) fn sees_all(&self) -> bool {
        self.layout.contents || !self.layout.counts
    }

    /// What changed since the last call.
    pub(crate) fn changes(&mut self) -> Changes {
        let mut changes = Changes::default();
        for event in self.files.poll_all() {
            if event.is_rescan() {
                changes.list = true;
                changes.all = true;
                continue;
            }
            for path in [Some(event.path.as_path()), event.previous_path()]
                .into_iter()
                .flatten()
            {
                // The folder went, and its subscription with it.
                if self.targets.iter().any(|(known, _)| known == path) && !path.is_dir() {
                    self.targets.clear();
                }
                changes.add(self.layout.changes(path));
            }
        }
        changes
    }
}

/// A watcher that was asked for, with what for: `None` when it failed.
#[derive(Debug)]
pub(crate) struct Built(Layout, Option<WorktreeWatcher>);

/// The watcher of the repository on view, replaced when its worktrees change.
/// It starts and ends on threads of its own: a subscription can take seconds on
/// a busy Mac, and the reads must not wait for it.
#[derive(Default)]
pub(crate) struct WatcherSlot {
    watcher: Option<WorktreeWatcher>,
    building: bool,
    /// What could not be watched as asked, so it is not tried on every read.
    refused: Option<Layout>,
}

impl WatcherSlot {
    pub(crate) fn stop(&mut self) {
        self.refused = None;
        if let Some(watcher) = self.watcher.take() {
            let _ = std::thread::Builder::new()
                .name("made-worktree-unwatch".to_owned())
                .spawn(move || drop(watcher));
        }
    }

    pub(crate) fn watcher(&mut self) -> Option<&mut WorktreeWatcher> {
        self.watcher.as_mut()
    }

    /// Watch what `items` need. `built` gets a new watcher, for [`Self::adopt`].
    pub(crate) fn follow(
        &mut self,
        target: &Path,
        items: &[WorktreeSectionItem],
        contents: bool,
        wake: Wake,
        built: impl FnOnce(Built) + Send + 'static,
    ) {
        if self.building {
            // Whoever adopts it follows again.
            return;
        }
        let Some(layout) = Layout::of(target, items, contents) else {
            self.stop();
            return;
        };
        if self.refused.as_ref() == Some(&layout) {
            return;
        }
        if let Some(watcher) = self.watcher.as_mut() {
            if watcher.layout.contents == layout.contents && watcher.targets == layout.targets() {
                watcher.layout = layout;
                return;
            }
        }
        let old = self.watcher.take();
        self.building = std::thread::Builder::new()
            .name("made-worktree-watch".to_owned())
            .spawn(move || {
                // First, as both at once would need twice the watches.
                drop(old);
                let watcher = WorktreeWatcher::start(layout.clone(), &wake);
                built(Built(layout, watcher));
            })
            .is_ok();
    }

    /// Use the watcher that was asked for.
    pub(crate) fn adopt(&mut self, Built(layout, watcher): Built) {
        self.building = false;
        let granted = watcher
            .as_ref()
            .is_some_and(|watcher| watcher.layout.contents == layout.contents);
        self.refused = (!granted).then_some(layout);
        self.watcher = watcher;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(contents: bool) -> Layout {
        let [main, inner, beside] = ["/r", "/r/.claude/worktrees/foo", "/other"].map(PathBuf::from);
        let common = main.join(".git");
        let own = |name: &str| common.join("worktrees").join(name);
        Layout {
            git_dirs: vec![
                (common.clone(), main.clone()),
                (own("foo"), inner.clone()),
                (own("other"), beside.clone()),
            ],
            branches: vec![
                ("main".to_owned(), main.clone()),
                ("feat/foo".to_owned(), inner.clone()),
            ],
            tops: vec![main, inner, beside],
            common,
            counts: true,
            contents,
        }
    }

    #[test]
    fn an_event_names_the_worktree_it_changes() {
        let layout = layout(true);
        let of = |path: &str| {
            let changes = layout.changes(Path::new(path));
            assert!(!changes.all);
            let worktrees: Vec<_> = changes.worktrees.into_iter().collect();
            (changes.list, worktrees)
        };
        let only = |top: &str| (false, vec![PathBuf::from(top)]);
        assert_eq!(of("/r/src/a.rs"), only("/r"));
        assert_eq!(
            of("/r/.claude/worktrees/foo/a.rs"),
            only("/r/.claude/worktrees/foo")
        );
        assert_eq!(of("/other/a.rs"), only("/other"));
        assert_eq!(of("/other"), (true, vec![PathBuf::from("/other")]));
        assert_eq!(of("/r/.git/index"), only("/r"));
        assert_eq!(of("/r/.git/worktrees/other/HEAD"), only("/other"));
        assert_eq!(of("/r/.git/refs/heads/main"), only("/r"));
        assert_eq!(
            of("/r/.git/refs/heads/feat/foo"),
            only("/r/.claude/worktrees/foo")
        );
        for list in [
            "/r/.git/worktrees",
            "/r/.git/worktrees/new",
            "/r/.git/worktrees/other/gitdir",
            "/r/.git/worktrees/new/HEAD",
        ] {
            assert_eq!(of(list), (true, vec![]), "{list}");
        }
        for quiet in [
            "/r/.git",
            "/r/.git/index.lock",
            "/r/.git/FETCH_HEAD",
            "/r/.git/objects/ab/cd",
            "/r/.git/logs/HEAD",
            "/r/.git/refs/heads/main.lock",
            "/r/.git/refs/remotes/origin/main",
            "/r/.git/worktrees/other/logs/HEAD",
            "/elsewhere/a",
        ] {
            assert_eq!(of(quiet), (false, vec![]), "{quiet}");
        }
    }

    #[test]
    fn a_tree_is_subscribed_to_once_and_only_with_contents() {
        let watched: Vec<_> = layout(true).targets();
        let trees = ["/r", "/other"].map(|top| (PathBuf::from(top), true));
        assert_eq!(watched, trees);
        // None of these folders exist.
        assert_eq!(layout(false).targets(), []);
    }
}
