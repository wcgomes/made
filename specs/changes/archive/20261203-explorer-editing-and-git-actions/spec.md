# Change Spec: explorer-editing-and-git-actions

This delta adds to `specs/made-ui-ux.md` the requirements `Syntax highlighting coverage`, `Image, SVG and font view`, `Explorer file operation presentation`, `Git change diff view`, `Branch switcher`, `Source control writes limited to branches` and `Hardened git branch writes`; it adds to `specs/opencode-session-follow.md` the requirements `File View and Editing`, `Unsaved Edits Protection` and `Explorer File Operations`; and it adds to `specs/ssh-remote-workspaces.md` the requirement `Remote Git parity (SSH-04)`. It modifies `specs/made-ui-ux.md` (requirements `Minimal Workspace Layout`, `Full-Left Preview Presentation`, `Git-view row icon and status dot` and `Hardened read-only git reads`), `specs/opencode-session-follow.md` (requirement `Security and Local-Only Integration`) and `specs/ssh-remote-workspaces.md` (requirements `Remote explorer and preview parity (SSH-03)` and `Remote security and private state (SSH-08)`). It removes `Git view uses the existing preview` and `Read-only source control` from `specs/made-ui-ux.md`, `Read-Only File Preview` from `specs/opencode-session-follow.md`, and `Remote read-only Git parity (SSH-04)` from `specs/ssh-remote-workspaces.md`; every removed guarantee that still holds is carried into the ADDED requirement its rationale names. Each MODIFIED requirement below replaces the realized requirement of the same name in full, scenarios included; text not named in the proposal's change list is verbatim. `specs/explorer-file-icons.md` is not modified: its icon resolution and row geometry apply unchanged to inline name fields and drop targets, which `Explorer file operation presentation` requires to keep that geometry. `Keyboard Focus and Accessibility`, `Grouped changes`, `Explorer Live Updates`, `V1 Scope Boundary`, SSH-06, SSH-09 and SSH-12 are not modified; every new control follows `Keyboard Focus and Accessibility`, and the Open workspace screen stays read-only.

In this delta, the file view is the full-left preview surface showing one file: an editable text document, a read-only text document, or an image, SVG or font view. A document is the text of a file open in the file view. Unsaved edits are changes to a document that have not been saved.

## ADDED Requirements

### Requirement: File View and Editing

Made MUST open a file selected in the explorer in a file view owned by the workspace tab, shown in the full-left preview surface. A file whose content is valid UTF-8 (with or without a byte-order mark), is not detected as binary, and is within the documented 2 MiB size limit MUST open as an editable document; image, SVG and font files open as `Image, SVG and font view` defines. Binary files, invalid-UTF-8 files and files above the size limit that are not viewable media MUST show a clear, safe message instead of raw content and MUST NOT be editable. A file the user cannot write, including one on a read-only filesystem, MUST open read-only, with a visible read-only state and no save path.

Edits MUST stay in memory until the user saves explicitly. Made MUST NOT write a file automatically, on a timer, on focus loss, on close, on workspace or tab switch, or on any trigger other than an explicit Save action of the user: the Save control, Cmd+S on macOS or Ctrl+S on other platforms while the file view is the visible left surface, or the Save choice of an unsaved-changes prompt. Saving MUST write the document's exact current text: bytes the user did not edit, including a byte-order mark, line endings (LF, CRLF or mixed), tabs, trailing whitespace and the presence or absence of a final newline, MUST be preserved, and opening then saving without edits MUST leave the file byte-identical. A line break the user types MUST use the file's predominant line ending, or LF in a file that has none. A save MUST preserve the file's permissions and MUST either complete fully or leave the previous on-disk content intact; a failed save MUST keep the edits and the unsaved state and show the reason. Saving a document opened through a symlink whose target is inside the root MUST write the target and keep the link; a target outside the root MUST be refused under the path guard. A save MUST be refused with a clear message when the document exceeds the 2 MiB size limit.

The editor MUST support text selection, cut, copy and paste with the system clipboard while the editor has focus, and undo and redo of the document's edits since it was opened, reloaded or saved; the terminal's own clipboard and key semantics MUST stay unchanged. The terminal process MUST remain running and consume output while the file view is selected; hidden terminal input MUST NOT receive any file-view keystroke, including the save shortcut, and returning MUST restore the same live terminal without relaunch or lost output. Ctrl+S typed while the terminal has focus MUST still reach the terminal program as before. Reads and saves MUST run off the UI thread and carry the root generation; stale results MUST NOT be applied. While a document has no unsaved edits, Made MUST refresh it within 1 second when the file changes on disk, or show that it is stale, and MUST show an unavailable-file message when the file is deleted or becomes unreadable. A root change MUST clear a file view that has no unsaved edits, unless it is a retained document under `Unsaved Edits Protection`, and late reads MUST NOT restore old content; unsaved-edit, disk-conflict and root-change behavior with unsaved edits is defined by `Unsaved Edits Protection`. Full-left presentation, header controls, labels, media views and syntax highlighting are owned by the UI spec.

#### Scenario: Edit and save with the shortcut and the control

- Given a UTF-8 text file inside the active root is open in the file view
- When the user types a change and presses Cmd+S on macOS (Ctrl+S elsewhere), then types another change and activates the Save control
- Then each save writes the document's current text to the file, the unsaved state clears after each save, and the terminal received none of the keystrokes

#### Scenario: No automatic write

- Given a document with unsaved edits
- When the user switches to another workspace tab and back, hides and restores the explorer, shows the git view, and waits several minutes
- Then the file's bytes on disk are unchanged and the document still holds the edits

#### Scenario: Byte-exact round trip

- Given text files with a UTF-8 byte-order mark, CRLF line endings, mixed LF and CRLF line endings, tab indentation, trailing whitespace, and no final newline
- When each is opened and saved without edits, and separately when one line in the middle of each is changed and saved
- Then the unedited saves are byte-identical to the originals, and the edited saves differ only in the changed line, with a new line break typed in the CRLF file written as CRLF

#### Scenario: Binary, oversized and invalid-UTF-8 files

- Given a binary file, a text file above the 2 MiB size limit, and a file that is not valid UTF-8, none of them a viewable media type
- When the user selects each
- Then Made shows a clear binary, size-limit (with the file size) or encoding message, renders no raw content, offers no editing, and writes nothing

#### Scenario: Read-only file

- Given a text file the user has no permission to write, and a text file on a read-only filesystem
- When the user opens each
- Then the content shows read-only with the read-only state visible, no save path is offered, and the save shortcut writes nothing

#### Scenario: Failed save keeps the edits

- Given a document with unsaved edits whose file becomes unwritable, or whose filesystem runs out of space, before the user saves
- When the user saves
- Then the save fails with a clear reason, the on-disk file keeps its previous content intact, and the document keeps its edits and unsaved state

#### Scenario: Symlinked documents

- Given a symlink inside the root pointing to a text file inside the root, and a symlink inside the root pointing to a file outside the root
- When the user opens the first, edits and saves it, and selects the second
- Then the first save writes the target file and the symlink remains a symlink, and the second shows no content from outside the root and cannot be saved

#### Scenario: Oversized save refused

- Given a document whose edited text exceeds the 2 MiB size limit
- When the user saves
- Then the save is refused with a clear size message, nothing is written, and the edits are kept

#### Scenario: Clean document refreshes and disappears

- Given a document with no unsaved edits
- When the file changes on disk, and later the file is deleted
- Then the document shows the new content within 1 second or shows that it is stale, and after the deletion shows an unavailable-file message while the rest of the app stays usable

#### Scenario: Root change clears a clean file view

- Given a clean file view and an in-flight read under an old root
- When shell or OpenCode follow changes the owning root
- Then the file view is cleared to the terminal surface, the late read cannot restore old content, and no other workspace's file view is affected

#### Scenario: File view keeps terminal process and input isolated

- Given a running terminal command and a document open in the file view
- When the user types, pastes, undoes, saves with the shortcut and uses Escape while the file view is selected, the command keeps producing output, and the user then returns to the terminal and presses Ctrl+S
- Then the shell process stays alive, its output continues to be consumed, no file-view keystroke reached the hidden terminal, and the later Ctrl+S reaches the terminal program as before

### Requirement: Unsaved Edits Protection

While a document has unsaved edits, Made MUST show that state and MUST NOT discard the edits without the user's explicit choice. Closing the file view (its Close control or the close keyboard shortcut), selecting another file in the explorer or the git view, activating Refresh, closing the workspace tab and quitting the application MUST first ask the user to Save, Don't Save or Cancel. Cancel MUST leave everything unchanged; Don't Save MUST discard the edits and continue the action; Save MUST save and continue only when the save succeeds, and a failed or conflicting save MUST cancel the pending action and keep the edits. Quitting while documents in several workspaces have unsaved edits MUST ask once, naming every affected file, with Save All, Don't Save and Cancel. Switching workspace tabs, hiding or restoring the explorer, and showing the git view MUST NOT ask and MUST keep the edits.

When the file changes on disk while its document has unsaved edits, Made MUST NOT replace the edits; it MUST show that the file changed on disk and offer Reload, which discards the edits and loads the disk version, and Keep my edits. A save MUST NOT silently overwrite a file that changed on disk since the document was opened, reloaded or last saved: Made MUST ask whether to overwrite the disk version or cancel. When the file is deleted or renamed away on disk while its document has unsaved edits, Made MUST keep the edits and show that the file no longer exists, and Save MUST recreate the file at its path when its folder still exists inside the root. When the user renames or moves the open file, or a folder that contains it, through the explorer, the file view MUST follow the new path and keep its edits. When the user deletes the open file, or a folder that contains it, through the explorer while it has unsaved edits, the delete confirmation MUST state that the unsaved edits will be lost.

When the explorer root changes automatically (shell `cd`, agent session follow or view-directory follow) while the document has unsaved edits, the file view MUST stay open on that file and MUST remain saveable to its original path until the user saves or discards the edits, while the explorer shows the new root. Such a save MUST stay confined to the root that owned the file when it was opened, under that root's guard checks, and MUST keep the disk-change and save-conflict rules above. Such a document is the tab's retained document. Once its edits are saved or discarded, it MUST stay open as a clean view of that file until the user closes or replaces it. The clean retained view MUST keep the Copy path shortcut (copying the original path) and Refresh (reloading from the original path), and MUST allow further edits and saves to the same original path under the same confinement and the same rules of this requirement. Close MUST return to the terminal. Selecting a file in the explorer, which now shows the new root, or in the git view MUST replace the retained document as any file view is replaced, asking first only while it has unsaved edits. Closing the tab and quitting ask as above only while it has unsaved edits. Each tab has at most one retained document, and a later automatic root change leaves it open, clean or dirty.

Unsaved edits are not preserved across an application crash or a forced termination.

#### Scenario: Closing with unsaved edits

- Given a document with unsaved edits
- When the user activates Close and chooses Cancel, then activates Close and chooses Save, and, after a new edit, activates Close and chooses Don't Save
- Then Cancel leaves the file view and the edits unchanged, Save writes the file and returns to the terminal, and Don't Save returns to the terminal without writing and the file keeps its saved content

#### Scenario: Selecting another file with unsaved edits

- Given a document with unsaved edits and another file in the explorer, and a changed file in the git view
- When the user selects the other file in the explorer, and separately activates the changed file in the git view
- Then each time Made asks to Save, Don't Save or Cancel before replacing the file view, and Cancel keeps the original document and its edits

#### Scenario: A failed save in the prompt cancels the action

- Given a document with unsaved edits whose file has become unwritable
- When the user closes the file view and chooses Save
- Then the save fails with its reason, the file view stays open, and the edits are kept

#### Scenario: Closing the tab or quitting with unsaved edits

- Given two workspace tabs, each with a document with unsaved edits
- When the user closes one tab, and later quits the application
- Then closing the tab asks for that tab's file, and quitting asks once naming both files with Save All, Don't Save and Cancel, and Cancel keeps the application and both documents open

#### Scenario: Switching workspace keeps edits without asking

- Given a document with unsaved edits in one workspace tab
- When the user switches to another workspace tab and back, and hides and restores the explorer
- Then no prompt appears and the document still holds its edits and unsaved state

#### Scenario: Disk change while editing

- Given a document with unsaved edits
- When another process changes the file on disk
- Then the edits stay in the document, Made shows that the file changed on disk with Reload and Keep my edits, Reload replaces the document with the disk version, and Keep my edits keeps the edits

