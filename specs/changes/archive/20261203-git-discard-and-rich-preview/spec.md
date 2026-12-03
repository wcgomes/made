# Change Spec: git-discard-and-rich-preview

This delta adds to `specs/made-ui-ux.md` the requirements `Git view discard actions`, `Hardened git discard writes`, `Branch list row states`, `Confirming controls`, `Rendered Markdown and HTML view`, `Images in rendered documents` and `Isolated SVG and font drawing`. It modifies `specs/made-ui-ux.md` (`Full-Left Preview Presentation`, `Source control writes limited to branches`, `Hardened read-only git reads`, `Keyboard Focus and Accessibility` and `URL Open Confirmation Card`), `specs/opencode-session-follow.md` (`Security and Local-Only Integration`) and `specs/ssh-remote-workspaces.md` (`Remote explorer and preview parity (SSH-03)`, `Remote Git parity (SSH-04)` and `Remote security and private state (SSH-08)`), to which it also adds `Remote root changes (SSH-13)`. It removes nothing. It overlaps the active change `explorer-editing-and-git-actions`: `Source control writes limited to branches` and SSH-04 are ADDED by that change, and `Full-Left Preview Presentation`, `Hardened read-only git reads`, `Security and Local-Only Integration`, SSH-03 and SSH-08 are MODIFIED by it; for those seven, the text replaced here is that change's delta text, not the realized text. `Keyboard Focus and Accessibility` and `URL Open Confirmation Card` replace the realized requirements of those names. Each MODIFIED requirement below replaces its source requirement in full, scenarios included; text not named in the proposal's change list is verbatim. This change MUST be archived after `explorer-editing-and-git-actions`; if that change's text for any of the seven requirements changes before it archives, this delta MUST be reconciled first. `Git change diff view` stays unchanged and read-only: Undo exists only on git-view rows. `Branch switcher`, `Hardened git branch writes`, `Image, SVG and font view`, `File View and Editing`, `Unsaved Edits Protection`, `Explorer File Operations`, `Grouped changes`, `Git-view row icon and status dot`, `Responsiveness and Lightness` (including its no-webview rule) and `specs/explorer-file-icons.md` are not modified; the requirements below add to them without relaxing them.

In this delta, a discard is one confirmed Undo of a git-view row or one confirmed Undo all. A rendered document is a Markdown or HTML file shown in its `Rendered` mode. A Markdown file is a file whose extension, matched case-insensitively, is `md`, `markdown`, `mdown`, `mkd` or `mkdn`; an HTML file is one whose extension is `html` or `htm`. The owning root of a document is the tab's current root, or for a retained document under `Unsaved Edits Protection` the root that owned it.

## ADDED Requirements

### Requirement: Git view discard actions

While the git view is showing, each file row in "Changes", "Staged Changes" and "Untracked" MUST offer an Undo action, except the rows this requirement excludes; rows in "Merge Changes" and directory rows MUST NOT offer it. The Undo action MUST be an icon button at the row's right, immediately before the status dot, shown only while the pointer is over the row or keyboard focus is on the row or on the button. It MUST be reachable by Tab from its row, have a target of at least 24×24, and show keyboard focus unclipped with the look and motion `Branch list row states` gives the trash, check and x buttons (its glyph in `TEXT_PRIMARY`, the x's in `ERROR`, the check's in `ACCENT`). Its tooltip and accessible name MUST say what it does: `Discard changes to {name}` in "Changes", `Unstage {name}` in "Staged Changes" and `Delete {name}` in "Untracked", with `{name}` sanitized. While it is shown, the path text MUST truncate before it rather than be covered. Activating it MUST NOT activate the row: no diff or file view opens and the left surface is unchanged.

Undo MUST mean, per section:

