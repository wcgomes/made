# Proposal: File View as Workspace Tab Member

## Intent
Opening a file from the Explorer or a diff from `REPOS` currently replaces the left terminal surface with no way to return to the terminal or TUI except by closing the file view. Users frequently alternate between reading or editing a file and interacting with an agent TUI in the same workspace, so closing and reopening the file loses scroll position, cursor, and flow.

## Scope
Extend the workspace tab strip and file/diff view contract in `specs/made-ui-ux.md` (`Full-Left Preview Presentation` and `Workspace Tab Groups`) so an open file or git diff in a workspace appears as a coupled member inside that workspace's tab slot, letting the user switch freely between the file/diff and the workspace's terminal/TUI (and any grouped workspaces) via the tab group's member icons without closing either.

## Non-goals
- Opening multiple simultaneous files or diffs per workspace (each workspace still holds at most one active file or diff view; opening another replaces it, subject to `Unsaved Edits Protection`).
- Detaching, extracting, or ungrouping a file/diff member into a standalone workspace tab.
- Splitting the left surface side-by-side or stacking the file view under the Explorer.
- Persisting open file/diff members or tab groups across application restarts.

## Approach
Model an open file or git diff as a workspace-owned companion member in the owning workspace's tab slot rather than a separate `WorkspaceId`. When a file or diff opens in workspace `W`, it becomes the focused member of `W`'s tab slot while `W`'s terminal/TUI becomes a member icon in the same slot (creating a two-member visual group if `W` was ungrouped, or appearing alongside `W`'s existing group members). Activating `W`'s terminal/TUI icon hides the file view visually without closing it and turns the file/diff into a member icon; activating the file/diff icon restores it with its scroll, cursor, mode, and unsaved edits intact. Closing the file/diff (via the tab's close affordance while the file member is focused, the card header Close action, or the close shortcut) closes only the file/diff and returns focus to `W`'s terminal/TUI.

## Decision index
- **Single file/diff member per workspace:** Opening another file or diff in the same workspace replaces the current one (subject to `Unsaved Edits Protection`), matching current resource bounds and Explorer selection semantics without introducing multi-buffer management.
- **Unified file and diff behavior:** Both Explorer file views (editor, preview, media, rendered) and `REPOS` git diffs use the same tab-member switching model so users never hit inconsistent navigation between files and diffs.
- **Always coupled to owning workspace:** The file/diff member cannot be dragged out, extracted, or ungrouped into an independent tab because it shares the owning workspace's root, Explorer, SSH transport, and unsaved-edits lifecycle; dragging or ungrouping moves the file/diff member together with its owning workspace.
- **Tab close targets the focused member:** Clicking the tab's close `×` (or Delete/Backspace on the tab) while the file/diff member is focused closes only the file/diff (`Close file` / `Close diff`) and returns to the workspace's terminal/TUI, preventing accidental termination of the running shell or agent TUI.
- **Scoped to the group's focused workspace:** In a multi-workspace group `(A, B)`, only the group's currently focused workspace exposes its coupled companion icon (placed first after the hairline, ahead of other grouped workspaces); switching to another workspace shows that workspace's own coupled file/diff if it has one, and returning to `A` restores `A`'s last-focused surface.

## Clarifications
- **Q:** Should each workspace support one open file at a time or multiple open files as separate icons in the group?
  **A:** One file per workspace (opening another replaces the current one), alternating between it and the terminal/TUI via the group icons.
- **Q:** Should opening a git diff from `REPOS` follow the same tab-member behavior?
  **A:** Yes; both files from the Explorer and diffs from `REPOS` assume the tab with the terminal/TUI available as a group member icon.
- **Q:** Can a file member be dragged/extracted or ungrouped into a standalone tab?
  **A:** No; it remains coupled to its owning workspace, and closing it returns to that workspace's terminal/TUI.