#### Scenario: Save after a disk change asks before overwriting

- Given a document with unsaved edits whose file changed on disk after it was opened, and the user chose Keep my edits
- When the user saves
- Then Made asks whether to overwrite the disk version or cancel, overwrite writes the document, and cancel writes nothing and keeps the edits

#### Scenario: File deleted on disk while editing

- Given a document with unsaved edits
- When another process deletes the file, and the user then saves
- Then Made keeps the edits and shows that the file no longer exists, and the save recreates the file at its path with the document's text

#### Scenario: Explorer rename follows the open file

- Given a document with unsaved edits
- When the user renames that file, and then moves its folder to another folder, through the explorer
- Then the file view follows each new path, keeps its edits, and a later save writes the file at its current path

#### Scenario: Explorer delete warns about unsaved edits

- Given a document with unsaved edits
- When the user starts deleting that file, and separately its parent folder, through the explorer
- Then each delete confirmation states that the unsaved edits will be lost, and cancelling keeps the file and the edits

#### Scenario: Automatic root change keeps unsaved edits

- Given a document with unsaved edits under root `/w/a`
- When the shell runs `cd /w/b`, the explorer shows `/w/b`, and the user then saves with the shortcut
- Then the file view stays open on the original file with its edits during the root change, the save writes the file at its original path under `/w/a`, nothing under `/w/b` is written, and after the save the file view stays open as a clean view of the original file

#### Scenario: Retained document stays open after save or discard

- Given a document with unsaved edits kept open after an automatic root change from `/w/a` to `/w/b`
- When the user activates Refresh and chooses Don't Save, copies the path, edits again and saves, the shell then runs `cd /w/c`, and the user activates Close
- Then Don't Save discards the edits and reloads the file from its original path under `/w/a` with the view staying open, the copied path is that original path, the second save writes the original path and nothing under `/w/b` or `/w/c`, the later root change leaves the clean view open, and Close returns to the terminal with the explorer on `/w/c`

#### Scenario: New-root selection replaces a retained document

- Given a clean retained document of a file under `/w/a` while the explorer shows `/w/b`, and later the same retained document with unsaved edits
- When the user selects a file under `/w/b` in the explorer in each case
- Then the clean retained document is replaced by the selected file without a prompt, and with unsaved edits Made first asks to Save, Don't Save or Cancel, where Cancel keeps the retained document and its edits

#### Scenario: Refresh with unsaved edits asks first

- Given a document with unsaved edits
- When the user activates Refresh
- Then Made asks to Save, Don't Save or Cancel before reloading, and Cancel keeps the edits

### Requirement: Explorer File Operations

Made MUST let the user create a file, create a folder, rename an entry, delete an entry and move an entry by drag and drop in the explorer file tree of the owning workspace tab, for files, folders and symlink entries. Each operation MUST run only on an explicit user action, off the UI thread, and MUST apply only inside the owning tab's current root: the source, the target and the parent of every created or destination path MUST resolve inside the root under the canonical path guard, a path whose symlinked ancestor resolves outside the root MUST be refused, and the root itself MUST NOT be renamed, moved or deleted. Rename, move and delete of a symlink MUST act on the link itself and MUST NOT follow it.

A new name MUST be one non-empty path component. A name that is `.` or `..`, contains a path separator or a NUL character, or cannot be represented on the filesystem that holds the root (on Windows: reserved device names, the characters `<>:"|?*`, control characters, and trailing dots or spaces) MUST be refused with its reason before anything is written. An operation MUST NOT overwrite or merge with an existing entry: when the destination name already exists, including a name that differs only by letter case on a case-insensitive filesystem, it MUST be refused with its reason. A rename that changes only the letter case of the same entry MUST succeed.

On a local workspace whose location has a usable trash, Delete MUST move the entry, including a folder with all its contents, to the operating system's trash (the macOS Trash, the Windows Recycle Bin, or the freedesktop.org trash on Linux), from where the user can restore it, and MUST NOT delete permanently. On a local workspace whose location has no usable trash, and on every SSH workspace, Delete MUST delete permanently under the rules of the next paragraphs, as SSH-03 states for SSH. Delete MUST require confirmation. A move MUST be refused when the destination is the entry itself or one of its descendants; a move onto the entry's current folder MUST do nothing. A move whose destination is on another filesystem MUST be refused with its reason rather than copied.

A permanent deletion MUST remove the entry, including a folder with all its contents, only inside the owning tab's current root, MUST treat every symlink, including one inside a deleted folder, as the link itself, judging and removing it as a link and never following it, so that nothing outside the root is removed, and, when it fails partway, MUST report that part of the entry remains, because a partial deletion cannot be rolled back. When the trash is found unavailable only after the user confirmed a move to the trash, nothing MUST have been removed, and Made MUST NOT delete until the user has given the confirmation that the rules below require for that entry.

A permanent deletion is recoverable from git only when the entry is inside a git working tree and everything the deletion would remove is recoverable from it: every file and symlink under the entry is tracked, has no staged or unstaged modification, is not conflicted and is not flagged assume-unchanged or skip-worktree, nothing under the entry is untracked or ignored, and a folder is recoverable only if all of its contents are. A folder that is empty, or that contains an empty folder, is not recoverable, because git does not record empty folders. A deletion MUST be treated as not recoverable when the entry is outside every git working tree, when the entry is, contains or lies inside a submodule, and whenever recoverability cannot be determined: git is unavailable, the status read fails, is refused under `Hardened read-only git reads` or exceeds its bounds, or, on an SSH workspace, the connection is lost before the result arrives. A symlink MUST be judged as the link, never by its target. The determination MUST read those flags, because git status reports a flagged file as unmodified whatever its content, and MUST use only the hardened read-only git reads, locally or on the remote authority, MUST NOT perform any git write, MUST finish before the deletion can be confirmed, and MUST be repeated after the confirmation and before anything is removed; when the repetition is not recoverable and the first determination was, nothing MUST be removed and the confirmation for a deletion that is not recoverable MUST be shown instead.

A permanent deletion that is recoverable from git MUST need only the ordinary delete confirmation of `Explorer file operation presentation`, without a statement that the deletion is permanent. Every other permanent deletion MUST first be confirmed with an explicit statement that the deletion is permanent and cannot be undone.

A failed operation, such as permission denied, a read-only filesystem, a source that vanished or a name taken concurrently, MUST leave the disk unchanged by Made, keep the tree usable and show the reason without blocking other work. On a root with Windows name rules, a rename or a move that the operating system denies, or refuses because another program has the file open and shares it with nobody, MUST be tried again for a short bounded time of less than a second, because a listing, a preview or a virus scanner that holds an entry goes away in that time; each try is the whole operation with all of its checks, and one that stays denied fails like any other. On every platform, a local file that any tab's file view shows MUST NOT by itself keep a folder above it from being renamed, moved or deleted through Made: the operation MUST be possible while that file is shown, with unsaved edits or without, and the file MUST be watched again afterwards, at its new place in the tab that renamed or moved it and at its old place after a failure. A change on disk in that time MUST be noticed. A file that another tab shows MUST be reported as gone there when its folder was renamed, moved or deleted, with unsaved edits kept, and MUST be shown and watched again when the folder is back. The result MUST appear in the tree within the live-update budget of `Explorer Live Updates`: a created folder MUST be expanded and selected, a created file MUST be selected and opened in the file view (subject to `Unsaved Edits Protection` for the document it replaces), and a renamed or moved entry MUST stay selected at its new path, with a moved folder keeping its expansion. A result for a previous root generation MUST NOT be applied to the current tree. File operations and saves MUST NOT invoke git, except for the read-only determination of a permanent deletion above; a renamed tracked file appears in the git view as git reports it.

#### Scenario: Create a file and a folder

- Given a selected folder, then a selected file inside a subfolder, then no selection
- When the user creates a file named `notes.md` in each case, and creates a folder named `assets`
- Then the file is created in the selected folder, in the selected file's folder, and in the root respectively, each new file is selected and opened as an empty editable document, and the new folder is created, expanded and selected

#### Scenario: Invalid names are refused

- Given a folder in the tree
- When the user tries to create or rename an entry to an empty name, `.`, `..`, `a/b`, `../escape`, a name with a NUL character, and on Windows `CON`, `a:b` and `name.`
- Then each is refused with its reason before anything is written, and no file or folder appears inside or outside the root

#### Scenario: Name collisions are refused

- Given a folder containing `Readme.md` and `docs/`, on a case-sensitive and on a case-insensitive filesystem
- When the user creates `Readme.md`, renames `docs` to `Readme.md`, moves another `Readme.md` into that folder, and on the case-insensitive filesystem creates `README.md`
- Then each is refused with a name-taken reason and no entry is overwritten, merged or renamed

#### Scenario: Case-only rename

- Given `readme.md` on a case-insensitive filesystem
- When the user renames it to `README.md`
- Then the entry is renamed to `README.md` and its content is unchanged

#### Scenario: Rename a folder keeps its state

- Given an expanded folder with an expanded subfolder and a selected child
- When the user renames the folder
- Then the folder appears under its new name with its expansion kept, and the renamed entry is selected

#### Scenario: Delete moves to the trash

- Given a file and a non-empty folder inside the root of a local workspace
- When the user deletes each and confirms
- Then each disappears from the tree within the live-update budget, each can be restored from the operating system's trash with its contents, and nothing was deleted permanently

#### Scenario: Git-recoverable delete without a trash

- Given a local workspace on a location with no usable trash, inside a git working tree, with a tracked file that has no staged or unstaged modification and a folder whose files are all tracked and unmodified
- When the user deletes each and confirms the delete confirmation
- Then each is removed within the live-update budget without any statement that the deletion is permanent, git reports its files as deleted with the committed content intact, and git's index is unchanged by Made

#### Scenario: Delete not recoverable from git without a trash

- Given the same location and working tree with an untracked file, an ignored file, a tracked file with an unstaged modification, a tracked file with a staged modification, a conflicted file, and a tracked file flagged assume-unchanged or skip-worktree whose content differs from the commit
- When the user deletes each
- Then each requires the confirmation stating that the deletion is permanent and cannot be undone, nothing is removed before it is given, and cancelling leaves the entry and its contents unchanged

#### Scenario: A folder is recoverable only if all its contents are

- Given the same location and working tree with a folder of tracked unmodified files that also holds one untracked file, another that also holds one ignored file, and another that also holds an empty folder
- When the user deletes each
- Then each requires the confirmation stating that the deletion is permanent and cannot be undone, and after it is given the whole folder is removed

#### Scenario: Outside a repository or recoverability undetermined

- Given a location with no usable trash and a file outside every git working tree, a tracked unmodified file while git is not installed, a tracked unmodified file while the status read fails or exceeds its bounds, and a folder containing submodule content
- When the user deletes each
- Then each requires the confirmation stating that the deletion is permanent and cannot be undone, and no deletion proceeds on an assumption of recoverability

#### Scenario: Symlinks are judged as the link

- Given a location with no usable trash and, in a git working tree, a tracked unmodified symlink to an untracked file outside the root, an untracked symlink to a tracked file, and a tracked unmodified folder holding a tracked unmodified symlink to a folder outside the root
- When the user deletes each and gives the confirmation that applies
- Then the first and the third need only the ordinary delete confirmation, the second requires the permanent-deletion confirmation, only links and inside-root entries are removed, and the outside files and folders and their contents remain

#### Scenario: Change between the check and the deletion

- Given a location with no usable trash and a tracked unmodified file whose ordinary delete confirmation is open
- When the file is modified outside Made and the user then confirms
- Then nothing is removed and the confirmation stating that the deletion is permanent and cannot be undone is shown instead

#### Scenario: Trash found unavailable after confirming

- Given a local workspace whose trash move fails because the trash is unavailable, and a file in a git working tree
- When the user confirms the move to the trash
- Then nothing is removed, the confirmation that applies to a permanent deletion of that file is shown, and the file is removed only after the user gives it

#### Scenario: Permanent deletion that fails partway

- Given a location with no usable trash and a folder containing a child that cannot be removed
- When the user gives the confirmation that applies
- Then the entries that could be removed are gone, the rest remain, and the notice says that part of the entry remains

#### Scenario: Move by drag and drop