- "Changes": the working-tree file is restored to its staged content (the index version, which equals the last commit's version when nothing is staged for it); a path deleted in the working tree is recreated. The index and every other path are unchanged. The discarded working-tree edits cannot be recovered by Made.
- "Staged Changes": the path is unstaged: its index entry returns to the last commit's version, for a staged rename both the new and the previous path are unstaged, and for a staged copy only the new path is, so a change staged for the copied file keeps its own row; a rename or copy with one side outside the explorer root is skipped, as this requirement states below. The working tree MUST NOT change: a staged addition becomes untracked, a staged deletion becomes an unstaged deletion, and staged content stays in the working-tree file. In a repository with no commits, unstaging removes the path from the index and keeps the working-tree file.
- "Untracked": the file is deleted from the working tree. On a local workspace whose location has a usable trash it MUST move to the trash under the trash rules of `Explorer File Operations`; otherwise, and on every SSH workspace, it MUST be deleted permanently under the permanent-deletion rules there, a symlink being removed as the link. An untracked file is never recoverable from git, so a permanent deletion always needs the confirmation that states permanence. Folders that the deletion leaves empty MUST be kept.

A file listed in both "Staged Changes" and "Changes" MUST keep both meanings independently: Undo on its "Changes" row discards only its unstaged edits and leaves its staged change and its "Staged Changes" row; Undo on its "Staged Changes" row unstages the staged change and leaves the working-tree file, with both changes, as one "Changes" row. A "Changes" row of a submodule, or of a path recorded only as intended to add, MUST NOT offer Undo, because restoring it would need to enter the submodule or the index holds no content for it; a "Staged Changes" row of a submodule MAY be unstaged. When the working-tree file of a "Staged Changes" row is missing, its staged content exists only in the index, and its confirmation MUST say that the staged content will be lost.

Activating Undo MUST replace it in that row with a check icon button (`Confirm`) and an x icon button (`Cancel`), keeping the row geometry, and MUST replace the row text with a question whose action words stay visible because the name truncates first: `Discard changes to {name}?`, `Unstage {name}?`, `Move {name} to Trash?` (`Recycle Bin` on Windows) or `Delete {name} permanently?`. While the trash usability is being determined the question MUST be neutral, `Delete {name}?`, naming neither the Trash nor permanence. The `Confirm` tooltip MUST add `This cannot be undone.` for a discard of "Changes" and for a permanent deletion, and `The staged content will be lost.` for a staged row whose working-tree file is missing. When the row's file is open in the tab's file view with unsaved edits and the action changes or removes the working-tree file ("Changes" and "Untracked"), the row MUST also show `unsaved edits` after the question, and the `Confirm` tooltip MUST say that the open document keeps its unsaved edits. Cancel, Escape, or moving focus out of the row MUST restore the row with nothing changed. While the trash usability of an untracked row is being determined, or the state of the file is being recorded as this requirement states below, `Confirm` MUST be disabled; when the trash is found unavailable only after `Move {name} to Trash?` was confirmed, nothing MUST have been removed and the row MUST ask `Delete {name} permanently?` instead.

While the git view shows at least one row that offers Undo, the explorer header MUST show an `Undo all changes` icon button, with that tooltip and accessible name, immediately before the Explorer and Source Control view icons; it MUST be absent otherwise and MUST NOT be a text action. While it is shown, the head line of `Git view head label` MUST truncate before it, as it does before the view icons, keeping its full text available on hover, so the button never covers or clips the head line. Activating it MUST open a confirmation dialog owned by the workspace, titled `Undo all changes?`, that lists per section the number of rows and what will happen: "Changes" restored to their staged content, "Staged Changes" unstaged with their content kept in the working tree, "Untracked" moved to the Trash or deleted permanently (with both counts when both apply), and the number of rows left unchanged ("Merge Changes", directory rows and rows without Undo). It MUST state that discarded changes cannot be recovered whenever it includes "Changes" rows or permanent deletions, MUST name each affected file that is open with unsaved edits and say that the editor keeps them, and MUST offer `Undo All` and `Cancel`, with Escape choosing Cancel. While the trash usability, the checks of `Hardened git discard writes` or the recording of the files' states are pending, it MUST show `Undo All` disabled in its place and its text MUST be neutral about the Trash and permanence. When those checks refuse a working-tree restore and the dialog includes "Changes" rows, it MUST show the refusal reason and offer only `Cancel`.

`Undo All` MUST act only on the rows listed when it was confirmed, in this order: restore the "Changes" rows, then unstage the "Staged Changes" rows, then delete the "Untracked" rows. Staged content therefore survives as unstaged changes in the working tree, and a file that becomes untracked because it was unstaged MUST NOT be deleted. A step that fails MUST stop the later steps; a path that is skipped under this requirement or `Hardened git discard writes` is not a failed step, and the other paths and later steps continue, except that a path whose restore was skipped, or which git reported as written but is still listed as changed, MUST NOT be unstaged by the same Undo all (with it the other path when it belongs to a staged rename), and the result MUST say that its unstage was skipped for that reason. Whatever was already written stays done, including the part of a step that completed before it failed. An untracked file whose move to the trash fails as unavailable MUST be kept and reported, because nothing is deleted permanently without a confirmation that states permanence.

The result of every discard, whether it succeeded, was refused, failed, or stopped partway, MUST say what was done, what was skipped and what was not attempted, with a plain reason for each skip and git's sanitized, bounded message for a failure or as a warning of a write that completed, for a single row as well as for an Undo all; an Undo all MUST say so per section. What was done MUST be decided by reading status again once after each step that wrote (the restores, or the unstages, of one discard), also when git reported success, and never from git's success or failure alone; a path git reported as written that is still listed as changed MUST be reported as such, and a path whose outcome Made cannot establish MUST be reported as unknown, never as done or unchanged. The paths Made names in results and reasons MUST lie inside the explorer root; git's own message is exempt. A long list MAY be shown as counts with the first names.

Before writing, Made MUST re-read status with the hardened reads and act only on paths still in their confirmed section state; a path whose state changed MUST be skipped and reported. An untracked file MUST still be untracked and not ignored when its group is checked, as `Hardened git discard writes` states, and a directory that git lists MUST NOT count as the file of a row. When a confirmation for a "Changes" or "Untracked" row opens, per row or for Undo all, Made MUST record the state of each working file it would replace or delete: its identity, size, modification time and permission bits (file attributes on Windows), its status-change time where the platform has one, its content when it is at most 2 MiB, or that it does not exist. Immediately before the write or deletion, a path whose state differs, or cannot be read, MUST be skipped with the reason `changed since you asked` (or that it could not be read), so a program writing files while the question is open loses nothing. Over SSH the server MUST record the state and check it. Asking again records the state anew. A discard acts only on the ordinary case: whatever `Hardened git discard writes` or this requirement does not plainly allow MUST be skipped, unchanged on disk and in the index, with a reason that says it can be done in the terminal. Only paths under the explorer root are acted on. A staged rename or copy with one side outside the explorer root, in either direction, MUST be skipped with that reason, although the git view lists its inside half as an ordinary addition or deletion. A path that is both staged and untracked, such as a file removed from the index but kept on disk, MUST keep both rows and both meanings: the untracked record MUST NOT hide the staged one, its "Staged Changes" row MUST be undoable, and in an Undo all its "Untracked" row MUST be skipped and reported, because the unstage made the file tracked again. Undo MUST act on the file whose exact name git reported, byte for byte, even when that name is not valid text and is shown sanitized; when the exact name cannot be carried to where the discard runs, the row MUST NOT offer Undo. A discard MUST run only on that explicit, confirmed user action in the owning tab and off the UI thread.

While a discard runs, its row, or the `Undo all changes` button, MUST show a busy state; Made MUST NOT start another discard or a branch operation in that tab, and MUST NOT start a discard while a branch operation of that tab runs; every other Undo button, the `Undo all changes` button and the branch-list actions MUST be disabled meanwhile, and the UI MUST stay responsive. This MUST hold for whatever write is really running for the tab, also one that started under a root the tab has since left, and one that still runs on the server after a reconnect, until that write ends. A confirmed step that waits for another write to end MUST run only for the repository and root it was confirmed for; when the tab shows another by then, it MUST be dropped and nothing written. A running discard MUST NOT be cancelled or killed by a time limit: after a reasonable time it MUST show that it is still running, and its result MUST be shown when it finishes. On success the rows update through the existing live updates. An internal failure of a discard MUST NOT leave it shown as running or keep later writes blocked: once no git process of it is running, the controls MUST be enabled again, its outcome MUST be reported as unknown and status MUST be read again. A refusal, skip or failure MUST appear in its row while that row is visible, and otherwise as one dismissible notice in the explorer card carrying the sanitized reason.

A discard MUST NOT save, reload or discard a document's unsaved edits. After a discard, a clean file view of an affected file MUST refresh, or show the unavailable-file message for a deleted file, under `File View and Editing`; a document with unsaved edits MUST keep them and show the disk-change notice, or the file-no-longer-exists notice, under `Unsaved Edits Protection`; and an open diff of an affected change MUST update or show `No changes` under `Git change diff view`. The Open workspace screen and the diff view MUST NOT offer Undo.

#### Scenario: Undo actions appear on hover and focus

- Given the git view lists a modified file in "Changes", a staged file in "Staged Changes", an untracked file in "Untracked", a conflicted file in "Merge Changes" and an untracked directory row
- When the user hovers each row, and then moves keyboard focus to each row and presses Tab
- Then the Changes, Staged and Untracked rows show an Undo button before their status dot named `Discard changes to {name}`, `Unstage {name}` and `Delete {name}`, Tab reaches it with its glyph colored and unclipped, and the conflicted and directory rows show none

#### Scenario: Undo button does not open the diff

- Given a modified file row in "Changes" with no diff open
- When the user activates its Undo button and then Cancel
- Then no diff or file view opens, the left surface is unchanged, and the file is unchanged

#### Scenario: Discard a modified file

- Given a tracked file with unstaged edits and no staged change
- When the user activates its Undo, sees `Discard changes to {name}?` with a `Confirm` tooltip ending `This cannot be undone.`, and confirms
- Then the working-tree file equals its last committed version, its "Changes" row disappears, and no other file or the index changed

#### Scenario: Discard recreates a deleted file

- Given a tracked file deleted in the working tree and listed in "Changes" as deleted
- When the user confirms its Undo
- Then the file is recreated with its staged content and the row disappears

#### Scenario: Unstage keeps the working tree

- Given a staged modification, a staged addition, a staged deletion and a staged rename `old.txt` to `new.txt`
- When the user confirms Undo on each "Staged Changes" row
- Then the modification's working-tree file is unchanged and listed in "Changes", the addition is listed in "Untracked" with its content intact, the deletion is listed in "Changes" as deleted, the rename leaves `new.txt` untracked and `old.txt` listed as deleted in "Changes", and no working-tree byte changed

#### Scenario: Partially staged file

- Given a file with one staged change and one unstaged change, listed in "Staged Changes" and "Changes"
- When the user confirms Undo on its "Changes" row, and in a second identical case confirms Undo on its "Staged Changes" row
- Then in the first case the working-tree file holds only the staged change, its "Changes" row disappears and its "Staged Changes" row remains; in the second the index matches the last commit, the working-tree file still holds both changes, and the file is listed only in "Changes"

#### Scenario: Staged content that exists only in the index

- Given a staged addition whose working-tree file was then deleted
- When the user activates Undo on its "Staged Changes" row
- Then the `Confirm` tooltip says that the staged content will be lost, and confirming removes the path from the index

#### Scenario: Excluded rows

- Given a submodule whose checked-out commit differs from the index in "Changes", the same submodule change staged in "Staged Changes", a path added with intent to add, and a conflicted path
- When the user inspects each row
- Then the submodule and intent-to-add "Changes" rows and the conflicted row offer no Undo, and the staged submodule row offers Undo that unstages it without entering the submodule

#### Scenario: Delete an untracked file to the trash

- Given a local workspace whose location has a usable trash and an untracked file `scratch.log`
- When the user activates its Undo, sees `Move scratch.log to Trash?`, and confirms
- Then the file is in the operating system's trash, its row disappears, and git was not used to delete it

#### Scenario: Permanent deletion of an untracked file

- Given an untracked file on an SSH workspace, and the same file on a local workspace whose location has no usable trash
- When the user activates its Undo
- Then the row asks `Delete {name} permanently?` with a `Confirm` tooltip ending `This cannot be undone.`, nothing is removed before Confirm, and Confirm deletes it permanently (on the server for SSH)

#### Scenario: Trash found unavailable after confirming

- Given a local untracked file whose trash usability is unknown and whose move to the trash fails as unavailable
- When the user confirms `Move {name} to Trash?`
- Then nothing is removed, the row asks `Delete {name} permanently?`, and the file is deleted only after that confirmation

#### Scenario: Untracked folder of files

- Given an untracked folder `gen/` holding `a.txt` and `b/c.txt`, each listed as its own "Untracked" row, and an untracked folder holding its own git repository listed as a directory row
- When the user undoes `gen/a.txt` and `gen/b/c.txt`, and inspects the directory row
- Then both files are removed, the folders `gen/` and `gen/b/` are kept, and the directory row offers no Undo and is not deleted

#### Scenario: Inline confirmation cancels

- Given a row showing its inline confirmation
- When the user activates Cancel, then starts again and presses Escape, then starts again and moves focus to another row
- Then each time the row returns to its normal state and nothing changes

#### Scenario: Discard of a file open without unsaved edits

- Given a modified file open in the file view with no unsaved edits
- When the user confirms Undo on its "Changes" row
- Then the row shows no `unsaved edits` text, and the file view shows the restored content within 1 second

#### Scenario: Discard of a file open with unsaved edits

- Given a modified file open in the file view with unsaved edits, and an untracked file open with unsaved edits
- When the user activates Undo on each row, reads the confirmation and confirms
- Then each question shows `unsaved edits` and its `Confirm` tooltip says the document keeps them, the first document keeps its edits and shows the disk-change notice with Reload and Keep my edits, the second keeps its edits and shows that the file no longer exists, and neither document is saved

#### Scenario: Open diff after a discard

- Given the diff of a modified file's "Changes" row is open
- When the user confirms Undo on that row
- Then the diff shows `No changes`

#### Scenario: Undo all with mixed sections

- Given two modified files in "Changes", one of them open with unsaved edits, one staged addition, one partially staged file, three untracked files on a local workspace with a usable trash, and one conflicted file
- When the user activates `Undo all changes`, reads the dialog, and chooses `Undo All`
- Then the dialog lists "Changes" 3 restored to their staged content, "Staged Changes" 2 unstaged with content kept, "Untracked" 3 moved to the Trash, and 1 row left unchanged, states that discarded changes cannot be recovered, and names the open file with unsaved edits; afterwards the modified files match their staged content, the partially staged file holds its staged change as an unstaged change, the staged addition is untracked and was not deleted, the three untracked files are in the trash, and the conflicted file is unchanged

#### Scenario: Skipped restore keeps its staged change

- Given a partially staged file and a staged rename whose new file has unstaged edits, the restore of each being skipped because its staged content is not available locally, and another partially staged file that can be restored
- When the user confirms `Undo All`, locally and on an SSH host
- Then the two skipped files keep their working-tree content and their staged changes, both paths of the rename included, the result says that their restore was skipped and their unstage was skipped because of it, and the other file is restored and unstaged

#### Scenario: Undo all on an SSH workspace states permanence

- Given an SSH workspace with one modified file and two untracked files
- When the user activates `Undo all changes`
- Then the dialog says the two untracked files will be deleted permanently on the server and that discarded changes cannot be recovered, and Cancel and Escape leave everything unchanged

#### Scenario: Undo all stops at a failed step

- Given "Changes", "Staged Changes" and "Untracked" rows, and a stale `index.lock` that makes the restore fail
- When the user confirms `Undo All`
- Then git's message is shown, nothing is unstaged or deleted, and the result says that no section was undone

#### Scenario: State changes between confirmation and write

- Given an untracked file listed in "Untracked" and a modified file listed in "Changes"
- When the user opens the inline confirmation of each, then stages both files in the terminal, then confirms each
- Then the untracked file is not deleted, the modified file's index and working tree are unchanged by Made, and Made reports for each, in its row or in the explorer-card notice, that the change is no longer as confirmed

#### Scenario: One write at a time

- Given a discard is running
- When the user tries another Undo, `Undo all changes` and a branch switch, and later starts a branch switch and then tries an Undo while it runs
- Then no second write starts, the controls are disabled while a write runs, and the UI stays responsive

#### Scenario: Write gate after a root change

- Given a discard of one root still running while the explorer moves to another root of the same tab
- When the user tries an Undo, `Undo all changes` and a branch switch in the new root
- Then none of them starts until the running write has ended, the controls are disabled meanwhile, and the old root's result is not applied to the new one

#### Scenario: Held confirmed step of another repository

- Given a confirmed Undo all step that waits for a branch switch to end, and a root change to another repository meanwhile
- When the branch switch ends
- Then the step is dropped, nothing is written in either repository, and the controls are enabled again

#### Scenario: Warning of a single row

- Given a "Changes" row whose restore succeeds while git prints a warning, such as from a global filter
- When the user confirms its Undo
- Then the row is reported as done with git's sanitized warning, in the row while visible and otherwise in the explorer-card notice

#### Scenario: Neutral wording while the trash is probed

- Given an untracked row and an Undo all whose trash usability is not known yet
- When the user opens the question and the dialog
- Then the row asks `Delete {name}?` and the dialog names neither the Trash nor permanence, `Confirm` and `Undo All` are shown disabled in their place, and once the usability is known the wording states what will happen and the control becomes active after the arming delay

#### Scenario: Server write still running after a reconnect

- Given a discard running on an SSH host when the connection is lost
- When the client reconnects while it still runs, and the user tries an Undo and a branch switch, and later it ends
- Then the controls stay disabled with the still-running state, no second write starts, and when it ends the git view shows its effect and the controls are enabled again

#### Scenario: Closing a tab or quitting during a remote discard

- Given, on an SSH host, a running restore of an Undo all, and separately an untracked deletion of many files
- When the user closes the tab or quits the app while each runs, and attaches again before the lease ends
- Then the git write finishes and the later steps were not started, the deletion stopped between two files with the deleted ones gone and every other file untouched, the close reports that a write continues only for the git write, and the git view shows the state read from the server

#### Scenario: Lease ends during a remote discard

- Given a restore still running on the server when the SSH-07 lease ends
- When the lease ends
- Then git and all its child processes are stopped, no later step starts, and the next attach shows the state read from the server

#### Scenario: A large remote Undo all does not delay the terminal

- Given an SSH workspace with an Undo all over tens of thousands of paths and a terminal in which the user types
- When the Undo all is asked, recorded, sent and answered
- Then typed keys reach the remote terminal and its output shows as without the transfer, and the dialog stays responsive

#### Scenario: Remote transfer limits

- Given an SSH workspace and an Undo all larger than the transfer bound, and one whose transfer is cut off before its last part
- When the user opens the dialog and confirms each
- Then the first shows a reason and only `Cancel` with nothing written, and the second is dropped with nothing written and reported as not done

#### Scenario: Slow discard completes

- Given an Undo all on a large working tree that runs far longer than usual
- When the user waits
- Then git is never killed at a time limit, after a reasonable time the button shows the discard as still running, and its result is shown when git finishes

#### Scenario: No discard outside the git view rows

- Given an open diff, the Open workspace screen and the file tree
- When the user inspects them by pointer and keyboard
- Then no Undo, discard, unstage or revert action exists there

### Requirement: Hardened git discard writes

Every git write of `Git view discard actions`, restoring the working-tree files of "Changes" rows and unstaging "Staged Changes" rows, locally or through the remote helper, MUST be hardened exactly as `Hardened git branch writes` requires of branch writes, except where this requirement says otherwise: the configuration overrides and child-environment rules of `Hardened read-only git reads`, with git's normal locks; repository hooks, including hooks defined in git configuration, never run, and the write is refused with a reason and nothing is written when the configured hooks cannot be determined or disabled; submodule recursion disabled; no credential prompt and no editor; no `GIT_REDIRECT_*` variable inherited and every transport disallowed, for every process of the hardened runner, as `Hardened read-only git reads` requires, including transports the repository's configuration allows; an unstage that needs missing objects of a partial clone fails without network access and surfaces git's message, while a restore follows the missing-content rule below; off the UI thread with bounded output, carrying the root generation and, for SSH, the connection epoch, a result for a previous root or connection not being applied; never killed at a time limit, shown as still running after a reasonable time; a local write still running at quit MAY be abandoned only by stopping git and all its child processes, after which Made reports nothing further; an SSH restore or unstage that git has started finishes on the server under the SSH-07 lease when the tab is closed, the app quits or the connection drops, is never killed before the lease ends, and its outcome is reflected by the git view at the next attach, while steps of an Undo all not yet started stay unstarted; a server-side deletion of untracked files stops between two files when the tab is closed or the app quits, what was deleted staying deleted and the rest untouched, and continues under the lease when only the connection drops; when the lease ends a git write still running is stopped with all its child processes; and the unknown-outcome rule of SSH-04 when the connection is lost.

Restoring working-tree files writes file content through git's checkout conversions, so it MUST apply the filter rule of a branch switch: before the write Made MUST read the scope of every `filter.<driver>.*` key; a driver whose keys come only from the global or system scope MUST run normally (for example git-lfs); when any driver has a key from a repository-controlled scope, when the installed git cannot report scopes and any filter driver is configured, or when the scope read fails or is malformed, the restore MUST NOT run and MUST be refused with `This repository defines its own file filters, so Made will not discard changes here. You can discard them in the terminal.`, writing nothing. Unstaging changes only the index and writes no working-tree file, so it MUST NOT be refused for filter drivers; it MUST neutralize repository-scoped drivers, or every driver on git without scope support, as a status read does, so that no repository-defined filter runs, and it MUST fail closed when the driver scopes cannot be read, as a status read does.

Paths MUST be passed to git as literal paths after an end-of-options separator, never interpreted as pathspec patterns, options or shell text, so each write acts on exactly the listed paths. Git MUST NOT compose, decompose or otherwise change a name a discard gives it, whatever the repository or platform defaults, so the bytes git reported are the bytes it acts on, including names with `*`, `?`, `[`, `:`, a leading `-`, spaces, newlines or non-UTF-8 bytes; an Undo all MUST act on any number of paths without being limited by the command-line length; over SSH its request is limited only by a documented transfer bound, of at least 100,000 paths, beyond which it MUST be refused with a clear message and nothing written. A list of paths or objects given to git MUST be complete before that git process starts, so an interruption can never make git act on a shortened list or a shortened name. Every read a discard needs, including the status re-read, the staged-entry and object-presence reads, the driver-scope read and the configured-hook read, MUST be hardened as `Hardened read-only git reads` requires, with lazy fetching off. The status re-read MUST be read whole; when it exceeds its bound, is malformed or fails, the discard MUST be refused with a clear message and nothing written, never run on a partial list.

A discard MUST NOT change or remove anything that was not confirmed, in particular anything git itself would remove or include for a listed path. Each of the following MUST be skipped and reported with its reason, unchanged on disk and in the index, whichever way the paths are given to git:

- Restore or untracked deletion, name not exact: some component of the path does not exist on disk under exactly the listed name, byte for byte, while the filesystem finds an entry for it (a name that differs by letter case, Unicode normalization or a short name). A component is acceptable when its exact entry exists, or, for a restore, when the filesystem finds no entry for it at all.
- Restore or untracked deletion, same file under another name: another tracked path, or another path git lists, names or could name the same file through the filesystem's rules. Two paths that have the same file identity while the file has a single link are such a case even when each has its own exact entry. A hard link, with several links and each name its own exact entry, is not. Two paths of one request that do so MUST both be skipped.
- Any write, names that collide when folded: a path to be written, one of its parents, or something beneath it equals a different tracked path, path of the request, or parent of one after full Unicode case folding and normalization (so `ß` equals `ss` and the `fi` ligature equals `fi`), although their exact names differ, for example the symlink `a` beside `A/x`. Both MUST be skipped, confirmed or not, except where both exist on disk as different files or different folders, each under its own exact entry, and neither is a parent of the other when folded. The two paths of a staged rename that differ only this way, such as a rename that changes only letter case, collide and MUST be skipped as a pair.
- Not a plain file: for a restore, what exists at the path is anything other than a regular file or a symlink; for an untracked deletion, anything other than a regular file or a symlink, or nothing. A directory (whatever it holds), FIFO, socket, device, junction or other reparse point is neither.
- Restore or untracked deletion, blocked parent: a parent folder of the path inside the working tree exists and is not a real directory, such as a file, symlink, junction or other reparse point, or lies on another device than the top level of the working tree, such as a mounted folder. For a restore an absent parent is allowed and is recreated.
- Restore or unstage, other entries above or beneath: at a parent path of a path to be written, or beneath it, there is an index entry of any kind (staged, unmerged, intent-to-add or unchanged) or, for an unstage, also a staged deletion or the previous path of a rename or copy, that is not itself confirmed and acted on in the same step. When all of them are confirmed and acted on in that step, all are undone, each once. Skipping a path makes it unconfirmed for the paths above and beneath it. A restore writes only what the index holds, so a staged deletion above or beneath it does not stop it.
- Restore or untracked deletion, changed since asked: the file is not as recorded when the confirmation opened, under `Git view discard actions`.
- Restore or unstage, git's own folder: some component of the path is `.git`, or a name that a filesystem could read as `.git` (letter case, trailing dots or spaces, a short name, an alternate stream, ignored characters), which an ordinary index never holds. This holds also when the folder does not exist yet.
- Any write or untracked deletion on a Windows host, name read differently: some component of the path ends with a dot or a space, contains a colon or a backslash, or is a reserved device name (such as `CON`, `NUL`, `COM1` or `LPT1`, with or without an extension). On every host, git's own protections against NTFS and HFS+ name tricks MUST be forced on for every git process of a discard, whatever the repository configures.
- Unstage, previous path or deleted path in the index again: the previous path of a staged rename still has an index entry of any kind. The rename MUST be skipped as a pair. A staged deletion whose path is in the index again, staged or intent-to-add, MUST be skipped too.
- Restore, missing content: the staged content of the path is not present in the local repository as file content (for example in a partial clone), or that cannot be determined, including when git answers for only some of the paths asked. The working-tree file MUST stay exactly as it was, and no network access is attempted.
- Restore or unstage, special entries: the index entry is flagged assume-unchanged or skip-worktree or is unmerged; for a restore also when it is a submodule, is recorded only as intended to add (including when its file is missing on disk), or is absent. This holds even when the git view could not tell and offered Undo.

The checks on disk, including the comparison with the recorded state, MUST be made on the machine that writes and repeated immediately before each git process that writes, and restores MUST be given to git in small groups, so that little time passes between a check and its write; the remaining window, until git reaches the path, is not closed. Untracked deletions MUST be made in groups of at most 64 files: for each group, before its first deletion, Made MUST read status again (with its filter-scope read) and repeat the alias and folded-name checks; these reads expire after a few seconds, after which the rest of the group MUST be read and checked again before its next file. Immediately before each file Made MUST repeat the checks of its exact name, its parents, its kind and its recorded state; when the reads of a group fail, every file of that group not yet deleted MUST be skipped with that reason, without reading again for each of them, and the other groups continue; a file that becomes tracked or ignored, or gets an alias, after the reads that apply to it is a remaining window like the one above. A discard request MUST be limited to the explorer root where it executes, and one that names a path outside it MUST be refused whole. When git completes but reports an error from a trusted global or system filter, its message MUST be shown as a warning beside what actually happened. When a restore did not complete and its file is missing, empty or otherwise changed, for example because a trusted `required` global filter failed, the result MUST say plainly which of these happened to the working-tree file, and MUST say that its staged content is intact only after reading that content succeeded; otherwise it MUST also say that its staged content could not be read. Deleting an untracked file is a filesystem deletion under `Explorer File Operations`, not a git write, and MUST NOT run `git clean` or any git write.

#### Scenario: Repository hooks never run for a discard

- Given a repository whose hooks directory and a locally configured hooks path contain `post-checkout`, `post-index-change` and `reference-transaction` hooks that write a marker file, configuration-defined hooks that do the same, and Made started with `GIT_DIR` and `GIT_INDEX_FILE` set
- When the user restores a "Changes" row, unstages a "Staged Changes" row and runs Undo all, locally and on an SSH host
- Then no hook runs and no marker is written, no inherited `GIT_*` variable reaches git, and each discard completes or is refused by git

#### Scenario: Configured hooks that cannot be determined refuse the discard

- Given a git with configuration-defined hooks where Made cannot determine or disable them
- When the user confirms a restore and an unstage
- Then each is refused with a reason and nothing is written

#### Scenario: Repository-defined filters refuse a restore but not an unstage

- Given a repository with a local-scope filter driver whose `smudge` and `clean` commands write a marker file, one modified file in "Changes" and one staged file
- When the user confirms Undo on the "Changes" row, confirms Undo on the staged row, and opens `Undo all changes`
- Then the restore is refused with the file-filters message and the file is unchanged, the unstage succeeds, no marker is written, and the Undo all dialog shows the file-filters reason with only Cancel

#### Scenario: Global LFS restore works

- Given git-lfs configured only in the global scope and a modified LFS-tracked file
- When the user discards its changes
- Then the file holds its real staged content, not pointer text

#### Scenario: Old git and unreadable scopes

- Given git older than 2.26 with a global git-lfs filter configured, then a git whose scope read fails
- When the user confirms a restore and an unstage in each
- Then each restore is refused with the file-filters message, the unstage on old git runs with every driver neutralized, and the unstage with a failed scope read is refused and writes nothing

#### Scenario: Pattern-like and option-like file names

- Given modified tracked files named `*.txt`, `a[1].txt`, `:x.md` and `-rf.txt`, and another modified file `b.txt`
- When the user discards `*.txt`, then each of the others in turn
- Then each discard restores exactly the named file, `b.txt` keeps its edits until its own discard, and no name is read as an option or pattern

#### Scenario: Partial clone and submodules

- Given a partial clone whose staged content for a restore needs missing objects, and a repository with `submodule.recurse` enabled and a staged submodule change
- When the user restores the file and unstages the submodule
- Then the restore is skipped with its file unchanged and the result says that its content is not available locally, no network transport is attempted, and the unstage changes only the index without entering the submodule

#### Scenario: Something not replaceable in the place of a restored file

- Given a tracked file `foo` deleted on disk with a directory in its place holding an untracked file, an ignored file and, in a second case, another git repository, and in further cases a FIFO, a socket and, on Windows, a junction in its place
- When the user confirms Undo on the `foo` row, alone and in an Undo all with another modified file, with the path list read from git's input and with operands
- Then `foo` is skipped with a reason that says it can be done in the terminal, whatever was in its place is unchanged, every file and the nested repository are byte-identical afterwards, and the other modified file is restored

#### Scenario: Names that differ only for the filesystem

- Given a case-insensitive or normalizing filesystem and, in turn, a tracked `foo` whose only entry on disk is `Foo`, a tracked name whose entry on disk has another Unicode normalization, an index with both `Foo` and `foo` where only `foo` exists on disk, tracked `A/f` and `a/f` of which one folder exists, and an untracked file that a tracked path also names
- When the user confirms Undo on each listed row and an Undo all, with the path list read from git's input and with operands
- Then every one of them is skipped with its reason, all files keep their content and their entry names, the untracked file is not deleted, and a modified file with an exact, unshared name is restored

#### Scenario: Hard links with their own names

- Given a modified tracked file that is a hard link of another file inside the root, each with its own exact entry, and separately two entries that show the same file identity with a link count of one
- When the user confirms Undo on the row of one of each
- Then the hard link is restored and the other name keeps its content, and the second is skipped with its reason; on a platform with a status-change time, when both names of a hard link are confirmed untracked files, the second is skipped as changed since asked after the first was deleted, because its link count and status-change time changed, and there, when both names of a hard link are confirmed "Changes" rows restored in different groups of one discard, the second is skipped the same way after the first was restored, while both are restored when they are in the same group

#### Scenario: Folded names that collide with a parent

- Given a tracked symlink `a` and a tracked `A/x`, tracked `straße/f` and `STRASSE` and tracked names that differ by a ligature, each changed and partly absent on disk, on any filesystem
- When the user confirms Undo on each row and Undo all, with the path list read from git's input and with operands
- Then every colliding path is skipped with its reason, unchanged on disk and in the index, and nothing is written through the symlink

#### Scenario: Folders and files that differ only by case on a case-sensitive filesystem

- Given a case-sensitive filesystem with the existing folders `Docs` and `docs` and the existing files `Makefile` and `makefile`, each holding or being a modified tracked file
- When the user confirms Undo on each row and Undo all
- Then every one of them is restored

#### Scenario: Case-only rename

- Given a staged rename of `readme.md` to `README.md`
- When the user confirms Undo on its row and Undo all, with the path list read from git's input and with operands
- Then it is skipped with a reason that says it can be done in the terminal, and the index and the working tree are unchanged

#### Scenario: Parent on another device

- Given a folder inside the working tree on which another filesystem is mounted, holding a modified tracked file and an untracked file, and an overlay filesystem where files but not folders report another device
- When the user confirms Undo on each row
- Then both files in the mounted folder are skipped with the reason and unchanged, and a modified file on the overlay filesystem is restored

#### Scenario: Untracked deletion acts only on a plain file

- Given untracked file rows that, after their confirmation opened, were replaced by a directory, another repository that git lists as a directory, a FIFO and a symlink
- When the user confirms each, and an Undo all with another untracked file
- Then none of the replacements is deleted, each is reported as changed or not a plain file, and the other untracked file is deleted

#### Scenario: File changed while the question is open

- Given open inline confirmations and an open Undo all for a modified file, an untracked file, a file missing on disk and a file larger than 2 MiB, locally and on an SSH host
- When a program rewrites the modified and the large file, rewrites the untracked file with the same size and modification time, and creates the missing file, and the user then confirms
- Then each is skipped with `changed since you asked`, except that a file that git no longer lists as confirmed is reported as such, every file keeps the program's content, untouched files of the same Undo all are done, and asking again acts on the new content

#### Scenario: Restore beside a staged deletion

- Given a staged deletion of `foo` with `foo/a` added and then edited, and in a second repository a staged addition of `foo`, then edited, over a staged deletion of `foo/a`
- When the user confirms Undo on the "Changes" row in each
- Then the file holds its staged content and the index is unchanged

#### Scenario: Parent of a restored file is not a folder

- Given tracked files `d/f` and `e/g` deleted on disk, with an untracked file in the place of folder `d` and, in the place of `e`, a symlink to a folder or, on Windows, a junction, and a tracked file `h/i/j` whose folders `h` and `h/i` were deleted
- When the user confirms Undo on each row, with the path list read from git's input and with operands
- Then `d/f` and `e/g` are skipped with the reason, the file `d`, the entry `e` and the folder it points to are unchanged, and `h/i/j` is recreated with its folders

#### Scenario: Unconfirmed entries beneath an unstaged path

- Given, in separate repositories, a staged deletion of `foo` with staged additions `foo/a` and `foo/b`, a staged deletion of `foo` with `foo/a` added with intent to add, a staged rename `foo` to `bar` with a staged addition `foo/x`, and an unconfirmed copy whose previous path lies beneath a confirmed path
- When the user confirms Undo only on `foo`, only on `foo`, only on the rename, and only on that path, with the path list read from git's input and with operands
- Then each is skipped with the reason that other entries are beneath it, and the index is unchanged

#### Scenario: Unconfirmed entry above an unstaged path

- Given a staged addition of the file `foo` over staged deletions of `foo/a` and `foo/b`
- When the user confirms Undo only on `foo/a`, and later Undo all, with the path list read from git's input and with operands
- Then the first is skipped with its reason and the staged addition of `foo` is unchanged, and the second unstages all three once with no working-tree byte changed

#### Scenario: Everything beneath is confirmed

- Given a staged deletion of `foo` with staged additions `foo/a` and `foo/b`
- When the user confirms Undo all, with the path list read from git's input and with operands
- Then all three are unstaged once with no error, `foo/a` and `foo/b` keep their content as untracked files and are not deleted, and the result reports all three as done

#### Scenario: Staged removal of a file kept on disk

- Given a tracked file removed from the index and kept on disk, listed in "Staged Changes" as deleted and in "Untracked"
- When the user confirms Undo on its "Staged Changes" row, and in a second identical case confirms Undo all
- Then in both cases the file is tracked again with its content on disk unchanged, and in the second its "Untracked" row is skipped and reported and the file is not deleted

#### Scenario: Rename or copy across the explorer root

- Given the explorer root is the subfolder `in` and, in separate cases, a staged rename `out/f` to `in/f` listed as an addition, a staged rename `in/g` to `out/g` listed as a deletion, and a staged copy of `out/o` to `in/c` listed as an addition
- When the user confirms Undo on each row and in an Undo all, with the path list read from git's input and with operands
- Then each is skipped with a reason that says it can be done in the terminal and names no path outside `in`, and the index and the working tree are unchanged for both sides

#### Scenario: Staged copy

- Given a repository where git reports a staged copy of `o` to `c`, both inside the explorer root, while `o` also has a staged modification
- When the user confirms Undo on the `c` row, with the path list read from git's input and with operands
- Then only `c` is unstaged and becomes untracked with its content intact, and the staged modification of `o` is unchanged

#### Scenario: Request outside the explorer root

- Given a discard request that names a path outside the explorer root
- When the discard executes, locally and on an SSH host
- Then it is refused whole and nothing is written

#### Scenario: Missing content is never written

- Given a modified file whose staged content is missing from a partial clone and another whose content is present, then a staged entry whose id names something that is not file content or is not a valid object id, then a git that stops answering after the first of several objects
- When the user confirms Undo all in each, with the path list read from git's input and with operands
- Then files with missing, wrong or unanswered content are byte-identical and reported as skipped with the reason, files git answered for as present are restored, and no network transport is attempted

#### Scenario: Transports never run for a discard

- Given a partial clone whose configuration allows a custom transport and whose remote uses it, a helper program for that transport on the search path that writes a marker, and a git that ignores `GIT_NO_LAZY_FETCH`
- When the user restores a file whose content is missing, unstages a path and reads the git view
- Then the helper never runs, no marker is written, the file is unchanged, and each operation completes, is skipped or is reported as failed

#### Scenario: Flagged entries are skipped

- Given files flagged assume-unchanged and skip-worktree, one with a staged change and one that status lists
- When the user confirms Undo on each row
- Then each is skipped with its reason, and its content, index entry and flag are unchanged

#### Scenario: Submodule and intent-to-add refused when writing

- Given a restore confirmed for a submodule path, for a path added with intent to add and then deleted on disk, and for a committed empty file deleted on disk
- When the discard executes
- Then the submodule and the intent-to-add path are skipped with their reasons, the submodule is not entered and no empty file is created, and the committed empty file is recreated

#### Scenario: Path list is complete before git starts

- Given a tracked file `abc` and a tracked folder `ab`, both with modified files, and Made interrupted while it prepares a discard of `abc` and other files, or ended while a path list exists
- When preparation stops before the path list is complete, or the list cannot be written, and Made later starts again
- Then no writing git process starts, nothing under `ab` changes, the discard is reported as not done where Made still runs, and no path list remains after the next start

#### Scenario: Partly completed discard is reported truthfully

- Given 2,000 confirmed unstages given to git as operands in several batches, where a lock appears after the first batch, and separately a restore where git fails after writing some files
- When the discard ends
- Then the result says which paths were done, which were skipped and why, which failed with git's message and which were not attempted, agreeing with the status read afterwards, and an Undo all starts no later step

#### Scenario: Git's success or failure does not decide the result

- Given a global non-required filter that prints an `error:` line while git writes the staged content and succeeds, a filter whose output still differs from the staged content so that the file stays listed, and a status read that fails after a write that succeeded
- When the user confirms Undo on a file in each
- Then the first is reported as restored with git's message as a warning, the second as written but still changed, and the third as unknown

#### Scenario: Required filter fails during a restore

- Given a global `required` filter that fails while git restores a modified file, first with the staged content readable and then, in a second case, with a staged object that can no longer be read, in an Undo all that also has "Staged Changes" rows
- When the user confirms the Undo all in each
- Then the result says plainly that the working-tree file was removed, in the first case that its staged content is intact and in the second that its staged content could not be read, the unstage and deletion steps are reported as not attempted, a restore that leaves the file empty or partly written is reported as that, and in the first case, once the filter works, Undo on its deleted row recreates the file

#### Scenario: Very large or malformed status

- Given a repository whose status exceeds the bound of the re-read, and one whose status output is malformed or cut short
- When the user confirms any discard
- Then it is refused with a clear message and nothing is written

#### Scenario: Names that are not valid text

- Given two modified files whose names differ only in bytes that are not valid text and are shown alike
- When the user confirms Undo on the first, locally and on an SSH host
- Then only the first is restored, and the second keeps its edits

#### Scenario: Entries inside git's own folder are never written

- Given a crafted index with entries `.git/hooks/post-checkout`, `sub/.GIT/config`, `.git./x` and, where the filesystem reads such a name as `.git`, a short-name or ignored-character variant, each listed as deleted or with a staged change, with `sub/` holding no such folder
- When the user confirms Undo on each "Changes" and "Staged Changes" row and Undo all, with the path list read from git's input and with operands
- Then each is skipped with its reason, no file, folder or index entry is created or changed there, no hook is added, and another modified file of the Undo all is restored

#### Scenario: Names that Windows reads differently

- Given, on Windows, changed entries and untracked files whose listed names end with a dot or a space, contain a colon or a backslash, or are `NUL`, `con.txt` or `COM1`, in the file name or in a folder
- When the user confirms Undo on each row and Undo all, with the path list read from git's input and with operands
- Then each is skipped with a reason that says it can be done in the terminal, and no other file, stream or device is opened, written or deleted

#### Scenario: Name protections cannot be turned off

- Given a repository whose configuration sets `core.protectNTFS` and `core.protectHFS` to false
- When the user restores, unstages and runs Undo all
- Then every git process of the discard runs with both protections on

#### Scenario: Rename whose previous path is still tracked

- Given a staged rename of `a` to `b` where `a` again has an index entry, staged or intent-to-add, and separately a staged deletion of `c` with a new intent-to-add entry for `c`
- When the user confirms Undo on the rename and Undo all, with the path list read from git's input and with operands
- Then the rename is skipped as a pair with its reason, a staged deletion of `c` that is in the index again as intent-to-add is skipped too, and the index entries of `a` and `b` and the working tree are unchanged

#### Scenario: Untracked deletions in groups

- Given 150 confirmed untracked files, where after the first group was deleted a program stages one of the second group, ignores another and gives a third an alias, and replaces a fourth with a folder just before it is reached
- When the user confirms Undo all
- Then the four are skipped and reported, every other file is deleted, in a second run where the reads of one group fail every file of that group is skipped with that reason and the other groups are deleted, and status and filter scopes are read once for each group of at most 64, and again when a group takes longer than the reads' lifetime, where a file staged meanwhile is skipped

#### Scenario: Names are not composed for git

- Given two modified tracked files whose names are the composed and decomposed forms of the same text, on a filesystem that keeps both, and a git set by default to compose names
- When the user confirms Undo on the decomposed one, with the path list read from git's input and with operands
- Then only the decomposed one is restored and the composed one keeps its edits

#### Scenario: Permission change while the question is open

- Given an open question for a modified file, then for an untracked file, whose permission bits a program changes before the user confirms
- When the user confirms each
- Then each is skipped with `changed since you asked` and its content and permissions are unchanged

#### Scenario: Written but still changed file keeps its staged change

- Given a partially staged file whose restore git reports as written but that stays listed as changed
- When the user confirms `Undo All`
- Then the result says so, the file is not unstaged, and its unstage is reported as skipped for that reason

#### Scenario: Redirection variables are not inherited

- Given Made started with `GIT_REDIRECT_STDIN`, `GIT_REDIRECT_STDOUT` and `GIT_REDIRECT_STDERR` set
- When the user runs a restore, an unstage and an Undo all
- Then no git process of the discard inherits any of them, and each acts on exactly the confirmed paths, and the git view, a diff, the branch list and a branch switch read and write with none of them either

#### Scenario: Internal failure releases the write gate

- Given a discard whose worker fails unexpectedly before, during and after its git process
- When the failure happens
- Then no other write starts while that git process still runs, the outcome is reported as unknown, status is read again, and afterwards a branch switch and another discard can start

#### Scenario: Stale discard results

- Given a discard in flight
- When the explorer root changes, or the SSH connection is lost and reconnects, before it completes
- Then its result is not applied to the new root or connection, and the git view shows the state read afterwards

#### Scenario: Untracked deletion runs no git write

- Given an untracked file and a repository whose hooks write a marker file
- When the user deletes it through Undo
- Then no git write and no `git clean` runs, no marker is written, and the file is removed under the explorer's trash or permanent-deletion rules

### Requirement: Branch list row states

Rows of the branch list of `Branch switcher`, including the current branch row and `Create new branch…`, MUST NOT paint a border, outline or focus ring in any state. At rest a row MUST paint no fill; the current branch MUST be marked only by its check glyph, its `Current branch` tooltip and its primary text color. Pointer hover MUST use the `BG_HOVER` fill. Keyboard focus on a row MUST use the inset `BG_SELECTED` fill with `TEXT_PRIMARY` text, the treatment of explorer tree rows, and a row that is both hovered and focused MUST show the focus treatment, so keyboard focus is always visible and distinct from hover without relying on hue alone. The row's inline delete confirmation MUST keep the row's fill while it shows. Every fill MUST lie fully inside the list's visible area, so no edge of it is clipped when the list scrolls or the row is first or last. The trash, check and x icon buttons inside a row MUST paint no fill and no outline: their glyph takes a color while the pointer is on them, or once the keyboard is moved onto them (Tab or an arrow), `ERROR` for the trash and the x, `ACCENT` for the check once it acts; the focus a confirmation gives its check by itself does not color it. They slide in from the right over about 0.16 s and fade out in place; only the glyph moves, and a button that fades out takes no input.

#### Scenario: Current branch row has no border

- Given the branch list opened with `main` current and keyboard focus not on any row
- When the list is painted, scrolled and the pointer rests outside it
- Then no row, including `main`, shows a border, outline or ring, `main` shows only its check glyph and primary text, and no row has a fill

#### Scenario: Keyboard focus is visible without a ring

- Given the branch list opened by keyboard
- When the user moves focus with Up and Down to the current row, the first row, the last row while the list scrolls, and `Create new branch…`
- Then the focused row shows the inset `BG_SELECTED` fill with primary text and no ring, the fill is never clipped, and a hovered unfocused row shows the `BG_HOVER` fill instead

#### Scenario: Icon buttons in a row are told by color

- Given a non-current branch row focused by keyboard
- When the user tabs to its trash button, activates it, and tabs between check and x
- Then each icon button the keyboard moved onto shows its glyph in its color with no ring and no fill, the check the confirmation focused by itself stays uncolored until the pointer is on it, and the row keeps its fill

### Requirement: Confirming controls

A control that confirms an Undo of `Git view discard actions` (the row's check and the dialog's `Undo All`), the check of a branch-list row's delete confirmation in `Branch switcher`, and the delete action of the explorer's delete dialog in `Explorer file operation presentation` MUST NOT act on an action meant for what was shown before. It MUST keep a fixed place while its question changes, and it MUST become active only about 500 milliseconds after the question text, whether the action is offered, or its place last changed, which includes when the question first appears and each time it reappears; until then it MUST stay inactive and be shown as such. Changes that come from the waiting itself, or from hovering, focusing or pressing the control, MUST NOT restart the delay. In the explorer's delete dialog the delete action is absent, not disabled, while the recoverability determination runs, as `Explorer file operation presentation` requires; when it appears it takes its fixed place, counts as newly offered and waits out the delay. An activation that began before it became active MUST NOT confirm, a key or click that opened the question or dialog MUST NOT also answer it, and a repeat of a held key MUST NOT confirm. `Cancel` and Escape act at once. These rules add to those requirements and to `Git view discard actions` without changing what their actions do. The arming delay of `URL Open Confirmation Card` is its own and is unchanged.

#### Scenario: A double click does not confirm

- Given an untracked row and a branch row, each with its Undo or trash button where its check appears
- When the user double-clicks the button, and separately presses Enter on it and holds the key
- Then the question is shown, nothing is deleted or undone, and the check acts only after about half a second, on a new click or key press

#### Scenario: A changed question must be read again

- Given an open question or dialog whose text changes, such as from the neutral wording to `Move {name} to Trash?`, from the Trash question to `Delete {name} permanently?`, or in the explorer's delete dialog from the probe to a permanent deletion, and a dialog whose `Undo All` becomes offered
- When the user activates the control at the moment of the change, hovers and focuses it while it waits, and activates it again about half a second after the change
- Then the first activation confirms nothing, the control has stayed in its place, and the second confirms the question that is shown

#### Scenario: The key that opened a dialog does not answer it

- Given the `Undo all changes` button and the explorer's Delete key, each opening a dialog
- When the user presses Enter or Delete to open it and keeps the key pressed, or presses it again at once
- Then nothing is confirmed, and Escape or Cancel closes the dialog at once

### Requirement: Rendered Markdown and HTML view

A Markdown or HTML file that opens as an editable or read-only document under `File View and Editing` MUST open in the `Rendered` mode of a `Rendered`/`Source` toggle, like an SVG. This default presentation takes precedence over showing the document as text, exactly as an SVG's rendered view does; it does not change the document's editability, saving, size limit or unsaved-edit rules under `File View and Editing` and `Unsaved Edits Protection`, which apply unchanged in both modes: `Source` shows the document as text under `File View and Editing`, and `Rendered` shows it laid out natively. The rendered view MUST reflect the current source, including unsaved edits, and refresh with the document when it changes on disk. While the same file is read again, locally or over SSH, the document that is shown, its header, its info row and its scroll place MUST stay as they are; what is selected MUST stay selected while it and everything above it is the same, and MUST be deselected otherwise; a document that can no longer be shown MUST go with the read that says so. A read of it that takes longer than 1 second MUST show a small mark in the info row, with a tooltip and an accessible name, that moves nothing and goes with that read or with the connection; the `Source` mode shows no such mark. The document's unsaved state belongs to the document, not the mode: while it has unsaved edits, the unsaved indicator and Save, both the control and Cmd/Ctrl+S, MUST be available in both modes, and every prompt of `Unsaved Edits Protection` MUST apply. The mode MUST reset to `Rendered` for each newly opened file, except that a conflicted file opened from "Merge Changes" MUST open in `Source`. Binary, invalid-UTF-8 and oversized Markdown or HTML files keep the safe states of `File View and Editing`. Rendering MUST NOT use a webview runtime, MUST NOT run scripts and MUST NOT apply style sheets or `style` attributes; it MUST be drawn by the app's native interface.

A Markdown, HTML or SVG file MUST show its info text at the left and the `Rendered`/`Source` toggle, as one segmented control, at the right end of one thin row below the header and any notice band, in the same place in both modes, with the info text elided before it reaches the toggle, each half of the toggle a target of at least 24×24, and the size of an SVG shown in the same frame as its picture.

Markdown MUST render CommonMark with the GitHub Flavored Markdown extensions, as close to its github.com rendering as the native interface allows: headings `#` to `######` and setext headings at GitHub's relative sizes, with a bottom rule under level 1 and 2 headings and a muted level 6; paragraphs, hard and soft line breaks, emphasis, strong emphasis, strikethrough and inline code with a subtle code background that keeps its padding at both ends of a line, inside the text column or table cell; block quotes with a left bar, nested; ordered lists honoring their start number and unordered lists whose markers vary by depth, nested and mixed, loose or tight; block quotes and lists nested to a bounded depth of at least 32 levels, with deeper content degrading to text; task list items with a checked or unchecked box glyph that cannot be toggled; thematic breaks; tables with a bordered grid, a header row centered unless the column says otherwise, column alignment and inline content, as wide as their content up to the text column, whose cells wrap at word boundaries and which scroll horizontally when that cannot fit, except that a word longer than the widest column is broken, and that in a table inside a table cell, and beyond a bounded amount of a table's text, another word MAY be broken too; fenced and indented code blocks in monospace with horizontal scrolling and no wrapping; links, autolinks in angle brackets and GFM extended autolinks (`www.`, `http://`, `https://` and e-mail addresses); images; footnote references as superscript links to footnote definitions shown at the end with links back; entity and numeric character references decoded. A fenced code block whose info string names a language that `Syntax highlighting coverage` highlights MUST be highlighted with the same grammars and colors as the file view; any other code block MUST be plain monospace. Strong emphasis, emphasis and headings MUST be visually distinct from body text through weight and slant, not color alone.

Raw HTML in Markdown, and every HTML file, MUST be rendered through one safe element subset, the HTML GitHub allows in a README: `p`, `div`, `span`, `h1`–`h6`, `br`, `hr`, `b`, `strong`, `i`, `em`, `code`, `kbd`, `sub`, `sup`, `s`, `del`, `ins`, `pre`, `blockquote`, `ul`, `ol`, `li`, `a` with `href`, `img` with `src`, `alt`, `width`, `height` and `align`, `picture` with `source`, `details` with `summary`, and `table`, `thead`, `tbody`, `tr`, `th` and `td`; an HTML file also uses the document structure `html`, `head` (not shown) and `body`. The `align` attribute with `left`, `center` or `right` MUST align the content of `p`, `div`, `h1`–`h6`, `td` and `th`; `align` on `img` MAY be approximated by aligning the image in its line. `img` `width` and `height` in pixels or as a percentage of the content width MUST size the image, keeping its aspect ratio when only one is given. `details` MUST start collapsed unless it has the `open` attribute and toggle by pointer, Enter or Space on its `summary`. `kbd` MUST look like a key cap, and `sub` and `sup` MUST be lowered or raised and smaller. For `picture`, the first `source` whose `media` is `(prefers-color-scheme: dark)` MUST be chosen, because Made's theme is dark, and otherwise its `img`; a `source` with any other `media` MUST NOT be chosen; the first candidate of a `srcset` MUST be used. Comments, `script`, `style`, `template`, `iframe`, `object`, `embed`, `noscript`, form controls, media elements and `head` content MUST NOT be shown or executed. Every other element MUST degrade to its text content in the flow, every other attribute, including `style`, `class` and event handlers, MUST be ignored, and malformed markup (unclosed, misnested or unknown tags, stray `<` or `&`) MUST render as browsers would recover it or as text, never crash, stall or show a blank view. Nesting deeper than 64 levels MUST be flattened to text, and an element MUST NOT be able to cover content outside its own block or the file view.

Activating a link, by pointer or by Enter while it has keyboard focus, MUST NOT navigate by itself. A pointer press MUST act only on the link or `summary` it was on as it was shown then: when the document changed before the release and another target, or none, is in that place, or when something over the view owned the press, nothing MUST happen. An absolute `http` or `https` URL MUST be offered only through the document-origin card of `URL Open Confirmation Card`, which owns its placement over the file view, its keyboard operation and its single-card rule. A relative link that resolves under the path guard to a file inside the document's owning root MUST open that file in the file view, subject to `Unsaved Edits Protection` for the document it replaces, and a link fragment SHOULD then scroll to the matching heading; one that resolves to a folder inside that root MUST select and reveal that folder in the explorer file tree. For a retained document under `Unsaved Edits Protection`, locally and on an SSH workspace, a target inside its owning root but outside the current root MUST NOT be opened or revealed and MUST show a short notice saying so. A link that is only a fragment MUST scroll to the heading whose GitHub-style anchor matches, or to an element with that `id` or `name`, and do nothing when none matches. A relative link that resolves outside the owning root, through a symlink escape, or to nothing, and a link with any other scheme (`file:`, `javascript:`, `mailto:`, `data:` or another), MUST NOT be opened and MUST show a short notice saying why. Every link MUST show its target, sanitized, in a tooltip and MUST be shown in the link color and underlined, so it never relies on color alone.

The rendered view MUST scroll vertically, MUST use the app's hover-only scroll bars, MUST keep body text at least 10 px, and SHOULD allow selecting and copying text. Links and `summary` elements MUST be reachable by Tab with a visible focus ring, and Up, Down, Page Up, Page Down, Home and End MUST scroll it while it has focus; Escape MUST move focus to the file view card as in the editor. Parsing and layout MUST run off the UI thread or be bounded per frame so that a document up to the 2 MiB text limit never blocks input, and a stale result for a previous document or root MUST NOT be applied. On an SSH workspace the document text and its local images are read on the server under SSH-03, the targets of its relative links are resolved on the server inside the document's owning root, off the UI thread, and the rendered view with its toggle, mode label, unsaved-edit rules, links, document-origin card and remote images behaves as locally; a late answer for a previous document, root or connection MUST NOT be applied. When several relative links are activated before an answer arrives, only the latest MUST be followed. An answer that does not belong to the pending request, or that names a path outside the document's owning root, MUST be rejected with a notice and open or reveal nothing. While the connection is lost or not attached, or when no answer arrives within the RPC bound, activating a relative link MUST show the SSH-09 transport reason and MUST NOT be replayed after reconnect. When the companion helper cannot resolve links, activating a relative link MUST show a program-neutral reason while web links and fragments keep working.

#### Scenario: Markdown opens rendered with a source toggle

- Given a writable `notes.md` file
- When the user selects it, switches to `Source`, adds a heading without saving, and switches to `Rendered`
- Then it first shows rendered, the source is editable with the unsaved-changes indicator, the rendered view shows the new heading, Save and Cmd/Ctrl+S are available in both modes, and the file on disk is unchanged until the user saves

#### Scenario: Unsaved Markdown edits are protected in rendered mode

- Given a Markdown document with unsaved edits shown in `Rendered`
- When the user tries to close the file view, and separately selects another file
- Then the unsaved-edits prompt appears each time before anything is discarded

#### Scenario: Repository README renders like GitHub

- Given the repository's `README.md`
- When the user opens it rendered at 1280×800
- Then the app icon image shows centered at 128×128, `MADE` shows as a centered level 1 heading with its bottom rule, the bold subtitle paragraph is centered, `## Why Made` and the other section headings show at level 2 size with bottom rules, the bulleted lists show their bold lead-ins and inline code, the Install table shows its header and rows, code blocks show in monospace, and the block order matches the github.com rendering of the same file

#### Scenario: GitHub Flavored Markdown elements

- Given a Markdown file with a table with left, center and right aligned columns, a task list with checked and unchecked items, `~~struck~~` text, a bare `https://example.com` and a `www.example.com` autolink, a footnote reference with its definition, a setext heading and `&copy;` and `&#8212;` references
- When it is rendered
- Then the table shows aligned columns, the task items show checked and unchecked boxes that cannot be toggled, the struck text shows struck, both autolinks are links, the footnote reference is a superscript link to the definition shown at the end with a link back, the setext heading shows as a heading, and the references show as their characters

#### Scenario: Tables wrap before they scroll

- Given a table that fits the text column, one with sentences and inline code that does not, one whose longest words do not fit the pane, and one with words of 300 characters, at pane widths from 280 to 1400 points
- When each is rendered
- Then each shows a full grid of padded cells, with cells centered vertically, the header centered where its column names no alignment and every second body row tinted; the first is as wide as its content; the second fills the text column with its cells wrapped, no word broken, and scrolls only where its columns would be narrower than they need; the third scrolls horizontally with its words whole; and only the 300-character words are broken

#### Scenario: Inline code at the ends of a line

- Given paragraphs, list items, block quotes and left, centered and right aligned table cells with inline code that starts, ends or is broken over lines, some of it inside links, at many pane widths
- When they are rendered and the user activates such a link or selects and copies across it
- Then each piece of inline code keeps its padding at both ends inside the text column or cell, with no space of a line break on it, and the link area, the selection and the copied text follow the visible text

#### Scenario: Nested lists and block quotes

- Given a Markdown file with an ordered list starting at 3 that contains an unordered list three levels deep, a task list inside a list item, a block quote containing a list and a nested block quote, and block quotes and lists nested 32 and 200 levels deep
- When it is rendered
- Then numbering starts at 3, each nesting level is indented with depth-specific bullet markers, the task items render inside the item, and each quote level shows its own left bar; block quotes and lists nested 32 levels deep keep their structure, and in ones nested 200 levels deep the content beyond the bound shows as text with the app responsive

#### Scenario: Code blocks are highlighted

- Given fenced code blocks tagged `rust`, `ts`, `css`, `sh` and `unknownlang`, an untagged fence, an indented code block, and a code line wider than the pane
- When the document is rendered
- Then the `rust`, `ts`, `css` and `sh` blocks show the same syntax colors as the file view, the others show plain monospace, and the wide line scrolls horizontally without wrapping

#### Scenario: README HTML subset

- Given Markdown containing `<p align="center">`, `<div align="right">`, `<h2 align="center">`, `<img src="logo.png" width="50%">`, `<br>`, `<kbd>Ctrl</kbd>`, `H<sub>2</sub>O`, `x<sup>2</sup>`, `<details><summary>More</summary>hidden text</details>`, `<details open>` and a `<picture>` with a dark-scheme `source`, a light-scheme `source` and an `img`
- When it is rendered and the user activates `More` by pointer and then by Enter
- Then the paragraphs and heading are aligned as given, the image is half the content width with its aspect ratio kept, the line break, key cap, subscript and superscript show as on GitHub, the first details section starts collapsed and toggles each time while the open one starts expanded, and the picture shows the dark-scheme source

#### Scenario: HTML file renders a safe subset

- Given an HTML file with a `head` holding a `title`, `style` and `script`, a `body` with headings, lists, a table, an `onclick` attribute, a `style` attribute, an `iframe`, a `form` with inputs, a `video` and an unknown `<x-widget>Label</x-widget>` element
- When the user selects it
- Then it opens rendered with the headings, lists and table laid out, no script or event handler runs, no style sheet or `style` attribute changes the layout, the title, style, script, iframe, form controls and video are not shown, `Label` shows as text, and `Source` shows the HTML text

#### Scenario: Malformed HTML

- Given an HTML file with unclosed `<p>` and `<li>` tags, misnested `<b><i>x</b></i>`, a stray `<` and `&` in text, an unterminated comment and 200 nested `<div>` elements
- When it is rendered
- Then the content shows as browsers would recover it or as text, nesting beyond 64 levels is flattened to text, and the app stays responsive

#### Scenario: Link to the web asks first

- Given a rendered document with a link to `https://example.com/docs`
- When the user activates it by pointer, and later focuses it by Tab and presses Enter
- Then no browser opens until the user chooses Open on the confirmation card centered over the file view, the card shows `example.com` emphasized with the full URL, Open waits for the arming delay, Escape dismisses it, and Dismiss opens nothing

#### Scenario: Relative and fragment links

- Given a rendered `docs/guide.md` with links to `../README.md`, `api.md#errors`, `images/`, `#install`, `../../outside.md` that resolves outside the root, `missing.md`, `file:///etc/passwd` and `mailto:a@example.com`
- When the user activates each in turn
- Then `../README.md` and `api.md` open in the file view, the latter scrolled to its `Errors` heading when present, `images/` is revealed in the explorer, `#install` scrolls to the `Install` heading, and the outside, missing, `file:` and `mailto:` links open nothing and each show a short notice

#### Scenario: Remote links that cannot be followed

- Given a rendered document on an SSH workspace and, in turn, a lost connection, a server that does not answer within the RPC bound, an answer for another request, and an answer that names a path outside the document's owning root
- When the user activates a relative link in each, and the connection later returns
- Then the first two show the SSH-09 transport reason and nothing is opened after reconnect, the last two show a notice and open and reveal nothing, and the UI stays responsive

#### Scenario: Latest remote link wins

- Given a rendered document on an SSH workspace whose server answers slowly
- When the user activates one relative link and then another before the first answer arrives
- Then only the second target is opened, and the first answer is dropped

#### Scenario: Server helper without link resolution

- Given a server whose companion helper predates link resolution, first one without editing and then one that supports editing, because the user declined its update
- When the user opens a Markdown file and activates a relative link, a web link and a fragment
- Then the document renders from its text, read-only in the first and editable in `Source` in the second, the relative link shows a program-neutral reason, the web link shows the confirmation card, and the fragment scrolls

#### Scenario: Link from a document with unsaved edits

- Given a rendered Markdown document with unsaved edits and a relative link to another file
- When the user activates the link
- Then Made asks to Save, Don't Save or Cancel before replacing the document, and Cancel keeps the document and its edits

#### Scenario: Link of a retained document outside the current root

- Given a rendered document with unsaved edits kept open after the explorer root changed on its own to a folder inside its owning root, locally and on an SSH workspace
- When the user activates a relative link to a file of its owning root outside the current root, one to a folder there, and one to a file inside the current root
- Then the first two open and reveal nothing and each show a short notice, and the third asks to Save, Don't Save or Cancel before it replaces the document

#### Scenario: Conflicted Markdown opens as source

- Given a conflicted `README.md` listed in "Merge Changes"
- When the user activates its row
- Then the file opens in `Source` showing its conflict markers, and the toggle can switch it to `Rendered`

#### Scenario: Large document stays responsive

- Given a 1.9 MiB Markdown file with thousands of headings, lists, tables and code blocks
- When the user opens it rendered, scrolls through it, and types in the terminal of another tab meanwhile
- Then input is never blocked, the view becomes usable without freezing the app, and scrolling stays responsive

#### Scenario: Reading a shown document again

- Given an open Markdown document in `Rendered`, locally and on an SSH workspace, with a selection and scrolled in the local case, whose file a program keeps writing
- When it is read again with the same text, with a change below the selection, with a change in it, for longer than 1 second, and as a binary, oversized, unreadable or missing file
- Then nothing that is shown moves or disappears meanwhile and the selection and place stay, except that the change in it ends the selection; only the long read shows the mark, at the left of the info text, which goes with it; and what can no longer be shown goes in the frame that knows and comes back with the file

#### Scenario: A press acts only on what it was on

- Given a rendered document with links, a table and a `summary`, and a press on one of them
- When the file is read again with the same content, or is replaced before the release by one with another target, another text in front, or nothing there
- Then a click that a reload with the same content falls into still acts, a link or summary that is still the same acts, anything else does nothing, and the next whole click acts on what is shown

#### Scenario: Info row and toggle

- Given a Markdown, an HTML and an SVG file at several widths down to 260 points, with a notice band and with a long info text in other cases
- When it is shown in `Rendered` and in `Source`, switched by keyboard in one case
- Then the info text and the toggle share one thin row with one vertical center, nothing overlaps, the toggle does not move, the SVG's info follows the mode, and a file without a toggle keeps its info line

#### Scenario: Rendered view is keyboard operable

- Given a rendered document with links and a `details` section
- When the user focuses the view, presses Tab repeatedly, presses Page Down and End, and then Escape
- Then each link and summary receives a visible focus ring, the view scrolls, and Escape moves focus to the file view card while the view stays open

### Requirement: Images in rendered documents

An image in a rendered document MUST be loaded off the UI thread, decoded with the bounded decoders of `Image, SVG and font view` (the same formats, 16 MiB per file, 16384 pixels per side and 128 MiB of decoded pixels), recognized by its content and not by its name or a declared type, and shown at the size `Rendered Markdown and HTML view` gives it, scaled down to fit the content width with its aspect ratio kept. An animated image MUST show at least its first frame. An SVG image MUST be rendered as `Isolated SVG and font drawing` requires, so that it resolves no external, network or other-file reference, as `Image, SVG and font view` requires, and its text MUST be drawn with fonts bundled with Made only; that bundled-font text rule also applies to the SVG file view. While an image loads, its place MUST show its alternative text or a quiet placeholder; when it cannot be shown for any reason under this requirement, its place MUST show its alternative text, sanitized, with a broken-image mark, and the rest of the document MUST render normally. A decoded image MUST be retained only at its displayed size: it MUST be downscaled when decoded to at most the size at which the document shows it and at most 2048 pixels per side, and decoded again from its bytes only if it must be shown larger. When the bytes of a shown remote image are no longer kept and it must be shown larger, it MUST stay shown from the picture it has, scaled, and MUST NOT be requested again until the file view's Refresh, which requests it at most once within the same budgets and keeps the picture it has when that fails. Each document MUST stay within these budgets: at most 256 images, at most 256 MiB of decoded image memory, and at most 64 MiB of downloaded image bytes, counted as everything received on the connections (handshakes, headers and redirects included, also of fetches that fail), which each fetch in flight MAY exceed by up to 128 KiB, with only a small fixed number of fetches in flight, and at most 120 seconds of drawing under `Isolated SVG and font drawing`, of which at most 30 seconds that ended without a picture, the drawings ended because their image is asked for at another size included; an SVG that has not started when that much is spent is not drawn. The places that show one image MUST NOT end each other's drawing. Once a budget is reached, the remaining images MUST show their alternative text, and the document MUST show one quiet note that some images were not loaded.

A local image source, a relative path or a path beginning with `/`, MUST resolve against the document's folder, or for a leading `/` against the owning root, after percent-decoding and with any query or fragment removed, and MUST be read only when it resolves under the canonical path guard to a regular file inside the owning root; a path outside the root, a symlink whose target is outside the root, an absolute host path such as `C:\…`, and a `file:` URL MUST NOT be read. After the explorer renames or moves the open document, or a folder above it, its relative images MUST resolve against its new folder: the local ones are read again there, those that cannot be read show their alternative text, and loaded remote images stay shown without a new request. A `data:` URL MUST be accepted only when its media type is an image type and its decoded bytes are within the 16 MiB limit. Every other scheme, including `javascript:`, MUST NOT be loaded.

A remote image, an absolute `http` or `https` URL, MUST be loaded automatically, with no prompt, when the row that holds it is first laid out, which is when it is on screen or close to it; an image whose row was never laid out MUST NOT be requested. These rules apply: a URL with user information, control, whitespace or bidirectional-formatting characters, or longer than 2048 bytes, MUST NOT be requested; the host name MUST be resolved by Made, every resolved address MUST be checked, and the connection MUST be made only to an address that passed the check; an address that the IANA IPv4 or IPv6 Special-Purpose Address Registry marks as not globally reachable, which includes loopback, link-local, private-network (RFC 1918 and unique-local), the deprecated IPv6 site-local range `fec0::/10`, carrier-grade NAT, unspecified, benchmarking, reserved and documentation ranges, together with multicast and broadcast addresses and the IPv4-mapped and IPv4-embedded IPv6 forms of any refused IPv4 address, MUST NOT be contacted, and an image whose host resolves only to such addresses MUST fail; a URL whose port is on the bad-port list of the WHATWG Fetch standard MUST NOT be requested; Made MUST NOT use a system or environment proxy for these requests, so the address check cannot be bypassed; at most 5 redirects MUST be followed, each target passing the same URL, scheme, port and address checks before it is requested; a redirect to any other scheme, and a redirect from `https` to `http`, MUST fail; `https` MUST validate certificates; a request MUST carry no cookie, credential, authorization header or referrer, MUST NOT store cookies, and MUST identify itself only as Made, without user, machine, workspace or project details; a response body MUST be bounded to 16 MiB counted after any content decoding (such as gzip), and nothing beyond that bound MUST be read or decoded; a request MUST be abandoned when 15 seconds have passed since it started, covering name resolution, connection, every redirect hop and the body, and its bytes MUST count against the document's download budget, while an image reused from the session cache MUST NOT count against it; a non-success status or a body that is not a supported image MUST fail. The URL is sent only to the host it names; no file content travels with it. Loaded remote images MUST be kept only in memory for the running application, bounded in total, shared between documents by URL, and never written to disk; the file view's Refresh MUST retry images that failed, requesting a remote one again only when its bytes are not kept or were found to be no image that can be shown. For an SSH workspace, remote images MUST be requested by the client, never by the server, and local images MUST be read on the server through a bounded document-image read under the 16 MiB media cap, not limited to media extensions under SSH-03.

#### Scenario: Local relative image

- Given `docs/guide.md` containing `![Logo](img/logo.png)`, `![Root](/assets/a.png)` and `<img src="img/logo%20dark.png">`, with those files inside the root
- When it is rendered
- Then each image shows, resolved against `docs/` for the relative paths and against the root for `/assets/a.png`, with the percent-encoded name decoded

#### Scenario: Image outside the root is refused

- Given a rendered document referencing `../../outside.png` that resolves outside the root, a symlink inside the root to an image outside it, `file:///etc/hosts`, `C:\Windows\x.png` and `javascript:alert(1)`
- When it is rendered
- Then none of them is read or loaded, each place shows its alternative text with a broken-image mark, and the rest of the document renders

#### Scenario: Remote badge images load automatically

- Given a README with three `https://img.shields.io/...` SVG badges and an `https://` PNG screenshot
- When the user opens it rendered with network access
- Then the images load without a prompt and show in place, the badge text is drawn, and opening the same README again in another tab reuses the loaded images without new requests

#### Scenario: Remote image to a private address is refused

- Given images whose URLs are `http://127.0.0.1/a.png`, `http://localhost/a.png`, `http://169.254.169.254/latest`, `http://10.0.0.5/a.png`, `http://100.64.0.1/a.png`, `http://198.18.0.1/a.png`, `http://[::1]/a.png`, `http://[::ffff:192.168.1.1]/a.png`, `http://[64:ff9b::a00:1]/a.png`, `http://[2002:c0a8:101::1]/a.png`, `http://[fc00::1]/a.png`, a public host name that resolves to `192.168.1.10`, a public host on port 25, and a public URL that redirects to `http://127.0.0.1/a.png`
- When the document renders
- Then no connection is made to any of those addresses, each image shows its alternative text, and the rest of the document renders

#### Scenario: Redirects are bounded and re-checked

- Given a remote image that redirects six times, one that redirects to `file:///etc/passwd`, an `https` image that redirects to an `http` URL, and one that redirects twice to a valid public image
- When the document renders
- Then the first three fail and show their alternative text, and the fourth loads

#### Scenario: Huge and invalid images

- Given a remote image whose body is 20 MiB, a gzip-encoded response of 100 KiB that decodes to 1 GiB, a remote PNG whose header declares 100000×100000 pixels, a remote URL that returns HTML with status 200, a remote image that never finishes sending, a chain of four redirects that each wait 5 seconds, and a `data:text/html` image source
- When the document renders
- Then no more than 16 MiB of the first is read, no more than 16 MiB of the gzip response is decoded, the never-finishing request and the slow redirect chain are each abandoned 15 seconds after they started, each shows its alternative text, and the app stays responsive

#### Scenario: Requests carry nothing identifying

- Given a capturing test server treated as a public address, and `HTTP_PROXY` and `HTTPS_PROXY` set in Made's environment
- When a document with an image from that server renders
- Then the request goes directly to the server, carries no cookie, authorization or referrer header, and its user agent names only Made

#### Scenario: Offline rendering

- Given no network access and a README with remote images
- When the user opens it rendered, then restores network access and activates Refresh
- Then the document renders at once with alternative text in place of the remote images, and after Refresh the images load

#### Scenario: Image limits per document

- Given a Markdown file with 300 distinct small remote images, a second file with 40 remote images of 2 MiB each, a third file with 20 local 4000×4000 images shown at 400 px wide, a fourth file with 40 local SVGs that each would draw for a minute, followed by a PNG, and a fifth file that shows each of several such SVGs at two sizes and in a list
- When each is rendered
- Then the first loads at most 256 images, the second stops downloading at the 64 MiB budget, the remaining images of both show their alternative text with one quiet note that some images were not loaded, the third keeps each image at no more than its displayed size and within 256 MiB of decoded image memory, and the fourth draws no further SVG once 30 seconds of drawing ended without a picture, shows its PNG, and shows the same note, and the fifth ends with every SVG failed or not drawn, within the same 30 seconds, with one drawing process per SVG and not one per frame

#### Scenario: Remote workspace images

- Given an SSH workspace whose README references a local `assets/icon.png` and a remote `https://` badge, and a capture of the server's network activity
- When the user opens the README rendered
- Then the local image is read on the server through a bounded document-image read under the 16 MiB media cap, not limited to media extensions, the badge is requested by the client, and the server makes no request to the badge host

#### Scenario: Images load as their rows are laid out

- Given a long Markdown file with a remote image at its top and another 500 rows below, and a capture of Made's requests
- When the user opens it rendered, waits, and then scrolls to the end
- Then only the first image is requested before the scroll, and the second one is requested without a prompt when its row is laid out

#### Scenario: Open document is renamed or moved

- Given `docs/guide.md` open and rendered with `img/logo.png` shown from `docs/img/logo.png`, a remote image shown, and a different `guides/img/logo.png`
- When the user moves `docs/guide.md` to `guides/` in the explorer
- Then the logo of `guides/img/logo.png` is shown, the remote image stays shown without a new request, and after a move to a folder without that image its place shows the alternative text

#### Scenario: Larger picture of an image that is no longer kept

- Given a shown remote image whose bytes were dropped from the in-memory cache by other images
- When the pane grows so the image is shown larger, and the user then activates Refresh
- Then the image stays shown, scaled, with no request before Refresh, and Refresh requests it once and shows it at the larger size

### Requirement: Isolated SVG and font drawing

An SVG shown in a file view, an SVG image of a rendered document and a font shown in a file view MUST be parsed, measured and drawn only in a separate process of Made, the drawing process, on the machine Made runs on, whether the bytes are local, downloaded, from a `data:` URL or read over SSH. Made's own process MUST NOT parse or draw them, with no exception or fallback: when the drawing process cannot be started, ends without an answer or answers with anything invalid, Made MUST show the reason in the file view, in plain words and for a font with the file size, with an SVG's source still available, or the alternative text with the broken-image mark in a rendered document. Recognizing that bytes are an SVG, and the icons and fonts that ship inside Made, are not affected.

The drawing process MUST be Made's own installed program, needing no further file in a package, and MUST show no window. It MUST NOT read or write app data, workspace files or preferences, register as a running instance of Made, run update, install or agent steps, start another process, or use the network. It MUST receive only the bytes of the one SVG or font and the size to draw at, and MUST NOT be given Made's environment beyond what the operating system needs to start a program, Made's working folder or Made's open files; on Windows a handle that Made itself marked inheritable at that moment is the one exception. No path, URL or name of the user, machine, workspace or project is given to it. Its limits MUST be in force before it receives any of those bytes. Each drawing process draws one SVG or font and ends.

A drawing MUST be ended when 5 seconds have passed since its process received the request, or when it asks for more than 512 MiB of memory, or when it needs more stack than it has; none of these may end or stall Made or show an error dialog, and on macOS and Linux none may leave a crash report or core file; an entry in the Windows error-reporting log is allowed. At most three drawing processes MUST exist at once in the whole app, at most one of them for file views. The file view that is shown MUST go first: the drawing of a file view that is no longer shown MUST be ended and done again when that view is shown, so that a shown SVG or font is refreshed within the time `Image, SVG and font view` requires whatever other file views asked for. A drawing that has to wait for its turn MUST NOT fail for it, and the wait MUST NOT count toward its 5 seconds. However many drawings failed before, a later one MUST be drawn. A drawing process MUST be ended, without waiting for its 5 seconds, when the file view or document that asked for it closes, when its image is no longer named, or when a newer source or size replaces its request, which a size does once no place shown asks for the old one and the image is not shown yet; when Made exits, crashes or is killed, its drawing processes MUST end too, at once where the operating system reports it and in every case within 20 seconds.

What the drawing process answers is untrusted: Made MUST accept only a picture within the size it asked for and with exactly the length that size has, within 2048 pixels per side for an SVG and 4096 pixels per side and 32 MiB for a font, a finite natural size within 16384 per side, and names bounded, sanitized and shown as plain text; every reason shown is a text of Made's own. A build is the same when its version and the number of its drawing protocol are the same. When Made's program was replaced, as by an update, and no longer is the same build, Made MUST NOT send it the bytes and MUST say that Made has to be restarted to show the file. A failure that is not the content's, such as a drawing process that cannot be started, MUST NOT drop a downloaded image from the in-memory cache.

A font sample MUST be shown as the picture the drawing process drew, with the texts and sizes `Image, SVG and font view` requires, wrapped to the width of the view at its display scale, and drawn again when either changes, with the earlier picture kept meanwhile; in a view wider than the picture bound the sample is drawn at the bound and scaled. Made's own process MUST NOT lay out text with a font file the user opened. A font that could not be drawn MUST NOT be tried again for another width or scale, only after the file changed or Refresh.

#### Scenario: Hostile SVG ends only its own drawing

- Given in turn, as a file view and as an image of a rendered document, SVGs with: 200,000 nested groups, also inside an entity hidden from a simple scan by a comment in the document type; 12,000 patterns, markers and `feImage` filters that each refer to the next; nested markers and nested patterns 12 levels deep with 10 uses each; `use` elements and entities that multiply; and filters and layers that need gigabytes
- When each is shown
- Then Made keeps running and answering input, each shows its reason or its alternative text within the limits, Made's memory does not grow by what the drawing asked for, no error dialog appears and, on macOS and Linux, no crash report, and the next ordinary SVG is shown

#### Scenario: Hostile SVGs do not disable later ones

- Given a rendered document with four SVGs of nested patterns that each hold the processor, followed by two ordinary SVG badges and a PNG, and a second document with an ordinary SVG
- When the first is opened and then, while it loads, the second
- Then at most three drawing processes exist at any moment, the badges and the PNG are shown after the four have shown their alternative text, the SVG of the second document is shown without waiting for all of the first, and no drawing process is left

#### Scenario: Hostile font

- Given a 1.1 KB font whose composite glyphs refer to each other so that the work doubles per level, a CFF font whose outlines call subroutines the same way, a font with 65,535 long `name` records, and a small WOFF2 that expands to gigabytes, each opened locally and over SSH
- When the user opens each, resizes the pane and zooms
- Then the UI thread stays responsive, each shows a message with the file size or its sample within the limits, a failed one is not drawn again by the resize or the zoom, and an ordinary font opened next shows its sample

#### Scenario: Drawing process reaches nothing

- Given Made started with a secret in its environment, an open workspace and a private home, and a probe of a drawing process that records its environment, working folder, open files, and the files and connections it makes
- When an SVG and a font are shown
- Then the drawing process has no variable of Made's environment but those needed to start a program, its working folder is not the workspace, it holds only its own input, output and error output besides what the operating system maps to load a program and, on Windows, a handle that Made itself marked inheritable at that moment, it creates no file and connection, and no window or second running instance appears

#### Scenario: Closing ends the drawing

- Given an SVG file view and a rendered document that each draw an SVG that takes 5 seconds
- When the user closes the first, edits the second so the image is no longer named, and in a third case types in the SVG's source while it draws
- Then each drawing process ends at once and the newest source is the one drawn

#### Scenario: Shown file view goes first

- Given one tab whose file view draws an SVG that takes 5 seconds, and another tab whose file view shows a font
- When the user switches to the font's tab and the font file changes on disk
- Then the new font shows within 1 second, the SVG's drawing is ended, and it is drawn again when its tab is shown

#### Scenario: Made is killed while it draws

- Given a drawing that takes 5 seconds
- When Made is killed
- Then the drawing process ends at once, and in every case within 20 seconds

#### Scenario: Drawing process cannot be used

- Given in turn that Made's program was removed, that it was replaced by another build, and that the operating system refuses to start a process
- When the user opens an SVG, a font and a rendered document with a local and a remote SVG
- Then each file view says why, after a replacement that Made has to be restarted, the SVG's source stays available, the images show their alternative text, nothing is drawn in Made's own process, and once a process can be started again Refresh shows the remote image without a new request

#### Scenario: Invalid answer

- Given a drawing process that answers with a size larger than asked, zero, a length that does not fit its size, a natural size that is no number, a name with control and bidirectional-formatting characters, part of an answer, and nothing at all
- When Made reads each
- Then none is shown as a picture, Made allocates no more than the asked size needs, the name is shown sanitized, and Made keeps running

#### Scenario: Ordinary SVGs and fonts look as before

- Given shields.io-style badges, the repository icon, an SVG with text, an SVG with 24 full-canvas layers, and `ttf`, `otf`, `woff` and `woff2` fonts
- When each is shown, at display scales 1 and 2
- Then each SVG shows its drawing with bundled-font text at its displayed size, the font view shows its names and samples at several sizes wrapped to the pane, and a document with ten badges shows them all

### Requirement: Remote root changes (SSH-13)

A change of the explorer root of an SSH tab MUST always end in a root the tab can be used at or in an unavailable root with no change under way, from which another root can be selected. At most one root change of a tab MUST be on its way: a further one MUST wait for it, only the one asked for last MUST be sent after it, and a root that was passed over MUST NOT be read. What is said about the kept root of a document while a change is on its way MUST wait for it and then go out once, in order, ahead of the change that waits, or, after a change that was given up, behind the answer that tells at which generation the server is; the time it waits MUST NOT count toward its own bound; a declaration of a root to keep MUST also wait until what the helper can do is known, and what the helper can do MUST be asked again by a root change that dropped the question. A change that another one waits for MUST be given up after the ten seconds of SSH-09; a late answer to a change that was given up MUST be ignored and MUST NOT end the connection, while a slow answer to one that nothing waits for is taken. A folder the shell reported while a root changes MUST be asked about when the change is over, the last one only, and what has no room behind the change MUST be asked for later instead of failing it.

A server that refuses a root request because it is of an earlier root generation MUST name the generation the tab is at, only to the attached client of that tab. Under the generation so named, the client MUST send only the selection of a root and what it says about the kept root, and only until a root is set or the connection ends; every read and every write of the old root MUST stay refused by the server. The client MUST then select the root asked for last, at most three times in a row; a further stale refusal, or one by a helper that names no generation, MUST leave the root unavailable. An answer to a root change, or to the validation after a reattach, that names another path, an earlier generation or something else MUST leave the root unavailable and MUST change nothing else.

A root change that the connection was lost with MUST NOT be sent again as it was. After the reattach the root MUST be validated; when the server took the change, the root asked for last MUST be selected, with the root of a kept document declared again ahead of it, and otherwise the tab MUST stay at the root that was confirmed. The client that reattaches MUST hold the root the tab shows. This holds for a silent reconnection and for Reconnect, for a hidden tab, and when the connection is lost again before the root is settled.

#### Scenario: Root changes on top of one another

- Given a remote document with unsaved edits and an attached tab
- When the root is changed several times before the answer to the first is taken, back to the first folder and after one that fails included
- Then at most two roots are selected, the first and the last, nothing is read of those between, the tab ends usable at the last, a further change works, and the edits are saved once in the folder they came from

#### Scenario: Root change that is not answered

- Given a root change that the server does not answer, with another waiting or not, taken by the server or not, and what is kept said meanwhile
- When ten seconds pass and its answer comes late
- Then the one that nothing waits for is still taken, the one another waits for is given up, the last root is selected, what is kept is declared once the server's generation is known and has not run out of time, the late answer does not end the connection, and where no change is ever answered the root is unavailable and another can be selected

#### Scenario: Stale refusal names the generation

- Given a client that missed the answer to a root change, a helper that names the generation and one that does not, and a server that names another each time
- When it asks for the root, reads and writes under the old one, and other connections and tabs ask
- Then every request of the old root stays refused and nothing is written, only a root selection and what is said about the kept root go out under the named generation, the root is selected again and the edits of the kept document are saved, the older helper and the server that never agrees leave the root unavailable with no change under way, and nobody else is told the generation

#### Scenario: Root change lost with the connection

- Given a root change, with another waiting in a second case, and unsaved edits of the old root
- When the connection is lost at any moment of it, once or again before the root is settled, on a shown or a hidden tab, and is back
- Then the tab is usable at the root asked for last when the server took the change and at the confirmed one otherwise, another change works, and the edits are saved once where they belong

#### Scenario: What the helper can do after a root change

- Given a tab that was just reattached and is not told yet what its helper can do
- When the root changes, with a kept document
- Then it is asked again ahead of the change and behind it until it is known and not after, the root to keep is declared once it is known and not refused meanwhile, and the edits are saved

#### Scenario: Answer to a root change that cannot be used

- Given answers to a root change, and to the validation after a reattach, that name another folder, an earlier generation or are no answer to it
- When each arrives
- Then the tab stays at its root, which is unavailable, no change is under way, and another root can be selected

#### Scenario: Folder reported during a root change

- Given several folders that the shell reports while a root changes, a change that fails or is given up, and no room for what follows the change
- When the change is over
- Then only the last folder is asked about and followed, the change is over with its root current, and what had no room is asked for once there is

## MODIFIED Requirements

### Requirement: Full-Left Preview Presentation

Made MUST present an opened file as a file view, and an activated git change as a diff, occupying the entire left content pane in place of the terminal visually, never underneath the explorer or in a split with the terminal. No preview pane or placeholder MUST occupy space before a file is opened. The file view MUST include a compact header with filename, full-path tooltip, Refresh and Close; the path is copied from the explorer's context menu (`Explorer file operation presentation`). For an editable document the header MUST also show a Save control, enabled only while the document has unsaved edits, and an unsaved-changes indicator next to the filename: a dot shape whose tooltip and accessible name are `Unsaved changes`, so the state never relies on color alone; the indicator MUST disappear when the document is saved or its edits are discarded. A document that opens read-only MUST show the understated read-only label and no Save control. An SVG, Markdown or HTML file MUST also show the `Rendered`/`Source` toggle. Raster image and font views MUST NOT show a Save control. At 720×480, Save, Refresh and Close MUST stay visible in the header. The header MUST NOT show an age or freshness counter (such as `updated 5s ago`) and MUST NOT offer a separate Terminal or return-to-terminal action; closing the preview, by its Close control or the existing close keyboard shortcut, MUST return to and restore the same live terminal and its focus, and MUST clear the preview, subject to `Unsaved Edits Protection`. The terminal surface MUST NOT offer a `File` control or any other control that re-shows a previously loaded preview; reopening a preview is done by selecting the file in the Explorer again. Document content MUST use the documented gutter, code typography and horizontal scrolling, with a visible text cursor and selection while the editor has focus, and the documented safe loading/binary/size/encoding/unavailable states. Tab in the editor MUST insert a tab character. Escape in the editor MUST NOT close the preview; it MUST move keyboard focus from the text to the file view card, from which Tab reaches the header actions. The disk-change, save-conflict and file-no-longer-exists states of `Unsaved Edits Protection` MUST appear as a notice band inside the file view card below the header, with their actions, and MUST NOT cover other workspaces. The unsaved-changes prompt MUST be a dialog owned by the workspace with Save, Don't Save and Cancel, keyboard operable, with Escape choosing Cancel. Syntax highlighting is defined by `Syntax highlighting coverage`, media views by `Image, SVG and font view`, rendered Markdown and HTML by `Rendered Markdown and HTML view`, and the diff by `Git change diff view`. Editing safety, process continuity, input isolation, refresh, and root clearing are owned by the core spec.

The header MUST begin with one mode label that says whether the visible content can be edited. It MUST be `EDITOR` while the visible content is a document the user can edit and save: a text document, or the `Source` mode of an SVG, Markdown or HTML file, including while it has unsaved edits, while its file no longer exists on disk and Save would recreate it, for a retained document under `Unsaved Edits Protection`, and for a conflicted file opened from "Merge Changes". It MUST be `PREVIEW` for every other file view: a raster image, a font, the `Rendered` mode of an SVG, Markdown or HTML file (also while its source has unsaved edits, when the indicator and Save still show), a read-only document (with the read-only label beside it), a binary, invalid-UTF-8 or oversized file, the loading, unavailable and error states, and a remote document whose server helper does not support editing. The change diff view MUST show `DIFF`. The label MUST change with the mode toggle and with the document's state, and MUST be text, so the mode never relies on color or icon alone.

#### Scenario: Text file opens editable

- Given a writable text file inside the active root
- When the user selects it in the explorer
- Then Made shows its content as an editable document across the entire left content pane, the full-height right explorer remains intact, the header shows the `EDITOR` label, a disabled Save control and no read-only label, and no unsaved-changes indicator is shown

#### Scenario: Unsaved-changes indicator

- Given an editable document
- When the user types a character, then saves, then types again and chooses Don't Save on Close
- Then the dot indicator with the name `Unsaved changes` and an enabled Save control appear after the first edit, both clear after the save, and the indicator is gone after the discard

#### Scenario: Read-only document presentation

- Given a text file the user cannot write
- When it opens
- Then the header shows the `PREVIEW` label, the read-only label and no Save control

#### Scenario: Preview terminal roundtrip

- Given a running terminal command in the selected workspace
- When a file is opened and the user closes the preview with its Close control, and separately with the close keyboard shortcut
- Then preview used the entire left content area and the left surface returns to the live terminal with terminal focus

#### Scenario: Syntax highlighting

- Given a supported text file is open in the preview
- When the file is rendered
- Then syntax highlighting is applied where available and plain text is shown when highlighting is unavailable

#### Scenario: Preview header has no age counter or terminal action

- Given a text file open in the preview, left open while the file changes on disk and is refreshed
- When the preview header is inspected by pointer and keyboard over time
- Then the header shows the `EDITOR` label, the filename with its full-path tooltip, Save (disabled while clean), Refresh and Close only; no `updated … ago` or other age counter appears at any time; no Terminal or return-to-terminal action exists; Close returns to the same live terminal with terminal focus and clears the preview; the terminal shows no `File` control to re-show it; and selecting the file in the Explorer again reopens the preview

#### Scenario: Keyboard use in the editor

- Given an editable document with keyboard focus in the text
- When the user presses Tab, then Escape, then Tab
- Then the first Tab inserts a tab character, Escape keeps the preview open and moves focus to the file view card, and the next Tab focuses a header action with a visible focus ring

#### Scenario: Compact header

- Given an editable document with unsaved edits at 720×480
- When the header is inspected
- Then the filename, unsaved-changes indicator, Save, Refresh and Close are visible without clipping

#### Scenario: Disk-change notice band

- Given a document with unsaved edits whose file changes on disk
- When the file view updates
- Then a notice band inside the file view card below the header says the file changed on disk and offers Reload and Keep my edits, and other workspaces are not covered or blocked

#### Scenario: Header label per mode

- Given in turn a writable text file, the same file after an edit, a writable SVG, Markdown file and HTML file in `Rendered` and then `Source` mode, a Markdown file with unsaved edits switched back to `Rendered`, a read-only text file, a PNG, a font, a binary file, a 3 MiB text file, a file still loading, a document whose file was deleted on disk while it had unsaved edits, a conflicted file opened from "Merge Changes", a remote text file on a server whose helper predates editing, and a change diff
- When each is shown in the file view
- Then the label is `EDITOR` for the text file before and after the edit, every `Source` mode, the deleted-on-disk document and the conflicted file; `PREVIEW` for every `Rendered` mode (with the unsaved indicator and Save shown for the dirty Markdown file), the read-only file beside its read-only label, the PNG, the font, the binary and oversized files, the loading state and the older-helper remote file; and `DIFF` for the diff

### Requirement: Source control writes limited to branches

The only git writes Made MUST offer or perform are the branch switch, branch create (including setting the upstream of a local branch created from a remote-tracking branch) and safe branch delete of `Branch switcher`, each started by an explicit user action in the branch list and hardened as `Hardened git branch writes` requires, and the restore of a "Changes" row's working-tree file to its staged content and the unstage of a "Staged Changes" row of `Git view discard actions`, each started by an explicit, confirmed Undo or Undo all in the git view and hardened as `Hardened git discard writes` requires. Deleting an untracked file through Undo is a filesystem deletion, not a git write. Made MUST NOT offer or perform stage, any other unstage, discard or revert, a discard or unstage of a conflicted path, a hunk or a line, `git clean`, commit, amend, stash, reset (in any form; the unstage of `Git view discard actions` restores index entries and is not a reset), merge, rebase, cherry-pick, tag, fetch, pull, push, a forced switch, a forced branch deletion, a branch rename, or any worktree change, and MUST NOT show a commit box. The diff view is read-only, and saves and explorer file operations MUST NOT invoke git, except the read-only recoverability determination of a permanent deletion under `Explorer File Operations`. The explorer header MUST NOT add Wider, Narrower, Reload, Hide, or any other text action button, and the git view MUST NOT add a routine manual refresh control. The existing bans on those controls remain in force.

#### Scenario: No other git write is offered

- Given the git view showing changed files, an open diff and an open branch list
- When the user inspects the explorer header, the git view, the diff view and the branch list
- Then only switch, create (including from a remote-tracking branch) and safe delete of local branches, the per-row Undo of "Changes", "Staged Changes" and "Untracked" rows and `Undo all changes` are offered, and no stage, commit, stash, reset, merge, fetch, pull, push, forced or worktree action, no Undo in the diff view and no commit box exists

#### Scenario: Discard actions stay closed

- Given a conflicted path, a partially staged file whose diff is open, and an untracked file
- When the user inspects the git view rows, the diff view and the explorer header by pointer and keyboard
- Then the conflicted row offers no Undo, no hunk or line action exists, the only header addition is the `Undo all changes` icon button, and Undo on the untracked file runs no git write

#### Scenario: Banned explorer actions stay absent

- Given the git view is showing
- When the user inspects or navigates the explorer header
- Then Wider, Narrower, Reload, and Hide are absent, and no routine manual refresh control is offered

### Requirement: Hardened read-only git reads

Every read-only git invocation Made runs, locally or through the remote helper, for the explorer git view, file-tree change dots, the git-view head label, the change diff view, the branch list, worktree metadata, the Open workspace screen, the recoverability determination of a permanent delete under `Explorer File Operations` and the checks of a discard under `Hardened git discard writes`, MUST be hardened as follows. It MUST pass `-c core.fsmonitor=false`, `-c log.showSignature=false`, `-c protocol.allow=never` and `-c protocol.<name>.allow=never` for each of `file`, `git`, `ssh`, `http`, `https`, `ftp`, `ftps`, `ext` and `fd`. Its child environment MUST set `GIT_NO_LAZY_FETCH=1`, `GIT_OPTIONAL_LOCKS=0` and a `GIT_ALLOW_PROTOCOL` that allows no transport, and MUST NOT inherit `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_OBJECT_DIRECTORY`, `GIT_ALTERNATE_OBJECT_DIRECTORIES`, `GIT_COMMON_DIR`, `GIT_NAMESPACE`, any `GIT_CONFIG*` variable (so a user-set `GIT_CONFIG_GLOBAL` is not honored by these reads), `GIT_EXTERNAL_DIFF`, `GIT_DIFF_OPTS`, `GIT_EXEC_PATH`, `GIT_ATTR_SOURCE` or any `GIT_REDIRECT_*` variable. The `GIT_REDIRECT_*` rule MUST hold for every git process Made runs through the same hardened runner, writes included, because such a variable replaces a process's standard input and output on Windows. That `GIT_ALLOW_PROTOCOL` MUST be a value that names no transport and that a repository cannot predict (at least 128 bits from the operating system's random source, letters and digits only, new at each start), not an empty one, because git runs the helper of a transport the repository names like the allowed value, and an empty value allows a transport with an empty name. It MUST reach git on every platform and MUST be set for every git process Made runs through the same hardened runner, writes included, because repository configuration can otherwise allow a custom transport whose helper program git would run, and git older than 2.45 ignores `GIT_NO_LAZY_FETCH`. Status MUST be read with `--ignore-submodules=dirty`. A diff read MUST NOT run an external diff program or a textconv conversion, whether configured by the repository, the user or the environment, and its output MUST be bounded to 2 MiB.

