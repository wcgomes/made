# Change Spec: open-workspace-new-worktree

This delta adds `Open Workspace New Worktree` to `specs/made-ui-ux.md` and modifies `Open Workspace Git Indicator and Worktrees` there, and modifies SSH-12 `Remote Open workspace browsing and Git parity` in `specs/ssh-remote-workspaces.md`.

## ADDED Requirements

### Requirement: Open Workspace New Worktree

Whenever the Worktrees list is shown, the right end of its `WORKTREES` header MUST show a 24×24 icon action with a plus glyph whose tooltip and accessible name are `New worktree`, painted and focused like the other icon actions of the screen and reached by Tab just before the list. It MUST NOT be shown when the repository's first listed worktree is bare (it has no main worktree folder to place the path beside), or while the selected SSH host is not connected.

Activating it MUST open a `New worktree` form inside the Worktrees section, between its header and its rows, using the field, label and button styles of the host form; the section grows by the form's height while the folder tree keeps its minimum height, and the rows keep scrolling within what is left (at least one visible row at 720×480). Activating it again while the form is open MUST close it as `Cancel` does. Opening the form MUST read the repository's branch list off the UI thread with the hardened branch-list read the branch switcher uses (local branches and the remote-tracking branches the repository already knows; nothing is fetched). The form MUST contain, in Tab order: a `Branch` text field for the new branch name, focused when the form opens; a `From` control that shows the chosen base branch and opens a scrollable list of the local branches, then the remote-tracking branches as `<remote>/<name>`, in the order the branch switcher shows them (the current branch first, then by name), from which one is chosen with the pointer or Up/Down and Enter; a `Path` line showing the resulting path in the monospace path style, middle-ellipsized with the full path in its tooltip, or `—` while no valid name is typed; `Create` as the primary action and `Cancel`. While the branch list loads, `From` MUST show a busy mark and `Create` MUST be disabled; if the read fails, the reason MUST be shown in the notice line and `Create` stays disabled. The default base MUST be the branch checked out in the selected Worktrees item; when that is detached or unknown, no base is chosen until the user picks one.

The path MUST be `<P>/worktrees/<R>/<B>`, where `<P>` is the parent folder of the repository's main worktree (the first worktree the repository lists), `<R>` is that main worktree's folder name, and `<B>` is the new branch name with every `/` replaced by `-`; it is the same whether the launch target is the main worktree or a linked one. The `Path` line is computed from the main worktree path the screen's worktree read reported (the launch target itself when no list is shown); the path the runner derives is authoritative, and it is the one selected after creation. `Create` MUST be disabled while the name is empty or whitespace, starts with `-`, is `@` or contains `@{`, contains a control character, or makes `<B>` `.` or `..`, and while no base is chosen; the reason for a non-empty refused name MUST be shown beneath the field. Enter in the `Branch` field MUST act as `Create` when it is enabled. Escape or `Cancel` MUST close the form without closing the screen and without writing anything.

`Create` MUST run exactly one `git worktree add` that creates the new branch at the chosen base, without an upstream, without forcing and without fetching, in the repository of the launch target, off the UI thread, hardened as `Hardened git branch writes` requires (hooks disabled, so no `post-checkout` hook runs; no submodule is initialized or checked out; no credential prompt or editor). The path MUST be derived by the runner from the worktree list it reads, never taken from the caller, and the base MUST be a branch of the list just read, passed as its full ref. Because it checks files out, it MUST be refused before anything is created, as a branch switch is, when the repository defines its own filter drivers, with the message `This repository defines its own file filters, so Made will not create a worktree here. You can create it in the terminal.` in the notice line. Because git creates the branch before it checks the folder, Made MUST itself refuse, before git runs, a path where anything already exists (`Something already exists at <path>.`), a path where the repository already registers a worktree whose folder is gone (`A worktree is already registered at <path>.`) and a name that is already a local branch (`A branch named <name> already exists.`), and MUST itself create the missing parent folders before git runs, refusing with `The folder <parent> cannot be created: <reason>.` when it cannot; git's other refusals (an invalid name) MUST be shown in the notice line, sanitized and bounded, and nothing is created. A run still going after the soft deadline of branch writes MUST NOT be killed; locally the form keeps its busy state until git answers. On an SSH host, when the server has not answered within the bound the worktree deletion uses, the form MUST leave its busy state, the notice line MUST say `The server did not say whether it created the worktree.`, and the Worktrees list MUST be read again. A creation does not block branch writes in open tabs; git's own locks order them.

