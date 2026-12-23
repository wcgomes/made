# Proposal: Commit History in REPOS

## Intent
`REPOS` shows only uncommitted changes. To understand how branches and merges relate, or what a commit did to a file, the user has to leave Made or read `git log` in the terminal.

## Scope
Split the git view body in two: the existing changes above, a `COMMITS` section below with the commit graph of local branches, remote-tracking branches and tags. A commit expands to the files it changed; a file opens in the full-left surface as the commit's change, as its content at the commit, or compared with the working tree. Local and SSH workspaces. Domains: `specs/made-ui-ux.md` (`Commit history section`, `When the commit list is read`, `Commit graph`, `Commit files`, `Commit file view`, `Commit history reads`) and `specs/ssh-remote-workspaces.md` (`Remote commit history (SSH-15)`).

## Non-goals
- Checkout, cherry-pick, revert, reset, tagging or any other git write from the commit list.
- Commit search, filters by branch or author, blame, file history, and comparison of two arbitrary commits.
- Fetching: remote commits are those the last fetch brought.
- Restoring the section's size or collapsed state after a restart.

## Approach
The commit list and a commit's files are new reads of the closed hardened set, answered off the UI thread. The graph is computed in the app from commit ids and parents. A commit's file reuses the existing diff view, tab member and SSH diff read with new compared sides. The visual reference is the VS Code source-control graph; the approved mock is https://claude.ai/artifact/KrnehRZwiNRiEEeRMJcmT8.

## Decision index
- **Compared state:** a commit is compared with its first parent, as VS Code does; a root commit shows its files as added. A merge therefore shows what it brought into the branch it was merged into.
- **References read before history:** a refresh first compares a fingerprint of `HEAD` and all references and walks the history again only when it differs, so frequent status reads stay cheap in large repositories.
- **Whole list on each page:** a further page re-reads the list with a higher limit instead of skipping, so a reference that moves between pages cannot duplicate or lose commits. Bounded to 5,000 commits.
- **Full object ids only:** reads accept no branch name or revision syntax, so nothing in a repository can be read as an option.
- **Files outside the explorer root:** counted, not listed or opened, as `Grouped changes` already does for changes.
- **Exceptions named in the new requirements:** `Git change diff view`, SSH-04 and `Calm Editor Visual System` keep their text; the new requirements name where commits differ (fixed content is never stale, lane colors). At archive those three get a reference to the exception.
- **Topological order:** as VS Code's graph; the mock interleaved branches by date only for illustration.
- **One member for the three file views:** `At commit` is a state of the diff member, not a second file view, so no new close or replace rules arise.
- **Retry after 30 seconds:** the first rest step SSH-04 uses for diffs, applied to local and SSH alike.

## Clarifications
- **Q:** What does comparing with the "next state" mean?
  **A:** The state before the commit: what the commit changed, the default of VS Code and similar tools.
- **Q:** Are SSH workspaces included?
  **A:** Yes, in this delivery.
- **Q:** What is the reference for the experience?
  **A:** VS Code, so that changes and merges are easy to follow.
- **Q:** Is the mock approved?
  **A:** Yes, with a smaller initial height for the section: it starts at one third of the body.