Filter drivers: before a status read, Made MUST read the scope of every `filter.<driver>.*` configuration key. A driver whose keys come only from the global or system scope MUST run normally (for example git-lfs). A driver with any key from a repository-controlled scope (local, worktree, or any other non-global, non-system scope) MUST be neutralized for that read: its `clean` and `process` set to empty and `required` set to false. This includes repository-local LFS setups (`git lfs install --local`, the older `git lfs init`, or any repository-local `filter.lfs.*` key), so files those drivers track whose stat information is dirty MAY appear as modified; this fails safe rather than running repository-defined code. When the installed git does not support `--show-scope` (git older than 2.26, detected by git rejecting that option), Made MUST instead neutralize every configured filter driver for that read, whatever its scope (`clean` and `process` empty, `required` false), and MUST still run status; on such git, files that a trusted global filter (for example git-lfs) would normally clean MAY show as modified. Any other failure to read driver scopes or names, malformed scope output, or a driver name that cannot be expressed as a `-c` override MUST fail closed: the status read MUST NOT run, and the read MUST be reported as failed, so the git view shows "Git status unavailable" and the Open workspace screen shows no pills for that working tree. A diff read that compares working-tree files MUST follow the same driver rules as a status read: scope-based neutralization, neutralization of every configured driver on git without scope support, and the fail-closed rule, under which the diff does not run and the diff view shows `Diff unavailable`. These guarantees add to, and do not relax, `Source control writes limited to branches`, SSH-04 and SSH-08: the driver-scope read is a read-only configuration query run only inside a status or diff read; it is not a separate user-visible operation, every read stays within the closed operation surface of SSH-04, and no read performs a git write, a fetch or a repository-defined command.