While it runs, `Create` MUST show a busy mark, the form's fields and `Cancel` MUST be disabled, no other creation or worktree deletion may start, and the screen stays otherwise usable; Escape MUST NOT close the form then. On success the form MUST close, the Worktrees list MUST be read again, and the new worktree MUST become the selected item and the effective launch path; the launch target and the folder tree stay as they were, and nothing is launched. On failure the form MUST stay open with its input. Changing the host, the root or the launch target, or closing the screen, MUST close the form; a creation already running still finishes, and its result is discarded except that a later read of that repository shows the new worktree. On an SSH host the branch read and the creation MUST run on the server under SSH-12, and the path is derived there.

#### Scenario: A worktree is created from a chosen branch

- Given the launch target `/Users/u/Repos/made`, the main worktree of a repository with local branches `main` (checked out) and `dev`, remote-tracking `origin/main`, and no linked worktree
- When the user activates `New worktree`, types `feat/login`, chooses `dev` under `From` and activates `Create`
- Then before activating `New worktree` the Worktrees list shows the main worktree alone, selected, with the `New worktree` action in its header; the `Path` line shows `/Users/u/Repos/worktrees/made/feat-login` while typing; `/Users/u/Repos/worktrees` and its `made` folder are created, the worktree there has the new branch `feat/login` at `dev` with no upstream, no hook ran, the form closes, the list shows the main worktree first and `feat-login` second and selected as the effective launch path, and nothing is launched

#### Scenario: Creating from a linked worktree uses the project folder

- Given the launch target is the linked worktree `/Users/u/Repos/worktrees/made/fix` of `/Users/u/Repos/made`, on branch `fix`
- When the user opens `New worktree`
- Then `From` defaults to `fix`, and naming `next` shows the path `/Users/u/Repos/worktrees/made/next`

#### Scenario: Refusals keep the form

- Given a repository with a branch `dev`, a folder at `<P>/worktrees/<R>/taken`, and a second repository that defines a filter driver in its own configuration
- When the user tries to create `dev`, then `taken`, then any name in the second repository
- Then each is refused with its reason (`A branch named dev already exists.`, `Something already exists at …/taken.`, the file-filters message) in the notice line, the form stays open with its input, no branch, folder or worktree is created, and the Worktrees list is unchanged

#### Scenario: Name and base validation

- Given the `New worktree` form with branch `main` checked out
- When the name is empty, then `-x`, then `a@{1}`, then `..`, then `ok`, and in a repository with a detached HEAD the user types `ok` without choosing a base
- Then `Create` is disabled for each refused name with its reason beneath the field and enabled for `ok` with `main` as the base, and in the detached repository it stays disabled until a base is chosen

#### Scenario: Where the action appears

- Given in turn a working tree root with no linked worktree, a root with linked worktrees, a subdirectory of a working tree, a folder outside any repository, and an SSH host still connecting
- When the user inspects the screen
- Then for both roots the Worktrees list is shown with `New worktree` at the right of its header, reached by Tab before the rows, and the toolbar has no such action; the subdirectory, the plain folder and the connecting host show neither the list nor the action

#### Scenario: Escape, busy state and changing target

- Given the open form with typed input, then a slow creation in progress
- When the user presses Escape before Create, then during the creation presses Escape and selects another folder
- Then the first Escape closes only the form and writes nothing; during the creation Escape does not close the form and no second creation or deletion can start; selecting another folder closes the form, the creation still finishes, and returning to the repository shows the new worktree in the list

