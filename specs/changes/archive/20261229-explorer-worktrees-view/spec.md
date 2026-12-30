# Change Spec: explorer-worktrees-view

## ADDED Requirements

### Requirement: Explorer worktrees section
Domain: `specs/made-ui-ux.md`.

While the file-tree view (`EXPLORER`) shows for a git repository with more than one non-bare worktree, its body MUST split into the file tree above and a `WORKTREES` section anchored at the bottom. When the active root is not inside a git repository, or the repository has at most one non-bare worktree, the `WORKTREES` section MUST NOT appear and the file tree MUST fill the body. The `WORKTREES` section MUST NOT appear in the git view (`REPOS`).

The section header MUST be a `24px` control separated from the file tree by a `1px` `BORDER_HEADER` line, showing the thin stroked disclosure triangle, the `WORKTREES` section label and the non-bare worktree count `(N)`. Activating the header by pointer, Enter or Space MUST collapse and restore the section. While collapsed, only the `24px` header row MUST show, with a quiet right-aligned summary of known nonzero uncommitted changes summed across all listed worktrees (the `SourceControl` change-type icon with colored rings matching `REPOS` + `1 change` or `N changes`, omitted when the sum is zero or all counts are unknown; failed or pending rows do not suppress known nonzero counts from other rows; when the list read itself failed, a quiet right-aligned `unavailable` label with the failure reason in its tooltip appears instead), and the file tree MUST take the remaining height. While expanded, the section MUST start at the natural height of its rows up to 5 visible rows (`24px` header + `min(N, 5) * 24px` + `8px` vertical padding) without reducing the file tree below `60px`, growing or shrinking automatically as worktrees are added or removed until the user drags the divider, and MUST scroll within its own area using the floating overlay scrollbar when more rows exist. A hover-only divider between the tree and the section (matching the explorer and commit-history dividers) MUST allow pointer resizing while keeping at least `60px` for the file tree and `48px` (including the `24px` header) for the section; when total body height is below `108px`, the section clamps to `(body - 60px).max(24px)` (or half the body when below `48px`). Once dragged, the divider MUST preserve its share of the body height on resize, as `Commit history section` does. Collapsed state and dragged height share MUST be kept per workspace across view switches and root changes while open and MUST NOT be restored after a restart.

The list MUST show the main worktree first (or the first non-bare worktree first in a bare repository), followed by each linked worktree in the order the repository reports them. Each row MUST be `24px` high with the `4px` inset and the radius-6 `BG_HOVER` hover and inset `BG_SELECTED` active fills, painting no row focus outline (extending the row-outline exception of `Keyboard Focus and Accessibility`). Each row MUST show a monochrome repository icon (`GitRepository`) for the main worktree or monochrome linked-worktree icon (`LinkedWorktree`) for a linked worktree (tinted `ACCENT` when selected and matching the session worktree, `INFO` when selected and peeking, `TEXT_TERTIARY` otherwise), the worktree folder name sanitized and truncated, the branch name (including an unborn branch name when known) or 8-character detached commit id in muted secondary text (never the words "Detached HEAD"), a quiet `session` badge (`Terminal` icon + `session` text in `ACCENT` on `ACCENT_TINT` fill, never color alone) on the worktree containing the workspace's session root, and a right-aligned change indicator (the `SourceControl` change-type icon with colored rings matching `REPOS` — green top for untracked/staged, amber right for modified, red bottom for conflicts — + `TEXT_TERTIARY` total count equal to `conflicted + staged + modified + untracked`, matching `Open Workspace Change Pills`) only when that count is nonzero. A clean, pending or failed worktree MUST show no count and no `0`. Hovering a row MUST show a tooltip with its sanitized full path and, when its count is nonzero, a second line with the `Changes: ...` breakdown of `Open Workspace Change Pills`. The row for the currently viewed worktree MUST use the inset `BG_SELECTED` fill and primary text. A worktree whose directory is missing or unreadable MUST show `missing`, MUST NOT be selectable, and MUST NOT change the viewed root.

The list MUST be one keyboard Tab stop: Up, Down, Home and End move between rows, and Enter or Space activates the reached row. Activating the already-viewed row MUST be a no-op. Activating a non-missing worktree row MUST set the viewed worktree override to that worktree's top-level path when it differs from the session root's worktree, or clear the override and restore the exact session root (including any subdirectory) when it is the session root's worktree. Changing the viewed worktree MUST update both `EXPLORER` and `REPOS` (`Changes`, sync strip, `COMMITS` and `Branch switcher`), MUST follow existing `Unsaved Edits Protection` root-switch retention (preserving dirty or already-retained documents while clearing clean previews and open git diffs), and MUST NOT change the terminal, shell cwd or agent session. The section MUST NOT offer or perform worktree creation, deletion, pruning, locking, moving or merging.