#### Scenario: Repository-controlled hooks never execute on selection

- Given a repository whose local config sets `core.fsmonitor` to a script, defines a local-scope filter driver whose `clean` and `process` commands write a marker file, is a partial clone with a promisor remote and missing blobs, and Made was started with `GIT_DIR`, `GIT_WORK_TREE` and `GIT_CONFIG_GLOBAL` set in its environment
- When the user selects that repository on the Open workspace screen, then opens it as a tab and shows the git view, locally and on an SSH host
- Then the fsmonitor script and the filter commands never run (no marker is written), no fetch or network transport is attempted, none of the inherited `GIT_*` variables reaches the git child, and the counts and git view either reflect the working tree or report the read as failed

#### Scenario: Global LFS filter keeps correct counts

- Given git-lfs configured only in the global scope and a repository with LFS-tracked files, one of them modified, and no repository-scope filter keys
- When the Open workspace pills and the git view are read
- Then the LFS filter runs normally, the modified LFS file counts once as modified, and unchanged LFS files are not counted

#### Scenario: Old git without scope support neutralizes all drivers

- Given git older than 2.26 that rejects `--show-scope`, a global-only git-lfs filter, a local-scope filter whose `clean` command writes a marker file, and an unchanged LFS-tracked file
- When the Open workspace pills and the git view are read
- Then every filter driver is neutralized for the read, status still runs, no marker is written, counts and the git view are shown rather than failed, and the unchanged LFS-tracked file MAY appear as modified