## MODIFIED Requirements

### Requirement: Open Workspace Git Indicator and Worktrees

When the launch target is inside a git working tree on the selected host, the screen MUST show an app-drawn git repository indicator beside the effective launch path, with tooltip and accessible name `Git repository`. When the launch target is the top level of any working tree of a repository, whether that is the main worktree's root or a linked worktree's root, and however it was reached (tree selection, Up, or a pasted address), the screen MUST show a Worktrees list. Its content and order MUST be the same in every such case: the main worktree first, then each linked worktree in the order the repository reports them. Worktrees rows MUST be 24px high with the 4px inset and the radius-6 `BG_HOVER` hover and inset `BG_SELECTED` selected fills of the folder rows. Each item MUST show its path and, when known, its branch name or short detached commit id using the existing head-label rules, plus its change pills. The preselected item MUST be the one whose path equals the launch target: the main worktree when the target is the repository root, and that linked worktree when the target is a linked worktree's root (never the main root in that case). Exactly one item is selected; selecting an item MUST make its path the effective launch path; changing the host, the launch target or the root MUST reset the selection to the default. A worktree whose directory is missing or unreadable MUST be shown with the text `missing`, MUST NOT be selectable, and MUST NOT be launched. When the launch target is a subdirectory of a working tree, the indicator and that working tree's change pills MUST be shown with no Worktrees list, and the effective launch path stays the launch target. When the repository has no linked worktree, the list MUST show the main worktree alone, selected, with its change pills in its row, so `Open Workspace New Worktree` is always reachable at a repository root. When the target is not in a repository, git is missing or a read fails, no indicator, list or pills are shown and launching is unaffected.

Git reads for the screen MUST run off the UI thread, MUST be bounded, and MUST discard results for a previous host, connection, root or launch target. They MUST use only read-only git operations (top level, git and common directory, branch, commit id and subject, worktree list, status, and the branch list of `Open Workspace New Worktree`), each hardened as `Hardened read-only git reads` requires. Made MUST NOT create, prune, lock, move, merge or check out worktrees other than by the creation `Open Workspace New Worktree` defines, MUST NOT otherwise write to git from this screen, and MUST offer no worktree action other than selection, the deletion below and that creation. The list MUST scroll within its own area with the floating overlay scrollbar when it exceeds its bounded height (at least two visible items at 720×480), and MUST support Up/Down to move and Enter or Space to select.

A linked worktree row MUST show a 24×24 trash button at its right end while the pointer is in the row, and on the selected row while the list has the keyboard, where Tab reaches it; the main worktree MUST NOT offer it. The change pills MUST keep their place when it appears. The trash, or Delete (Cmd+Backspace on macOS) on the selected row, MUST ask in the row itself as the branch list does: `Delete <name>?`, right-aligned against them, a check and an `x`, with the look and motion `Branch list row states` gives those buttons and the check armed as `Confirming controls` requires, its tooltip on the row stating the full path, that ignored files go too and that the branch stays. Escape MUST cancel the confirmation without closing the screen. While the deletion runs its row MUST show a busy mark and no other deletion may start. Made MUST run only `git worktree remove` with the path the repository lists, from another working tree of it, off the UI thread, without forcing, hardened as `Hardened git branch writes` requires (hooks disabled) and with repository-controlled filter drivers disabled as for status. Git's refusal (modified or untracked files, a lock, a submodule) MUST be shown in the notice line, and nothing is removed; ignored files do not prevent it. A worktree in which an open tab of that host works MUST be refused. A worktree marked `missing` MAY be deleted, which takes it out of the list. Afterwards the list MUST be read again, and a screen whose launch target was inside the deleted worktree MUST re-root at the main worktree. On an SSH host the deletion MUST run on the server under SSH-12.

#### Scenario: A worktree is deleted from its row