#### Scenario: Single-worktree, bare-with-one-linked, and non-repository folders omit the section
- Given a plain non-git folder, a git repository with no linked worktrees, and a bare repository with only one linked worktree
- When the `EXPLORER` view shows for each
- Then no `WORKTREES` section or divider appears and the file tree fills the card body

#### Scenario: Multi-worktree repository shows the section and switches both views
- Given a workspace whose session root is the main worktree `made` on `main` (clean), and linked worktrees `subagent-auth` (on `feat/subagent-auth` with 4 uncommitted changes) and `subagent-tests` (detached at `a1b2c3d0` with 1 change)
- When `EXPLORER` shows and the user activates `subagent-auth`, then switches to `REPOS`, then activates `subagent-auth` again in `EXPLORER`
- Then `WORKTREES (3)` appears at the bottom of `EXPLORER` with `made` marked `session` and selected with no `0`, `subagent-auth` showing `4` (with full path and breakdown in tooltip) and `subagent-tests` showing `a1b2c3d0` and `1`; activating `subagent-auth` updates `EXPLORER` and `REPOS` to `subagent-auth` with no `WORKTREES` section in `REPOS`, activating the already-viewed row does nothing, and the terminal stays in `made`

#### Scenario: Collapse, resize, scroll bounds, keyboard navigation and non-persistence
- Given `EXPLORER` showing `WORKTREES (7)` with 7 uncommitted changes across worktrees
- When the user verifies initial height shows 5 rows with vertical scroll, drags the divider toward both edges, collapses `WORKTREES`, restores it, focuses the list by keyboard, moves with Down/End and activates with Enter, and later restarts Made
- Then the initial height fits 5 rows without starving the tree below `60px`, dragging clamps to at least `60px` for the tree and `48px` for `WORKTREES`, collapsing leaves a `24px` footer row showing the `SourceControl` change-type icon and `7 changes` while the tree fills the body, restoring preserves the dragged height share, keyboard activation switches the viewed worktree, and restart does not restore the collapsed state, dragged share or peek override

#### Scenario: Clean, pending, failed, unborn and missing worktree rows
- Given a multi-worktree repository containing a clean worktree, a worktree with a pending status read, one with a failed status read, one with an unborn branch `draft`, and one whose directory was removed on disk
- When `WORKTREES` renders and the user clicks or presses Enter on the removed row
- Then clean, pending and failed rows show no count and no `0`, the unborn row shows `draft`, the removed row shows `missing` and is non-selectable, and activating it does not change the viewed root

#### Scenario: Session in a subdirectory preserves exact session root on return
- Given a workspace whose session root is `/work/made/crates/made-app` inside the main worktree `/work/made`, and a linked worktree `/work/wt/subagent-auth`
- When the user selects `subagent-auth` and then selects `made` in `WORKTREES`
- Then `made` carries the `session` badge, selecting `subagent-auth` views `/work/wt/subagent-auth`, and selecting `made` clears the override and restores `/work/made/crates/made-app`

### Requirement: Worktree peek strip and return
Domain: `specs/made-ui-ux.md`.

Whenever the workspace has an active viewed-worktree override (`viewed != session`), a `24px` peek strip MUST appear directly below the explorer card header in both `EXPLORER` and `REPOS` (above the sync strip in `REPOS`, above the file tree in `EXPLORER`), as an explicit conditional exception to the persistent-status-bar ban of `Minimal Workspace Layout`. When no override is active (`viewed == session`), the strip MUST NOT appear and MUST take zero height.

The strip MUST use the calm `INFO_TINT` surface with a subtle bottom border, a monochrome linked-worktree icon and left-side context text (`Outside session (<session-folder>)` in both `EXPLORER` and `REPOS`, eliding cleanly in narrow widths), and a right-aligned keyboard-reachable return button labeled `Session` with a return-arrow glyph (collapsing to icon-only when width cannot fit the label) whose tooltip is `Return to session worktree: <session-root-name>` (plus the full sanitized path on a second line when the session root is a subdirectory). Activating `Session` by pointer, Enter or Space MUST clear the override and restore the exact session root (including any subdirectory) in both `EXPLORER` and `REPOS` without changing the terminal. If the session root itself was removed on disk before returning, clearing the override MUST hand off to the existing unavailable-root presentation rather than remaining stuck in peek mode.

While a peek override is active:
- File previews, edits, explorer file operations, git diffs, discards, branch operations and sync actions MUST target the currently viewed worktree under their existing safety and trust rules.
- Switching into or out of a peek MUST follow `Unsaved Edits Protection`, `File View and Editing` and `Git change diff view`: a document with unsaved edits (or already retained) stays open intact, while a clean file preview and any open git diff clear on root switch.
- The session continues to own terminal and workspace-tab identity: a follow-up shell started after a clean TUI exit, the workspace tab tooltip (`Workspace tab tooltip`), and the tab context menu `Open in current path` action MUST use the session root rather than the peeked worktree. Using Explorer's `Set as terminal folder` on a folder inside the peeked worktree still sends `cd` to a running shell as `Explorer File Operations` defines, which moves the session root there and clears the peek.
- Open Workspace worktree deletion (`Open Workspace Git Indicator and Worktrees`) MUST refuse deleting either the workspace's session worktree or its currently peeked worktree while that tab is open.
- Diagnostics MUST keep reporting the session root as the effective root (with its root source and worktree metadata) and MUST additionally display the active peeked worktree path as a `viewed worktree` line.