#### Scenario: Unreadable driver scopes fail closed

- Given a git that supports `--show-scope`, and in turn: the driver-scope read fails for another reason, its output is malformed, or a driver name cannot be expressed as a `-c` override
- When a status read is due
- Then status is not run, the git view shows "Git status unavailable", the Open workspace screen shows no pills for that working tree, and the file tree and every launch button stay usable

#### Scenario: Diff reads never run repository conversions

- Given a repository whose local config defines an external diff program and a textconv driver for `*.txt` that each write a marker file, a local-scope filter driver whose `clean` command writes a marker file, and Made started with `GIT_EXTERNAL_DIFF` set
- When the user opens the diff of a modified `*.txt` file, locally and on an SSH host
- Then no marker is written, the diff shows the raw text difference or `Diff unavailable`, and no fetch or network transport is attempted

#### Scenario: Branch list read is hardened

- Given a repository whose local config sets `core.fsmonitor` to a script that writes a marker file
- When the user opens the branch list
- Then the branches are listed and no marker is written

#### Scenario: Repository-allowed transports never run

- Given a partial clone with missing objects whose local configuration sets `protocol.<name>.allow=always` for a custom transport used by its remote, in a second case a remote whose transport name is empty, helper programs for both on the search path that write a marker, and a git that ignores `GIT_NO_LAZY_FETCH`
- When the git view, a diff, the branch list, the recoverability determination and the checks of a discard read that repository, locally and on an SSH host
- Then the helper never runs, no marker is written, and each read completes or is reported as failed

