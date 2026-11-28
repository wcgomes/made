//! Whether git can restore everything a permanent deletion would remove.
//!
//! A deletion with no trash is recoverable from git only when the entry is
//! inside a working tree and every file and symlink under it is tracked and
//! unmodified, with nothing staged, conflicted, untracked or ignored, none
//! flagged assume-unchanged or skip-worktree, and no submodule or empty folder
//! in it (git records no empty folders). Everything the determination cannot
//! settle is [`Recoverability::NotRecoverable`]: git missing, a read that
//! fails, is refused or runs out of time, an entry outside every working tree.
//!
//! The determination only reads. It runs two fixed reads of the closed read
//! set ([`GitCommand::RecoverFiles`] and [`GitCommand::RecoverStatus`], with
//! `rev-parse --show-toplevel` before them) under the hardening of every read:
//! overridden configuration, a scrubbed environment, no optional locks and a
//! bounded output and time. A symlink is judged as the link, by its own path,
//! and never by its target; the walk for empty folders does not follow links.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crate::git::{GitCommand, GitRunError, GitRunner, Run};

/// Wall-clock bound for the whole determination on a runner that sets no
/// deadline.
const DEFAULT_DEADLINE: Duration = Duration::from_secs(30);

/// Largest output read from either read, in bytes.
const MAX_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;

/// Most entries the walk for empty folders looks at.
const MAX_WALK_ENTRIES: usize = 500_000;

/// How far into a `.git` file the `gitdir:` line is looked for.
const GITFILE_BYTES: u64 = 4096;

/// Answer of the determination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recoverability {
    /// Git restores everything the deletion would remove.
    Recoverable,
    /// It does not, or it could not be determined; why, in a few words.
    NotRecoverable(&'static str),
}

impl Recoverability {
    /// Whether git restores everything.
    pub const fn is_recoverable(self) -> bool {
        matches!(self, Self::Recoverable)
    }
}

impl GitRunner {
    /// Whether git can restore everything deleting `entry` would remove.
    ///
    /// `entry` is an absolute path; a symlink is judged as the link. Only
    /// hardened read-only git reads run, and every undetermined case,
    /// including a failed or timed-out read, is not recoverable.
    pub fn recoverability(&self, entry: &Path) -> Recoverability {
        match self.determine(entry) {
            Ok(()) => Recoverability::Recoverable,
            Err(reason) => Recoverability::NotRecoverable(reason),
        }
    }

    fn determine(&self, entry: &Path) -> Result<(), &'static str> {
        let limits = self.limits();
        let deadline = Instant::now() + limits.deadline.unwrap_or(DEFAULT_DEADLINE);
        let max_output = limits
            .max_output_bytes
            .map_or(MAX_OUTPUT_BYTES, |cap| cap.min(MAX_OUTPUT_BYTES));

        let metadata = fs::symlink_metadata(entry).map_err(|_| "the entry cannot be read")?;
        let name = entry
            .file_name()
            .filter(|name| *name != "." && *name != "..")
            .ok_or("the entry has no name")?;
        if is_dot_git(name) {
            return Err("the entry is a .git");
        }
        // The entry's own path under its canonical parent: a symlink at the
        // end of the path is the entry, never its target.
        let parent = fs::canonicalize(entry.parent().ok_or("the entry has no folder")?)
            .map_err(|_| "the entry's folder cannot be resolved")?;

        // The working tree that holds the entry. It is read from the parent,
        // so an entry that is itself a repository is not mistaken for the
        // working tree that holds it.
        let toplevel = {
            let run = Run::read(GitCommand::ShowToplevel, &[], Some(max_output));
            let output = self
                .spawn(&run, &[], &parent, false, Some(deadline))
                .map_err(|error| read_failure(&error, "the entry is outside a working tree"))?;
            let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if text.is_empty() {
                return Err("the entry is outside a working tree");
            }
            fs::canonicalize(&text).map_err(|_| "the working tree cannot be resolved")?
        };
        let relative = parent
            .join(name)
            .strip_prefix(&toplevel)
            .map_err(|_| "the entry is outside the working tree")?
            .to_path_buf();
        if relative.as_os_str().is_empty() {
            return Err("the entry is a working tree itself");
        }
        if lies_inside_submodule(&toplevel) {
            return Err("the entry lies inside a submodule");
        }
        // A submodule whose `.git` is a folder has no gitfile to tell by:
        // ask git for its superproject. An answer that cannot be had is not
        // an answer.
        let superproject = Run::read(GitCommand::SuperprojectRoot, &[], Some(max_output));
        let answer = self
            .spawn(&superproject, &[], &toplevel, false, Some(deadline))
            .map_err(|error| read_failure(&error, "the superproject cannot be read"))?;
        if !answer.stdout.iter().all(u8::is_ascii_whitespace) {
            return Err("the entry lies inside a submodule");
        }
        let operands: [OsString; 1] = [relative.into_os_string()];

        // 1. Every tracked path under the entry, with its flags.
        let files = Run {
            literal_pathspecs: true,
            ..Run::read(GitCommand::RecoverFiles, &operands, Some(max_output))
        };
        let listing = self
            .spawn(&files, &[], &toplevel, false, Some(deadline))
            .map_err(|error| read_failure(&error, "the tracked files cannot be read"))?;
        let tracked = judge_tracked(&listing.stdout)?;
        if tracked == 0 {
            // Nothing is tracked there: untracked, ignored or an empty folder.
            return Err("nothing under the entry is tracked");
        }