Whenever the workspace's owning session root changes to a different directory through any directory-follow source (shell directory follow, OpenCode, Claude Code, Grok Build, Antigravity or Codex session/view follow), Made MUST clear the peek override and follow the new session root. Reports that keep the same session root (including an agent disconnect that falls back to a shell cwd equal to the previous session root), or edits in sibling worktrees, MUST NOT clear an active peek. If the currently peeked worktree directory disappears on disk or is removed from `git worktree list`, Made MUST automatically clear the peek override, return `EXPLORER` and `REPOS` to the session root, and show a dismissible `WARNING_TINT` notice inside the explorer card (`Worktree <name> was removed — returned to session.`, persisting across `EXPLORER`/`REPOS` toggle until dismissed or next worktree switch) while leaving the terminal and unsaved edits untouched.

#### Scenario: Peek strip shows in both modes, collapses cleanly when narrow, and returns in one click
- Given a workspace with session root `made (main)` currently peeking linked worktree `subagent-auth`
- When the user views `REPOS`, narrows the explorer card until `Session` no longer fits beside the elided label, switches to `EXPLORER`, and activates the return button
- Then the `24px` peek strip appears directly below the header in both views (`Outside session (made)` in both `EXPLORER` and `REPOS`), narrows cleanly to the return-arrow icon with tooltip `Return to session worktree: made`, and activating it removes the strip and restores `made (main)` in both views while the terminal stays untouched

#### Scenario: Writes and file operations target the peeked worktree while tab identity stays on the session
- Given a workspace with session root `made` currently peeking `subagent-auth`, with an active shell or TUI in `made`
- When the user edits a file, views a diff or runs a branch/discard/sync action in the explorer card, checks the workspace tab tooltip and Diagnostics, triggers `Open in current path`, and tries to delete either `made` or `subagent-auth` from Open Workspace
- Then explorer/REPOS operations act on `subagent-auth`, the tab tooltip and `Open in current path` use `made`, Diagnostics reports `made` as the session root plus `subagent-auth` as `viewed worktree`, a clean TUI exit spawns its follow-up shell in `made`, and Open Workspace refuses deleting both `made` and `subagent-auth`

#### Scenario: Clean file and diff clear on switch while unsaved edits survive
- Given a clean open file in `made`, separately an open git diff in `made`, and separately a file with unsaved edits in `made`
- When the user peeks `subagent-auth` and later returns to `Session`
- Then the clean file and git diff clear on root switch, while the file with unsaved edits remains open and intact without losing edits

#### Scenario: Session root change from any follow source clears the peek while same-root heartbeats preserve it
- Given a workspace with session root `made` currently peeking `subagent-auth`
- When the shell or an integrated agent (OpenCode, Claude Code, Grok Build, Antigravity or Codex) re-reports `made` (or disconnects and falls back to shell cwd `made`), and later the shell `cd`s to `/work/other` or an agent switches to `/work/wt/feature-b`
- Then the same-root report and same-root disconnect fallback keep the peek on `subagent-auth` active, whereas changing the session root to a different folder clears the peek and follows the new session root

#### Scenario: Deleted peeked worktree returns automatically to session
- Given a workspace with session root `made` currently peeking `subagent-auth` while a file with unsaved edits is open
- When a subagent removes `subagent-auth` from disk (with or without pruning git metadata)
- Then the explorer automatically returns to `made`, removes the peek strip, shows the dismissible `WARNING_TINT` notice `Worktree subagent-auth was removed — returned to session.` across `EXPLORER` and `REPOS`, and keeps the terminal and unsaved edits intact

#### Scenario: Returning when the session root itself disappeared
- Given a workspace whose session root `made` was deleted on disk while peeking `subagent-auth`
- When the user activates `Session`
- Then the peek override clears, the peek strip disappears, and the existing unavailable-root notice reports `made` as missing while the terminal keeps running

### Requirement: Worktree list and change count reads
Domain: `specs/made-ui-ux.md`.

Worktree discovery and per-worktree change counts for the explorer MUST run off the UI thread, MUST be bounded, MUST use only hardened read-only git reads (`git worktree list --porcelain` and bounded per-worktree `git status` with hooks and repository-scoped filters disabled as `Hardened read-only git reads` requires), and MUST discard stale results from an earlier root, generation or connection. At most one worktree refresh MUST run at a time per workspace.