### Requirement: Keyboard Focus and Accessibility

Made MUST make every persistent interactive control keyboard reachable with a visible focus state, never relying on fill change alone. Icon-only actions MUST expose matching tooltip and accessibility-name metadata; the MADE wordmark About trigger MUST expose the matching tooltip and accessibility name `About`, or `About, update ready` while the update indicator is shown, show a visible focus ring, and open or close the About card on Enter or Space while a workspace is active. Workspace and optional session tabs MUST support keyboard entry, Left/Right movement, and Enter/Space activation; each group member icon of a group tab, and on Windows and Linux each caption button after the Explorer toggle, MUST be a keyboard focus stop with a visible focus ring, a minimum 24×24 target (a member icon is 24px high and may narrow to 18px wide under space pressure) and an accessible name, and the Menu key or Shift+F10 on a focused grouped tab or member icon MUST open its context menu with `Remove from group` and `Ungroup`; reordering and grouping tabs by drag are pointer-only like the explorer divider, and the keyboard path to every workspace, to removing a member and to ungrouping is the tab strip with its icons, the overflow list and that context menu; the terminal MUST remain one focus stop; the explorer tree, preview actions/return, picker, and the About card's diagnostics detail MUST remain keyboard operable. Focusing the tree before any row is selected MUST select the first visible row (fill plus primary text only, no preview). The explorer tree row/container, picker rows and branch-list rows (`Branch list row states`) are a deliberate focus-outline exception: while focus moves there, it MUST be conveyed by the inset `BG_SELECTED` fill plus `TEXT_PRIMARY` text (luminance and text, not hue alone) with no outline; every other persistent control, including the wordmark trigger, the About diagnostics toggle, the picker card, picker buttons, MUST keep its visible focus ring; the icon buttons inside branch-list, git-view and Worktrees rows are told by their glyph's color instead (`Branch list row states`). The wordmark's focus cue MUST be its visible focus ring, not a fill change. The pointer-only explorer divider MUST NOT be a keyboard stop; hide/restore remains the keyboard path. Interactive targets MUST be at least 24×24 (the member icon width exception above aside), text MUST not fall below 10px, and status MUST use shape plus text plus color. Platform screen-reader exposure MUST NOT be claimed while the accesskit integration is absent.

#### Scenario: Visible focus on persistent controls

- Given a keyboard-only walkthrough at 1280×800 and 720×480
- When focus moves through the MADE wordmark About trigger, header actions, caption buttons, workspace/session tabs with their group member icons, tree, preview actions, picker, the About card's diagnostics detail, the branch list with its row icon buttons, and the git-view rows with their Undo buttons
- Then every persistent keyboard-reachable control shows a visible focus ring except tree rows/container, picker rows and branch-list rows, and the icon buttons inside branch-list, git-view and Worktrees rows, whose glyph takes its color instead; the rows show only the inset `BG_SELECTED` fill and `TEXT_PRIMARY` text; the wordmark shows its focus ring while painting no fill and opens or closes About on Enter or Space while a workspace is active; a tree container focused before any selection selects its first visible row without opening a preview; the pointer-only divider is skipped, and focus never lands on a clipped or hidden control

#### Scenario: Icon actions expose accessible names

- Given the icon-only Open folder, Explorer, and optional Sessions actions, the Windows and Linux caption buttons and group member icons, plus the MADE wordmark About trigger and the About card's diagnostics toggle
- When each is inspected by keyboard or accessibility metadata
- Then each icon-only action has a matching tooltip, accessible name, minimum target, and visible focus; the wordmark trigger has the matching tooltip and accessibility name `About`, or `About, update ready` while the update indicator is shown, a target of at least 24×24, and a visible focus ring; the diagnostics toggle has a matching accessible name and visible focus; and no action relies on its icon or brand text alone as its label

#### Scenario: Keyboard workspace and session navigation

- Given multiple workspace tabs and an open optional session map
- When the user enters the tab strip, moves Left/Right, and presses Enter/Space
- Then the intended workspace or session activates without leaking focus or input to an inactive surface, and the terminal remains a single focus stop

#### Scenario: Status cues do not rely on color

- Given busy, attention, unread, renaming, connected, degraded, shell-exit, tree-error, and selected states
- When the UI is inspected without color or through a colorblind simulation
- Then each state retains a shape, text, or distinct non-color cue in addition to color, selected/active tabs use the 13.0px label cue versus 12.5px inactive labels, and active tabs do not rely on a dot/hollow marker

#### Scenario: Group members and caption buttons are keyboard reachable

- Given a group tab with member icons, and on Windows and Linux the caption buttons
- When the user walks the strip and header by keyboard, presses Enter or Space on an icon, and presses Menu on a grouped tab
- Then every icon and caption button takes focus in order with a visible ring and accessible name, Enter or Space selects the member, and Menu opens `Remove from group` and `Ungroup`

### Requirement: URL Open Confirmation Card

When a terminal child of a pane asks to open a URL in the browser (by running `$BROWSER <url>`), Made MUST show the request as a confirmation card: a dialog centered over that pane's terminal body (not the whole window), with a subtle scrim dimming that pane body, and MUST NOT open anything until the user acts on it. The dialog uses the floating-card treatment (`BG_CARD`, 1px `BORDER`, radius 10, `SHADOW_FLOAT`), is about `min(560 px, pane width − 32 px)` wide, and is only as tall as its content, up to the pane body. Showing or hiding it MUST NOT change the terminal grid size, so the child receives no resize. It MUST show the title `Open link in browser?` (followed by ` — from <server>` with the saved server's display name for a remote tab), then the host sanitized for display on its own emphasized line, then the full sanitized URL in a monospace block that wraps and, when it is taller than about 180 px or the room the pane leaves, scrolls vertically, then the actions right-aligned as Dismiss, Copy and the primary Open. No part of the host or the URL is ever elided or truncated: the host wraps onto as many rows as it needs, and every character of a URL up to 2048 bytes is reachable by scrolling. Open hands the URL to the host's default browser with the URL as a single argument (macOS `/usr/bin/open`, Linux `xdg-open`, Windows `ShellExecuteW`, never through a shell); Copy places the URL on the clipboard; Dismiss removes the card. Each action removes the card. While it is shown, the dialog and the scrim together cover the whole pane body, and pointer input anywhere over them (presses, releases, drags, scrolls and moves) MUST reach the dialog only, never the terminal: no mouse report, selection or scroll. If the whole host cannot be shown in the dialog (a short or very narrow pane), Open MUST stay disabled with the short reason `Widen the pane to review this link`, while Copy and Dismiss keep working. The dialog is pointer-driven and never takes keyboard input: typing, including Enter and Escape, keeps going to the terminal, and a click on the dialog or scrim MUST NOT take keyboard focus away from the terminal if it had it. This is an accepted exception to the Keyboard Focus and Accessibility requirement: the dialog never takes keyboard focus or keys while the terminal has them, has no keyboard shortcut, and is operated by pointer, because a key typed for the TUI must never act on the dialog (an Enter must not open a link), and Escape is a common TUI key that must keep reaching the program. Its actions are ordinary buttons: after the user moves focus out of the terminal (F6), Tab can still reach them, with the standard focus ring. Open and Copy MUST be disabled for about 400 ms after a card is first painted, or after it is replaced and painted again, so a click aimed at one URL cannot land on another (a replacement can change the dialog's height and move its buttons); Dismiss works at once. Open's delay MUST restart when the dialog goes from unable to show the whole host to able, so the host has been on screen for it; a card that arrived in a hidden tab or window MUST NOT be armed before it is seen. A pane MUST show at most one card; a repeat of the shown URL MUST be coalesced into it, and a different URL MUST be refused within about one second of the last card (half a second for a remote tab, whose companion already limits it), so its child prints the URL instead. Only absolute `http`/`https` URLs of at most 2048 bytes with a host and without user information, control, whitespace or bidirectional-formatting characters MUST reach the card. A request from an earlier launch of the pane or from another pane MUST be refused. A failure to start the browser MUST show a short notice. The host opener MUST run without the URL routing variables and with an inherited Made helper `BROWSER` replaced by `MADE_ORIGINAL_BROWSER` or removed, so it cannot route the URL back into a card. Known limitation: a `BROWSER` that the user's shell startup files (for example `~/.bashrc` or `~/.zshrc`) assign overrides Made's value, locally and on SSH servers; children of that shell then use the user's browser command directly and no card appears. Diagnostics MUST record only counts of shown and refused requests, never a URL. The dialog's actions MUST have accessible names, and the dialog MUST remain usable at 720×480.