- Given a file and a folder in the tree and another folder `target`
- When the user drags the file onto `target`, drags the folder onto a file row inside `target`, and drags an entry onto the empty tree area
- Then the file moves into `target`, the folder moves into that file's folder, the last entry moves to the root, and each moved entry stays selected at its new path

#### Scenario: Invalid drops do nothing

- Given a folder `a` with a subfolder `a/b`
- When the user drops `a` onto itself, onto `a/b`, and drops `a/b` onto `a`
- Then the first two are refused with no change, the third changes nothing, and nothing is written

#### Scenario: Move across filesystems is refused

- Given the root contains a mount point of another filesystem
- When the user drags a file onto a folder on that other filesystem
- Then the move is refused with its reason, and the file stays where it was with nothing copied

#### Scenario: Path guard rejects escapes

- Given a symlink inside the root pointing to a folder outside the root, and a symlink inside the root pointing to a file outside the root
- When the user creates a file inside the symlinked folder, drags an entry onto it, renames the file symlink, and deletes it
- Then creating and moving into the outside folder are refused and nothing is written outside the root, and renaming and deleting the file symlink act on the link only, leaving the outside file unchanged

#### Scenario: The root cannot be renamed, moved or deleted

- Given the explorer showing the root
- When the user looks for rename, delete or move actions for the root
- Then none is offered, and no operation changes the root folder itself

#### Scenario: Failures leave the disk unchanged

- Given a folder without write permission and a file that another process deletes after the user selected it
- When the user creates a file in the folder, and renames the vanished file
- Then each fails with its reason, nothing else changes on disk, and the tree and terminal stay usable

#### Scenario: Rename and move wait for a passing reader on a Windows root

- Given a root with Windows name rules and an expanded folder whose rename is denied while something holds it, first for a moment and then for good, and the same denial on a root with POSIX name rules
- When the user renames the folder, and in another case drags it to another folder
- Then the first is renamed or moved once what held it is gone, with no notice; the rename that stays denied ends after a few tries with a notice that says why and changes nothing, and works later; on the POSIX root, and for any other failure, there is one try only

#### Scenario: Folder above a shown file is renamed, moved or deleted

- Given a shown file two levels below a folder, without and with unsaved edits, and scrolled in one case
- When the user renames or moves a folder above it, moves the folder to the trash or deletes it permanently, and in other cases the operation is refused or fails while the file changes on disk
- Then the operation works while the file is shown; after a rename or move the file stays shown at its new path, where it was scrolled, with its edits, and a later change on disk is noticed; after a deletion nothing is watched there; and after a failure the file is watched at its old path and the change is noticed

#### Scenario: Shown file of another tab

- Given two tabs on one root, of which the second shows a file, without and with unsaved edits
- When the first renames a folder above it and later back, or moves it to the trash and another program puts it back
- Then the second tab says that the file is gone, or keeps its unsaved edits with a notice, and once the folder is back shows the file again, with no notice, and notices a later change on disk, also when it did not look in between

#### Scenario: Stale results are not applied

- Given a file operation in flight
- When shell follow changes the explorer root before it completes
- Then its result does not change the new root's tree or selection, and the new tree shows only the new root's current files

#### Scenario: File operations do not stage

- Given a tracked file in a git worktree
- When the user renames it through the explorer
- Then git's index is unchanged by Made, and the git view shows the change as git reports it

### Requirement: Syntax highlighting coverage

Syntax highlighting SHOULD be applied to every document in the file view and MAY be applied to the diff view, and MUST fall back to plain text when no grammar applies. The language MUST be chosen by the exact file name first, case-insensitively, then by the longest matching extension, so extension-less names such as `Dockerfile` and `Makefile` are recognized. In addition to the languages highlighted today, documents of these languages MUST be highlighted with their own grammar: CSS (`.css`), SCSS (`.scss`), Sass (`.sass`, highlighted as Sass and not as another language), LESS (`.less`), TOML (`.toml`, `Cargo.lock`), Dockerfile (`Dockerfile`, `Containerfile`, `Dockerfile.<suffix>`, `<name>.dockerfile`), TypeScript (`.ts`, `.mts`, `.cts`), TSX (`.tsx`), JSX (`.jsx`), JavaScript modules (`.mjs`, `.cjs`), Makefile by name (`Makefile`, `makefile`, `GNUmakefile`), INI-style configuration (`.ini`, `.cfg`, `.editorconfig`, `.gitconfig`), and shell startup files by name (`.bashrc`, `.bash_profile`, `.zshrc`, `.zprofile`, `.profile`). Kotlin, Swift, Dart, Vue, Svelte, PowerShell, HCL/Terraform, Nix, Zig, GraphQL, Protocol Buffers, CMake and Elixir SHOULD also be highlighted. Grammars MUST ship with the application and work offline. Highlighting MUST NOT block typing or scrolling; after an edit, colors MUST update without blocking input and MAY lag briefly. A document above the highlighting size limit (256 KiB today) MAY be shown as plain text and MUST stay editable. Highlight colors MUST keep at least 4.5:1 contrast against the file view card, as the realized reading-surface contrast requires.

The highlighting size limit stays unchanged. CSS and SCSS documents below that limit MUST be colored, including real-world stylesheets such as framework stylesheets, minified single-line stylesheets, stylesheets with `@media`, `@import`, custom properties and nesting, and files with a byte-order mark or CRLF line endings; whatever currently leaves such documents uncolored is a defect this change fixes.

#### Scenario: CSS and SCSS are colored

- Given a CSS file and an SCSS file with selectors, properties, values, variables, nesting and comments, each below the highlighting size limit
- When each opens in the file view
- Then selectors, properties, values and comments use distinct highlight colors in both files, and the meta line names CSS and SCSS respectively

#### Scenario: Real-world stylesheets are colored

- Given a framework CSS file, a minified single-line CSS file, a CSS file with `@media`, `@import` and custom properties, an SCSS file with mixins and nesting, and a CSS file with a byte-order mark and CRLF line endings, each below the highlighting size limit
- When each opens in the file view
- Then each shows distinct highlight colors for its selectors, properties and values, none falls back to plain text, and the meta line names CSS or SCSS

#### Scenario: Sass is not highlighted as another language

- Given a `.sass` file
- When it opens in the file view
- Then it is highlighted with a Sass grammar and the meta line names Sass, not Haml

#### Scenario: Names without an extension

- Given files named `Dockerfile`, `Dockerfile.dev`, `Containerfile`, `Makefile`, `.zshrc` and `Cargo.lock`
- When each opens in the file view
- Then they are highlighted as Dockerfile, Dockerfile, Dockerfile, Makefile, shell and TOML respectively

#### Scenario: Required languages are highlighted

- Given files with the extensions `.less`, `.toml`, `.ts`, `.mts`, `.tsx`, `.jsx`, `.mjs`, `.cjs`, `.ini` and `.editorconfig`
- When each opens in the file view
- Then each is highlighted with its own grammar and the meta line names that language

#### Scenario: Unknown and oversized documents

- Given a file with an unknown extension and a 1 MiB JavaScript file
- When each opens in the file view
- Then the first shows plain text, the second MAY show plain text, and both are editable

#### Scenario: Highlighting follows edits without blocking

- Given a highlighted TypeScript document
- When the user types quickly, including opening a block comment
- Then every keystroke is shown without waiting for highlighting, and the colors update to reflect the edit shortly after

### Requirement: Image, SVG and font view

Made MUST show files with the extensions `png`, `jpg`, `jpeg`, `gif`, `ico`, `webp`, `bmp` and `svg`, matched case-insensitively, as images in the file view, and files with the extensions `ttf`, `otf`, `woff` and `woff2` as a font sample. An image MUST be shown at its natural size when it fits the pane and scaled down to fit otherwise, preserving its aspect ratio, centered on the opaque file view card. The meta line MUST show the format, the pixel dimensions and the file size. An animated GIF or WebP MUST show at least its first frame and MAY animate. An ICO that holds several images MUST show its largest. A font view MUST show the family and style names read from the font, sanitized and bounded, with the file name as fallback, and a sample rendered in that font at several sizes: the uppercase and lowercase Latin alphabet, the digits with common punctuation, and a pangram; characters the font lacks MAY show as missing-glyph marks. The font MUST be used only for that sample and MUST NOT be installed or registered with the operating system.

An SVG MUST open in the rendered view by default. The `Rendered`/`Source` toggle MUST switch to its source as a document under `File View and Editing`, editable and saved like any text file within the text size limit, and back; the rendered view MUST reflect the current source, including unsaved edits, and MUST show a render-error state, with the source still available, when that source does not parse. An SVG's unsaved state belongs to the document, not the view mode: while its source has unsaved edits, the unsaved indicator and Save, both the control and Cmd/Ctrl+S, MUST be available in both `Rendered` and `Source` modes, and every prompt of `Unsaved Edits Protection` MUST apply. A source that does not render MUST show a clear message in the rendered view while the source stays available. Rendering an SVG MUST NOT run scripts, follow links, fetch network resources or read any file other than the SVG itself; data embedded in the SVG MAY be used.

Image and font files MUST be accepted up to 16 MiB. A decoded image MUST be bounded to at most 16384 pixels per side and 128 MiB of decoded pixel data. A file or image beyond those bounds, or one that fails to decode because it is corrupt, truncated, an unsupported variant or not of the type its extension claims, MUST show a clear safe message with the file size, MUST NOT show raw bytes and MUST NOT crash or stall the app. Decoding MUST run off the UI thread. Raster image and font views are read-only, show no Save control, and refresh within 1 second when the file changes on disk.

#### Scenario: Each image format is shown

- Given valid `png`, `jpg`, `jpeg`, `gif`, `ico`, `webp`, `bmp` and `svg` files, including one with an uppercase extension
- When the user selects each
- Then each shows as an image with its format, pixel dimensions and file size in the meta line

#### Scenario: Large and small images

- Given a 6000×4000 photo and a 16×16 icon
- When the user selects each at 1280×800 and at 720×480
- Then the photo is scaled down to fit with its aspect ratio kept, and the icon is shown at its natural size, centered

#### Scenario: Animated and multi-image files

- Given an animated GIF, an animated WebP and an ICO holding 16×16, 32×32 and 256×256 images
- When the user selects each
- Then each animated file shows at least its first frame, and the ICO shows its 256×256 image

#### Scenario: Unsafe or broken images

- Given a truncated PNG, a file named `.jpg` containing text, a 20 MiB image file, and a small file whose header declares 100000×100000 pixels
- When the user selects each
- Then each shows a clear safe message with the file size, no raw bytes are shown, and the app stays responsive

#### Scenario: Font sample

- Given valid `ttf`, `otf`, `woff` and `woff2` fonts
- When the user selects each
- Then the view shows the font's family and style names and the alphabet, digit and pangram samples rendered in that font at several sizes, and the font is not installed or used elsewhere in the app

#### Scenario: Broken font

- Given a corrupt `ttf` file and a font whose family name holds control and bidirectional-formatting characters
- When the user selects each
- Then the corrupt font shows a clear safe message, and the other shows a sanitized name, with the app staying responsive

#### Scenario: SVG rendered and source views

- Given an SVG file
- When the user selects it, switches to `Source`, edits the fill color without saving, and switches to `Rendered`
- Then it first shows rendered, the source is editable with the unsaved-changes indicator, the rendered view shows the edited color, and the file on disk is unchanged until the user saves

#### Scenario: SVG unsaved edits in rendered mode

- Given an SVG whose source has unsaved edits and the user has switched to `Rendered`
- When the user looks at the file view, presses Cmd/Ctrl+S, or tries to close the file view before saving
- Then the unsaved indicator and the Save control are shown in `Rendered` mode, the rendered view shows the edited source, Cmd/Ctrl+S saves it, and closing first shows the unsaved-edits prompt

#### Scenario: SVG cannot reach outside itself

- Given an SVG containing a script, an external image link, an external stylesheet reference and a reference to another file in the root
- When the user views it rendered
- Then no script runs, no network request is made, no other file is read, and the rest of the image renders or a clear message is shown

#### Scenario: Invalid SVG

- Given a file named `.svg` whose markup is malformed
- When the user selects it
- Then the rendered view shows a clear message and the `Source` view shows its text

### Requirement: Explorer file operation presentation