Refreshes MUST run only for the active focused workspace: immediately when entering a git repository, when `EXPLORER` is shown, when `WORKTREES` is expanded, when `Branch switcher` opens, after a git status update or branch write, and on reconnect; and on a low-frequency periodic cadence (`5s` locally, `10s` over SSH) while the active focused workspace is showing `EXPLORER` in a git repository so live edits and newly created sibling worktrees appear without manual toggling. Hidden or unfocused workspaces MUST NOT poll. A failed or unanswered list read MUST keep any previous worktree list visible under a quiet `Worktrees unavailable` line when expanded (or show `unavailable` on the collapsed title row, or keep the section hidden if no list was ever read), MUST leave the file tree, `REPOS` and terminal usable, and MUST wait at least 30 seconds before retrying automatically.

Per-worktree change counts MUST cover each worktree's whole working tree using the exact `Grouped changes` classification (matching `Open Workspace Change Pills`) and MUST be capped at 64 worktrees per refresh so pathological repositories stay bounded. When a sibling worktree is created or removed while the workspace is active, the next refresh MUST add or remove its row automatically.

#### Scenario: Newly created subagent worktree and live sibling edits appear automatically
- Given an active focused workspace showing `EXPLORER` in single-worktree repository `made` where `WORKTREES` is hidden
- When a subagent creates a linked worktree `subagent-auth` and edits files inside it without touching `made`
- Then within the active periodic refresh cadence `WORKTREES (2)` appears in `EXPLORER` with `made` marked `session` and `subagent-auth` showing its updated change count, without restarting Made or running any git write from Made

#### Scenario: Hidden workspace does not poll
- Given two workspace tabs where tab A is hidden in the background while tab B is active
- When time passes beyond the periodic refresh cadence
- Then tab A runs no worktree list or status reads while hidden, and refreshes once when tab A becomes active again

#### Scenario: Failed read degrades without blocking the explorer
- Given a repository whose worktree list read fails or times out, first with no prior list and later after a list was shown (both expanded and collapsed)
- When the refresh completes
- Then the first case keeps the section hidden and the file tree usable, the second keeps the last list under `Worktrees unavailable` when expanded (or `unavailable` on the collapsed title row), and automatic retries wait at least 30 seconds

#### Scenario: Stale refresh result is discarded
- Given a slow worktree refresh started for repository A
- When the workspace switches to repository B before the refresh finishes
- Then the late result for repository A is discarded and never populates repository B's `WORKTREES` list

### Requirement: Remote explorer worktrees view (SSH-19)
Domain: `specs/ssh-remote-workspaces.md`.

`Explorer worktrees section`, `Worktree peek strip and return`, `Worktree list and change count reads`, `Git view head label` (replacing the appended linked-worktree folder name referenced in SSH-04), and the worktree-navigation behavior of `Branch switcher` MUST apply to remote SSH workspaces as part of the closed hardened read-only Git surface of SSH-04. Worktree discovery MUST run on the server using read-only worktree listing. Switching the viewed remote root MUST be permitted only for resolved worktree top-level paths reported by the current repository's worktree list or for restoring the workspace's tracked remote session root (including subdirectories), while keeping the remote session root tracked on the client across peeks and disconnects and applying `Unsaved Edits Protection` / SSH-03 root-switch retention for open remote documents. No remote worktree creation, removal, locking, pruning or moving MUST be offered or executed from a workspace tab.

Reading whole-working-tree change counts for sibling worktrees on an SSH host MUST run on the server off the terminal I/O path through a bounded read-only helper operation restricted strictly to resolved paths listed by the current repository (capped at 64 worktrees and bounded in wall-clock time within the client RPC timeout, leaving entries past budget omitted rather than timing out or stalling the terminal). When connected to an older companion helper whose capabilities predate sibling worktree counts, the client MUST NOT send that operation, MUST still list worktrees and allow switching between them (including from `Branch switcher`), MUST show the currently viewed worktree's change count from its existing remote status snapshot, and MUST omit change counts only for non-viewed sibling worktrees without showing an error or blocking navigation. On connection loss, the last worktree list, session root and peek state MUST stay intact and refresh on reconnect; a slow worktree read MUST NOT delay the remote terminal.

#### Scenario: Same worktree peek, branch jump and subdirectory return over SSH
- Given one repository with linked worktrees opened over SSH whose session root is a subdirectory `/srv/made/crates/made-app` inside the main worktree
- When the user selects linked worktree `subagent-auth` in `WORKTREES`, inspects its changes in `REPOS`, jumps to linked worktree `feat-worktree-repos-view` from `Branch switcher`, and activates `Session`
- Then the remote `WORKTREES` list shows the same rows and change counts as locally, `EXPLORER` and `REPOS` switch to each selected remote worktree with the `24px` peek strip, unsaved edits stay retained while clean previews and diffs clear, and `Session` restores `/srv/made/crates/made-app` without disturbing the remote shell

#### Scenario: Older SSH companion helper degrades gracefully
- Given a remote workspace connected to an older companion helper without sibling worktree count support, currently viewing a worktree with 2 uncommitted changes alongside a dirty sibling worktree
- When `EXPLORER` shows and the user selects the sibling worktree
- Then `WORKTREES` lists all worktrees without error, shows `2` on the currently viewed worktree row, omits counts for non-viewed siblings, updates the collapsed summary from known counts, and switches the viewed root cleanly