A request can also come from a link the user activates in a rendered document of that pane (`Rendered Markdown and HTML view`); such a card has the document origin, and the terminal-child request above has the terminal origin. A document-origin card MUST be centered over the pane's file view card instead of the terminal body, with the scrim dimming the file view, and MUST keep every other rule of this requirement: the title (with ` — from <server>` for a remote tab), the whole sanitized host and full URL, the URL acceptance rules, the arming delays, the disabled Open while the host cannot be shown whole, the actions and the host opener, failure notice, pointer isolation of the covered surface, accessible names, usability at 720×480 and count-only diagnostics. Because no terminal program reads keys over the file view, a document-origin card MUST be keyboard operable: it takes keyboard focus with `Dismiss` focused first, Tab and Shift+Tab move between its actions with the standard focus ring, Enter or Space activates the focused action (Open only once armed), and Escape dismisses it; when it is removed, focus returns to the file view card. A pane MUST show at most one visible card. A terminal-origin card MUST be shown only while the pane's terminal surface is visible: while the file view covers the terminal, a terminal-origin request stays pending under the rules above (not armed before it is seen) and appears when the terminal is shown again. A document-origin request MUST NOT replace or remove a pending terminal-origin card; it replaces only a pending document-origin card, and a replacement is armed again as for any replaced card. A terminal-origin card and a document-origin card MAY both be pending, and only the one for the visible surface is shown; between terminal-origin requests the coalescing and refusal rules above are unchanged. Closing the file view removes a pending document-origin card without opening anything. Every terminal-origin rule, including that the card never takes keyboard input while the terminal has it, is unchanged.

#### Scenario: A TUI login URL waits for the user

- Given a local or remote pane whose TUI runs `$BROWSER https://example.com/login`
- When the request arrives
- Then the pane shows the dialog with `example.com` emphasized (titled `from <server>` for a remote tab), no browser opens, the terminal grid keeps its size, and the TUI's helper exits successfully

#### Scenario: A spoofing host is shown whole in a narrow pane

- Given a request for `https://paypal.com.evil-really-long-name.co.uk/login` or `https://github.com.login.session-verify.account-security.attacker.example/oauth` in a narrow pane
- When the dialog is painted
- Then the whole host is painted, wrapping across rows if needed, with no part elided, and the text does not overlap Open, Copy or Dismiss

#### Scenario: A long OAuth URL is fully reachable

- Given a request for an OAuth authorize URL of nearly 2 KB
- When the dialog is painted
- Then the whole URL is in its monospace block, which scrolls until the URL's last character is visible, and scrolling sends nothing to the terminal

#### Scenario: Clicks on the dialog do not reach the terminal

- Given a mouse-reporting TUI with the dialog shown over its pane
- When the user clicks the scrim, the dialog background, a disabled Open, Copy or Dismiss
- Then the TUI receives no mouse report, no selection starts, the terminal keeps keyboard focus, and Copy or Dismiss removes the dialog, after which clicks reach the TUI again

#### Scenario: Open, Copy and Dismiss

- Given a card is showing
- When the user chooses Open after it is armed, Copy, or Dismiss
- Then Open starts the default browser with that URL only, Copy puts the URL on the clipboard, Dismiss opens nothing, and each removes the card; Open or Copy before the card is armed does nothing

#### Scenario: Refused and coalesced requests

- Given a pane showing a card
- When the same URL arrives again, a different URL arrives within the window, a request carries a stale or foreign token, or a `file:`, `javascript:` or custom-scheme URL is requested
- Then the repeat is coalesced into the visible card, every other request is refused so its child prints the URL, no second card appears, and diagnostics record counts only

#### Scenario: A document link card is keyboard operable

- Given a rendered document whose link points to `https://example.com/docs`, in a local tab and in a remote tab
- When the user activates the link, presses Tab and Shift+Tab, presses Enter on Open before and after it is armed, and in a second request presses Escape
- Then the card is centered over the file view with `example.com` emphasized (titled `from <server>` in the remote tab), `Dismiss` is focused first, Tab moves between the actions with a focus ring, Enter on Open does nothing before arming and opens the browser after it, Escape dismisses with nothing opened, and focus returns to the file view card

#### Scenario: One visible card per pane

- Given a pane whose file view shows a rendered document with a document-origin card open
- When the pane's terminal child requests a URL, the user activates a second document link, closes the file view, and later a second terminal request arrives within the refusal window
- Then the terminal request stays pending and unseen while the file view covers the terminal, the second link replaces only the document card and waits for its arming delay again, closing the file view removes the document card without opening anything and shows the pending terminal card over the terminal with its own arming delay, the pane never shows two cards, and the second terminal request follows the terminal coalescing and refusal rules

#### Scenario: Document link while a terminal card is pending

- Given a pane showing a terminal-origin card over the terminal
- When the user opens a rendered document in that pane and activates a web link, then closes the file view
- Then the document card is shown over the file view while the terminal card stays pending, and after the file view closes the terminal card is shown again, unchanged and armed only after it is seen

### Requirement: Security and Local-Only Integration

For local workspaces, Made MUST accept integration connections only over the loopback interface, on a randomly assigned port, authenticated by a per-workspace-instance secret. Credentials and routing MUST isolate workspace tabs: a valid client for one tab MUST NOT mutate, focus, replace the connection of, or disclose state from another tab. Made MUST reject unauthenticated or unauthorized clients before disclosing state. Made MUST NOT persistently modify user shell or OpenCode configuration files. Made MUST load integration code from an app-owned location. Made MUST restrict workspace-content reads to the owning tab's current root and paths the user explicitly selects, and MUST reject path traversal outside those roots; the local images a rendered document references under `Images in rendered documents` MUST be read only inside that document's owning root. Workspace-content writes are only the explicit saves of `File View and Editing`, the explorer operations of `Explorer File Operations` and the confirmed discards of `Git view discard actions`, including their untracked-file deletions; Made MUST restrict them to the owning tab's current root, except the save of a document kept open across an automatic root change under `Unsaved Edits Protection`, which MUST stay confined to the root that owned that document, MUST reject traversal and symlink escapes for them, and MUST perform them only on an explicit user action in that tab. No integration client, terminal output, agent or session report, or remote server message MAY cause a workspace write. Git writes are limited to `Source control writes limited to branches`. Explicit folder selection, the default home workspace, and validated local cwd, session, or view-directory reports authorize root changes only for their owning local tab; they MUST NOT authorize arbitrary file reads or any write in other tabs. Read-only user configuration composition and app-owned resources remain separate from workspace-content reads. The integration bridge MUST NOT be reachable from non-loopback interfaces. SSH workspaces extend this local-only scope exclusively through the selected authenticated SSH authority as defined by SSH-02 and SSH-08; they MUST NOT require a publicly reachable bridge, accept remote reports as host paths or weaken local authentication/containment. Remote integration provisioning requires the consent and app-owned scope of SSH-06, with the trusted-helper and compromised-server limits of SSH-08.

#### Scenario: Unauthorized bridge client rejected

- Given the integration bridge is running
- When a client connects without the per-instance secret
- Then Made rejects the connection, discloses no session state, and records the rejection

#### Scenario: Non-loopback bind

- Given the integration bridge is listening for a local or SSH workspace
- When listening sockets on both machines are inspected
- Then integration endpoints are bound only to loopback and never a wildcard or external interface

#### Scenario: User config unchanged

- Given the user has an OpenCode configuration file on the selected machine
- When the user runs OpenCode in Made and the session ends
- Then the file's content is byte-for-byte unchanged and no Made-managed content was persisted into it

#### Scenario: Path traversal blocked

- Given a path outside the active root on the selected local authority or a trusted remote server/helper
- When a file request attempts traversal or a symlink escape
- Then the owning filesystem guard rejects the request and shows no content from outside the root; client-generated remote operations and response validation also enforce SSH-08, without claiming filesystem attestation for a compromised server/helper

#### Scenario: Plugin from app-owned path

- Given Made loads its integration code on the selected authority under an authorized provisioning workflow
- When the loaded location is inspected
- Then it resolves inside the app-owned installation or resource area and not inside the user's configuration directory

#### Scenario: Writes happen only on explicit user action

- Given a document with unsaved edits in one tab, a second tab, a connected integration client, and a terminal program printing control sequences
- When the client sends messages, the terminal output and session reports arrive, and the user switches tabs without saving
- Then no workspace file is written, created, renamed, moved or deleted, and no git write runs, until the user saves, starts an explorer operation or confirms a discard in the owning tab

#### Scenario: Write path traversal blocked