- Given a repository with a clean linked worktree `fix`, one with an untracked file, and one open in a tab
- When the user hovers each row, activates the trash and then the check, and for `fix` first the `x`
- Then the `x` leaves `fix` and the check deletes it and takes it out of the list, its branch stays, the other two are kept with the reason in the notice line, and the main worktree never shows a trash

#### Scenario: Repository root with worktrees preselects the root

- Given Local and launch target `/work/made`, a repository with linked worktrees `/work/made-wt/feature-a` (branch `feature-a`) and `/work/made-wt/fix` (detached)
- When the git reads complete
- Then the git indicator is shown, the Worktrees list is `/work/made` (its branch), `/work/made-wt/feature-a` (`feature-a`), `/work/made-wt/fix` (short commit id), the first item is selected, and the effective launch path is `/work/made`

#### Scenario: Navigating directly into a linked worktree preselects it

- Given Local, the repository of the previous scenario, and claude detected
- When the user pastes `/work/made-wt/feature-a` into the address bar and presses Enter, and separately selects that folder in the tree after re-rooting at `/work/made-wt`, and in each case activates Terminal, then Claude Code
- Then the git indicator and the Worktrees list are shown with `/work/made` first, then `/work/made-wt/feature-a`, then `/work/made-wt/fix`, `/work/made-wt/feature-a` is preselected (not the root), the effective launch path is `/work/made-wt/feature-a`, and both launches start there

#### Scenario: Selecting a worktree retargets every launch button

- Given the previous repository with the first item selected and OpenCode and claude detected
- When the user selects `/work/made-wt/feature-a` and activates Terminal, and separately selects it again and activates OpenCode
- Then the Terminal tab's shell and explorer start in `/work/made-wt/feature-a`, the OpenCode tab starts there too, and nothing in the repository or its worktrees is created, removed or modified

#### Scenario: Subdirectory, single worktree and non-repository targets

- Given a launch target `/work/made/crates` inside the repository, then a repository with no linked worktree, then a plain folder, then a host with git missing
- When the screen updates
- Then the subdirectory shows the indicator and its working tree's pills and no list and launches in `/work/made/crates`; the single-worktree repository shows the indicator and a Worktrees list holding only its main worktree, selected, with its pills in the row; the plain folder and the git-missing host show no indicator, list or pills; and every launch button stays usable

#### Scenario: Missing worktree and stale reads

- Given a repository whose linked worktree directory was deleted, and a slow status read for a previous launch target
- When the list renders and the user changes the launch target before the slow read completes
- Then the deleted worktree shows `missing` and cannot be selected or launched, and the late result is discarded instead of updating the new target's list or pills

### Requirement: Remote Open workspace browsing and Git parity (SSH-12)

When the user selects an SSH host on the Open workspace screen, Made MUST connect to that server under the SSH-01 authentication and host-trust rules: an unknown host MUST show the OpenSSH fingerprint and require explicit approval, a changed trusted key MUST be refused, interactive prompts MUST work, and cancelling MUST stop only that attempt while the screen, Local and every tab stay usable. Browsing MUST use the server's companion helper under the existing SSH-06 per-server/version staging consent; when consent is needed it MUST be requested with the existing consent flow, and refusal MUST write nothing and show an actionable non-blocking reason in the screen's notice line while the host stays listed and selectable. Every connection, consent, staging, browse-open and browse-operation failure MUST be shown in that notice line as `Open Workspace Screen` defines.