        // 2. Anything modified, staged, conflicted, untracked or ignored. The
        // working-tree comparison neutralizes repository-defined filters and
        // is refused when that cannot be done safely.
        let mut overrides = self
            .filter_overrides(&toplevel, false, Some(deadline))
            .map_err(|error| read_failure(&error, "the file filters cannot be read"))?;
        // A repository that ignores file modes would hide a changed mode.
        overrides.push("core.filemode=true".to_owned());
        let status = Run {
            literal_pathspecs: true,
            ..Run::read(GitCommand::RecoverStatus, &operands, Some(max_output))
        };
        let changes = self
            .spawn(&status, &overrides, &toplevel, false, Some(deadline))
            .map_err(|error| read_failure(&error, "the status cannot be read"))?;
        if !changes.stdout.is_empty() {
            return Err("something under the entry is changed, untracked or ignored");
        }

        // 3. Git records no empty folders, and never lists a `.git`: neither is
        // restored, and neither is visible to the reads above.
        if metadata.is_dir() {
            inspect_tree(&parent.join(name), deadline)?;
        }
        Ok(())
    }
}

/// Why a read that did not answer settles nothing.
fn read_failure(error: &GitRunError, failed: &'static str) -> &'static str {
    match error {
        GitRunError::Spawn(_) => "git is unavailable",
        GitRunError::Deadline => "git did not answer in time",
        GitRunError::OutputLimit => "git's answer is too large",
        GitRunError::UnsafeFilter => "a repository file filter cannot be disabled",
        _ => failed,
    }
}

/// Read the flags of every tracked path: how many there are, or why one of
/// them settles that git cannot restore the entry.
fn judge_tracked(listing: &[u8]) -> Result<usize, &'static str> {
    let mut count = 0;
    for record in listing.split(|byte| *byte == 0).filter(|r| !r.is_empty()) {
        // `<tag> <mode> <object> <stage>\t<path>`
        let text = String::from_utf8_lossy(record);
        let (meta, _) = text
            .split_once('\t')
            .ok_or("git's file list is not understood")?;
        let mut fields = meta.split(' ');
        let (Some(tag), Some(mode), Some(_object), Some(stage), None) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            return Err("git's file list is not understood");
        };
        if stage != "0" {
            return Err("an entry is conflicted");
        }
        if mode == "160000" {
            return Err("the entry holds a submodule");
        }
        // `H` is a plain cached entry. A lowercase tag is assume-unchanged,
        // `S` skip-worktree, `M` unmerged, `R` removed, `C` modified.
        if tag != "H" {
            return Err("an entry is flagged or not plainly tracked");
        }
        count += 1;
    }
    Ok(count)
}

/// Whether `toplevel` is the working tree of a submodule: its `.git` is a file
/// that points into a `modules` directory of the superproject. A linked
/// worktree's `.git` file points into `worktrees` and is not one. Anything that
/// cannot be read counts as a submodule.
fn lies_inside_submodule(toplevel: &Path) -> bool {
    use std::io::Read;
    let git = toplevel.join(".git");
    let Ok(metadata) = fs::symlink_metadata(&git) else {
        return true;
    };
    if metadata.is_dir() {
        return false;
    }
    if !metadata.is_file() {
        return true;
    }
    let mut text = String::new();
    let read = fs::File::open(&git)
        .and_then(|file| file.take(GITFILE_BYTES).read_to_string(&mut text))
        .is_ok();
    if !read {
        return true;
    }
    let Some(target) = text
        .lines()
        .find_map(|line| line.strip_prefix("gitdir:"))
        .map(str::trim)
    else {
        return true;
    };
    Path::new(target)
        .components()
        .any(|component| component.as_os_str() == "modules")
}

/// Whether `name` is `.git` in any letter case, as a filesystem that folds case
/// or drops trailing dots and spaces would read it.
fn is_dot_git(name: &std::ffi::OsStr) -> bool {
    name.to_string_lossy()
        .trim_end_matches(['.', ' '])
        .eq_ignore_ascii_case(".git")
}

/// Walk the folder `root`: it must hold no `.git` (folder, file or gitfile) at
/// any depth, and no folder at all, itself included, may be empty. Links are
/// never followed, so a link to a folder is one entry. Running out of time or
/// entries settles nothing.
fn inspect_tree(root: &Path, deadline: Instant) -> Result<(), &'static str> {
    let mut pending: Vec<PathBuf> = vec![root.to_path_buf()];
    let mut seen = 0_usize;
    while let Some(folder) = pending.pop() {
        if Instant::now() >= deadline {
            return Err("git did not answer in time");
        }
        let mut entries = fs::read_dir(&folder).map_err(|_| "a folder cannot be read")?;
        let mut empty = true;
        for entry in entries.by_ref() {
            let entry = entry.map_err(|_| "a folder cannot be read")?;
            empty = false;
            seen += 1;
            if seen > MAX_WALK_ENTRIES {
                return Err("the entry holds too many files to check");
            }
            if is_dot_git(&entry.file_name()) {
                return Err("the entry holds a .git");
            }
            let kind = entry.file_type().map_err(|_| "a file cannot be read")?;
            if kind.is_dir() {
                pending.push(entry.path());
            }
        }
        if empty {
            return Err("the entry holds an empty folder");
        }
    }
    Ok(())
}