#### Scenario: Slow remote worktree read never delays the terminal
- Given an SSH workspace with many linked worktrees where sibling status reads are slow
- When a worktree refresh runs while the user types in the remote terminal
- Then terminal input and output stay responsive, the refresh finishes within its time bound (omitting entries past budget if needed), and the connection stays alive

#### Scenario: Remote connection drop and deleted remote worktree
- Given an SSH workspace with session root `/srv/made` peeking a remote linked worktree `subagent-auth`
- When the connection drops and reconnects after `subagent-auth` was removed on the server
- Then the last state stays visible while disconnected, and on reconnect the client retains `/srv/made` and automatically returns to it with the dismissible `WARNING_TINT` removal notice instead of leaving the explorer stranded on an unavailable root

## MODIFIED Requirements

### Requirement: Git view head label
Domain: `specs/made-ui-ux.md`.

While the git view is showing, the head line MUST appear in the explorer header beside the `REPOS` title, and the git-view body MUST NOT repeat it. The head line MUST show the current branch name when HEAD is attached, and an 8-character commit id when HEAD is detached. It MUST NOT show the words "Detached HEAD". Hovering a shown commit id MUST show the commit subject. If the subject is empty, the hover MUST still show the id. The commit subject MUST remain available on hover when that id line is truncated.

When the checkout is a linked worktree, a small monochrome linked-worktree icon MUST appear immediately before the head line (as a separate hover-only element outside the `Switch branch` button), and the header MUST NOT append the worktree folder name after the head text. Hovering that linked-worktree icon MUST say that it is a linked worktree and MUST include the worktree folder name, and MUST NOT replace the commit-subject hover on a shown commit id or the `Switch branch` tooltip on the head control. A worktree that is not linked MUST show the branch or 8-character commit id and MUST NOT show a linked-worktree icon or a worktree name. When the head line does not fit, it MUST truncate and MUST keep the full visible line available on hover.

#### Scenario: Attached branch without a linked label
- Given a known git worktree that is not a linked worktree and whose HEAD is attached to a branch
- When the git view is shown
- Then the header shows that branch name, does not replace it with a commit id, does not show the words "Detached HEAD", and shows no worktree icon and no worktree name; the title is `REPOS`, the root name is not shown, and the git-view body does not repeat the head line

#### Scenario: Linked worktree shows icon before head without repeating folder name
- Given a linked worktree in folder `feat-worktree-repos-view` whose branch is `feat/worktree-repos-view`, and separately a linked worktree in folder `linked` whose branch is `feature`
- When the git view is shown for each and the linked-worktree icon is hovered
- Then each header shows the small monochrome linked-worktree icon before the branch name only (never appending the folder name after the branch), and hovering the icon says it is a linked worktree and includes the folder name while hovering the branch name shows `Switch branch`

#### Scenario: Detached linked worktree keeps commit subject and linked tooltip separate
- Given a linked worktree in folder `linked` whose HEAD is detached at `fb16d0ee` with commit subject "Fix the header"
- When the git view is shown, the linked-worktree icon is hovered, and the commit id is hovered
- Then the header shows the small monochrome linked-worktree icon before `fb16d0ee` only (no folder name appended, no "Detached HEAD"), hovering the icon says it is a linked worktree and includes `linked`, and hovering `fb16d0ee` shows `Switch branch` and "Fix the header"

#### Scenario: Detached HEAD shows a short commit id
- Given a known git worktree whose HEAD is detached, whose 8-character commit id is `fb16d0ee`, and whose commit subject is "Fix the header"
- When the git view is shown and the head line is hovered, including when that line is truncated
- Then the header shows `fb16d0ee`, does not show the words "Detached HEAD", the hover shows "Fix the header", the full visible line remains available, the title is `REPOS`, the root name is not shown, and the git-view body does not repeat the head line

#### Scenario: Empty commit subject still shows the id
- Given a detached HEAD whose 8-character commit id is `fb16d0ee` and whose commit subject is empty
- When the head line is hovered
- Then the hover shows `fb16d0ee` and the header does not show the words "Detached HEAD"

### Requirement: Branch switcher
Domain: `specs/made-ui-ux.md`.

While the git view is showing, the head line in the explorer header MUST be an activatable control whose accessible name is `Switch branch` and whose tooltip includes `Switch branch` alongside the existing commit-subject hover text; it MUST be keyboard reachable with a visible focus ring, show the `BG_HOVER` fill and no border on hover, and be activated by click, Enter or Space. Activating it MUST open a branch list as a popup card anchored below the head line over the explorer, without replacing the left surface.

