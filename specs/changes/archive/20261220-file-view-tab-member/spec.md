# Change Spec: file-view-tab-member

## MODIFIED Requirements

### Requirement: Full-Left Preview Presentation

Made MUST present an opened file as a file view, and an activated git change as a diff, occupying the entire left content pane in place of the terminal visually, never underneath the explorer or in a split with the terminal. No preview pane or placeholder MUST occupy space before a file or diff is opened. The file view MUST include a compact header with filename, full-path tooltip, Refresh and Close; the path is copied from the explorer's context menu (`Explorer file operation presentation`). For an editable document the header MUST also show a Save control, enabled only while the document has unsaved edits, and an unsaved-changes indicator next to the filename: a dot shape whose tooltip and accessible name are `Unsaved changes`, so the state never relies on color alone; the indicator MUST disappear when the document is saved or its edits are discarded. A document that opens read-only MUST show the understated read-only label and no Save control. An SVG, Markdown or HTML file MUST also show the `Rendered`/`Source` toggle. Raster image and font views MUST NOT show a Save control. At 720×480, Save, Refresh and Close MUST stay visible in the header. The header MUST NOT show an age or freshness counter (such as `updated 5s ago`) and MUST NOT offer a separate Terminal or return-to-terminal action inside the file view header; instead, switching between the open file/diff and the workspace's live terminal/TUI without closing either is performed through the workspace tab slot (`Workspace Tab Groups`). Closing the file or diff view, by its header Close control, the existing close keyboard shortcut, or the tab close affordance while the file/diff member is focused, MUST clear the file or diff view and return to and restore the same live terminal and its focus, subject to `Unsaved Edits Protection`. Switching to the workspace's terminal/TUI member icon MUST hide the file or diff view visually without clearing it, preserving its loaded state, scroll offset, cursor, selection, mode (`Rendered`/`Source`), and unsaved edits, while keeping the file or diff reachable as a member icon in the same tab slot. Opening another file or diff in the same workspace MUST replace the workspace's single open file/diff member, subject to `Unsaved Edits Protection`. Document content MUST use the documented gutter, code typography and horizontal scrolling, with a visible text cursor and selection while the editor has focus, and the documented safe loading/binary/size/encoding/unavailable states. Tab in the editor MUST insert a tab character. Escape in the editor MUST NOT close the preview; it MUST move keyboard focus from the text to the file view card, from which Tab reaches the header actions. The disk-change, save-conflict and file-no-longer-exists states of `Unsaved Edits Protection` MUST appear as a notice band inside the file view card below the header, with their actions, and MUST NOT cover other workspaces. The unsaved-changes prompt MUST be a dialog owned by the workspace with Save, Don't Save and Cancel, keyboard operable, with Escape choosing Cancel. Syntax highlighting is defined by `Syntax highlighting coverage`, media views by `Image, SVG and font view`, rendered Markdown and HTML by `Rendered Markdown and HTML view`, and the diff by `Git change diff view`. Editing safety, process continuity, input isolation, refresh, and root clearing are owned by the core spec.

The header MUST begin with one mode label that says whether the visible content can be edited. It MUST be `EDITOR` while the visible content is a document the user can edit and save: a text document, or the `Source` mode of an SVG, Markdown or HTML file, including while it has unsaved edits, while its file no longer exists on disk and Save would recreate it, for a retained document under `Unsaved Edits Protection`, and for a conflicted file opened from "Merge Changes". It MUST be `PREVIEW` for every other file view: a raster image, a font, the `Rendered` mode of an SVG, Markdown or HTML file (also while its source has unsaved edits, when the indicator and Save still show), a read-only document (with the read-only label beside it), a binary, invalid-UTF-8 or oversized file, the loading, unavailable and error states, and a remote document whose server helper does not support editing. The change diff view MUST show `DIFF`. The label MUST change with the mode toggle and with the document's state, and MUST be text, so the mode never relies on color or icon alone.

#### Scenario: Switching between file view and terminal via tab member icons

- Given a running terminal or TUI in a workspace with a file opened from the Explorer and scrolled down with unsaved edits
- When the user activates the workspace's terminal/TUI member icon in the tab slot, interacts with the terminal, and then activates the file member icon in the same tab slot
- Then activating the terminal/TUI icon by pointer immediately returns the left surface and keyboard focus to the live terminal (or keeps keyboard focus on the group tab when activated by Enter or Space, matching `Workspace Tab Groups`) while keeping the file open as a member icon in the tab slot, no shell or TUI process restarts, and activating the file member icon restores the file view with its scroll offset, cursor, mode, and unsaved edits intact

#### Scenario: Closing the file view returns to the live terminal

- Given a workspace whose open file or diff is currently focused in the tab slot
- When the user closes it via the file view header Close control, the close keyboard shortcut, or the tab close affordance
- Then only the file or diff closes (subject to `Unsaved Edits Protection`), the live terminal and its focus are restored, the file member icon disappears, and an ungrouped workspace returns to rendering as a plain tab

#### Scenario: Opening another file or diff replaces the workspace file member