The explorer file tree MUST offer New File, New Folder, Copy Path, Rename and Delete through a context menu opened by secondary click on a row or on the empty tree area, and by the keyboard context-menu key or Shift+F10 on the focused row. New File and New Folder MUST target the folder of the row: a folder row's own folder, a file or symlink row's folder, or the root from the empty tree area. Rename and Delete MUST NOT be offered for the root. Copy Path MUST copy the row's full path (the server's own path on an SSH workspace) and MUST stay available where the other items are unavailable. The menu MUST show one selected item, with the `BG_HOVER` fill and primary text and no outline; the pointer selects an item by moving over it and the arrow keys by stepping to it, whichever was used last, and Enter or Space MUST run the selected item. F2 on the focused row MUST start rename; Delete, and Cmd+Backspace on macOS, on the focused row MUST start delete. Creating and renaming MUST use an inline name field at the row's position that keeps the realized row geometry of `Explorer folder and row presentation` and the icon slot of `specs/explorer-file-icons.md`, and shows the icon resolved for the typed name. Rename MUST preselect the name without its last extension. Enter MUST confirm; Escape, or moving focus away without Enter, MUST cancel without writing. An invalid or taken name MUST show its reason inline next to the field and keep the field open.

Several rows MUST be selectable together: a click with Cmd (Ctrl on Windows and Linux) adds a row or takes it out, a click with Shift selects every row from where the range started, and Shift with Up, Down, Home, End, PageUp or PageDown extends the range; none of these opens or toggles a row. A plain click, a plain movement key, or another row becoming the tree's own selection MUST leave one row selected. Every selected row MUST show the `BG_SELECTED` fill. The context menu on one of several selected rows MUST offer only Delete, and Delete and a drag MUST act on all of them; on any other row they MUST act on that row alone. A folder stands for what it holds, so entries inside a selected folder are not acted on separately. Several deletes MUST be confirmed once, stating how many items and naming them up to a limit, and entries are then removed one after the other: the dialog MUST state permanence when any entry is not recoverable, MUST ask again about entries the trash turned out not to take, and a failure of one MUST NOT stop the others. Several moves MUST run one after the other, a drop refused for one entry MUST be refused for all, entries already in the destination MUST stay, and failures MUST be told in one notice.

Delete MUST ask for confirmation in a dialog naming the entry, stating the number of items in a folder when known, and stating when unsaved edits will be lost. The dialog MUST describe what will actually happen to the entry. Where the entry moves to the trash, on a local workspace with a usable trash, it MUST state that the entry moves to the Trash (the Recycle Bin on Windows) and offer Move to Trash and Cancel. Where the deletion is permanent and recoverable from git (`Explorer File Operations`), it MUST offer Delete and Cancel and MUST NOT mention the Trash or state that the deletion is permanent. Where the deletion is permanent and not recoverable from git, including when recoverability cannot be determined, it MUST state that the entry will be deleted permanently, on the server on an SSH workspace, and cannot be undone, MUST NOT mention the Trash, and offer Delete Permanently and Cancel. While the recoverability determination runs, the dialog MUST NOT offer a delete action. Escape MUST cancel in every variant.

Drag and drop MUST start when a file, folder or symlink row is dragged by the pointer beyond a small threshold. While dragging, Made MUST show the dragged entry's name near the pointer, MUST mark the valid drop target folder row, or the whole tree for the root, with the existing row fill treatment and without tinting icons, MUST show no target and a not-allowed cue over an invalid target, MUST auto-scroll when the pointer is held near the top or bottom edge, and MAY expand a collapsed folder the pointer rests on. Dropping on a file row MUST target that file's folder. Escape, or releasing outside the tree, MUST cancel with no change. Moving is pointer-only, like the explorer divider. An operation failure MUST appear as a non-blocking, dismissible notice inside the explorer card naming the entry and the reason in plain words. The git view and the Open workspace screen's folder tree MUST NOT offer these actions.

#### Scenario: Context menu by pointer and keyboard

- Given a focused file row, a folder row, and the empty tree area
- When the user opens the context menu by secondary click on each, and by Shift+F10 on the focused row
- Then New File, New Folder, Copy Path, Rename and Delete are offered for the rows, only New File and New Folder are offered for the empty area, and every item is keyboard operable with the selected item shown by its fill

#### Scenario: The last input selects the menu item

- Given the context menu open on a row
- When the user moves the pointer over Copy Path, then presses Down, then Enter with the pointer at rest
- Then exactly one item has the hover fill at each step, no item has an outline, and Rename starts

#### Scenario: Several rows are deleted and moved together

- Given three files selected together, and a folder that is not selected
- When the user drags one of the three onto the folder, and then presses Delete and confirms
- Then the three move into the folder and stay selected, one confirmation states 3 items and names them, and the three are removed

#### Scenario: Inline name field keeps row geometry

- Given an expanded folder at depth 2
- When the user starts New File in it and types `main.rs`
- Then a 24px inline row appears inside that folder with the text starting at that depth's offset, its icon slot shows the Rust file icon, Enter creates the file, and Escape instead removes the row with nothing written

#### Scenario: Rename preselects the base name

- Given a file `report.final.pdf`
- When the user presses F2 on its row
- Then the field shows `report.final.pdf` with `report.final` selected

#### Scenario: Inline validation

- Given the inline field for a new file in a folder containing `a.txt`
- When the user types `a.txt` and presses Enter, then types `x/y` and presses Enter
- Then each shows its reason inline, the field stays open, and nothing is written

#### Scenario: Delete confirmation

- Given a folder containing 12 items, one of them the open document with unsaved edits
- When the user presses Delete on the folder row
- Then a confirmation names the folder, says it moves to the Trash, states 12 items and that unsaved edits will be lost, offers Move to Trash and Cancel, and Escape cancels with nothing changed

#### Scenario: Permanent delete confirmation states permanence

- Given an untracked file on an SSH workspace, and the same file on a local workspace whose location has no usable trash
- When the user presses Delete on its row
- Then the confirmation names the file, says it will be deleted permanently, on the server on the SSH workspace, and cannot be undone, offers Delete Permanently and Cancel, and does not mention the Trash

#### Scenario: Recoverable delete confirmation is ordinary

- Given a tracked folder of 12 unmodified items, one of them the open document with unsaved edits, on an SSH workspace and on a local workspace whose location has no usable trash
- When the user presses Delete on the folder row
- Then no delete action is offered until the determination finishes, then the confirmation names the folder, states 12 items and that unsaved edits will be lost, offers Delete and Cancel, mentions neither the Trash nor that the deletion is permanent, and Escape cancels with nothing changed

#### Scenario: Drag feedback

- Given a file row being dragged
- When the pointer passes over a folder row, over the dragged entry's own row, and holds near the bottom edge of a long tree
- Then the folder row shows the row fill target with icons untinted, the own row shows no target and a not-allowed cue, and the tree scrolls

#### Scenario: Cancelled drag

- Given a folder row being dragged
- When the user presses Escape, and in a second drag releases outside the tree
- Then nothing moves and nothing is written

#### Scenario: Operation failure notice

- Given a folder without write permission
- When the user creates a file in it
- Then a dismissible notice inside the explorer card names the folder and says permission was denied, and the tree stays usable

#### Scenario: Actions absent from other surfaces

- Given the git view showing changes and the Open workspace screen's folder tree
- When the user opens a context menu or presses F2 or Delete on their rows
- Then no create, rename, delete or move action is offered

### Requirement: Git change diff view

Activating a file row in the git view, other than a row in "Merge Changes", MUST open that change's diff in the full-left surface in place of the terminal, with the explorer remaining visible on the git view, subject to `Unsaved Edits Protection` for an open document. Activating a directory row MUST NOT open a diff or a file view and MUST NOT replace the left surface. The diff MUST compare: for a row in "Staged Changes", the staged version against the last commit; for a row in "Changes", the working-tree file against the staged version; for a row in "Untracked", the whole file as added; for a deleted path, the whole previous file as removed; and for a renamed or copied path, the previous path's content against the new one, with both paths shown.

Activating a row in "Merge Changes" (a conflicted path) MUST open the working-tree file, with its conflict markers, in the editable file view of `File View and Editing` instead of a diff, with the explorer remaining on the git view, so the user can resolve the conflict and save; saving MUST NOT stage the file or mark the conflict resolved. A conflicted path whose working-tree file is missing, binary or above the size limit MUST show the file view's safe state.

The diff MUST default to a unified, line-by-line view and offer a two-state toggle labeled `Unified` and `Side by side`; the choice MUST be kept for every diff while the application runs and MUST NOT be restored after a restart. The unified view MUST show each hunk with its context lines, old and new line numbers, and a `+` or `-` marker on each added or removed line in addition to the `SUCCESS` and `ERROR` semantic colors, so a change never relies on color alone. The side-by-side view MUST show the previous version on the left and the new version on the right in aligned rows, with blank filler where one side has no line, each side's line numbers, and the same markers. Both views MUST scroll vertically and horizontally for long lines, and the two side-by-side columns MUST scroll vertically together. The header MUST show the file name with the full-path tooltip, the compared side (`Staged` or `Working tree`), the view toggle, Open file, Copy path and Close. Open file MUST open the current working-tree file in the file view and MUST be absent for a deleted file. Close MUST return to the same live terminal with its focus. The header MUST NOT show an age counter or a Terminal action.

The diff view MUST be read-only and MUST NOT offer stage, unstage, discard or revert of a file, hunk or line. A binary change MUST show `Binary file changed` without raw bytes; a diff larger than 2 MiB MUST show a clear size message; a change of the file mode only MUST state the old and new mode; a submodule change MUST show the previous and new commit ids; a failed diff read, including the fail-closed case of `Hardened read-only git reads`, MUST show `Diff unavailable` and MUST NOT block the file tree or the git view. When the status snapshot shows the file changed again, the diff MUST update or show that it is stale; when the change no longer exists, the diff MUST show `No changes`. A root change MUST clear the diff and reject stale results. Diff reads MUST run off the UI thread.

#### Scenario: Unified by default

- Given a modified unstaged file in "Changes"
- When the user activates its row
- Then the full-left surface shows a unified diff with hunks, context lines, old and new line numbers, `+` and `-` markers with semantic colors, the header shows the file name, `Working tree`, the toggle set to `Unified`, Open file, Copy path and Close, and the explorer still shows the git view

#### Scenario: Side-by-side toggle is kept

- Given an open unified diff
- When the user selects `Side by side`, scrolls, opens another changed file, and later restarts the application and opens a diff
- Then the previous and new versions show in aligned columns that scroll together, the second file also opens side by side, and after the restart the diff opens unified

#### Scenario: Partially staged file shows each side

- Given a file with one staged and one unstaged change, listed in "Staged Changes" and "Changes"
- When the user activates each row
- Then the staged row shows only the staged change against the last commit with the side `Staged`, and the other row shows only the unstaged change with the side `Working tree`

#### Scenario: Untracked, deleted and renamed files

- Given an untracked file, a deleted file and a staged rename
- When the user activates each row
- Then the untracked file shows every line added, the deleted file shows every line removed with no Open file action, and the rename shows both paths with the content difference between them

#### Scenario: Special changes

- Given a changed binary file, a change producing a diff over 2 MiB, a mode-only change, and a submodule whose recorded commit changed
- When the user activates each row
- Then they show `Binary file changed` with no raw bytes, a clear size message, the old and new mode, and the previous and new commit ids respectively

#### Scenario: Diff failure does not block

- Given a diff read that fails
- When the user activates the row
- Then the diff shows `Diff unavailable`, and the git view and the file tree stay usable

#### Scenario: Diff follows the change

- Given an open diff for an unstaged change
- When the file is edited again on disk, and later the change is reverted in the terminal
- Then the diff updates or shows that it is stale, and after the revert shows `No changes`

#### Scenario: Open file from the diff

- Given an open diff for a modified file
- When the user activates Open file
- Then the file opens in the editable file view and the explorer remains on the git view

#### Scenario: No staging from the diff

- Given an open diff in either view
- When the user inspects the diff view by pointer and keyboard
- Then no stage, unstage, discard or revert action exists for the file, a hunk or a line

#### Scenario: Conflicted file opens for resolution

- Given a conflicted text file listed in "Merge Changes"
- When the user activates its row, removes the conflict markers and saves
- Then the working-tree file opens in the editable file view showing its conflict markers, the save writes the edited text, the file is not staged by Made, and the explorer stays on the git view

#### Scenario: Directory rows open nothing

- Given the git view lists a directory
- When the user activates that directory
- Then no diff or file view opens and the left surface is unchanged

