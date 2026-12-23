# Change Spec: repos-commit-history

## ADDED Requirements

### Requirement: Commit history section
Domain: `specs/made-ui-ux.md`.

While the git view shows, its body MUST be split into the changes of `Grouped changes` above and a `COMMITS` section below. A divider between them MUST be draggable by pointer, MUST keep at least 60px for each part, and MUST follow the hover-only presentation of the explorer divider. The section title MUST be a control, operable by pointer, Enter and Space, that collapses and restores the section; collapsed, the changes take the whole body. The section MUST start expanded at one third of the body height, leaving the changes the larger part. The divider MUST keep its share of the height, not its pixels, when the body is resized. Size and collapsed state MUST be kept per workspace, across root changes, while it is open and MUST NOT be restored after a restart. Each part MUST scroll on its own.

Before the first answer the section MUST show `Reading commits…`; a repository without commits MUST show `No commits yet`; a failed read MUST show `Commit history unavailable` with its reason. While a later read of the same root runs, the last list MUST stay; when it fails, the list MUST stay under the line `Commit history unavailable — showing the last list`. A root change MUST clear the list, the expanded commits and their files, and start again at `Reading commits…`. No state of the section MUST affect the changes, the file tree or the terminal.

#### Scenario: Split view
- Given a repository with changes and commits
- When the user opens the git view, sees the section at one third of the body, drags the divider, collapses `COMMITS` and restores it
- Then the changes show above and the commits below, each scrolls on its own, neither gets smaller than 60px while dragging, the changes fill the body while collapsed, and the restored section has the dragged size

#### Scenario: Section states
- Given in turn a read in progress, a repository without commits, and a git that fails
- When the git view shows
- Then the section shows `Reading commits…`, `No commits yet`, and `Commit history unavailable` with the reason, and the changes stay usable

### Requirement: When the commit list is read
Domain: `specs/made-ui-ux.md`.

The commit list MUST be read only while the workspace is the active one, its git view shows and the section is expanded; what changed meanwhile MUST be noticed when that becomes true again. It MUST be read first then, and again after a status read, a reconnect, a request for older commits, and a root change. An automatic read whose references are those of the last successful list MUST NOT walk the history again. After a failed or unanswered read, the next automatic read MUST wait at least 30 seconds and MUST walk the history whatever the references. One history read MUST run at a time per workspace.

#### Scenario: Unchanged references
- Given a shown list and a file edited repeatedly on disk
- When the status is read each time
- Then the list stays and the history is not walked, and a commit made in the terminal then shows

#### Scenario: Recovery
- Given a shown list, a read that fails, and a git that works again
- When 30 seconds pass and the status is read
- Then the list first shows under the line that the history is unavailable, and then without it

#### Scenario: Root change
- Given commits expanded in one repository
- When the explorer root moves to another repository or to a subfolder
- Then no commit or file of the earlier root shows, and the section keeps its size and collapsed state

### Requirement: Commit graph
Domain: `specs/made-ui-ux.md`.

The section MUST list the commits reachable from `HEAD`, every local branch, every remote-tracking branch and every tag, each commit before its parents and in topological order, so one line of history stays together. Each commit MUST be one 24px row with the graph, the subject and its references. The graph MUST draw one lane per line of history, a node on the commit's lane, a line from each node to each of its parents, and lanes that join where histories meet. A merge commit and the commit of `HEAD` MUST each have a node shape of their own, so neither relies on color alone. The line from the commit of `HEAD` down through first parents MUST use `ACCENT`, as the state of the current branch; a lane that reaches `HEAD` from newer commits keeps its own color above it. Other lanes MUST take in turn `INFO`, `WARNING`, violet `#C3A2E8`, pink `#E58AB5` and cyan `#5CCAD0`. These lanes are an exception to the single-accent rule of `Calm Editor Visual System`, limited to the graph and its reference labels.

Local branches, remote-tracking branches and tags MUST be told apart by icon, not only by color; the current branch MUST be filled. A remote-tracking branch at the same commit as the local branch of its name MUST show as one short remote label beside it. A remote's symbolic `HEAD` MUST NOT show. References that do not fit MUST be counted as `+N`. Hovering a row, or reaching it by keyboard, MUST show the subject, author, date, full id and every reference, up to 20 with the rest counted. At most 500 references of one commit are kept.