- Given a path outside the active root, a symlink inside the root pointing outside it, and a name containing `..` or a path separator
- When a save, create, rename, move, delete or discard would reach outside the root through any of them
- Then the owning filesystem guard refuses it, nothing outside the root is written or removed (other than a retained document's save in its owning root), and the tab stays usable

#### Scenario: Rendered documents read only inside their root

- Given a rendered Markdown document whose images and links point inside the root, outside it, and through a symlink inside the root to a file outside it
- When the document renders and the user activates the links
- Then only the targets inside the owning root are read or opened, nothing outside it is read, and no workspace file is written

### Requirement: Remote explorer and preview parity (SSH-03)

A connected supported remote workspace MUST expose the existing lazy directory navigation, keyboard navigation, deterministic entry icons/special markers, expansion/selection, hide/restore/resize, the full-left file view with editing and explicit save (`File View and Editing` and `Unsaved Edits Protection`), the image, SVG and font views (`Image, SVG and font view`), the rendered Markdown and HTML view (`Rendered Markdown and HTML view` and `Images in rendered documents`) and the explorer file operations (`Explorer File Operations`) against remote data. UI/icon behavior remains governed by `specs/made-ui-ux.md` and `specs/explorer-file-icons.md`. Preview MUST retain the Copy path shortcut, explicit Refresh, Close/return to the same live terminal, syntax/plain-text fallback and input isolation. Copy path MUST copy the remote path, not an invented local mirror path; its owning server remains inspectable in the workspace. Remote reads MUST refuse non-regular entries and traversal/symlink escape, MUST NOT open invalid UTF-8 as a document, and MUST NOT show raw binary; binary bytes MAY travel only for the bounded media views and for the local images of a rendered document, read on the server through a bounded document-image read under the 16 MiB media cap, not limited to media extensions, under the same containment, regular-file and symlink rules. They MUST retain the current 2 MiB text cap, the 16 MiB media cap and safe missing/unreadable/oversized states. Remote saves and file operations MUST execute on the server, inside the tab's current remote root (or, for a document kept open across an automatic root change, the remote root that owned it), under the same name, collision, symlink, no-overwrite and explicit-action rules as locally. A remote save MUST succeed only if the server file is unchanged since the document was loaded, reloaded or last saved; a server-side change MUST be reported as the save conflict of `Unsaved Edits Protection` and never silently overwritten. On SSH workspaces, Delete MUST delete the entry permanently on the server, including a folder with all its contents, under the permanent-deletion rules of `Explorer File Operations`: the recoverability determination runs on the server with the hardened read-only git reads, a deletion recoverable from git needs only the ordinary delete confirmation, and every other deletion, including one whose recoverability cannot be determined, MUST first be confirmed with a statement that the deletion is permanent and cannot be undone; deleting a folder MUST NOT follow symlinks inside it, so nothing outside the root is removed, and a deletion that fails partway MUST say that part of the entry remains. When the SSH connection is lost or not attached, saves and file operations MUST fail with the SSH-09 transport reason, unsaved edits MUST be kept, and nothing MUST be replayed after reconnect; the user MAY save again once connected. When the server's companion helper does not support editing, media views or file operations because the user declined its approved update under SSH-06, those actions MUST be unavailable with a program-neutral reason and the read-only text preview MUST keep working; a Markdown or HTML document MUST still render from its text. When the companion helper does not support the document-image read, including one that supports media views but not that read, a rendered document's local images MUST show their alternative text with the same program-neutral reason. Listing/tree/depth caps MUST be no weaker than the current local caps (10,000 entries per directory, 50,000 visible model rows, depth 64) and truncation MUST be visible. Remote changes MUST automatically reconcile creates/deletes/renames and preview refresh or stale state without a routine manual explorer reload. A file kept open for its unsaved edits whose server file is deleted MUST show that state, MUST NOT be asked for again while nothing changes except by the periodic check, and MUST be read again when it comes back. A truncated listing MUST NOT be taken to say that a file it does not name is gone. An open image, SVG or font view of a remote file whose folder no change notification covers MUST be marked stale instead of being transferred again on its own, and MUST be read by Refresh or by a change that becomes known; the 1 second refresh of `Image, SVG and font view` does not apply to a remote view, which follows the budget of SSH-09 where a notification covers it. When a remote tab closes or the application quits, a remote write that the user confirmed, whose request is complete and that was not sent yet MUST go out before the close, once and in order, as far as the connection takes it within the time SSH-07 gives the close; what only reads, and the parts of a save that was not completed, MUST NOT delay it, and requests that wait for a server MUST NOT take the close its place. Quitting MUST ask for the close of every remote tab, a tab closed just before included, before the application ends, waiting for all of them together no longer than SSH-07 lets one take. Which root the server keeps for a document that outlives its root MUST reach the server once and in the order it was decided, ahead of the root change it belongs to, or behind it as SSH-13 says when that change was already sent, also when further root changes follow before it was sent. That a silent reconnection shows no notice for the loss itself (SSH-07) does not hide what it cut off: the outcome of a save or file operation that the loss left without an answer MUST be told once, as a failure with the SSH-09 transport reason, and that of a git write under SSH-04 as unknown, also when the connection is back unseen, and nothing of them MUST be sent again; an answer that arrived with the end of the connection counts as the answer. Root changes MUST clear a preview without unsaved edits and reject stale results; a preview with unsaved edits, or a retained document, follows `Unsaved Edits Protection`.

Remote live-change/preview/follow budgets and degraded-link behavior are specified by SSH-09. Requests MUST carry authority, connection epoch and root generation; the client MUST reject stale replies before applying UI state, and remote filesystem operations MUST enforce SSH-08 on the owning server.

#### Scenario: Remote browse and terminal roundtrip

- Given a supported connected remote workspace with nested directories, Unicode/spaces and supported/unknown file types, while a terminal command continues producing output
- When the user expands/selects through pointer and keyboard, opens a text preview, copies its path, hides/restores/resizes Explorer and returns to terminal
- Then the existing local presentation and actions operate on server data, valid selection/expansion survive, the copied path belongs to the server, preview keystrokes never reach the hidden terminal, and the same process and accumulated bounded output remain

#### Scenario: Remote live changes and late results

- Given a visible remote tree and preview with a delayed load, and a second workspace with its own preview
- When an external server process creates, deletes, renames or edits files, then the owning root switches before the delayed load completes
- Then the current tree automatically reconciles changes within the agreed remote budget, preview refreshes or is honestly marked stale, the old preview clears, stale data cannot populate the new root, and the other workspace remains unchanged

#### Scenario: Safe remote preview and listing limits

- Given remote binary, invalid UTF-8, greater-than-2-MiB, missing, unreadable and non-regular files, an unreadable child directory and a directory exceeding the listing cap
- When the user browses/selects them
- Then safe contextual states replace raw/unsafe content, unreadable directories show error rows, truncation is explicit, reads and UI memory remain bounded, and nothing is written

#### Scenario: Remote edit and save

- Given a connected remote workspace with a UTF-8 text file using CRLF line endings
- When the user edits it, waits, switches tabs, and then saves with the shortcut
- Then nothing is written on the server before the save, the save writes the document's text byte-exactly on the server with CRLF preserved, and no host file is written

#### Scenario: Remote save conflict

- Given a remote document with unsaved edits
- When a server process changes the file and the user then saves
- Then Made shows the disk-change notice and asks before overwriting, and the server file is not overwritten without that choice

#### Scenario: Remote save during disconnection

- Given a remote document with unsaved edits
- When the SSH connection drops, the user saves, and the connection later returns
- Then the save fails with the SSH-09 transport reason, the edits are kept, nothing is written automatically after reconnect, and a new save then succeeds or reports a conflict

#### Scenario: Remote file operations

- Given a connected remote workspace with a folder, a symlink to a server folder outside the root, and an existing name
- When the user creates, renames and moves entries, drags into the symlinked folder, and creates a colliding name
- Then valid operations execute on the server inside the root with the local outcomes, the escape and the collision are refused on the server, and nothing is written on the host

#### Scenario: Remote media views

- Given remote PNG, SVG and WOFF2 files and a 20 MiB remote image
- When the user selects each
- Then the first three show as image, rendered SVG and font sample using bytes read on the server, and the large image shows the size message without transferring more than the cap

#### Scenario: Remote permanent delete

- Given a remote folder outside any git working tree, containing files and a symlink to a server folder outside the root
- When the user deletes the folder and confirms the permanent deletion
- Then the folder and its contents are removed on the server, the symlink is removed without following it, the outside folder and its contents remain, and the tree updates within the remote budget

#### Scenario: Remote delete recoverable from git

- Given a remote git working tree with a tracked unmodified file and a tracked folder whose files are all unmodified
- When the user deletes each and gives the ordinary delete confirmation
- Then each is removed on the server without a statement that the deletion is permanent, the recoverability determination ran as hardened read-only git reads on the server with no git write, and the committed content is intact in git

#### Scenario: Remote delete not recoverable from git

- Given a remote git working tree with an untracked file, an ignored file, a tracked file with a staged or unstaged modification, a tracked file flagged assume-unchanged or skip-worktree, a tracked folder holding one untracked file, and a tracked unmodified file while the server's git is missing or its status read fails or exceeds its bounds
- When the user deletes each
- Then each requires the confirmation stating that the deletion is permanent and cannot be undone, and nothing is removed before it is given

#### Scenario: Older companion without editing support

- Given a server whose companion helper predates editing because the user declined its update
- When the user opens a text file and the explorer context menu
- Then the text shows read-only as before, and saving, media views and file operations say they need the updated server helper in program-neutral words

#### Scenario: Remote rendered document

- Given a connected remote workspace with a `README.md` that references a local image inside the remote root, a local image outside it, a relative link to another remote Markdown file and a remote `https://` image
- When the user opens it rendered and activates the link
- Then the inside image is read on the server through a bounded document-image read under the 16 MiB media cap, not limited to media extensions, the outside image is refused on the server and shows its alternative text, the remote image is requested by the client, the link opens the other remote file in the file view, and no host file is read

#### Scenario: Deleted remote file with unsaved edits settles

- Given a remote file with unsaved edits, in a folder that is shown, collapsed or beyond the expanded folders that can be watched
- When the file is deleted on the server, nothing else happens for a while, and it is later put back
- Then it stays open with its edits and the file-no-longer-exists state, after the deletion was read only the periodic check asks for it, and the file put back is noticed as a change on disk

#### Scenario: Truncated listing says nothing about the open file

- Given an open remote file, with and without unsaved edits, whose folder's listing is truncated before its name
- When that folder is listed again
- Then the file is neither closed nor read again, and its real deletion is still noticed

#### Scenario: Remote image that no notification covers

- Given in turn an open remote PNG, SVG and font whose folder no change notification covers, on a server whose helper supports media views
- When time passes, the user activates Refresh, and a change to the file becomes known
- Then what it shows stays with a notice that it is stale, for an image its picture, and none of its bytes are transferred on their own, and Refresh and the known change each read it once and clear the notice

#### Scenario: Confirmed remote writes go before the close

- Given a slow connection on which several creates and the last step of a save the user confirmed wait to be sent, among reads, with every request place taken in a second case
- When the user closes the tab, and in another case quits the application
- Then the confirmed writes are sent once and in order, then the close, the waiting reads are not sent, and on a connection that takes nothing the close is given up in its time

#### Scenario: Outcome of an action cut off by a loss

- Given in turn a save, a file operation, a branch write and an Undo on their way when the connection is lost, and a save whose answer arrives with the end of the connection
- When the first silent attempt fails and the second attaches
- Then the save and the file operation are each reported once as lost with the edits kept, the branch write and the Undo once as unknown after the server was asked what runs, none of them is sent again, and the save that was answered is not reported as lost

#### Scenario: Quitting closes every remote tab

- Given several attached remote tabs, one closed just before, on connections that answer slowly, and in other cases ones that never answer or take nothing
- When the user quits by the window's close, by the quit prompt or by a restart to update
- Then every server that takes it was sent its close before the application ends or hands over, the wait for all of them together is about two seconds at most, and the missing confirmations are reported

#### Scenario: Unsaved remote edits after fast root changes

- Given a remote document with unsaved edits, and two root changes before anything of the first was sent, on a connection that stalls in a second case
- When the user then saves
- Then the server was told once which root to keep, the save writes the file in the folder it came from, nothing is written in the other folders, and a refused declaration is not treated as kept

### Requirement: Remote Git parity (SSH-04)

Git metadata/status, change diffs and the branch list MUST be observed on the remote authority, off the UI thread, for the selected remote root only. The existing Explorer/Source Control view switching, `REPOS` head, branch/detached-id/subject, linked-worktree name/icon, grouped Merge/Staged/Changes/Untracked sections, counts, status dots/ring colors, the change diff view, the branch switcher and the discard actions of `Git view discard actions` MUST apply to remote workspaces. Root-relative filtering, ignored-path omission, partially staged/conflict handling and stale-generation rejection MUST remain. Only a closed Git operation surface is permitted: the hardened reads of `Hardened read-only git reads`, including change diffs and the branch list, the branch switch, branch create and safe branch delete of `Source control writes limited to branches`, hardened as `Hardened git branch writes` requires, and the working-tree restore and unstage of `Git view discard actions`, hardened as `Hardened git discard writes` requires, each executed on the remote authority. The untracked-file deletions of `Git view discard actions` MUST be executed on the server as permanent deletions under SSH-03's deletion rules, inside the remote root. Commit, stage, any unstage or discard other than those of `Git view discard actions`, `git clean`, reset, merge, rebase, fetch, pull, push, a forced switch, a forced branch deletion, worktree creation/removal and arbitrary Git argument execution MUST NOT be added. A remote branch operation or discard whose connection is lost before its result arrives MUST be reported as having an unknown outcome until git state is read again after reconnect, and MUST NOT be retried automatically; for an Undo all this covers every step not yet reported. A remote branch write or discard that outlasts the client's RPC bound while the connection is alive MUST be shown as still running, never as failed or of unknown outcome, and its result MUST be delivered when it finishes. When the server's companion helper does not support change diffs, branch operations or discards because the user declined its approved update under SSH-06, those actions MUST be unavailable with a program-neutral reason while the existing remote git view keeps working. An open remote diff MUST be read again when its own file changes, when the status changes, or when either may have changed unseen, and MUST NOT be read again or marked stale because a git refresh that says the same as before ran. A tab that is hidden MUST NOT ask for its diff; what came due meanwhile MUST be read once when the tab is shown. A diff read that is not answered in time MUST show `Diff unavailable` and rest for 30 seconds, doubling with each one in a row up to 300 seconds: after one, the periodic check and what came due during that read wait, while a known or possible change that comes up afterwards is read at once; after two in a row, every reason waits. A diff result or a new connection ends the rest, and a read lost with its connection is not one that timed out: it is read again after the reconnect. For a remote diff this is how `Git change diff view` keeps its promise to update or show that it is stale: a known change marks the diff stale until it is read, also in a hidden tab, and while it rests `Diff unavailable` stands in place of the content, so no outdated content is shown as current. Missing Git/non-repository roots MUST degrade as locally, without preventing file browsing or terminal use.

#### Scenario: Remote repository and worktree presentation

- Given a remote repository fixture with staged/unstaged/untracked/conflicted/ignored paths, changes outside the selected subdirectory, a linked worktree and a detached HEAD variant
- When the user switches between remote tree and Source Control, inspects the head/subject and opens eligible rows
- Then existing local sections/counts/icons/status and diff semantics apply using remote metadata, outside-root and ignored paths are not exposed, no host repository is used, and no remote git write happens unless the user starts one from the branch list or an Undo action

#### Scenario: Remote Git unavailable or stale

- Given remote Git is missing, the folder is not a repository, or a Git response for an old root/connection arrives late
- When Made refreshes Git state
- Then missing/unknown metadata is honest, stale state cannot repopulate the current view, and remote file browsing/terminal plus unrelated local Git remain usable

#### Scenario: Remote diff

- Given a remote repository with a modified, a partially staged, an untracked, a deleted and a binary file
- When the user activates each row, toggles `Side by side`, and activates Open file
- Then each diff matches the local semantics using content read on the server, and Open file opens the remote working-tree file

#### Scenario: Remote branch operations

- Given a remote repository with a dirty working tree that blocks one switch, a fully merged branch, an unmerged branch and hooks that write a marker file
- When the user switches, creates, deletes the merged branch and tries to delete the unmerged branch from the branch list
- Then each runs on the server with the local outcomes, git's refusals appear inline, nothing is forced, and no hook marker is written on the server

#### Scenario: Connection lost during a branch operation

- Given a remote branch switch in flight
- When the SSH connection is lost and later reconnects
- Then the list reports that the outcome is unknown, nothing is retried, and after reconnect the head line shows the branch read from the server

#### Scenario: Older companion without branch support

- Given a server whose companion helper predates change diffs, branch operations and discards because the user declined its update
- When the user opens the git view, activates a row and the head line, and hovers a row
- Then the existing git view works, and the diff, the branch list and the Undo actions say they need the updated server helper in program-neutral words

#### Scenario: Remote discard

- Given a remote repository with a modified file, a partially staged file, a staged rename, an untracked file, hooks that write a marker file and a local-scope filter driver on a second repository
- When the user undoes each row and later runs Undo all, and on the second repository discards a modified file
- Then each discard runs on the server with the local outcomes, the untracked file is deleted permanently on the server after the permanence confirmation, no hook marker is written, the second repository's restore is refused with the file-filters message, and no host file or repository changes

#### Scenario: Connection lost during a discard

- Given a remote Undo all in flight
- When the SSH connection is lost and later reconnects
- Then Made reports that the outcome of the unfinished steps is unknown, nothing is retried, and after reconnect the git view shows the status read from the server

#### Scenario: Remote diff follows its own file

- Given an open remote diff of a file in a folder the explorer does not show, over a repository that is otherwise quiet
- When git refreshes say the same several times, the file is written so that its status stays the same, and the status then changes
- Then the same answers neither mark the diff stale nor read it again, the write reaches the diff, the changed status marks it stale until it is read once, and a read that could not be sent or lost its answer is asked for again

#### Scenario: Remote diff of a hidden tab

- Given an open remote diff whose tab is hidden
- When its file or status may have changed or did change, several times, and the tab is then shown
- Then no diff is asked for while it is hidden, a known change marks it stale from the first moment it is shown, and one read follows

#### Scenario: Remote diff that is not answered in time

- Given an open remote diff on a server that does not answer its reads in time
- When one read times out, then a second in a row, and others after each rest, and later the server answers or the connection is replaced
- Then it shows `Diff unavailable`, the periodic check rests for 30 seconds while a known or possible change that comes up afterwards is still read at once, after the second every reason waits, the rest doubles to at most 300 seconds, a diff result is shown and ends the rest, and a new connection asks at once

### Requirement: Remote security and private state (SSH-08)

SSH workspaces MUST authenticate the server and MUST NOT disable host-key verification or silently accept a changed key. Made MUST NOT upload SSH private keys or host credential files, forward an agent, or deliver authentication secrets to a remote helper/plugin/workspace; any authentication secret exchange MUST be confined to the SSH authentication method explicitly agreed under Q2. Host-key trust changes and any remote helper/plugin staging into app-owned remote storage MUST require explicit authorization under the clarified workflow; the SSH-10 automatic Grok plugin install, which follows a staged or verified companion and needs no further authorization, is the single exception. Made MUST NOT install OpenCode or Claude Code, persistently modify user SSH/shell/OpenCode/Grok/Claude Code configuration, execute untrusted path/name/report text as commands, or probe, execute, or configure tmux. The single authorized exception is the SSH-10 automatic official Grok plugin install into the remote user's existing Grok home, which runs only after the SSH-06 companion is staged under its staging consent or an existing matching companion is verified and reused, and only when remote grok detection found grok: apart from the user-initiated workspace writes that SSH-03 and SSH-04 permit (inside the tab's current remote root, or a retained document's owning root, including the untracked-file deletions of SSH-04) and the SSH-04 git writes, branch and discard, that git performs for that root's repository (its working tree and git directory), it is the only permitted write outside app-owned remote storage, every other Grok-home byte including `config.toml` MUST remain unchanged, `GROK_HOME` MUST NOT be redirected or set for the remote user, and remote Grok ingestion MUST be bounded reads of only the two Grok-native state files named by SSH-10, never a general remote file API or arbitrary read operation. Remote Claude Code ingestion under SSH-11 MUST be bounded reads of only the app-owned per-tab spools and the `pid`, `cwd`, `kind` and `name` fields of the remote `claude agents --json` listing; the `Claude Code SSH` launch and that listing are the only remote Claude Code commands Made runs, and Made MUST NOT read, create, edit or delete any file of the remote user's Claude Code configuration or state, including everything under `~/.claude/**`. Remote app-owned resources MUST have private ownership/access and be distinguished from user workspace/config files. Workspace content MUST travel only through the selected authenticated SSH transport, with one exception: the client requests the remote images of a rendered document from the hosts their URLs name under `Images in rendered documents`; such a request carries only the image URL written in the document and no file content, and the server MUST NOT make it; integration listeners MUST remain loopback-only, with per-workspace credentials/routing enforced before any state disclosure. Remote filesystem enforcement MUST happen on the remote authority and reject traversal, outside-root/symlink escapes, non-regular preview reads, saves to non-regular files, writes outside the tab's current root (other than the save of a document kept open across an automatic root change, confined to the root that owned it, and the SSH-04 git writes) and cross-server/tab access. A remote workspace write MUST come only from an explicit user action in the owning tab; no server message MAY cause one. Requests/results/queues MUST be bounded; malformed or oversized remote responses MUST fail without crashing/blocking the UI. Local keys, tokens, passwords, clipboard payloads and file content MUST NOT appear in diagnostics, copied logs or notices. SSH server content remains untrusted even after authentication.

For Made-generated operations, the client MUST constrain requests to the authorized operation surface, owning authority/tab/current root or explicit grant and MUST validate response routing, paths and bounds before applying results. The remote helper on a trusted server MUST enforce root containment, canonical/symlink validation, file-kind checks and tab-scoped authorization where the filesystem operation executes; client checks MUST NOT replace these guards. Regardless of server honesty, hostile replies MUST NOT cause local command execution, reads on the host or another authority, cross-tab state application, or unbounded processing. A compromised server/helper can forge metadata, root-containment claims and file contents, including well-formed replies; Made MUST NOT promise to detect such lies or prove that this server did not read outside its root. This limitation does not authorize the client to generate out-of-scope requests or the trusted helper to skip any guard.

Registration/authentication, provisioning, paste and lifecycle decisions are resolved by SSH-01/05/06/07; none authorizes removing the filesystem guards or the compromised-server limitation above.

A remote child's request to open a URL in the host browser is untrusted server content and MUST NOT cause any host action by itself. The supervisor MUST set the remote child's `BROWSER` to an app-owned companion helper path in the tab's private runtime directory, preserving a pre-existing `BROWSER` as `MADE_ORIGINAL_BROWSER`, and MUST NOT change the remote user's shell or configuration files to do so. The helper MUST accept only one absolute `http`/`https` URL of at most 2048 bytes with a host and without user information, control, whitespace or bidirectional-formatting characters, and MUST exit non-zero, so the child prints the URL itself, when the tab's endpoint or token is absent or wrong, the URL is refused, or no acknowledgement arrives within 1 second. The acknowledgement means the request was queued to an attached client, not that a card is showing: the client may still coalesce it into its visible card or refuse it under its own rate limit. The supervisor MUST route a request only by the tab's own per-launch token, MUST forward it as one bounded `OpenUrlRequest` frame only to an attached client whose resnapshot completed, MUST coalesce a repeat and drop a different URL within about one second, counting only a request whose frame was actually queued (a request that could not be queued is refused and its retry is new), and, while no client is attached, MUST refuse and drop it: no request is queued for, or replayed on, a later attach or resnapshot. The client MUST validate the frame again, accept it only under the current attach request, and present it only through the user-confirmed URL card of `specs/made-ui-ux.md`; Made MUST open the URL only after that user action, using the host opener with the URL as a single argument, and MUST NOT log the URL. Known limitation: a `BROWSER` assigned by the remote user's shell startup files (for example `~/.bashrc` or `~/.zshrc`) overrides the supervisor's value for that shell's children, which then run the user's command on the server and show no card.

#### Scenario: Unknown or changed host key

- Given a never-trusted server and then a server whose trusted key has changed
- When a test/launch/reconnect is attempted
- Then no silent trust bypass or data disclosure occurs, changed-key access is refused with actionable feedback, and first-use approval follows the explicit Q2 workflow rather than disabling verification

#### Scenario: Remote injection and containment attacks

- Given a trusted controlled server/helper and hostnames, users, paths, filenames, cwd/session reports or responses containing option-like prefixes, shell metacharacters, controls, traversal, symlink escapes, oversized frames or a foreign workspace identity
- When test/launch/read/save/file-operation/Git/branch/discard/focus processes them
- Then the client generates only authorized authority/tab/root-scoped operations and validates replies, the helper rejects traversal/symlink escape and unauthorized reads and writes at the remote filesystem boundary, data is not evaluated as commands/options, no host/other-authority read or cross-tab state application is induced, malformed operations fail safely within bounded work, and logs remain sanitized/redacted

#### Scenario: Compromised server responses do not establish filesystem attestation

- Given a hostile server/helper sends malformed or forged responses, including well-formed claims that arbitrary bytes came from an authorized file
- When Made parses and applies those responses
- Then client routing/path/bounds validation rejects detectable violations and responses cannot induce local execution, host/other-authority reads, cross-tab state application or unbounded processing; accepting syntactically valid content does not attest its provenance or prove the compromised server respected root containment

#### Scenario: Network, config and credential audit

- Given real local and remote Made integration plus existing SSH/shell/OpenCode user configurations and unrelated server processes
- When tests, remote launch, normal close, failed provisioning and SSH loss/reconnect are exercised
- Then socket inspection finds no external/wildcard integration listener, unauthenticated and cross-tab clients disclose no state, config bytes remain unchanged, no key/agent is forwarded, owned cleanup does not delete unrelated files/processes, and persisted/copied diagnostics contain no secrets or content

#### Scenario: Automatic Grok install is the only personal-Grok-home mutation

- Given a remote Grok home with existing settings, sessions, `config.toml` and unrelated files, plus a refused-staging-consent variant and a failed-install variant
- When the SSH-10 automatic install runs, is never reached because the SSH-06 staging consent was refused, or fails
- Then the only change in the successful case is the official installer's own grok-made installation under the remote Grok home, `config.toml` and every unrelated file stay byte-identical, the refused-staging variant writes nothing on the server, a failure performs no further write, ingestion reads only `active_sessions.json` and `made-grok-status.jsonl`, and no `GROK_HOME` redirection or other personal configuration modification occurs

#### Scenario: Claude Code parity touches only app-owned remote state

- Given a remote user with Claude Code settings, installed plugins, hooks, sessions and an existing `CLAUDE_CODE_PLUGIN_DIRS`, plus a staged companion set with the Claude Code package
- When remote Claude Code runs in remote shell and `Claude Code SSH` tabs, the listing runs, tabs close and the client reconnects
- Then Made wrote only inside app-owned remote storage, read no file under the remote user's Claude Code home, ran no `claude` subcommand other than `claude agents --json`, persisted no change to the remote user's environment or shell startup files, and relayed no prompt, `msg`, tool or transcript content

#### Scenario: Remote URL open is confirmed, bounded and never replayed

- Given an attached remote tab whose child runs `$BROWSER` with a valid URL, with a `file:`, `javascript:` or custom-scheme URL, with a URL carrying user information or a bidirectional override, with a stale or foreign token, and after the client detached
- When each request reaches the companion helper and the supervisor
- Then only the valid request from the tab's own token is queued to the attached client as one bounded frame and its helper exits 0; every other helper exits non-zero without a frame; a request made while detached is dropped and is not delivered on reattach or resnapshot; malformed or non-normalized `OpenUrlRequest` frames are rejected; and the URL appears in no diagnostics

#### Scenario: Remote images are fetched by the client only

- Given an SSH workspace whose rendered README references `https://` images and a capture of the server's and the client's network activity
- When the user opens the README rendered
- Then the image requests leave the client directly to the image hosts carrying only each URL, the server makes no request to those hosts, and no workspace file content travels outside the SSH transport