### Requirement: Branch switcher

While the git view is showing, the head line in the explorer header MUST be an activatable control whose accessible name is `Switch branch` and whose tooltip includes `Switch branch` alongside the existing commit-subject or linked-worktree hover text; it MUST be keyboard reachable with a visible focus ring and activated by click, Enter or Space. Activating it MUST open a branch list as a popup card anchored below the head line over the explorer, without replacing the left surface.

The list MUST show the repository's local branches, sorted by name, with the current branch first and marked by a check glyph and the tooltip `Current branch`, so it never relies on color alone; a detached HEAD marks no row as current. Below them, under the text label `Remote branches`, the list MUST show the remote-tracking branches the repository already knows, sorted by name and shown with their remote (for example `origin/feature`), excluding each remote's symbolic HEAD; opening the list MUST NOT fetch. The last row MUST be `Create new branch…` and MUST stay reachable when the list scrolls. Branch names MUST be shown sanitized, truncated with the full name in a tooltip, and never interpreted as commands or options. Up and Down MUST move between rows, Enter MUST activate the focused row, and Delete on a focused non-current local branch row MUST start its delete confirmation. The list MUST close on Escape, on a click outside it, when the git view is left, when another workspace is selected, and when the root stops being a git worktree.

Activating a non-current branch row MUST switch the working tree to that branch without force. On success the list MUST close, and the head line, git view, file tree, change dots and open views MUST update through their existing live updates. When git refuses, for example because local changes would be overwritten, the branch is checked out in another worktree, or a needed object is missing, the list MUST stay open and show git's refusal message inline, sanitized and bounded, and Made MUST NOT force, stash, discard, retry or otherwise work around the refusal. Activating the current branch row MUST close the list with no change.

Activating a remote-tracking row `{remote}/{name}` MUST act on the local branch `{name}`. When no local branch `{name}` exists, Made MUST create the local branch `{name}` at that remote-tracking branch's commit, set it to track `{remote}/{name}`, and switch to it, without force; if the switch is refused, the new local branch MUST NOT remain. When a local branch `{name}` exists and tracks `{remote}/{name}`, Made MUST switch to that local branch without moving it, or close the list with no change when it is already current. When a local branch `{name}` exists and does not track `{remote}/{name}`, Made MUST refuse with `A local branch named {name} already exists and does not track {remote}/{name}.` and change nothing. Remote-tracking rows MUST NOT show a trash button and MUST NOT be deleted.

Hovering a non-current local branch row, or focusing it by keyboard, MUST show a trash icon button at the row's right with the tooltip and accessible name `Delete branch {name}`; the current branch row MUST NOT show it. Activating the trash MUST replace it in that row with a check icon button (`Confirm delete`) and an x icon button (`Cancel`), and the row text with `Delete {name}?`. Cancel, Escape, or moving focus out of the row MUST restore the row with no change. Confirm MUST delete the branch only when git considers it fully merged, never forcing; on success the row MUST disappear, and when git refuses, for example because the branch is not fully merged or is checked out in another worktree, the row MUST show git's message and the branch MUST remain.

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

#### Scenario: Branch checked out in another worktree

- Given `feature/a` is checked out in a linked worktree
- When the user switches to it, and separately confirms deleting it
- Then each is refused with git's message inline and nothing changes

#### Scenario: Delete with inline confirmation

- Given the list is open and `fix-b` is fully merged
- When the user hovers `fix-b`, activates its trash, activates Cancel, activates the trash again, and activates Confirm
- Then the trash appears only on hover or focus, the row then shows `Delete fix-b?` with check and x buttons, Cancel restores the row, and Confirm deletes the branch and removes its row

#### Scenario: Unmerged branch is not deleted

- Given `feature/a` has commits not merged
- When the user confirms deleting it
- Then git's not-fully-merged message shows in the row, the branch remains, and no forced deletion is offered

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
- Then local rows `main` and `fix-b` come first, the `Remote branches` label is followed by `origin/feature`, `origin/main` and `upstream/feature` with no `origin/HEAD` row, no remote row shows a trash button, and no fetch happens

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

### Requirement: Source control writes limited to branches

The only git writes Made MUST offer or perform are the branch switch, branch create (including setting the upstream of a local branch created from a remote-tracking branch) and safe branch delete of `Branch switcher`, each started by an explicit user action in the branch list and hardened as `Hardened git branch writes` requires. Made MUST NOT offer or perform stage, unstage, discard, revert, commit, amend, stash, reset, merge, rebase, cherry-pick, tag, fetch, pull, push, a forced switch, a forced branch deletion, a branch rename, or any worktree change, and MUST NOT show a commit box. The diff view is read-only, and saves and explorer file operations MUST NOT invoke git, except the read-only recoverability determination of a permanent deletion under `Explorer File Operations`. The explorer header MUST NOT add Wider, Narrower, Reload, Hide, or any other text action button, and the git view MUST NOT add a routine manual refresh control. The existing bans on those controls remain in force.

#### Scenario: No other git write is offered

- Given the git view showing changed files, an open diff and an open branch list
- When the user inspects the explorer header, the git view, the diff view and the branch list
- Then only switch, create (including from a remote-tracking branch) and safe delete of local branches are offered, and no stage, unstage, discard, commit, stash, reset, merge, fetch, pull, push, forced or worktree action and no commit box exists

#### Scenario: Banned explorer actions stay absent

- Given the git view is showing
- When the user inspects or navigates the explorer header
- Then Wider, Narrower, Reload, and Hide are absent, and no routine manual refresh control is offered

### Requirement: Hardened git branch writes

Every git write Made runs for the branch switcher, locally or through the remote helper, MUST use the configuration overrides and the child-environment rules of `Hardened read-only git reads`, with fsmonitor disabled, signature display disabled, every transport protocol disallowed, lazy fetching disabled and none of the listed `GIT_*` variables inherited, except that it MUST take git's normal locks. It MUST NOT run repository hooks: hooks MUST be disabled for the invocation, so `post-checkout`, `reference-transaction` and every other hook in the repository's hooks directory or a configured hooks path never runs. Hooks the user relies on, such as a git-lfs or husky `post-checkout` hook, therefore do not run for branch operations started from Made; the user runs such operations in the terminal when those hooks are needed. Hooks defined in git configuration (`hook.<name>.command`, git 2.54 and later) MUST be disabled for every write exactly like hooks in the hooks directory; when Made cannot determine the configured hooks or cannot disable them, the write MUST be refused with a reason and nothing MUST be written. It MUST disable submodule recursion, so no submodule is fetched, updated or checked out, and it MUST NOT prompt for credentials or open an editor. Before a branch switch, Made MUST read the scope of every `filter.<driver>.*` key as it does before a status read. A driver whose keys come only from the global or system scope MUST run normally (for example git-lfs). When any driver has a key from a repository-controlled scope, when the installed git cannot report scopes and any filter driver is configured, or when the scope read fails or is malformed, the switch MUST NOT run and MUST be refused with a message saying that the repository defines its own file filters and that the switch can be made in the terminal; neutralizing such a driver during a switch is not allowed, because it would write unfiltered content into the working tree. Creating a branch at the current commit and switching to it changes no files, and deleting a branch checks out nothing, so neither MUST be refused for filter drivers; creating a local branch from a remote-tracking branch includes a switch and MUST be refused by the same rule, before any branch is created. A switch that needs missing objects of a partial clone MUST fail without network access and surface git's message. Branch names MUST be passed so that git cannot read them as options and MUST NOT be evaluated by a shell. Writes MUST run off the UI thread, MUST keep their output bounded, and MUST carry the root generation and, for SSH, the connection epoch; a result for a previous root or connection MUST NOT be applied, and a write that already started is not rolled back. A started write MUST NOT be killed at a time limit, because that could leave a stale `.git/index.lock` or a half-checked-out working tree: after a reasonable time Made MUST show the operation as still running, no other branch write MUST start meanwhile, and when git finishes its result, success or git's message, MUST be shown and the branch list re-read. A local write still running when the app quits MAY be abandoned only by stopping git and all of its child processes, and Made then reports nothing further. For an SSH workspace, quitting or detaching the client MUST leave the server-side write running under the SSH-07 lease, and its outcome MUST be reflected by the branch list at the next attach. A remote write whose connection drops keeps the unknown-outcome rule of SSH-04.

The hardened git runner MUST NOT use a bare repository for any read or write, locally or through the remote helper, whatever the version of git. Before git starts Made MUST look for the repository where git does: from the folder upwards, within one filesystem where git tells them apart, at each folder a `.git` first and then the folder itself. When that finds a folder that is or looks like a git directory itself, and that is neither the `.git` of a working tree nor what git keeps in one for a linked worktree or a submodule, a read MUST be unavailable and a write MUST be refused with a reason that names the folder, with git not started. A folder that does not name a branch or commit the way a git directory does stays part of the working tree around it.

#### Scenario: Repository hooks never run

- Given a repository whose hooks directory and a locally configured hooks path both contain `post-checkout`, `reference-transaction` and `pre-commit` hooks that write a marker file, and Made started with `GIT_DIR` and `GIT_CONFIG_GLOBAL` set in its environment
- When the user switches, creates and deletes branches from the branch list, locally and on an SSH host
- Then no hook runs and no marker is written, no inherited `GIT_*` variable reaches git, and each operation still completes or is refused by git

#### Scenario: Config-defined hooks never run

- Given a repository whose configuration defines `hook.post-checkout.command` and `hook.reference-transaction.command` that write a marker file, with a git that supports configured hooks, and a second case where Made cannot determine or disable the configured hooks
- When the user switches, creates and deletes branches from the branch list, locally and on an SSH host
- Then in the first case no configured hook runs and no marker is written and each operation completes or is refused by git, and in the second case each write is refused with a reason and nothing is written

#### Scenario: Repository-defined filters refuse the switch

- Given a repository with a local-scope filter driver whose `smudge` command writes a marker file
- When the user switches branch, chooses a remote-tracking branch with no local counterpart, then creates a branch with `Create new branch…` and deletes a merged branch
- Then the switch and the remote-tracking choice are refused with the file-filters message, no local branch is created for the remote-tracking choice, no marker is written and the working tree is unchanged, and create and delete succeed

#### Scenario: Global LFS switch works

- Given git-lfs configured only in the global scope and a branch with LFS-tracked files
- When the user switches to that branch
- Then the switch succeeds and LFS-tracked files hold their real content

#### Scenario: Old git and unreadable scopes

- Given git older than 2.26 with a global git-lfs filter configured, then the same git with no filter configured, then a git whose scope read fails
- When the user switches branch in each
- Then the first and third are refused with the file-filters message and nothing changes, and the second switches normally

#### Scenario: Partial clone and submodules

- Given a partial clone whose target branch needs missing objects, and a repository with `submodule.recurse` enabled and a submodule whose recorded commit differs between branches
- When the user switches branch in each
- Then the first fails with git's message and no network transport is attempted, and the second switches without fetching, updating or checking out the submodule

#### Scenario: Embedded bare repository is not used

- Given a working tree that holds a bare repository, one whose `.git` is empty or is no repository, one whose objects are elsewhere and one in a worktree inside another `.git`, a folder inside a bare repository, a folder that only looks like one, a linked worktree inside a bare repository, and a git that knows `safe.bareRepository` and one that does not
- When Made reads the branches of each and the user creates and switches branches there
- Then the bare repositories and what lies in them show no branches and take no write with either git, the folder that only looks like one shows the branches of the working tree around it, and the linked worktree works

#### Scenario: Stale write results

- Given a branch switch in flight
- When the explorer root changes, or the SSH connection is lost and reconnects, before it completes
- Then its result is not applied to the new root or connection, and the head line shows the state read afterwards

### Requirement: Remote Git parity (SSH-04)