The list MUST first hold 200 commits and MUST read 200 more when the user reaches its end, up to 5,000, after which it MUST say that older commits are not shown. The list MUST update after a commit, switch, fetch, pull, push or any other change of a reference, and MUST keep the expanded commits. New commits MUST show when the list is at its top; otherwise the first visible row MUST stay in place.

The list MUST be one Tab stop: arrows, Home, End, Page Up and Page Down move through commits and files, Enter and Space activate, Right expands and Left collapses. The row reached MUST show the inset `BG_SELECTED` fill and no ring; when the list gets the focus and no row was reached, that is the first row in view.

#### Scenario: Branches and merges
- Given a repository with two unmerged branches, a merged branch, a commit only on a remote-tracking branch and a tag
- When the git view shows
- Then every commit shows once, before its parents, the merge node has two lines to its parents, the unmerged branches have their own lanes down to where they forked, and each reference shows at its commit with the icon of its kind

#### Scenario: Unpushed commit
- Given a current branch one commit ahead of its upstream
- When the git view shows and the user then pushes
- Then the local branch shows one row above the remote-tracking branch, and after the push both show on the newest commit

#### Scenario: Detached and unborn HEAD
- Given in turn a detached `HEAD`, and an unborn current branch in a repository with another branch
- When the git view shows
- Then the detached commit has the `HEAD` node and a `HEAD` label, and the unborn case lists the other branch's commits

#### Scenario: Long history
- Given a repository with more than 5,000 commits
- When the user scrolls to the end repeatedly
- Then the list grows by 200 at a time without losing its position and ends at 5,000 with a line that older commits are not shown

#### Scenario: Many references and position
- Given a commit with six references in a 288px explorer, and the list scrolled down with a commit expanded
- When a new commit is made
- Then the commit shows the references that fit and `+N`, all of them are in its details, the rows in view do not move, and the commit stays expanded

#### Scenario: Keyboard
- Given the list has keyboard focus
- When the user presses Down, Right, Down and Enter
- Then the next commit is reached and its details show, it expands, its first file is reached, and that file opens

### Requirement: Commit files
Domain: `specs/made-ui-ux.md`.

Activating a commit, by pointer, Enter or Space, MUST expand the files it changed directly below it, and activating it again MUST collapse them. Several commits MAY be expanded. While its files are read a commit MUST show `Reading files…`. The files MUST be those that differ from the first parent, or all files of a commit without parents. Each row MUST show the path relative to the explorer root, the file icon and the status dot of `Git-view row icon and status dot`; the lanes MUST continue beside the rows. A file moved into the explorer root MUST show as New and one moved out of it as Deleted. Files outside the explorer root MUST NOT be listed and MUST be counted in a line below. A commit without files MUST show `No changed files`; a failed read MUST show `Files unavailable` and MUST be tried again when the commit is expanded again. At most 5,000 files MUST be listed, followed by a line that says so.

#### Scenario: Expand a commit
- Given a commit that adds, changes, deletes and renames a file
- When the user activates it twice
- Then the four files show below it with the dots New, Modified, Deleted and Renamed, and then collapse

#### Scenario: Merge and root commits
- Given a merge commit and the first commit
- When the user expands both
- Then the merge lists what it changed against its first parent, and the first commit lists all its files as New

#### Scenario: Workspace in a subfolder
- Given a workspace open at a subfolder and a commit with one file inside it and three outside
- When the user expands the commit
- Then one file shows, with `3 files outside this folder` below it

### Requirement: Commit file view
Domain: `specs/made-ui-ux.md`.

Activating a file of a commit MUST open it in the full-left surface under the rules of `Git change diff view`, `Full-Left Preview Presentation`, `Workspace Tab Groups` and `Unsaved Edits Protection`, with a three-state choice in the header:

- `Changes` (default): the file at the first parent against the file at the commit, with both paths for a rename. Label `DIFF`.
- `At commit`: the whole file at the commit, read-only, with one line-number column, a read-only label, syntax highlighting under `Syntax highlighting coverage`, and no added or removed marks. It always shows the source: no `Rendered` mode, Refresh or Save. Label `PREVIEW`.
- `vs Current`: the file at the commit against the working-tree file, uncommitted edits included. Label `DIFF`.