The list MUST show the repository's local branches, sorted by name, with the current branch first and marked by a check glyph and the tooltip `Current branch`, so it never relies on color alone; a detached HEAD marks no row as current. Below them, under the text label `Remote branches`, the list MUST show the remote-tracking branches the repository already knows, sorted by name and shown with their remote (for example `origin/feature`), excluding each remote's symbolic HEAD; opening the list MUST NOT fetch. The last row MUST be `Create new branch…` and MUST stay reachable when the list scrolls. Branch names MUST be shown sanitized, truncated with the full name in a tooltip, and never interpreted as commands or options. Up and Down MUST move between rows, Enter MUST activate the focused row, and Delete on a focused non-current local branch row or remote-tracking row MUST start its delete confirmation. The list MUST close on Escape, on a click outside it, when the git view is left, when another workspace is selected, and when the root stops being a git worktree.

A non-current local branch row whose branch is already checked out in another non-missing worktree of the same repository MUST show a quiet linked-worktree cue at its right (`session` when that worktree contains the session root, otherwise `view`, with a monochrome linked-worktree icon) and a tooltip naming that worktree folder and stating that activating it views that worktree. When the row is hovered or focused and its trash button appears, the cue MUST sit to the left of the trash button without overlapping it; while inline delete confirmation is showing on that row, the cue MUST hide so the confirmation text and buttons keep full width. Activating that row MUST close the list and switch the viewed worktree to that worktree (or clear the peek and restore the exact session root when that worktree contains the session root) without running `git switch`. A branch checked out only in a missing/prunable worktree MUST NOT show the cue and falls through to normal `git switch` (which git refuses inline). Activating any other non-current local branch row MUST switch the working tree to that branch without force. On success the list MUST close, and the head line, git view, file tree, change dots and open views MUST update through their existing live updates. When git refuses, for example because local changes would be overwritten, a branch became checked out in another worktree concurrently, or a needed object is missing, the list MUST stay open and show git's refusal message inline, sanitized and bounded, and Made MUST NOT force, stash, discard, retry or otherwise work around the refusal. Activating the current branch row MUST close the list with no change.

Activating a remote-tracking row `{remote}/{name}` MUST act on the local branch `{name}`. When no local branch `{name}` exists, Made MUST create the local branch `{name}` at that remote-tracking branch's commit, set it to track `{remote}/{name}`, and switch to it, without force; if the switch is refused, the new local branch MUST NOT remain. When a local branch `{name}` exists and tracks `{remote}/{name}`, Made MUST switch to that local branch without moving it — or, when that local branch is checked out in another non-missing worktree, show the same linked-worktree cue (`view` or `session`) and tooltip on the remote-tracking row and switch the viewed worktree to it on activation — or close the list with no change when it is already current. When a local branch `{name}` exists and does not track `{remote}/{name}`, Made MUST refuse with `A local branch named {name} already exists and does not track {remote}/{name}.` and change nothing.

Hovering a non-current local branch row or a remote-tracking row, or focusing it by keyboard, MUST show a trash icon button at the row's right with the tooltip and accessible name `Delete branch {name}`; the current branch row MUST NOT show it. Activating the trash MUST replace it in that row with a check icon button (`Confirm delete`) and an x icon button (`Cancel`), and the row text with `Delete {name}?`. Cancel, Escape, or moving focus out of the row MUST restore the row with no change. Confirm on a local branch MUST first delete it only when git considers it fully merged; on success the row MUST disappear. When git refuses because the branch is not fully merged, the branch MUST remain and the row MUST ask a second time, with `Delete {name} anyway?`, the line `This branch is not fully merged. Commits that are only on it may be lost.` and the same check and x buttons; only that second Confirm MUST force the deletion, and cancelling it MUST remove the line. The second question MUST NOT take the keyboard from anything outside its row: when the keyboard is elsewhere by then, the row only shows the line. When git refuses for another reason, for example because the branch is checked out in another worktree, the row MUST show git's message and the branch MUST remain. Confirm on a remote-tracking row `{remote}/{name}` MUST delete the branch `{name}` on `{remote}`, together with its remote-tracking branch, also when the branch was already gone there, and MUST NOT touch a local branch; when the remote's fetch refspecs map anything but the branch `{name}` there to that remote-tracking branch, the deletion MUST be refused before git contacts the remote; the confirming row's tooltip MUST name the remote, and a refusal or failure MUST show its message in the row. When the server's companion helper supports neither the forced nor the remote deletion, remote-tracking rows MUST NOT show the trash and a branch that is not fully merged MUST remain with git's message.

Activating `Create new branch…` MUST turn that row into an inline name field. Enter MUST create the branch at the current commit, including a detached HEAD, and switch to it, keeping uncommitted changes; Escape MUST cancel. An empty name, a name git rejects as a branch name, or the name of an existing branch MUST be refused inline before anything is written.