Git metadata/status, change diffs and the branch list MUST be observed on the remote authority, off the UI thread, for the selected remote root only. The existing Explorer/Source Control view switching, `REPOS` head, branch/detached-id/subject, linked-worktree name/icon, grouped Merge/Staged/Changes/Untracked sections, counts, status dots/ring colors, the change diff view and the branch switcher MUST apply to remote workspaces. Root-relative filtering, ignored-path omission, partially staged/conflict handling and stale-generation rejection MUST remain. Only a closed Git operation surface is permitted: the hardened reads of `Hardened read-only git reads`, including change diffs and the branch list, and the branch switch, branch create and safe branch delete of `Source control writes limited to branches`, each executed on the remote authority and hardened as `Hardened git branch writes` requires. Commit, stage, unstage, discard, reset, merge, rebase, fetch, pull, push, a forced switch, a forced branch deletion, worktree creation/removal and arbitrary Git argument execution MUST NOT be added. A remote branch operation whose connection is lost before its result arrives MUST be reported as having an unknown outcome until git state is read again after reconnect, and MUST NOT be retried automatically. A remote branch write that outlasts the client's RPC bound while the connection is alive MUST be shown as still running, never as failed or of unknown outcome, and its result MUST be delivered when git finishes. When the server's companion helper does not support change diffs or branch operations because the user declined its approved update under SSH-06, those actions MUST be unavailable with a program-neutral reason while the existing remote git view keeps working. Missing Git/non-repository roots MUST degrade as locally, without preventing file browsing or terminal use.

#### Scenario: Remote repository and worktree presentation

- Given a remote repository fixture with staged/unstaged/untracked/conflicted/ignored paths, changes outside the selected subdirectory, a linked worktree and a detached HEAD variant
- When the user switches between remote tree and Source Control, inspects the head/subject and opens eligible rows
- Then existing local sections/counts/icons/status and diff semantics apply using remote metadata, outside-root and ignored paths are not exposed, no host repository is used, and no remote git write happens unless the user starts one from the branch list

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

- Given a server whose companion helper predates change diffs and branch operations because the user declined its update
- When the user opens the git view and activates a row and the head line
- Then the existing git view works, and the diff and branch list say they need the updated server helper in program-neutral words

## MODIFIED Requirements

### Requirement: Minimal Workspace Layout