All three are one member of the tab slot, with the diff glyph and `Close diff` of `Workspace Tab Groups`; switching between them MUST NOT open another.

The header MUST name the compared sides with 8-character commit ids or `Working tree`, on the line below it when it has no room for them. A file the commit deleted, and a submodule, MUST offer `Changes` only. Every newly opened file MUST start at `Changes`. The unified and side-by-side toggle MUST show for the two diffs only. Open file MUST open the current working-tree file; it MUST be absent for a file the commit deleted, a submodule, and while `vs Current` shows the file as removed. A file that is gone since shows the file view's own missing state. `Changes` and `At commit` compare committed content, so, as an exception to `Git change diff view` and SSH-04, they MUST NOT become stale or be read again for a file or status change; only an unanswered or lost read is repeated. `vs Current` MUST be read again when the file or the status changes. Whether the status lists the file MUST NOT matter: a clean file that differs from the commit shows the difference. A file no longer in the working tree MUST show as removed in `vs Current`. Binary, over 2 MiB, mode-only, empty and failed reads MUST show the states of `Git change diff view`, with `At commit` showing `Binary file` or `Empty file` where they apply.

#### Scenario: Three views of one file
- Given a file changed by an older commit, changed again since, and with an unsaved-to-git edit on disk
- When the user opens it from the commit and selects each view
- Then `Changes` shows only what that commit did, `At commit` shows the whole file as it was, read-only, and `vs Current` shows everything that changed since, the edit on disk included

#### Scenario: Current file changes
- Given `vs Current` is open
- When the file is saved in another program
- Then the diff updates, while an open `Changes` or `At commit` view would not

#### Scenario: Deleted file
- Given a file deleted by a commit
- When the user opens it
- Then every line shows as removed and only `Changes` is offered

#### Scenario: Unsaved edits
- Given a document with unsaved edits in the file view
- When the user activates a file of a commit
- Then the unsaved-changes prompt shows, and Cancel keeps the document

### Requirement: Commit history reads
Domain: `specs/made-ui-ux.md`.

The commit list, a commit's files and a commit file's diffs MUST be hardened reads under `Hardened read-only git reads`, and `vs Current` MUST follow its filter-driver rules. They MUST run off the UI thread, MUST NOT fetch or write, and MUST name commits only by full object ids. Replies are untrusted: text MUST be bounded and made safe to show, and paths that leave the explorer root MUST be refused. An answer for another root or connection MUST be dropped.

#### Scenario: Hostile repository
- Given a repository whose configuration defines an fsmonitor script, an external diff, a textconv, a filter driver and a signature program that each write a marker, and that hides tags with `log.excludeDecoration`
- When the user lists its commits, expands one and opens a file in each view, locally and on an SSH host
- Then no marker is written, no transport runs, and the tags show

### Requirement: Remote commit history (SSH-15)
Domain: `specs/ssh-remote-workspaces.md`.

`Commit history section`, `Commit graph`, `Commit files`, `Commit file view` and `Commit history reads` MUST apply to remote workspaces, read on the server for the selected remote root only, as part of the closed operation surface of SSH-04. With a companion helper that does not support them, the section MUST show `Commit history unavailable` with the program-neutral reason, no such request MUST be sent, and the rest of the git view MUST keep working. After a lost connection the last list MUST stay and MUST be read again after the reconnect. A history read not answered within the client's bound counts as failed under `When the commit list is read`, and a commit file's diff follows the rest rules of SSH-04. A slow history read MUST NOT delay the terminal.

#### Scenario: Same history over SSH
- Given one repository opened locally and over SSH
- When the user lists commits, expands one and opens a file in each view
- Then both show the same rows, files and content

#### Scenario: Older helper
- Given a server whose helper predates commit history
- When the git view shows
- Then the section shows the reason, and changes, diffs and branches work as before

#### Scenario: Connection lost
- Given a shown list with an expanded commit over SSH
- When the connection drops, a commit is made on the server, and the connection returns
- Then the list stays while disconnected, and shows the new commit after the reconnect with the commit still expanded