Remote browsing MUST be an explicit grant scoped to one screen instance and one server user, separate from every tab's root grant. It MUST permit only: listing a directory's entries with their kinds (the screen shows folders) under the 1000-entry cap, checking that an absolute path is an existing readable directory for the address bar and for launch, and the existing read-only Git operations (top level, branch, git and common directory, worktree list, commit id and subject, status) for the launch target and for the worktree paths the repository reports, each hardened as `Hardened read-only git reads` requires, with at most one git read of the grant in flight at a time. It MUST also permit deleting one linked worktree the user confirmed, as `Open Workspace Git Indicator and Worktrees` defines, and, for `Open Workspace New Worktree`, reading the branch list of the launch target's repository with the hardened branch-list read and creating one worktree the user asked for, at the path the server derives, with at most one such write of the grant in flight. It MUST NOT read or preview file contents, otherwise write anything outside app-owned remote storage, start a terminal session or a TUI, or apply results to any tab. The grant MUST end when the screen closes, another host is selected, or the server record is removed; ending it MUST NOT affect any tab on that server. Every path MUST be validated on the remote authority and MUST NOT be canonicalized, opened or resolved against the host filesystem; server-supplied names and paths MUST be displayed sanitized and never executed or used as options. Requests and replies MUST be bounded; malformed, oversized or stale replies (previous host, connection epoch, root or launch target) MUST be discarded without blocking the UI.

Remote Open workspace work MUST be asynchronous and bounded under SSH-09: a slow, stalled or failed server MUST NOT block selecting Local or another host, keyboard navigation, Escape/Close, or input, tab switching and Explorer controls in existing workspaces. The git indicator, Worktrees list, preselection, change pills, missing-worktree handling and read-only rules of the UI spec MUST apply to SSH hosts using metadata read on the remote authority, with no remote write and no worktree management other than that deletion and that creation; missing remote git or a non-repository MUST degrade as locally. A remote launch from the screen MUST bind the new tab to that server and the effective launch path, which MUST be revalidated on the server at launch; a directory that vanished or became unreadable MUST cause a contextual failure with no local execution and no other server substituted.

#### Scenario: Selecting an unknown host requires approval

- Given a saved server never trusted before, then a server whose trusted key changed
- When the user selects each host on the screen
- Then the first shows the OpenSSH fingerprint and connects only after explicit approval, the second is refused with actionable feedback and no browsing, and in both cases Local stays selectable and no tab is affected

#### Scenario: Remote browsing is a bounded listing grant

- Given a connected server whose filesystem has nested folders, a 2000-entry directory, a symlinked directory, names with shell metacharacters and option-like prefixes, and a hostile reply variant
- When the user browses, pastes absolute and relative paths, and the hostile reply arrives
- Then folders list with the 1000-entry cap and truncation notice, paths are validated on the server and never on the host, names display sanitized and nothing is executed, no file content is read or previewed, the hostile reply is rejected within bounded work, and no tab state changes

#### Scenario: Remote git parity

- Given a remote repository root with two linked worktrees and staged, modified, untracked, conflicted and ignored paths
- When the user selects that folder on the SSH host and then each worktree
- Then the git indicator, the Worktrees list with the root first and preselected, and the change pills appear with the same rules as locally, and selecting writes nothing and changes no worktree on the server

#### Scenario: Stalled server does not block the screen

- Given a server that stops answering mid-listing and a busy local workspace
- When the user selects Local, then presses Escape
- Then Local's tree appears immediately, Escape returns to the workspace, the existing tabs keep accepting input, and the stalled grant's late replies are discarded

#### Scenario: Vanished directory at launch

- Given server A selected with an effective launch path that is deleted on the server after it was listed
- When the user activates Terminal
- Then Made reports a contextual failure for that path, starts nothing locally, does not use another server, and the screen stays open for another choice

#### Scenario: Consent refusal on the screen

- Given a server without staged companion artifacts
- When the user selects it and refuses the staging consent
- Then no app-owned remote file is written, the notice line shows an actionable reason in `ERROR` color with an error glyph, the host stays listed, and Local remains usable

#### Scenario: Remote worktree creation

- Given server A selected on its repository root `/srv/app` with local branch `main` and remote-tracking branch `origin/dev`
- When the user opens New worktree, names `feat/x`, chooses `origin/dev` and activates Create
- Then the branch list is read on the server, `/srv/worktrees/app/feat-x` is created on the server with branch `feat/x` at `origin/dev` and no upstream, nothing is written on the host, the Worktrees list is read again on the server with `feat-x` selected, and a stalled reply leaves Local and the other hosts usable