- Given a workspace with file A open (focused or hidden behind the terminal member)
- When the user opens file B from the Explorer or a git change diff from `REPOS`
- Then file B or the diff replaces file A as the workspace's single file/diff member (prompting first if file A has unsaved edits) and becomes the focused member of the tab slot

#### Scenario: Re-selecting the already-open hidden file restores it without reloading

- Given a workspace with file A open and hidden behind the workspace's terminal member, with scroll position and unsaved edits
- When the user selects file A again in the Explorer (or the same diff in `REPOS`)
- Then Made focuses file A's tab member and restores the file view with its scroll offset, cursor, mode, and unsaved edits intact without prompting or reloading

### Requirement: Workspace Tab Groups

Made MUST extend `Workspace Tab Groups` so that any workspace with an open file or git diff presents that file or diff as a coupled **file member** inside the workspace's tab slot alongside the workspace's terminal/TUI member and any other grouped workspaces. Opening a file or diff in an ungrouped workspace MUST present that workspace's tab slot as a group tab containing the focused file/diff member and the workspace's terminal/TUI as a member icon immediately after the 1px hairline; opening a file or diff in a workspace that already belongs to a workspace group MUST include the coupled companion icon first after the hairline (ahead of the other grouped workspaces' icons) while that workspace is the group's focused workspace. When another workspace in a multi-workspace group is focused, the non-focused workspace appears as its single workspace member icon and retains its last-focused surface (terminal or file/diff) when selected again; the overflow list continues to list workspaces in strip order, selecting a workspace and restoring its current surface. When the file/diff member is focused in the tab slot, the tab's leading icon MUST be the file's Material Icon Theme icon (or the diff glyph for a git diff) at 16px, with the workspace's SSH host badge when the owning workspace is bound to an SSH server, its label MUST be the file's basename, session status dots are omitted on the focused file/diff portion, its tooltip MUST show the filename, mode/unsaved summary, `SSH:` host line when remote, and full path, and its close affordance tooltip and accessible name MUST be `Close file` (or `Close diff` for a git diff). When the file/diff member is not focused, it MUST appear as a 16px member icon in a 24px (18px under space pressure) target with the same icon and SSH host badge, using the same hover fill, tooltip layout (filename, mode/unsaved summary, `SSH:` host line when remote, and full path), and keyboard reachability as workspace member icons; pointer activation moves focus to the activated surface while Enter or Space keeps keyboard focus on the group tab. Closing the tab via its close affordance (or Delete/Backspace on the tab) while the file/diff member is focused MUST close only the file/diff (subject to `Unsaved Edits Protection`) and focus the owning workspace's terminal/TUI, never closing the owning workspace. The file/diff member MUST remain coupled to its owning workspace at all times: it MUST NOT be extractable by drag, MUST NOT offer `Remove from group` or `Ungroup` for itself as an independent tab (in an ungrouped workspace with an open file, neither `Remove from group` nor `Ungroup` appears; in a multi-workspace group, `Ungroup` remains available on the tab body to split the workspaces while keeping each workspace's open file coupled to it; `Open in current path` remains available using the owning workspace's explorer root), and MUST stay attached to its owning workspace when the owning workspace is dragged, extracted from a workspace group, or ungrouped. Closing the owning workspace MUST close its coupled file/diff member (subject to `Unsaved Edits Protection`). Switching between a workspace's terminal/TUI and its coupled file/diff member MUST keep the same Explorer panel and root on the right, MUST NOT change the slot's width, and MUST NOT start, stop, restart, or alter any workspace process, bridge, or session state.

#### Scenario: Opening a file in a plain workspace tab forms a coupled tab group

- Given a plain workspace tab running a TUI (e.g. OpenCode or Antigravity)
- When the user clicks a file in the Explorer
- Then the tab renders with the file's icon and basename as the focused portion and the TUI's leading icon as a member icon at the right edge separated by the 1px hairline, and hovering the TUI icon shows the TUI member's full tooltip

#### Scenario: Opening a diff in a workspace tab uses the same coupled member presentation

- Given a workspace tab with git changes in `REPOS`
- When the user activates a changed file row in `REPOS`
- Then the diff assumes the focused portion of the tab with the diff icon and filename, the workspace's terminal/TUI appears as a member icon to its right, and activating the terminal/TUI icon switches back to the live terminal while keeping the diff available as a member icon

#### Scenario: File member stays coupled across group operations and cannot be extracted

- Given a workspace group containing workspaces A and B where A has an open file F
- When the user attempts to drag F's member icon out of the group, or chooses `Ungroup` on the group
- Then dragging F's icon does not create a standalone file tab, and `Ungroup` splits A and B into separate tab slots with F remaining coupled to A's tab slot

#### Scenario: Closing a workspace with an open file protects unsaved edits

- Given a workspace A whose terminal is currently focused while its coupled file F has unsaved edits
- When the user closes workspace A
- Then Made triggers `Unsaved Edits Protection` for F before closing A; choosing Cancel keeps both A and F open, and choosing Don't Save or Save closes both A and F cleanly