While a branch operation runs, the affected row MUST show a busy state, no other branch operation MUST start, the UI MUST stay responsive, and Escape MUST close the list without cancelling the running operation, whose result still updates the head line. A running operation MUST NOT be cancelled or killed by a time limit; after a reasonable time its row MUST show that it is still running, and when git finishes its result MUST be shown and the branch list re-read. When the list was closed while the operation ran, the head line MUST show the branch git reports after the re-read, and a refusal MUST appear as a dismissible notice inside the explorer card carrying git's sanitized message; the message is not repeated when the list is next opened. A failed branch-list read MUST show `Branches unavailable` in the list and keep the git view usable. In a repository with no commits, the list MUST show the unborn current branch as current and surface git's refusal for operations git refuses. When a switch changes a file open in the file view, `Unsaved Edits Protection` and the clean refresh of `File View and Editing` apply. When the explorer root folder does not exist on the new branch, the explorer MUST say that the folder no longer exists rather than show another folder, and the terminal MUST keep running.

#### Scenario: Open the list by pointer and keyboard
- Given the git view showing for a repository with branches `main`, `feature/a` and `fix-b`, `main` current
- When the user clicks the head line, closes the list with Escape, focuses the head line by keyboard and presses Enter
- Then each time the list opens below the head line with `main` first and marked current, then `feature/a` and `fix-b`, then `Create new branch…`, and the left surface is unchanged

#### Scenario: Switch branch
- Given the branch list is open with a clean working tree
- When the user activates `feature/a`
- Then the working tree switches to `feature/a`, the list closes, the head line shows `feature/a`, and the file tree and git view reflect that branch

#### Scenario: Dirty working tree is never forced
- Given uncommitted changes that would be overwritten by switching to `fix-b`, and separately uncommitted changes git can carry to `feature/a`
- When the user activates `fix-b`, then `feature/a`
- Then switching to `fix-b` is refused with git's message shown inline, the list stays open, the changes and branch are unchanged, and nothing is stashed or discarded; switching to `feature/a` succeeds and keeps the changes

#### Scenario: Branch checked out in another worktree navigates on click and refuses delete
- Given `main` is checked out in the session's main worktree `made`, `feat/worktree-repos-view` is checked out in non-missing linked worktree `feat-worktree-repos-view`, `stale-wt` is checked out only in a missing linked worktree, and the user is currently peeking `subagent-auth`
- When the user opens the branch list, hovers `feat/worktree-repos-view`, activates its trash then Cancel, activates `feat/worktree-repos-view`, later opens the list and activates `main`, and separately activates `stale-wt` and confirms deleting `feat/worktree-repos-view` while viewing `subagent-auth`
- Then `feat/worktree-repos-view` shows `<fork> view` left of the trash icon on hover (hiding during delete confirmation) and `main` shows `<fork> session`; activating `feat/worktree-repos-view` closes the list and views `feat-worktree-repos-view` without running `git switch`; activating `main` closes the list, clears the peek and returns to the exact session root; `stale-wt` shows no cue and refuses `git switch` inline; and confirming delete on `feat/worktree-repos-view` still shows git's refusal inline and leaves both branch and worktree intact

#### Scenario: Remote-tracking branch whose local branch is in another worktree views it
- Given remote-tracking branch `origin/feature` whose local branch `feature` tracks `origin/feature` and is checked out in another non-missing worktree
- When the user opens the branch list and activates `origin/feature`
- Then `origin/feature` shows the linked-worktree cue and tooltip, and activating it closes the list and switches the explorer to view that worktree without running `git switch`

#### Scenario: Delete with inline confirmation
- Given the list is open and `fix-b` is fully merged
- When the user hovers `fix-b`, activates its trash, activates Cancel, activates the trash again, and activates Confirm
- Then the trash appears only on hover or focus, the row then shows `Delete fix-b?` with check and x buttons, Cancel restores the row, and Confirm deletes the branch and removes its row

#### Scenario: Unmerged branch is not deleted
- Given `feature/a` has commits not merged
- When the user confirms deleting it
- Then the branch remains and the row asks `Delete feature/a anyway?` with the line that its commits may be lost; Cancel keeps the branch and removes the line, and only a second Confirm deletes it

#### Scenario: Delete a branch on its remote
- Given `origin/fix-b`, and `origin/old`, which was deleted on the server since the last fetch
- When the user hovers each, activates its trash and confirms
- Then `fix-b` is deleted on `origin`, both rows and both remote-tracking branches disappear, and no local branch changes

#### Scenario: Current branch cannot be deleted
- Given the list with `main` current
- When the user hovers and focuses the `main` row and presses Delete
- Then no trash button appears and no delete confirmation starts

#### Scenario: Create a branch
- Given uncommitted changes and the list open, first with `main` current and then on a detached HEAD
- When the user activates `Create new branch…`, types `topic`, presses Enter, and on the detached HEAD creates `topic-2`
- Then each branch is created at the current commit and checked out, the uncommitted changes remain, and the head line shows the new branch

#### Scenario: Invalid branch names
- Given the create field
- When the user enters an empty name, `bad..name`, `-x`, and `main`
- Then each is refused inline with its reason and nothing is written

