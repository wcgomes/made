# Proposal: New worktree from the Open workspace screen

## Intent

When the Open workspace screen shows a repository, the user can launch in an existing worktree or delete a linked one, but cannot create one; they have to leave Made for the terminal. The user asked for a way to create a new worktree there, choosing the branch it starts from, placed in a `worktrees` folder beside the project folder. The realized contract forbids the screen to create worktrees, so it must change first.

## Scope

New active change `open-workspace-new-worktree`. It targets two domains:

- `specs/made-ui-ux.md`: ADDED `Open Workspace New Worktree`; MODIFIED `Open Workspace Git Indicator and Worktrees` (the Worktrees list is shown at the top level of every working tree, also when the repository has no linked worktree, where it holds only the main worktree; the sentence that forbids creating worktrees and limits the screen to selection and deletion now also allows the creation of `Open Workspace New Worktree`; the `Subdirectory, single worktree and non-repository targets` scenario follows; all other text verbatim).
- `specs/ssh-remote-workspaces.md`: MODIFIED SSH-12 `Remote Open workspace browsing and Git parity` (the browse grant also permits reading the branch list of the launch target and creating one worktree the user asked for; "no worktree management other than that deletion" also excepts the creation; the `Remote git parity` scenario keeps "no git write" for selection only; one scenario added; all other text verbatim).

Conflicts flagged, not resolved here:

- The active change `git-discard-and-rich-preview` (and `explorer-editing-and-git-actions` before it) defines `Source control writes limited to branches`, which says Made performs no "worktree change". The realized worktree deletion (commit b73c9b6) already contradicts it. This change adds a second exception. Recommendation: when those changes are archived, scope that requirement to the explorer and git view, naming the Open workspace worktree deletion and creation as the only other git writes.
- SSH-04 `Remote Git parity`, in the realized `specs/ssh-remote-workspaces.md` and in both active deltas, says worktree creation or removal MUST NOT be added. The deletion already contradicts it. Recommendation: the same archive reconciliation scopes it to the tab's remote git view and names SSH-12's worktree deletion and creation.
- `specs/opencode-session-follow.md` scenario `Worktree lifecycle remains outside Made` says no create or remove action is available. The deletion already contradicts it; this change adds creation. Recommendation: the same archive reconciliation narrows it to the OpenCode session surfaces.

## Non-goals

- Checking out an existing branch in a new worktree, a detached worktree, choosing the folder, locking, moving, pruning or repairing worktrees.
- Fetching before creating; the base list shows only branches the repository already knows.
- Setting an upstream for the new branch, initializing submodules in it, or running hooks.
- Launching a program automatically after creation.
- Creating a worktree from the explorer, the git view or the branch list.
- Edits to realized `specs/<domain>.md` files, archived changes, the other active changes or `wiki/` before archive.

## Approach

The Worktrees list is shown at every repository root, even with only the main worktree. A `New worktree` icon action in its header opens a form inside that section with a branch name field and a `From` branch chooser listing the repository's local and remote-tracking branches. The resulting path is shown as the name is typed. Create runs one fixed, hardened `git worktree add` that creates the new branch at the chosen base, off the UI thread; on an SSH host the helper runs it on the server through a new browse operation, and a second new browse operation reads the branch list. The runner computes the worktree path itself from the repository's main worktree, so no caller can name another folder. On success the Worktrees list is read again and the new worktree is selected.

## Decision index

- **Path:** `<parent of the main worktree>/worktrees/<main worktree folder name>/<branch name with each "/" replaced by "-">`, chosen by the user (avoids collisions between repositories sharing a parent folder). The main worktree is the project folder even when the launch target is a linked worktree.
- **Branch:** the user names a new branch; it is created at the chosen base with no upstream (`--no-track`), so a branch made from `origin/main` does not track it. Existing branches are not checked out (user choice: new branch from a base).
- **Local and SSH:** both, the SSH side through the browse grant as the deletion does (user choice).
- **Entry point:** a `+` icon in the `WORKTREES` header, with the form opening inside that section. To keep it reachable, the list is now shown at every repository root, holding only the main worktree when there is no linked one (user's choice after the mockups; a toolbar icon was the first proposal).
- **Hardening:** the write follows `Hardened git branch writes` (hooks disabled, so `post-checkout` does not run; no submodule recursion; never forced) and, because it checks files out, is refused like a branch switch when the repository defines its own filter drivers.
- **Path computed by the runner:** the client sends only the repository folder, the new name and the base; the runner reads the worktree list to find the main worktree and derives the path, which bounds where a write can land.
- **Existing folder, registered path or branch:** Made refuses before git runs and makes the parent folders itself, because `git worktree add -b` creates the branch first and keeps it when it then refuses the folder or cannot create its parents (found while implementing and in review). A failure of git after that point (for example a full disk during checkout) can still leave the branch; that residual case is accepted.
- **After creation:** select the new worktree, launch nothing.

## Clarifications

- **Q:** Where does the new worktree go? **A:** `worktrees/<repo>/<branch>` beside the project folder.
- **Q:** New branch or existing branch? **A:** A new branch, named by the user, created from the chosen origin branch.
- **Q:** SSH too? **A:** Local and SSH.