Made MUST present a terminal-first workspace in one native window: workspace tabs above the content area, a selected left surface that is either the terminal or the full-left preview (a file view with editing, or a change diff), and a full-height explorer in the right column. Persistent header icon actions MUST be icon-only buttons with tooltips and accessible labels: Open workspace (`+`), Explorer toggle, and the optional Sessions action when shown, joined on Windows and Linux by the three caption buttons of `Windows and Linux Window Controls`, which are icon-only with tooltips and accessible names as well; Made MUST NOT show a `Servidores SSH` header action, because SSH host management lives in the Open workspace screen under SSH-01. The Open workspace action MUST live in the workspace tab strip immediately after the last visible tab and before the overflow trigger, use an app-drawn `+` glyph, reserve its width in the tab-fitting budget, and remain reachable with the overflow trigger when tabs overflow. The app-drawn `+` MUST retain its tab-strip placement, MUST use the tooltip and accessible name `Open workspace`, and activating it MUST open the Open workspace screen directly with no menu, whether or not any integrated TUI is detected or any SSH server is saved; local and remote choices are offered by that screen (`Open Workspace Screen`). Existing confirmation semantics remain unchanged for local launches. The remaining right icon group MUST order Sessions (when shown), Explorer left-to-right, keeping Explorer rightmost among the header icon actions; on Windows and Linux the three caption buttons follow it after a 12px (8px compact) gap. The top header MUST NOT show text labels for those icon actions; the Made identity and workspace-tab labels remain text, and workspace tabs MUST retain a close affordance. The header controls MUST float directly over the window clear/native backdrop and, except the Windows and Linux caption buttons of `Windows and Linux Window Controls`, which span the whole band height, MUST share one vertical center and square hit targets, with vertically centered glyphs and the last icon’s glyph centered in its target. Workspace tabs MUST start at the window gutter/card left edge, except on macOS outside native fullscreen, where they start after the traffic-light clearance of `macOS Traffic Lights`. The header control row MUST span the window gutter to `width - gutter` with no extra horizontal padding (the Windows and Linux caption buttons excepted), so on macOS the last right-side icon’s 26/24 target, selected/hover fill, and focus ring end at the explorer/terminal card right edge with no gutter overhang; on Windows and Linux that icon ends 12px (8px compact) before Minimize and the caption buttons end the row flush to the window's top-right corner. The 14px glyph MUST remain centered inside its target with normal optical padding on both sides, so its visible edge is inset from the card border. The wordmark MUST sit to the right of the tab strip immediately before the right icon group. The tab-fitting budget MUST reserve a 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark; with few tabs the visible flexible space between the last visible control and the wordmark is larger because the boundary is reserved, not measured from the last control. The wordmark-to-first-right-icon gap MUST be exactly 24px wide / 18px compact. The whole right cluster (including the caption buttons on Windows and Linux) MUST be reserved so tabs, `+`, and overflow never overlap it, and the wordmark MUST NOT paint a tab fill, hover fill, or selection treatment. The MADE wordmark MUST be the persistent About trigger. While a workspace is active, activating the wordmark by pointer or keyboard MUST open and close the About card; when no workspace is active, activation MUST NOT open or toggle the About card. The wordmark MUST keep its two-tone MADE brand identity, MUST show a pointer cursor over its target, MUST expose the tooltip and accessibility name `About`, or `About, update ready` while the update indicator is shown, MUST provide a target of at least 24×24, MUST show a visible keyboard focus ring, and MUST activate on Enter or Space. While an installed build has a verified update ready to install (REL-07), the wordmark MUST show one discreet app-drawn accent dot as its update indicator; the indicator MUST NOT add a text label, banner, pill, tab fill, hover fill or selection treatment, MUST NOT change the wordmark target, the documented gaps or the reserved right-cluster width, and MUST be absent in every other state. The indicator appears only on the header wordmark while a workspace is active; the picker wordmark (the brand-only MADE wordmark on the folder picker shown when no workspace is active) never shows it, and a ready update is indicated again once a workspace becomes active. The top workspace strip and workspace tabs MUST both be 26/24 high while session-map metrics remain unchanged. Header icon actions, optional session tabs, explorer rows and picker rows share one interaction system: hover uses a `BG_HOVER` filled rounded rect with radius 6 and no border; selection uses a `BG_SELECTED` filled rounded rect with no border or accent bar; inactive icons use reduced opacity that returns to full on hover or selection; the member icons of a group tab are the exception: their hover paints a rounded fill clear of every tab fill and never changes the icon's color or opacity (`Workspace Tab Groups`). The wordmark trigger is the deliberate exception: it paints no hover or selection fill and conveys focus with its focus ring. Workspace tabs use the dedicated selected/hover/idle-fill treatment and the OpenCode icon and session status dots defined by the Brand and Workspace Tabs requirement. Expanded explorer folders MUST be marked by a small app-drawn disclosure triangle and a brighter label only, with no border, accent side bar or extra expansion fill. Explorer rows MUST use 24px height, a 4px horizontal inset, 6px radius, a 16px icon slot inset 4px within the painted row fill (slot starts 8px from the row's left edge) and text starting 28px from the row's left edge, with depth adding 14px; files keep a quiet app-drawn bullet. Text and disclosure/bullet markers MUST be vertically centered on one optical center in the row. Selection and focus in the tree MUST be conveyed by the inset `BG_SELECTED` fill and `TEXT_PRIMARY` label only, with no focus outline around the row or the tree container. When the tree container receives keyboard focus with no row selected, the first visible row MUST become selected with that same fill and primary text, without opening a preview or changing pointer row activation. Every scroll area (explorer tree, picker list, preview, About) and the terminal scrollback bar MUST use hover-only floating overlay bars: no track or thumb at rest, a thumb-only fade over about 120–160 ms when the area is hovered, expansion on bar hover/drag with a faint track only then, fade-out on leave, zero allocated width and no layout shift, and no always-on track. Routine integration, shell-running, watcher, version, branch, revision and performance statuses MUST NOT consume persistent banners, pills, path/status rows or empty session strips; technical details belong in the About card's on-demand diagnostics detail. Update checking, downloading and check failures are routine statuses under this rule; the only persistent update cue is the wordmark update indicator, and update detail belongs in the About Updates section. Real shell/input, file/root and explicitly requested action errors MUST remain contextual and non-blocking. The explorer MUST occupy the full right content column with no preview below it, MUST be hideable/restorable through the header Explorer toggle, and MUST have a resizable width constrained to leave a usable left pane. Explorer width MUST be adjusted only by pointer-dragging its divider; the explorer header MUST NOT contain Wider, Narrower, Reload or Hide text actions and MUST NOT offer a routine manual refresh control. The left surface and the explorer card MUST be separated by a 4px pane gap in both layouts. At rest the divider MUST NOT paint a persistent line or grip; hover or drag MAY fade in only a small filled, fully rounded 2×32 capsule centered in that gap, using muted `BORDER_CONTROL` (and `ACCENT` at restrained opacity while dragging), with no full-height line and no boxed grip, while retaining a comfortable pointer hit area, with a fade-out on leave. Hiding it MUST give the left surface the reclaimed width without killing the shell, resetting the root or losing tree/preview state; restoring MUST reconcile changes that occurred while hidden. Width and visibility need only be retained for that live workspace, not across app restart. Keyboard reachability, accessible names, visible focus, target sizing and the pointer-only divider exception are owned by the Keyboard Focus and Accessibility requirement; the wordmark trigger behavior is owned here; essential controls MUST NOT clip or introduce noisy default technical chrome.

#### Scenario: Quiet shell workspace

- Given a newly opened folder and no running OpenCode
- When the default workspace is displayed
- Then a usable terminal and full-height right explorer appear without an empty preview, empty session strip, degraded/waiting banner, technical status bar or routine status pills; the header controls float over the clear/native backdrop without a persistent band and show only icon-only Open workspace (`+`) and Explorer actions, plus on Windows and Linux the three caption buttons, with accessible labels and no `Servidores SSH` action, no Diagnostics icon, and the MADE wordmark as the About trigger; and the explorer header shows no text action buttons

#### Scenario: Icon-only header controls

- Given a live workspace at 1280×800 or 720×480
- When the user inspects or keyboard-navigates the top header
- Then Open workspace (`+`), Explorer toggle and the visible optional Sessions action, with the Windows and Linux caption buttons, are icon-only with matching tooltips and accessible labels; the MADE brand text remains as the About trigger with the matching tooltip and accessibility name `About`; no persistent action text labels are rendered; workspace tabs retain their close affordance; and every one of these actions is reachable and visibly focused by keyboard

#### Scenario: Header placement and order

- Given a live workspace at 1280×800 or 720×480, with tabs that fit and a case that overflows
- When the header lays out
- Then workspace tabs start at the window gutter/card left edge (after the traffic-light clearance on macOS outside native fullscreen), the last right-side icon’s 26/24 target, selected/hover fill, and focus ring end at the card right edge (`width - gutter`) with no gutter overhang on macOS (on Windows and Linux that icon ends 12px, 8px compact, before the caption buttons, which are flush to the window's top-right corner) and the 14px glyph centered inside the target with normal optical padding, the header row (caption buttons excepted) has no extra horizontal padding, the top strip and tabs are 26/24 high with the card top at 38/34 and the strip vertically centered in that header band with 6/5 above and below it, the tab-fitting budget reserves the documented 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark (the visible space after the last visible control may be larger), the wordmark-to-first-icon gap is exactly 24px wide / 18px compact, the whole right cluster is reserved so tabs/plus/overflow never overlap it, the app-drawn `+` Open workspace action follows the last visible tab and precedes the overflow trigger, the overflow trigger and `+` both remain reachable, the right icon group orders Sessions (when available), Explorer with Explorer rightmost among the header icon actions and, on Windows and Linux, ending 12px (8px compact) before the caption buttons, and no `Servidores SSH` action and no Diagnostics icon while retaining tooltips, accessible names, minimum targets, and keyboard focus, and the MADE wordmark stays immediately before that group with a target of at least 24×24 and the `About` tooltip and accessibility name

#### Scenario: Wordmark About trigger

- Given a live workspace at 1280×800 or 720×480, then the shell with no active workspace
- When the user activates the MADE wordmark by pointer, then by keyboard focus plus Enter, then by keyboard focus plus Space, then without an active workspace
- Then each activation while a workspace is active opens and closes the About card between closed and open, and activation without an active workspace does not open or close the card

#### Scenario: Unified hover and selection states

- Given header icon actions, the MADE wordmark About trigger, optional session tabs, workspace tabs, explorer rows, and picker rows
- When each is hovered, selected, focused, or at rest
- Then header icons, session tabs, explorer rows, and picker rows paint their documented borderless radius-6 `BG_HOVER` hover and `BG_SELECTED` selection fills; the MADE wordmark paints no `BG_HOVER`, `BG_SELECTED`, `BG_TAB_HOVER`, or `BG_TAB_SELECTED` fill and conveys keyboard focus with its visible focus ring; workspace tabs use the translucent idle fill and opaque `BG_TAB_HOVER` hover fill with no stroke, and the opaque `BG_TAB_SELECTED` fill with the faint 1px inside stroke; selected icon toggles paint no border or accent bar; tree and picker selection paint no focus outline; inactive tabs/icons use the reduced-opacity treatment; and focus rings, tooltips, accessible names, and minimum targets remain intact on every control except the deliberate tree/picker row exception

#### Scenario: Explorer folder and row presentation

- Given expanded and collapsed folders, files, hover, selection, and keyboard focus in the explorer tree
- When the tree renders
- Then expanded folders use a brighter label, rows use 24px height, a 4px horizontal inset, 6px radius, a 16px icon slot inset 4px within the painted row fill (slot starts 8px from the row's left edge) and text 28px from the row's left edge with 14px per depth, explorer entry icons are owned by the realized `specs/explorer-file-icons.md` specification, which is authoritative for their resolution and rendering, and replace the former app-drawn file bullet and folder disclosure triangle in that 16px slot, entry icons and labels share one vertical optical center, selection/focus uses only the inset `BG_SELECTED` fill plus `TEXT_PRIMARY` text, keyboard focus with no selection selects the first visible row without opening a preview, and no border, focus outline, accent side bar or extra expansion fill is painted

#### Scenario: Hover-only fading scrollbars

- Given overflowing explorer, picker, preview, diagnostics and terminal scroll content
- When the area is at rest, hovered, or its bar is hovered or dragged
- Then no track or thumb is painted at rest, the floating overlay bar fades in over about 120–160 ms as a thumb when the area is hovered, expands and strengthens on bar hover/drag with a faint track only then, fades out on leave, allocates zero width, and never shifts layout

#### Scenario: Explorer hide and restore

- Given an expanded tree and a running shell, with or without an open preview
- When the user activates the header Explorer toggle to hide, files change on disk, and the user activates it again to restore
- Then the left surface reclaims/releases its width, shell and preview state survive, the restored tree reflects current files while preserving valid expansion/selection, and the toggle remains reachable and focused by keyboard

#### Scenario: Explorer resize and compact layout

- Given either a 1280×800 or 720×480 window
- When the user pointer-drags the explorer divider or navigates the rest of the layout by keyboard
- Then its full-height width changes within usable bounds, the divider is invisible at rest and fades in a small capsule on hover or drag, the active left surface reflows without terminal corruption, no Wider/Narrower/Reload/Hide text action is present, essential controls have visible focus and do not clip, and the pointer-only divider is not a keyboard stop

#### Scenario: Explorer header action removal

- Given a visible explorer header
- When the user inspects or navigates it by pointer or keyboard
- Then no Wider, Narrower, Reload or Hide text action is present, and no routine manual refresh control is offered for normal live updates

#### Scenario: Hover-only explorer divider

- Given a visible explorer at rest
- When the divider is not hovered or dragged
- Then no vertical divider line or grip is painted; when hovered or dragged, a small capsule fades in within the 4px pane gap while the pointer hit area remains usable, and a mere hover does not change the stored per-workspace width

#### Scenario: Explorer splitter fade

- Given a visible explorer splitter with its 6px pointer hit area centered on the 4px pane gap
- When the pointer hovers, starts dragging, releases, or leaves
- Then the splitter paints nothing at rest, fades in over about 140 ms to a discreet filled, fully rounded 2×32 capsule inside the pane gap, touching neither card, using muted `BORDER_CONTROL` at partial opacity on hover, uses the green `ACCENT` at a restrained opacity while dragging, fades out on leave, keeps the resize cursor and “Drag to resize explorer” tooltip, remains pointer-only (not a keyboard stop), and never paints a bright permanent line

#### Scenario: No manual refresh control

- Given a visible explorer while files change on disk
- When the user looks for refresh actions
- Then no routine manual Reload control exists and creates, deletes and renames still appear automatically through the watcher

#### Scenario: Quiet integration chrome

- Given OpenCode is absent, inactive, disconnected, degraded, or has exited normally
- When the workspace chrome is inspected
- Then no routine degraded/waiting/unsupported banner or status pill is shown, and integration detail remains available only through the About card's on-demand diagnostics detail

#### Scenario: Open workspace replaces the plus menu and SSH header action

- Given a shell-only workspace and then a workspace with Sessions available at both responsive sizes, with tab overflow, no local OpenCode installed and saved SSH servers
- When the header is inspected and `+` is activated by pointer and keyboard
- Then no `Servidores SSH` header action is present, Explorer stays rightmost among the header icon actions, `+` keeps its tab-strip placement with the tooltip and accessible name `Open workspace` and opens the Open workspace screen directly with no menu, local and SSH choices are reachable from that screen, the right cluster is reserved in the fitting budget, and no routine technical banner or empty session strip is added

#### Scenario: Update-ready indicator

- Given an installed build at 1280×800 and 720×480, first with no update ready, then while an update is checking or downloading, then with a verified update ready, with tabs that fit and a case that overflows
- When the header lays out and the user hovers and keyboard-focuses the MADE wordmark
- Then no indicator is shown until the update is ready; once ready, one discreet accent dot appears on the wordmark with no text label, banner, pill or fill, the wordmark target, gaps, reserved right-cluster width and tab fitting are unchanged, and the tooltip and accessibility name read `About, update ready`; with no active workspace the picker wordmark shows no indicator, and reopening a workspace shows it again; a non-installed build never shows the indicator

### Requirement: Full-Left Preview Presentation

Made MUST present an opened file as a file view, and an activated git change as a diff, occupying the entire left content pane in place of the terminal visually, never underneath the explorer or in a split with the terminal. No preview pane or placeholder MUST occupy space before a file is opened. The file view MUST include a compact header with filename, full-path tooltip, Refresh and Close; the path is copied from the explorer's context menu (`Explorer file operation presentation`). For an editable document the header MUST also show a Save control, enabled only while the document has unsaved edits, and an unsaved-changes indicator next to the filename: a dot shape whose tooltip and accessible name are `Unsaved changes`, so the state never relies on color alone; the indicator MUST disappear when the document is saved or its edits are discarded. A document that opens read-only MUST show the understated read-only label and no Save control. An SVG MUST also show the `Rendered`/`Source` toggle. Raster image and font views MUST NOT show a Save control. At 720×480, Save, Refresh and Close MUST stay visible in the header. The header MUST NOT show an age or freshness counter (such as `updated 5s ago`) and MUST NOT offer a separate Terminal or return-to-terminal action; closing the preview, by its Close control or the existing close keyboard shortcut, MUST return to and restore the same live terminal and its focus, and MUST clear the preview, subject to `Unsaved Edits Protection`. The terminal surface MUST NOT offer a `File` control or any other control that re-shows a previously loaded preview; reopening a preview is done by selecting the file in the Explorer again. Document content MUST use the documented gutter, code typography and horizontal scrolling, with a visible text cursor and selection while the editor has focus, and the documented safe loading/binary/size/encoding/unavailable states. Tab in the editor MUST insert a tab character. Escape in the editor MUST NOT close the preview; it MUST move keyboard focus from the text to the file view card, from which Tab reaches the header actions. The disk-change, save-conflict and file-no-longer-exists states of `Unsaved Edits Protection` MUST appear as a notice band inside the file view card below the header, with their actions, and MUST NOT cover other workspaces. The unsaved-changes prompt MUST be a dialog owned by the workspace with Save, Don't Save and Cancel, keyboard operable, with Escape choosing Cancel. Syntax highlighting is defined by `Syntax highlighting coverage`, media views by `Image, SVG and font view`, and the diff by `Git change diff view`. Editing safety, process continuity, input isolation, refresh, and root clearing are owned by the core spec.

#### Scenario: Text file opens editable

- Given a writable text file inside the active root
- When the user selects it in the explorer
- Then Made shows its content as an editable document across the entire left content pane, the full-height right explorer remains intact, the header shows a disabled Save control and no read-only label, and no unsaved-changes indicator is shown

#### Scenario: Unsaved-changes indicator

- Given an editable document
- When the user types a character, then saves, then types again and chooses Don't Save on Close
- Then the dot indicator with the name `Unsaved changes` and an enabled Save control appear after the first edit, both clear after the save, and the indicator is gone after the discard

#### Scenario: Read-only document presentation

- Given a text file the user cannot write
- When it opens
- Then the header shows the read-only label and no Save control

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
- Then the header shows the filename with its full-path tooltip, Save (disabled while clean), Refresh and Close only; no `updated … ago` or other age counter appears at any time; no Terminal or return-to-terminal action exists; Close returns to the same live terminal with terminal focus and clears the preview; the terminal shows no `File` control to re-show it; and selecting the file in the Explorer again reopens the preview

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

### Requirement: Git-view row icon and status dot

Each git-view row MUST show the same file or folder icon used in the file tree, immediately before the path. It MUST NOT show a status letter. It MUST show one right-side status dot. A staged add and an untracked path MUST use New in `SUCCESS`. A modified path, including a type change, MUST use Modified in `WARNING`. A deleted path MUST use Deleted in `ERROR`. A conflicted path MUST use Conflict in `ERROR`. A renamed path, including a copied path, MUST use Renamed in `INFO`. A copied path MUST NOT use Conflict. The section title already separates a staged add from an untracked path. The dot tooltip MUST name that kind with "New", "Modified", "Deleted", "Renamed", or "Conflict", and that tooltip MUST be the non-color cue. The tooltip MUST be anchored at the dot, not at the far side of the row. Activating a file row MUST open that change's diff, or for a row in "Merge Changes" the working-tree file in the file view, as `Git change diff view` defines. Activating a directory row MUST NOT open a diff or a file view.

#### Scenario: Git-view row shows an icon and a status dot

- Given a git-view file whose kind is Modified, and a git-view directory
- When the rows are shown and the file's status dot is hovered
- Then each row shows the same file or folder icon used in the file tree immediately before the path, shows no status letter, and shows one right-side dot; the file dot is `WARNING` and its tooltip, anchored at the dot, says "Modified"; activating the file opens its diff and activating the directory opens nothing

#### Scenario: Kind tooltip replaces the painted letter

- Given an untracked path, a staged add, a type change, a deleted path, a conflicted path, and a copied path
- When the git view shows them
- Then the untracked path and the staged add use a New dot, the type change uses Modified, the deleted path uses Deleted, the conflicted path uses Conflict, and the copied path uses Renamed, not Conflict; none of the rows shows a status letter

#### Scenario: Status-dot tooltip is anchored at the dot

- Given a file-tree row and a git-view row that each show a status dot
- When each dot is hovered
- Then each tooltip is anchored at that dot, not at the far side of the row

### Requirement: Hardened read-only git reads

Every read-only git invocation Made runs, locally or through the remote helper, for the explorer git view, file-tree change dots, the git-view head label, the change diff view, the branch list, worktree metadata, the Open workspace screen and the recoverability determination of a permanent delete under `Explorer File Operations`, MUST be hardened as follows. It MUST pass `-c core.fsmonitor=false`, `-c log.showSignature=false`, `-c protocol.allow=never` and `-c protocol.<name>.allow=never` for each of `file`, `git`, `ssh`, `http`, `https`, `ftp`, `ftps`, `ext` and `fd`. Its child environment MUST set `GIT_NO_LAZY_FETCH=1` and `GIT_OPTIONAL_LOCKS=0`, and MUST NOT inherit `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_OBJECT_DIRECTORY`, `GIT_ALTERNATE_OBJECT_DIRECTORIES`, `GIT_COMMON_DIR`, `GIT_NAMESPACE`, any `GIT_CONFIG*` variable (so a user-set `GIT_CONFIG_GLOBAL` is not honored by these reads), `GIT_EXTERNAL_DIFF`, `GIT_DIFF_OPTS`, `GIT_EXEC_PATH` or `GIT_ATTR_SOURCE`. Status MUST be read with `--ignore-submodules=dirty`. A diff read MUST NOT run an external diff program or a textconv conversion, whether configured by the repository, the user or the environment, and its output MUST be bounded to 2 MiB.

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

### Requirement: Security and Local-Only Integration

For local workspaces, Made MUST accept integration connections only over the loopback interface, on a randomly assigned port, authenticated by a per-workspace-instance secret. Credentials and routing MUST isolate workspace tabs: a valid client for one tab MUST NOT mutate, focus, replace the connection of, or disclose state from another tab. Made MUST reject unauthenticated or unauthorized clients before disclosing state. Made MUST NOT persistently modify user shell or OpenCode configuration files. Made MUST load integration code from an app-owned location. Made MUST restrict workspace-content reads to the owning tab's current root and paths the user explicitly selects, and MUST reject path traversal outside those roots. Workspace-content writes are only the explicit saves of `File View and Editing` and the explorer operations of `Explorer File Operations`; Made MUST restrict them to the owning tab's current root, except the save of a document kept open across an automatic root change under `Unsaved Edits Protection`, which MUST stay confined to the root that owned that document, MUST reject traversal and symlink escapes for them, and MUST perform them only on an explicit user action in that tab. No integration client, terminal output, agent or session report, or remote server message MAY cause a workspace write. Git writes are limited to `Source control writes limited to branches`. Explicit folder selection, the default home workspace, and validated local cwd, session, or view-directory reports authorize root changes only for their owning local tab; they MUST NOT authorize arbitrary file reads or any write in other tabs. Read-only user configuration composition and app-owned resources remain separate from workspace-content reads. The integration bridge MUST NOT be reachable from non-loopback interfaces. SSH workspaces extend this local-only scope exclusively through the selected authenticated SSH authority as defined by SSH-02 and SSH-08; they MUST NOT require a publicly reachable bridge, accept remote reports as host paths or weaken local authentication/containment. Remote integration provisioning requires the consent and app-owned scope of SSH-06, with the trusted-helper and compromised-server limits of SSH-08.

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
- Then no workspace file is written, created, renamed, moved or deleted until the user saves or starts an explorer operation in the owning tab

#### Scenario: Write path traversal blocked

- Given a path outside the active root, a symlink inside the root pointing outside it, and a name containing `..` or a path separator
- When a save, create, rename, move or delete would reach outside the root through any of them
- Then the owning filesystem guard refuses it, nothing outside the root is written or removed (other than a retained document's save in its owning root), and the tab stays usable

### Requirement: Remote explorer and preview parity (SSH-03)

A connected supported remote workspace MUST expose the existing lazy directory navigation, keyboard navigation, deterministic entry icons/special markers, expansion/selection, hide/restore/resize, the full-left file view with editing and explicit save (`File View and Editing` and `Unsaved Edits Protection`), the image, SVG and font views (`Image, SVG and font view`) and the explorer file operations (`Explorer File Operations`) against remote data. UI/icon behavior remains governed by `specs/made-ui-ux.md` and `specs/explorer-file-icons.md`. Preview MUST retain the Copy path shortcut, explicit Refresh, Close/return to the same live terminal, syntax/plain-text fallback and input isolation. Copy path MUST copy the remote path, not an invented local mirror path; its owning server remains inspectable in the workspace. Remote reads MUST refuse non-regular entries and traversal/symlink escape, MUST NOT open invalid UTF-8 as a document, and MUST NOT show raw binary; binary bytes MAY travel only for the bounded media views. They MUST retain the current 2 MiB text cap, the 16 MiB media cap and safe missing/unreadable/oversized states. Remote saves and file operations MUST execute on the server, inside the tab's current remote root (or, for a document kept open across an automatic root change, the remote root that owned it), under the same name, collision, symlink, no-overwrite and explicit-action rules as locally. A remote save MUST succeed only if the server file is unchanged since the document was loaded, reloaded or last saved; a server-side change MUST be reported as the save conflict of `Unsaved Edits Protection` and never silently overwritten. On SSH workspaces, Delete MUST delete the entry permanently on the server, including a folder with all its contents, under the permanent-deletion rules of `Explorer File Operations`: the recoverability determination runs on the server with the hardened read-only git reads, a deletion recoverable from git needs only the ordinary delete confirmation, and every other deletion, including one whose recoverability cannot be determined, MUST first be confirmed with a statement that the deletion is permanent and cannot be undone; deleting a folder MUST NOT follow symlinks inside it, so nothing outside the root is removed, and a deletion that fails partway MUST say that part of the entry remains. When the SSH connection is lost or not attached, saves and file operations MUST fail with the SSH-09 transport reason, unsaved edits MUST be kept, and nothing MUST be replayed after reconnect; the user MAY save again once connected. When the server's companion helper does not support editing, media views or file operations because the user declined its approved update under SSH-06, those actions MUST be unavailable with a program-neutral reason and the read-only text preview MUST keep working. Listing/tree/depth caps MUST be no weaker than the current local caps (10,000 entries per directory, 50,000 visible model rows, depth 64) and truncation MUST be visible. Remote changes MUST automatically reconcile creates/deletes/renames and preview refresh or stale state without a routine manual explorer reload. Root changes MUST clear a preview without unsaved edits and reject stale results; a preview with unsaved edits, or a retained document, follows `Unsaved Edits Protection`.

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

### Requirement: Remote security and private state (SSH-08)

SSH workspaces MUST authenticate the server and MUST NOT disable host-key verification or silently accept a changed key. Made MUST NOT upload SSH private keys or host credential files, forward an agent, or deliver authentication secrets to a remote helper/plugin/workspace; any authentication secret exchange MUST be confined to the SSH authentication method explicitly agreed under Q2. Host-key trust changes and any remote helper/plugin staging into app-owned remote storage MUST require explicit authorization under the clarified workflow; the SSH-10 automatic Grok plugin install, which follows a staged or verified companion and needs no further authorization, is the single exception. Made MUST NOT install OpenCode or Claude Code, persistently modify user SSH/shell/OpenCode/Grok/Claude Code configuration, execute untrusted path/name/report text as commands, or probe, execute, or configure tmux. The single authorized exception is the SSH-10 automatic official Grok plugin install into the remote user's existing Grok home, which runs only after the SSH-06 companion is staged under its staging consent or an existing matching companion is verified and reused, and only when remote grok detection found grok: apart from the user-initiated workspace writes that SSH-03 permits (inside the tab's current remote root, or a retained document's owning root) and the SSH-04 branch writes git performs for that root's repository (its working tree and git directory), it is the only permitted write outside app-owned remote storage, every other Grok-home byte including `config.toml` MUST remain unchanged, `GROK_HOME` MUST NOT be redirected or set for the remote user, and remote Grok ingestion MUST be bounded reads of only the two Grok-native state files named by SSH-10, never a general remote file API or arbitrary read operation. Remote Claude Code ingestion under SSH-11 MUST be bounded reads of only the app-owned per-tab spools and the `pid`, `cwd`, `kind` and `name` fields of the remote `claude agents --json` listing; the `Claude Code SSH` launch and that listing are the only remote Claude Code commands Made runs, and Made MUST NOT read, create, edit or delete any file of the remote user's Claude Code configuration or state, including everything under `~/.claude/**`. Remote app-owned resources MUST have private ownership/access and be distinguished from user workspace/config files. Workspace content MUST travel only through the selected authenticated SSH transport; integration listeners MUST remain loopback-only, with per-workspace credentials/routing enforced before any state disclosure. Remote filesystem enforcement MUST happen on the remote authority and reject traversal, outside-root/symlink escapes, non-regular preview reads, saves to non-regular files, writes outside the tab's current root (other than the save of a document kept open across an automatic root change, confined to the root that owned it, and the SSH-04 branch writes) and cross-server/tab access. A remote workspace write MUST come only from an explicit user action in the owning tab; no server message MAY cause one. Requests/results/queues MUST be bounded; malformed or oversized remote responses MUST fail without crashing/blocking the UI. Local keys, tokens, passwords, clipboard payloads and file content MUST NOT appear in diagnostics, copied logs or notices. SSH server content remains untrusted even after authentication.

For Made-generated operations, the client MUST constrain requests to the authorized operation surface, owning authority/tab/current root or explicit grant and MUST validate response routing, paths and bounds before applying results. The remote helper on a trusted server MUST enforce root containment, canonical/symlink validation, file-kind checks and tab-scoped authorization where the filesystem operation executes; client checks MUST NOT replace these guards. Regardless of server honesty, hostile replies MUST NOT cause local command execution, reads on the host or another authority, cross-tab state application, or unbounded processing. A compromised server/helper can forge metadata, root-containment claims and file contents, including well-formed replies; Made MUST NOT promise to detect such lies or prove that this server did not read outside its root. This limitation does not authorize the client to generate out-of-scope requests or the trusted helper to skip any guard.

Registration/authentication, provisioning, paste and lifecycle decisions are resolved by SSH-01/05/06/07; none authorizes removing the filesystem guards or the compromised-server limitation above.

A remote child's request to open a URL in the host browser is untrusted server content and MUST NOT cause any host action by itself. The supervisor MUST set the remote child's `BROWSER` to an app-owned companion helper path in the tab's private runtime directory, preserving a pre-existing `BROWSER` as `MADE_ORIGINAL_BROWSER`, and MUST NOT change the remote user's shell or configuration files to do so. The helper MUST accept only one absolute `http`/`https` URL of at most 2048 bytes with a host and without user information, control, whitespace or bidirectional-formatting characters, and MUST exit non-zero, so the child prints the URL itself, when the tab's endpoint or token is absent or wrong, the URL is refused, or no acknowledgement arrives within 1 second. The acknowledgement means the request was queued to an attached client, not that a card is showing: the client may still coalesce it into its visible card or refuse it under its own rate limit. The supervisor MUST route a request only by the tab's own per-launch token, MUST forward it as one bounded `OpenUrlRequest` frame only to an attached client whose resnapshot completed, MUST coalesce a repeat and drop a different URL within about one second, counting only a request whose frame was actually queued (a request that could not be queued is refused and its retry is new), and, while no client is attached, MUST refuse and drop it: no request is queued for, or replayed on, a later attach or resnapshot. The client MUST validate the frame again, accept it only under the current attach request, and present it only through the user-confirmed URL card of `specs/made-ui-ux.md`; Made MUST open the URL only after that user action, using the host opener with the URL as a single argument, and MUST NOT log the URL. Known limitation: a `BROWSER` assigned by the remote user's shell startup files (for example `~/.bashrc` or `~/.zshrc`) overrides the supervisor's value for that shell's children, which then run the user's command on the server and show no card.

#### Scenario: Unknown or changed host key

- Given a never-trusted server and then a server whose trusted key has changed
- When a test/launch/reconnect is attempted
- Then no silent trust bypass or data disclosure occurs, changed-key access is refused with actionable feedback, and first-use approval follows the explicit Q2 workflow rather than disabling verification

#### Scenario: Remote injection and containment attacks

- Given a trusted controlled server/helper and hostnames, users, paths, filenames, cwd/session reports or responses containing option-like prefixes, shell metacharacters, controls, traversal, symlink escapes, oversized frames or a foreign workspace identity
- When test/launch/read/save/file-operation/Git/branch/focus processes them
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

## REMOVED Requirements

### Requirement: Git view uses the existing preview
**Rationale:** The user asked that activating a changed file in the git view show its diff. `Git change diff view` replaces this requirement: it carries the full-left placement, the explorer staying on the git view and the directory-row rule, and replaces "MUST NOT add an editor, a diff view, or a save control" with a read-only diff that offers no staging.

### Requirement: Read-only source control
**Rationale:** The user asked for branch switch, create and safe delete from the git view. `Source control writes limited to branches` replaces this requirement: it keeps every other git write, the commit box and the banned explorer controls prohibited, and allows only those three branch operations.

### Requirement: Read-Only File Preview
**Rationale:** The user asked that every file that opens as text be editable with explicit save. `File View and Editing` replaces this requirement and carries its tab ownership, terminal continuity, input isolation, binary and size-limit states, disk-change refresh, file-disappears state and root-change clearing; `Unsaved Edits Protection` adds the unsaved-edit guarantees.

### Requirement: Remote read-only Git parity (SSH-04)
**Rationale:** The requirement name and its ban on checkout no longer hold once branch operations are allowed. `Remote Git parity (SSH-04)` replaces it under the same SSH-04 identifier, keeps the closed operation surface, adds change diffs, the branch list and the three branch writes executed on the server, with their unknown-outcome, still-running and older-companion rules, replaces the safe row-preview behavior with the change diff view, and keeps every other git write prohibited.