#### Scenario: Remote-tracking branches are listed
- Given local branches `main` (current) and `fix-b`, and remote-tracking branches `origin/HEAD`, `origin/main`, `origin/feature` and `upstream/feature`
- When the user opens the list
- Then local rows `main` and `fix-b` come first, the `Remote branches` label is followed by `origin/feature`, `origin/main` and `upstream/feature` with no `origin/HEAD` row, no fetch happens, and delete confirmation is available only when the helper supports remote deletion

#### Scenario: Choosing a remote-tracking branch
- Given remote-tracking branches `origin/feature`, `origin/main` and `upstream/fix-b`, a local `main` tracking `origin/main`, a local `fix-b` tracking nothing, and no local `feature`
- When the user activates `origin/feature`, later `origin/main` while `feature` is current, and later `upstream/fix-b`
- Then the first creates local `feature` at `origin/feature`'s commit tracking it and switches to it; the second switches to the existing local `main` without moving it; the third is refused with `A local branch named fix-b already exists and does not track upstream/fix-b.` and nothing changes

#### Scenario: Refused switch leaves no new branch
- Given remote-tracking branch `origin/feature`, no local `feature`, and uncommitted changes that switching to it would overwrite
- When the user activates `origin/feature`
- Then git's refusal is shown inline, no local `feature` branch exists afterwards, and the working tree is unchanged

#### Scenario: Busy and closed list
- Given a branch switch is running
- When the user tries to activate another branch and then presses Escape
- Then no second operation starts, Escape closes the list, the UI stays responsive, and the head line updates when the switch finishes

#### Scenario: Slow branch switch completes
- Given a branch switch on a large working tree that runs far longer than usual, locally and on an SSH host
- When the user waits, tries to start another branch write, and the switch then finishes with success or with git's refusal
- Then git is never killed at a time limit, after a reasonable time the row shows the switch as still running, no second write starts, the result or git's message is shown when git finishes, and the branch list is re-read afterward; on an SSH host the switch is still shown as running, not failed or unknown, past the client's RPC bound while the connection is alive, and if the connection drops first the outcome is reported as unknown under SSH-04; a local switch still running when the app quits is abandoned only by stopping git and all its child processes, after which Made reports nothing further, and an SSH switch keeps running on the server under the SSH-07 lease with its outcome reflected by the branch list at the next attach

#### Scenario: Root folder missing on the new branch
- Given the explorer root is a subfolder that does not exist on `feature/a`
- When the user switches to `feature/a`
- Then the explorer says that the folder no longer exists, no other folder's content is shown, and the terminal keeps running

#### Scenario: Hostile branch names
- Given branches whose names contain shell metacharacters, Unicode, a bidirectional-formatting character and a 200-character name
- When the list shows them and the user switches to and deletes them
- Then names are shown sanitized and truncated with the full name in a tooltip, nothing is executed, and each operation acts on exactly that branch

### Requirement: Worktree Awareness
Domain: `specs/opencode-session-follow.md`.

Made MUST treat an OpenCode-managed worktree as the active workspace when the active session's working directory is that worktree. Made MUST make the worktree root, branch or worktree metadata, and active session inspectable in Diagnostics and the optional session map. When the user explicitly selects a sibling worktree to inspect in the explorer (`Worktree peek strip and return`), Made MUST temporarily display that worktree in the explorer and `REPOS` without changing the active session, terminal, or session-follow tracking of the session root across any follow source (shell cwd, OpenCode, Claude Code, Grok Build, Antigravity or Codex); any change to the owning session root, or removal of the peeked worktree, MUST clear that override and resume following the session root, while Diagnostics continues to expose the session root alongside the viewed worktree. Explorer root identity, worktree peek controls, and session-map presentation are owned by the UI spec. Made MUST NOT create, remove, merge, or otherwise manage worktrees.

#### Scenario: OpenCode-created worktree becomes active
- Given OpenCode creates a worktree and opens a session in it
- When that session becomes active
- Then the explorer shows the worktree root, its branch/worktree and active-session details are inspectable in Diagnostics and the optional session map, and the main checkout is not shown or modified

#### Scenario: Peeking a sibling worktree keeps session tracking intact
- Given an active session in worktree A and a sibling worktree B in the same repository
- When the user peeks worktree B in the explorer and later switches the active session to worktree C
- Then worktree B displays in the explorer while the session remains in A, Diagnostics reports A as the session root and B as the viewed worktree, and switching the active session to C clears the peek and follows C

#### Scenario: Worktree metadata unavailable
- Given the active directory is a worktree but its branch or worktree metadata cannot be read
- When Made displays the workspace
- Then the explorer still shows the worktree root, Diagnostics reports the active session and unknown metadata, and Made does not crash

#### Scenario: Worktree removal by OpenCode
- Given OpenCode removes the active worktree
- When Made receives the updated session state
- Then Made does not recreate the worktree, shows the root as unavailable, and keeps the terminal usable
