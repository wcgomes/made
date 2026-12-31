# SSH Remote Workspaces Specification

## Purpose

This specification owns SSH remote workspace behavior: server registration, remote authority and workspace identity, explorer, file view and file operation parity, Git parity with its closed set of branch, discard and sync writes, root changes, terminal and clipboard behavior, OpenCode and Grok Build session follow, remote Claude Code session follow and tab parity, isolation and reconnection, security and private state, local preservation, and truthful parity evidence. Remote behavior extends the realized local OpenCode, Grok Build, Claude Code and UI contracts under an explicitly selected SSH authority; it does not replace local guarantees.

In this specification, the file view is the full-left preview surface showing one file: an editable text document, a read-only text document, or an image, SVG or font view. A document is the text of a file open in the file view. Unsaved edits are changes to a document that have not been saved.

In this specification, a discard is one confirmed Undo of a git-view row or one confirmed Undo all. A rendered document is a Markdown or HTML file shown in its `Rendered` mode. A Markdown file is a file whose extension, matched case-insensitively, is `md`, `markdown`, `mdown`, `mkd` or `mkdn`; an HTML file is one whose extension is `html` or `htm`. The owning root of a document is the tab's current root, or for a retained document under `Unsaved Edits Protection` the root that owned it.

In this specification, the current branch is the local branch HEAD points to; there is none while HEAD is detached. The upstream of the current branch is the remote-tracking reference its git configuration names (`branch.<name>.remote` and `branch.<name>.merge`); it is present when that reference exists in the repository. Ahead is the number of commits reachable from HEAD and not from the upstream; behind is the number reachable from the upstream and not from HEAD. A sync operation is a fetch, pull, push or publish of `Git sync operations`, started by the user or, for fetch only, by `Automatic fetch`. The sync remote is the remote of the upstream when there is one; otherwise it is `origin` when that remote exists, otherwise the only remote, otherwise there is none. A branch whose `branch.<name>.remote` is set to something other than the name of a configured remote (for example a URL) has a foreign upstream: it has no present upstream and no sync remote. A name read from git configuration and used as a git operand (remote name, branch name, upstream branch) is valid when it is non-empty, does not start with `-`, and contains no whitespace or control character; a remote name must also not contain `=`.

## Requirements

### Requirement: SSH server entry and launch choices (SSH-01)

SSH server management MUST live in the Open workspace screen's host bar (`Open Workspace Host Bar` in the UI spec); Made MUST NOT show a separate `Servidores SSH` header action. The host bar's `+ Add host` button MUST open an inline host form within the screen with fields for display name, SSH host/alias, optional user, optional port, optional key-file reference and optional initial remote directory, validated before saving with an error beside each invalid field, and with Save and Cancel; saving MUST add the record as the last SSH host button and select it, and Cancel MUST discard the draft. Each SSH host button MUST offer Edit, Test connection and Remove through both a context menu (secondary click, or the keyboard context-menu key or Shift+F10 while the host button is focused) and a hover- and focus-revealed `⋯` button with the tooltip and accessible name `Host actions` and at least a 24×24 target that remains reachable by keyboard. Edit MUST open the same form prefilled with the record; Remove MUST ask for confirmation naming the host and stating that open tabs stay open; Test connection MUST run the explicit connection test and remote OpenCode, grok and claude detection, and its result MUST be reported on that host: a success MUST show no text notice and is conveyed only by the host button's connected state badge, its detected-program marks, and its tooltip and accessible name; a failure MUST show a contextual, actionable error notice for that host in the screen's notice line under the rules of `Open Workspace Screen` (`ERROR` color with an error glyph, dismissible through a keyboard-reachable close control and by Escape while focused, cleared on a later successful test of that host or when another host is selected). Each SSH host button MUST show that server's connection state and the catalog programs detected there. Local MUST NOT offer Edit, Test connection or Remove. While an SSH host is selected, the launch bar MUST offer `Terminal` for that server and, when that program has been detected on the server, Antigravity, Claude Code, Codex, Grok Build, and OpenCode buttons in alphabetical catalog order (`Terminal SSH`, `Antigravity SSH`, `Claude Code SSH`, `Codex SSH`, `Grok SSH`, `OpenCode SSH`). `Antigravity SSH` launches the detected remote `agy` path directly with no arguments and no shell first via `LaunchTarget::Antigravity` (`TerminalTarget::RemoteAntigravity { authority }`) as SSH-14 defines. In this and every other SSH requirement, `Terminal SSH`, `OpenCode SSH`, `Grok SSH` and `Claude Code SSH` name those launch buttons while an SSH host is selected; a server's remote launch choices, menu or row for a program mean that host's launch bar and its button; the selected remote directory means the effective launch path chosen on the screen under SSH-12; and no separate folder picker means no further selection surface after the launch button is activated. `OpenCode SSH` MUST be offered only when OpenCode has been detected on that server, `Grok SSH` only when grok has been detected there, whether by the PATH lookup or by that fallback, and `Claude Code SSH` only when claude has been detected there. Detection MUST NOT start the OpenCode TUI, start grok, start claude, or install any program's plugin, and it MUST use the same bounded metadata-only remote PATH rules as the existing probe, ignoring empty and relative PATH entries; grok detection MUST then continue under the user install locations fallback that SSH-10 defines when that PATH lookup finds nothing, while OpenCode and claude detection are unchanged and claude detection MUST remain PATH-only. Failure or absence MUST NOT prevent a supported remote terminal/explorer workspace or unrelated local workspaces from operating. A previously detected executable that disappears before launch MUST cause contextual failure, not local execution or substitution of a different server. Choosing `Grok SSH` MUST start the detected remote grok executable with no arguments directly as a new tab bound to that server and its selected remote directory, with no shell first and no separate folder picker, while the current tab keeps running and no plugin configuration is injected into that launch; typing `grok` manually in a supported remote shell MUST remain valid and MUST NOT be replaced by the launch bar. Choosing `Claude Code SSH` MUST start the detected remote claude executable as SSH-11 defines. Choosing `Codex SSH` MUST start the detected remote Codex executable directly with normal arguments and configuration. Made MUST verify companion capability before issuing this launch. If staging is declined or unavailable, the Codex launch MUST report that an update is needed and leave other SSH targets usable. Reattach to a legacy supervisor MUST omit Codex status requests.

Server records MUST persist across client restart in private app-owned storage and contain only id/display name, SSH host/alias, optional user/port/key-file reference and optional initial remote directory, never private-key bytes, credentials, tokens or prompt answers. Add/edit/remove MUST be supported; record changes MUST NOT retarget/terminate existing tabs. Corrupt records MUST produce a recoverable error without overwriting the original or blocking local startup; schema-version mismatch MUST NOT be silently rewritten. Live remote tabs/secrets MUST NOT be restored across application restart.

Authentication MUST use installed host OpenSSH, existing aliases/config/ProxyJump, available keys/agent and interactive encrypted-key/password/keyboard-interactive/MFA prompts. No credentials MUST be persisted or logged; cancellation MUST stop the owning attempt only. Unknown host identity MUST display the OpenSSH fingerprint and require explicit approval before connection; additions MUST be app-owned, without rewriting personal SSH config/known_hosts. A changed trusted key MUST be refused, not accepted through the first-use approval flow. Existing user-supplied SSH config/proxy commands remain user-trusted local configuration, not data supplied by the server. Agent forwarding and configured network forwards MUST be disabled for Made connections. Missing OpenSSH or unavailable prompt support MUST fail actionably rather than falling back to insecure authentication.

#### Scenario: SSH host management is reachable from Open workspace

- Given a window at 1280×800 and 720×480 with overflowing tabs, with Sessions both visible and hidden, and two saved servers
- When the user uses pointer and keyboard to open the Open workspace screen, add a host, and reach Edit, Test connection and Remove of a saved host through the context menu and through the `Host actions` button
- Then no `Servidores SSH` header action exists, `+` does not clip or overlap tabs, the add form validates each field before saving and adds and selects the new host last, every host action is reachable by keyboard with focus and accessible names, Remove confirms before deleting and leaves that server's open tabs running, and local creation remains available

#### Scenario: Connection test and per-server detection

- Given server A has supported OpenCode installed and server B does not, and both are otherwise supported reachable servers
- When the user adds and tests them from their host buttons and selects each host
- Then each test reports its own result on its own host button (a success only through its connected badge, marks, tooltip and accessible name, with no text notice), `Terminal SSH` is available for either server and `OpenCode SSH` only for A, no OpenCode TUI is started by the test, and neither local detection nor A's result is reused for B

#### Scenario: Test feedback is quiet on success and dismissible on failure

- Given server A that tests successfully with OpenCode detected, and server B whose test fails authentication
- When the user tests A, then tests B, dismisses B's notice with its close control by keyboard, tests B again with the failure fixed, and in a variant selects A while B's notice is shown
- Then A shows no text notice and only its connected badge, OpenCode mark, tooltip and accessible name change; B shows a contextual error notice with an actionable reason that closes from its keyboard-reachable close control and by Escape while focused, clears on B's later successful test, and clears when A is selected

#### Scenario: Failed probe or vanished executable

- Given a test fails due to authentication, network or host-trust failure, or a detected OpenCode executable disappears before launch
- When the user inspects the result or attempts that launch
- Then Made reports an actionable scoped error, does not silently install, bypass host verification, run locally or affect another tab, and does not falsely claim a successful remote OpenCode launch

#### Scenario: Grok SSH button and direct launch

- Given server A has grok detected, found by the PATH lookup or by the user install locations fallback, and server B does not, and both are otherwise supported reachable servers
- When the user selects each host on the Open workspace screen, chooses `Grok SSH` on A with a selected remote folder, and separately types `grok` manually in A's remote shell
- Then only A offers `Grok SSH`, choosing it starts A's detected grok executable with no arguments directly in a new tab bound to A and that selected remote directory with no shell first or separate picker while the current tab keeps running and no plugin configuration is injected, the manual shell `grok` remains a valid way to start Grok, and B's launch bar omits Grok without affecting its terminal

#### Scenario: Persistent metadata and interactive authentication

- Given two saved records, a corrupted-record variant, an existing alias/ProxyJump and isolated agent/key, encrypted-key, password and MFA server fixtures
- When the client restarts, records are edited/removed, and authentication is approved or cancelled through each supported method
- Then valid metadata survives without credentials, corruption preserves the original and local startup, live tabs retain their original authority, all supported prompts work without logging/storing answers, and cancelling one attempt leaves sibling tabs intact

#### Scenario: Codex SSH with an old installation

- Given the server has Codex and the on-disk companion predates Codex support
- When the user chooses Codex SSH
- Then accepting the verified upgrade permits launch, and declining it leaves the other SSH choices available

### Requirement: Remote workspace identity and root authority (SSH-02)

Each remote workspace MUST bind its server identity, remote launch directory, shell cwd, effective root, OpenCode instance, filesystem/Git operations and terminal lifecycle to that tab. Remote absolute paths MUST be interpreted under the server's path semantics, never canonicalized or opened as host paths. The selected remote directory MUST be browsable/selectable through the remote launch flow; the remote shell or explicitly launched OpenCode MUST start there. A remote cwd, session or view-directory report MUST be bounded and untrusted; validation MUST occur against the owning remote authority. Identical path strings on different servers or on the host MUST NOT alias. The selected authority MUST be inspectable without changing the local OpenCode-active tab's path-free tooltip guarantee.

#### Scenario: Same path on host and two servers

- Given the host and servers A and B all have `/project` with different contents
- When separate remote workspaces for A and B browse/select `/project` and a local workspace uses the host path
- Then each terminal starts and each explorer/preview reads only its own selected authority, and diagnostics identify which authority owns each path

#### Scenario: Remote directory rejected or unavailable

- Given a malformed/relative/oversized remote directory report or a selected remote directory that is missing or unreadable
- When Made validates the report or opens the directory
- Then invalid reports cannot execute commands or redirect to host content, unavailable paths have contextual feedback rather than unrelated content, and other workspaces stay usable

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
- Then every server that takes it was told that Made leaves (SSH-20), or was sent its close where it cannot let a session go on, before the application ends or hands over, the wait for all of them together is about two seconds at most, and the missing confirmations are reported

#### Scenario: Unsaved remote edits after fast root changes

- Given a remote document with unsaved edits, and two root changes before anything of the first was sent, on a connection that stalls in a second case
- When the user then saves
- Then the server was told once which root to keep, the save writes the file in the folder it came from, nothing is written in the other folders, and a refused declaration is not treated as kept

### Requirement: Remote terminal and clipboard parity (SSH-05)

The remote terminal MUST run the server's real shell or the explicitly selected server OpenCode TUI and preserve the existing terminal fidelity: truecolor, alternate screen, resize propagation to the remote PTY, mouse/focus reporting, bracketed text paste and limits/sanitization, Unicode/emoji fallback, IME commit-once, scrollback, selection/copy, and keyboard semantics. Detection/test MUST NOT launch OpenCode; only explicit launch or user execution may do so. Host clipboard text MUST NOT transfer without a paste action. A remote program's OSC 52 copy MUST reach the host clipboard under the same rules as a local terminal (OSC 52 clipboard copy in `specs/opencode-session-follow.md`); OSC 52 queries MUST remain refused, so a remote program cannot read the host clipboard. Made MUST NOT paste a host-private image path as if it existed on the server or claim that forwarding Ctrl+V gives a remote program access to the host clipboard.

For a remote terminal only, both explicit image-paste chords MUST upload the clipboard image as a private PNG and paste the completed remote absolute UTF-8 path through existing text/bracketed-paste semantics; the default chord MUST NOT forward `0x16` and claim native remote clipboard retrieval. The first successful image paste per pane/launch MUST show the notice "Image uploaded to the server; its file path was pasted." Local default/native (`Cmd+V` / `Ctrl+V`) and fallback (`Cmd+Shift+V` / `Ctrl+Shift+V`) behavior MUST remain unchanged. Both remote chords MUST prefer image over coexisting text, preserve the 128 MiB RGBA/16384-pixel limits, reject a PNG exceeding 128 MiB encoded size, and transfer only upon that explicit paste; no clipboard polling/synchronization is permitted. Empty/unreadable/oversized clipboard, disconnected transport or failed upload MUST show that nothing was pasted, and MUST NOT paste text as a substitute, a host path or a partial remote path. An interrupted upload MUST NOT be retried or its path pasted automatically on reconnect; a new explicit paste is required.

The remote private `clipboard-images` directory MUST be `0700`, PNGs `0600`, created without overwrite/symlink following and never in the workspace. Cleanup MUST run on helper start and after each successful upload, remove only app-generated regular `clipboard-*.png` files older than seven days and then oldest files until at most 64 remain, preserve the current image and ignore unrelated/symlink entries. Cleanup failures MUST NOT invalidate a successful paste or remove unrelated files; failed partial uploads MUST be removed when reachable and swept on the next helper start. Successful images MUST survive tab close for the retention policy rather than being deleted while a consumer may use the path. When no helper runs or the server is unreachable, immediate physical deletion is not guaranteed: the next helper start MUST reconcile cleanup, and no completed-deletion claim may be made without confirmation.

When a remote tab's terminal child is a TUI that Made launched from the launch bar (OpenCode, Grok Build or Claude Code) and it exits with status 0 while the tab's SSH attachment stays connected and neither its output nor its monitor failed, Made MUST NOT show an exit banner and MUST apply the local behavior of `Independent Workspace Tabs` in `specs/opencode-session-follow.md` to that tab: the remote interactive shell that `Terminal SSH` starts MUST start on the same server in the same terminal pane, keeping the screen and scrollback the TUI left above the new prompt, leaving the alternate screen and the input modes the TUI set, and using the pane's current size. The shell MUST start in the tab's current remote explorer root, after the directory reports the TUI made before it exited are applied, or in the tab's remote launch folder when that root is no longer a usable directory on the server, and MUST NOT require the user to authenticate or confirm host trust again. The exited TUI's per-terminal integration state and directory follow MUST be released under the same rules as locally, so no status, session dots or follow of that TUI attach to the new shell, and the tab MUST present as a plain remote terminal tab that keeps its SSH host badge, `SSH: <server display name> (<[user@]host[:port]>)` tooltip line and accessible-name part. A remote shell, whether started by `Terminal SSH` or after a TUI exit, that exits with status 0 under the same clean conditions MUST close its tab exactly as the tab's close action closes it, including the same result when it was the last tab. A non-zero exit, a signal, a monitor or output failure, output that closes without an exit status, or a remote shell that cannot be started after a clean TUI exit MUST keep the tab open with the exit banner that names the program and what ended it, and, while the tab's SSH transport is still connected, with an `Open shell` action in place of Reconnect. Activating `Open shell` MUST start the same remote interactive shell, on the same server in the same pane, under the same rules as after a clean TUI exit (the tab's current remote explorer root, else the remote launch folder; the screen kept; no new authentication or trust prompt; the ended program's integration state released; plain remote presentation with the SSH host badge). The action's label MUST be program-neutral under `Program-neutral wording` in `specs/made-ui-ux.md`, and if that shell cannot be started the banner MUST stay with an actionable reason. When the SSH transport is lost or disconnected and the silent reconnection of SSH-07 has not recovered it, the card or banner MUST keep its Reconnect action under SSH-07 and MUST NOT offer `Open shell`. No exit banner action, and no other path in a remote tab, MAY start a local process or replay terminal input.

#### Scenario: Real remote TUI fidelity

- Given a supported server with real OpenCode v2 and a connected Made workspace
- When the user launches it explicitly, resizes, uses mouse/focus, pastes multiline text, commits IME text, renders Unicode, scrolls/selects/copies and returns from alternate screen
- Then the TUI receives the correct remote terminal events, text paste retains the existing 1 MiB limit/sanitization, no IME character is duplicated, and rendering/input behavior matches the existing local terminal contract

#### Scenario: Remote TUI exits cleanly

- Given a remote tab on server A launched from the launch bar as a TUI whose explorer follows remote folder F and which printed a last line, and in another run F is removed on the server before the TUI exits
- When the TUI exits with status 0 and the SSH attachment stays connected
- Then the same pane keeps that last line above a new remote interactive shell on A in F (in the tab's remote launch folder in the other run) at the pane's size, off the alternate screen, with no exit banner and no new authentication or trust prompt, presents the plain remote terminal label and glyph with the SSH host badge, and keeps no status, session dots or directory follow of the exited TUI

#### Scenario: Remote shell exits cleanly

- Given two remote tabs with running shells, one started by `Terminal SSH` and one started after a clean TUI exit
- When the user runs `exit` in each
- Then each tab closes exactly as its close action closes it, the other tab stays live, and closing the last tab gives the same result as closing it by its close action

#### Scenario: Unclean remote end offers Open shell while connected

- Given a remote shell tab and a remote TUI tab on a server whose SSH transport stays connected, and a variant whose follow-up shell cannot be started after a clean TUI exit
- When the child exits non-zero or by a signal, its monitor or output fails, or its output closes without an exit status
- Then the tab stays open with the exit banner that names the program and what ended it and a program-neutral `Open shell` action instead of Reconnect, and activating it starts the remote interactive shell on the same server in the same pane in the tab's current remote explorer root (the remote launch folder when that root is unusable) with the screen kept, no new authentication or trust prompt, no integration state of the ended program, and the plain remote presentation with the SSH host badge; when the shell cannot be started the banner stays with an actionable reason

#### Scenario: Lost transport keeps Reconnect and nothing runs locally

- Given a remote tab whose child ended, or whose SSH transport is lost or disconnected
- When the banner is shown and the user inspects its actions
- Then a lost or disconnected transport that the silent reconnection of SSH-07 has not recovered, or has stopped for, offers Reconnect and no `Open shell`, and in no case does any banner action start a local process in the remote tab or replay terminal input

#### Scenario: Default image paste cannot masquerade as native remote clipboard access

- Given the host clipboard contains an image and a remote TUI is active
- When the user invokes the default chord (`Cmd+V` on macOS or `Ctrl+V` elsewhere), which locally forwards `0x16` for child-native clipboard reading
- Then Made explicitly uses remote PNG upload plus completed server-path paste, shows the uploaded-path notice on the first success, sends no native image `0x16`, and makes no claim of native host clipboard access by the remote process; the local default chord remains native

#### Scenario: Fallback image paste requires a server-valid path and separate authorization

- Given the host clipboard contains an image and a remote TUI is active
- When the user invokes the fallback chord (`Cmd+Shift+V` on macOS or `Ctrl+Shift+V` elsewhere), which locally saves a private PNG and pastes its absolute path
- Then Made uploads a private PNG only for that paste, pastes its completed server-valid path, applies the retention/cleanup policy above, and never represents this as native clipboard retrieval

#### Scenario: Remote image upload failures and retention

- Given image-plus-text, empty/oversized clipboard, an interrupted upload, and a private remote directory with old/excess app PNGs, a symlink, unrelated files and a deletion-denied variant
- When each remote paste chord is exercised and helper startup/upload/close/reconnect cleanup occurs
- Then image priority and size/private-file limits hold, failed/disconnected paste sends no payload or automatic retry, only eligible app PNGs are cleaned by seven-day/64-file policy, the current image survives close, cleanup failure leaves its path usable, and no image/text bytes enter logs

#### Scenario: Remote browser open requires the same user confirmation as local

- Given an attached remote shell or TUI tab whose child runs `$BROWSER <url>`, as Claude Code does for its login URL
- When the remote child asks to open an absolute `http`/`https` URL
- Then the tab shows the same inline URL confirmation card as a local pane, labeled `from <server>`, nothing opens on the host until the user chooses Open, and Copy and Dismiss behave as they do locally

### Requirement: Remote OpenCode session and cwd follow (SSH-06)

Supported remote integration MUST expose the current optional session-map data/actions, activity indicators and focus correlation within the owning remote OpenCode instance. Root precedence MUST remain active OpenCode session directory, then usable connected sessionless view directory when tabs are enabled, then latest validated remote shell cwd, then remote launch directory. Shell cwd MUST continue to be recorded while OpenCode takes precedence. Integration disconnect/normal exit/unsupported state/tabs disabled/new epoch MUST clear view-directory state and resume remote shell fallback without using the host cwd. Worktree/session changes MUST not restart terminal processes or manage worktrees. Missing or incompatible OpenCode/plugin MUST be distinguished from loss of SSH transport; optional integration failure MUST NOT by itself disable a healthy remote filesystem or terminal. Safe shell hooks MUST preserve remote user startup files and existing hooks; unsupported reporting MUST be reported honestly, never replaced by prompt scraping or injected commands in a running shell.

Initial helper/plugin staging, including the Claude Code plugin package and hook of SSH-11, MUST require explicit per-server/version consent before app-owned remote files are written; consent rejection, unsupported artifacts, missing supported-target capability, missing checksum tool, or transfer/integrity failure MUST fail clearly without mutating personal configuration or silently offering terminal-only parity. Existing pre-provisioned matching private artifacts MAY be verified and reused. Made MUST NOT install OpenCode. Made MUST NOT install, probe, execute, configure, or fall back to tmux; a server with tmux absent and a server with a user-installed tmux MUST be treated identically, and that user installation MUST NOT become a dependency, fallback, or hidden prerequisite. The frozen major-1 `Capabilities.tmux` field MUST remain for wire compatibility, MUST be encoded false, and MUST be ignored by every consumer; its presence is not permission to probe or require tmux. Optional OpenCode absence/version/integration failure MUST still leave an otherwise supported terminal/explorer usable. Remote config composition MUST read only remote user config/inline settings and inject only the remote app-owned plugin and remote loopback bridge for that launch; host provider/config/environment secrets MUST NOT be uploaded. Direct OpenCode and manual `opencode` inside a supported remote shell MUST both receive this launch-local integration environment. User shell, OpenCode, SSH, and any pre-existing tmux configuration bytes MUST remain unchanged.

Initial staging and exact reuse MUST remain unchanged: a missing version target is staged once after per-server/version consent, and an existing target whose shipped artifacts verify successfully is reused without rewriting. When an existing same-version target contains a missing, corrupt or different artifact set, Made MUST detect the mismatch, MUST NOT overwrite, delete or repair anything before a separate explicit `Update companion` approval for the current attempt, and MUST report a sanitized update-required state naming the affected version and target instead of a generic `ssh connection failed` or an app-version bump recommendation. The existing per-server/version staging consent remains valid for initial staging and exact reuse but does not authorize changed bytes; refusal or cancellation of the update approval MUST perform no remote write or delete and MUST leave the prior state actionable and retryable.

An approved same-version update MUST run through the fixed staging script: write all 37 shipped artifacts (the companion, the five OpenCode plugin files, the grok-made `plugin.json`, `README.md`, `hooks/hooks.json` and native session-status hook executable built for that target, the claude-code-made `.claude-plugin/plugin.json`, `README.md`, `hooks/hooks.json` and native session-event hook executable built for that target, the antigravity-made `plugin.json`, `README.md`, `hooks.json` and native session-status hook executable built for that target, the codex-made `marketplace.json`, and its `plugin.json`, `hooks/hooks.json` and native session-status hook executable built for that target, and in each of the five packages the three files of the browser skill (SSH-17)) into a private temporary sibling of the existing target, verify every size, hash and required permission/executable mode there, then replace the existing target path through the narrowest practical atomic or rollback-safe swap; only after the verified swap may Made remove the temporary and replaced app-owned artifact directories so no per-build copies accumulate. Any failure before the verified swap MUST leave the original target byte-for-byte untouched; after classifying a failed update, Made MUST preserve the actionable failing phase and reason and keep the original reusable or update-required as appropriate. This update path MUST NOT add an arbitrary remote delete, rename or exec API. The companion and Grok-install commands MUST continue resolving the same current version and target path after an update, `plugins/grok-made` MUST remain present there for the SSH-10 automatic installer, `plugins/claude-code-made` MUST remain present there for the SSH-11 launch environment, and exact reuse of the updated set MUST be verified on the next attempt.

Updating artifacts MUST NOT terminate a running companion, its supervisor, its PTY or its terminals: an already-running process keeps its own OS process lifecycle and open files, while subsequent launches resolve the updated path; reattach semantics, protocol major 1 and existing tabs MUST remain unchanged. A staging or companion-open failure before attach MUST surface a bounded Explorer unavailable/failure state with the actionable update or provisioning reason, MUST NOT display a perpetual `Loading folder…`, MUST NOT claim the Explorer is usable when it is not, and MUST NOT spawn a companion after a failed stage; optional OpenCode/Grok/Claude Code integration failure is not this provisioning state and still leaves a healthy terminal/filesystem usable. Routine SSH chrome MUST NOT be added for this state.

Remote OpenCode workspace-tab presentation and diagnostics MUST match the local presentation for these flows: while the owning remote OpenCode integration is connected, or a directly launched remote OpenCode process is still alive, the workspace tab MUST use the local OpenCode program label, the vendored 16px `opencode.svg` leading icon and the same busy/attention/idle status dot derived from that tab's remote session map, with the local size, placement, pulse, colors, tooltip-word and accessible-name treatment, and the copied diagnostics MUST report that tab's remote integration status honestly instead of the local host integration state. Manual `opencode` in a supported remote shell and direct `OpenCode SSH` launch MUST receive this presentation identically. When the remote integration disconnects or remote OpenCode exits normally, stale session activity and the dot MUST be cleared and the tab MUST return to the normal remote presentation, without losing terminal continuity and without changing server or tab scoping; the server identity MUST remain inspectable under SSH-09 in the tab tooltip. This paragraph changes only labeling/activity presentation and diagnostics sourcing; SSH-07 attach, resnapshot and input gating remain unchanged.

#### Scenario: Remote session precedence and focus

- Given remote shell cwd A, session directory B, connected view V and multiple OpenCode sessions/worktrees
- When the user switches/focuses sessions, shell cwd changes to C, then the active session becomes absent with V usable, then integration exits
- Then the explorer follows B, then V, then C at the appropriate transition; the map/activity/focus results remain server/tab-scoped; the terminal is unchanged; and no host directory is consulted

#### Scenario: Integration failure is not SSH failure

- Given SSH terminal/filesystem transport is healthy but integration becomes incompatible, disconnects, disables tabs or returns an unavailable active directory
- When Made handles the state
- Then existing remote shell fallback/unavailable-root rules apply, diagnostics explain the integration reason, sessionless view state cannot outlive its epoch, and terminal/filesystem access remain usable without silent config changes

#### Scenario: Consented provisioning and manual remote OpenCode

- Given matching packaged artifacts, an isolated remote user config with existing plugins/hooks, plus tmux-absent, user-installed-tmux, denied-consent, corrupt-transfer and unsupported-target variants
- When the user approves or refuses provisioning, opens a remote shell, runs OpenCode manually and directly, and switches sessions/view directories
- Then only approved private verified artifacts are staged, both tmux variants provision and launch identically without probing or invoking tmux, missing checksum/target failures fail with manual instructions rather than installation, supported launches preserve config/plugins/hooks and remote follow, no host config/secrets are sent, and failures do not claim full workspace readiness

#### Scenario: Same-version companion mismatch requires approved update

- Given an existing app-owned same-version target with one changed, missing or corrupt artifact beside intact files, plus intact-matching and absent-target variants
- When the user attempts the remote workspace and then approves, refuses or cancels `Update companion`
- Then detection reports a sanitized version/target update-required state rather than a generic SSH failure or app-version bump advice, nothing is written or deleted before approval, refusal or cancellation writes nothing and leaves the attempt retryable, and the intact-matching variant is reused without rewriting

#### Scenario: Approved companion update is verified, swapped and reused

- Given an approved update, a companion and terminal still running from the old artifacts, and the fixed Grok-install path
- When one update succeeds, another fails before its swap, and a later attempt reuses the result
- Then all 37 artifacts are written to a private temporary sibling and verified for size, hash and permissions, the existing target is replaced atomically or rollback-safely, temporary and replaced app-owned directories are removed without per-build accumulation, the pre-swap failure leaves the original untouched with its actionable phase preserved, the running process keeps its OS lifecycle, later companion, Grok-install and Claude Code launches resolve the same updated version/target path, and the next attempt verifies and reuses the exact updated set

#### Scenario: Pre-attach provisioning failure bounds the Explorer

- Given a staging or companion-open failure before attach, such as an unapproved mismatch, corrupt transfer or failed update
- When the remote workspace is presented
- Then the Explorer shows a bounded unavailable/failure state with the actionable reason instead of perpetual `Loading folder…`, does not claim usability or stream a partial tree, no companion is spawned after the failed stage, and no routine SSH chrome is added

#### Scenario: Remote OpenCode tab parity with the local presentation

- Given a remote workspace whose OpenCode integration is connected with sessions working, awaiting attention and idle, and a second remote OpenCode tab launched directly whose process is alive before the bridge handshakes
- When the tab strip renders and the diagnostics are copied for both tabs
- Then each tab shows the OpenCode program label, the vendored 16px `opencode.svg` icon and one busy/attention/idle dot per remote session with the local treatment, the directly launched tab keeps that presentation while its process is alive, diagnostics report each tab's own remote integration status rather than the host integration state, and the server identity remains inspectable without a workspace path in the tooltip

#### Scenario: Remote OpenCode exit or disconnect restores remote presentation

- Given a remote OpenCode tab showing the OpenCode program label, icon and session dots
- When the remote integration disconnects or the remote OpenCode exits normally, and the tab later reattaches per SSH-07
- Then stale dots and session activity are cleared at the transition, the tab returns to the remote shell label and terminal glyph, no pre-disconnect session state is applied after reconnect before a fresh snapshot, and the same PTY session and terminal continuity are preserved

### Requirement: Remote isolation and disconnection (SSH-07)

Remote tabs MUST preserve all independent-workspace state and bounded hidden-workspace processing, including when several tabs use the same server. Closing a tab MUST release its owned local SSH resources, reads/watch subscriptions, bridge/tunnel, queues and secrets, without terminating sibling tabs or unrelated server sessions. Late results MUST be gated by workspace, authority, connection epoch and root generation. On transport loss, Made MUST stop treating old remote data as current, mark it disconnected/stale, reject unsafe pending operations and preserve unrelated workspaces; it MUST NOT silently use a host root or replay terminal input/commands. A connection-only failure and an optional-integration-only failure MUST remain distinguishable. Reconnect MUST revalidate authority/trust and root state and reject previous-epoch results.

On disconnected close, local cancellation and release of owned local resources/secrets MUST proceed independently of remote reachability. Local cancellation of a remote read/watch subscription MUST NOT be described as confirmed server-side termination. Network loss prevents guaranteeing immediate remote cleanup; Made MUST NOT report remote processes/resources as terminated/deleted without confirmation.

An already-running remote shell/OpenCode MUST survive SSH transport loss and reattach as the same process/session, without replay of commands, terminal input, or the historical PTY byte stream, while the trusted app-owned supervisor remains running and the detached lease has not expired. That supervisor MUST be detached from the SSH frontend through made-platform OS process capabilities and MUST own that tab's PTY, loopback bridge, filesystem watchers, and bounded VT state. It MUST NOT use tmux, or any other user-installed multiplexer, as owner, fallback, or recovery path. The detached lease MUST be 24 hours since the last authenticated client heartbeat; an attached client MUST renew it every 30 seconds, including inactive tabs. The lease MUST NOT end a session while its agent works or its shell runs a command (SSH-20). On expiry the live supervisor MUST terminate only that tab's managed PTY session, owned terminal process group, bridge, watchers, and app-owned runtime resources. Server reboot, supervisor death, and deliberately daemonized processes outside the managed PTY session are not covered by the survival/cleanup guarantee. Made MUST distinguish unavailable/expired session from reattachment and require explicit user action before starting a replacement process. During lost transport the client MUST stop accepting terminal input and discard unacknowledged queued input, pending pastes and outstanding focus commands, never retransmit them. Data already delivered before the break may have executed; exactly-once delivery across the break MUST NOT be claimed.

When the transport of a tab that had attached is lost, Made MUST first try to reattach it silently, before it shows the `Connection lost` card, by starting by itself the same path as the card's Reconnect action: a fresh authority and trust revalidation and then the reattach above of the same remote session, never an `Open` and never a second PTY child. The silent phase MUST make one attempt at once, a second one second after the first attempt fails and a third three seconds after the second fails, and MUST end at the latest 15 seconds after the loss, cancelling an attempt that is still unfinished then, including one that attached and whose completing resnapshot has not arrived; no fourth attempt starts. These three attempts and 15 seconds are one budget that runs from the first loss until the budget is refilled, across attempts that attach and drop again. Each attempt MUST use a transport epoch higher than every earlier one and results of older epochs MUST be rejected. Throughout the silent phase Made MUST NOT show the card, a toast or a notice for the loss, MUST keep the last screen of the terminal visible and the tab's SSH host badge in its reconnecting state, and MUST keep terminal input closed: keys, pastes and focus reports typed in the gap MUST be discarded, never queued or replayed, MUST NOT start Reconnect or `Open shell` and MUST NOT add log warnings or a notice about the discarded input (a clipboard image pasted then included; only an image upload already in flight when the link dropped says it was not pasted), and input reopens only when the completing resnapshot has been applied. The silent phase MUST work for hidden tabs, MUST be independent per tab and MUST wake the UI for its backoff. When the budget is spent, the tab MUST show the existing card with Reconnect and the failure the loss began with, and Reconnect MUST keep working. The budget MUST refill only after the tab has stayed attached for 30 seconds with the completing resnapshot applied, and a loss after that time MUST start a full budget at once; a loss before that continues the same budget, so a link that keeps dropping ends in the card. While the card shows, the tab's transport MUST read as disconnected in diagnostics. Made MUST NOT reconnect silently, and MUST show the card or prompt as without this paragraph, when the tab never attached, for a first connection or a Reconnect the user started that fails, after an authentication failure (which MUST NOT be repeated), a changed or unknown host key (never trusted without the user), a prerequisite, update or companion-consent need, a cancelled attempt, a protocol mismatch, a session taken over by another client, expired or unavailable (which the companion signals with its own fixed exit result, also when the server or its container restarted and the session ended without cleaning up after itself, so that the card says that the session ended or that another Made has it, and that no replacement was started, and Reconnect asks for the same session again and never opens one; a companion that predates the signal ends generically and is retried as any other loss), or any refusal of the attach, including one that reaches the tab together with the end of the SSH process, when the terminal's child has ended or its exit banner is shown, when the tab is closing or the app is shutting down, and whenever an attempt would need the user, such as a password or approval prompt: that stops the silent phase at once. The non-interactive password cache that Reconnect already uses MAY answer a password prompt once per attempt. Diagnostics MUST log one line per silent attempt and per outcome, without host, user, path or other private data. This reattaches the process that survived under the lease above; a replacement process still requires explicit user action.

Online close MUST request authenticated owned-session teardown, wait at most two seconds for confirmation without blocking the UI, then release local resources regardless. A missing confirmation MUST produce an honest cleanup-unconfirmed notice; the remote lease remains the safety bound while the supervisor is healthy. Closing the client application MUST apply the same policy per tab, except that what works on the server goes on there (SSH-20), which also holds for a command in a terminal whose tab closes. No broad user-level process kill, and no termination of shared OpenCode services or unrelated user processes outside the managed PTY session, including a user-started tmux, is permitted. Reattachment MUST be exclusive: a new attach establishes a new transport epoch, cancels the previous attachment and its input, and MUST NOT start a second PTY child. Before marking the tab current, Made MUST restore that running session's bounded VT state, including input modes, mouse reporting, alternate screen, cursor, and the visible screen, and MUST resnapshot root/filesystem/Git/session state. Restoration MUST NOT replay shell commands, terminal input, or the historical PTY byte stream, and MUST NOT resurrect old preview/focus results. Leaving alternate screen after reattach MUST show that same session's bounded primary screen and scrollback, not a blank or host terminal.

After every `Attached`, and before any live PTY output, the resnapshot MUST travel only on the existing `TerminalOutput` verb and MUST end with an explicit `done` bit on that same verb. A fresh PTY MAY use one empty completing frame. Zero or more frames with `done` false carry resnapshot bytes only and MUST NOT be empty; the single completing frame has `done` true, MAY be empty, and its bytes, if any, are still resnapshot. Live output after that frame MUST use the same verb with `done` false and MUST NOT be applied as more resnapshot, MUST NOT close input again, and MUST NOT be inserted into the resnapshot byte stream. The bit is required on every `TerminalOutput`; a missing bit is malformed, not completion. A second `done` true before the next `Attached` is malformed, not another snapshot. Client terminal input MUST stay closed until the completing frame has been applied. An empty poll, a timeout, or a `done` false frame MUST NOT reopen input and MUST NOT complete the resnapshot. This delimiter MUST NOT add an operation, change the protocol major, or use tmux. It does not complete the `Attach` or `Open` reply; `Attached` remains that reply. A new attach starts a new resnapshot; a previous `done` does not carry over. If the completing frame never arrives, input stays closed and the terminal is not marked current.

The lease and the end of a tab's session cover the chat's agent process and what it started, as they do the terminal's.

#### Scenario: Same-server tabs and close isolation

- Given two remote tabs on one server and one local tab with active commands, previews and pending reads
- When the user switches, hides a tab, and closes one remote tab while delayed results arrive
- Then only the closed tab's owned local resources are released, no delayed event reaches a survivor or replacement tab, surviving commands and state remain intact, hidden work stays bounded with no hidden grid rendering, and any remote termination/cleanup claim requires confirmation under the policy above

#### Scenario: Disconnected close separates local release from remote cleanup

- Given a remote tab loses its network connection while its command/helper may still run on the server
- When the user closes that tab before connectivity returns
- Then owned local resources/secrets are released and pending/late results are rejected without waiting for remote confirmation, no immediate remote cleanup or process termination is claimed, and the healthy remote supervisor ends only that session, after its 24-hour lease and once nothing works in it, without disturbing siblings

#### Scenario: Disconnect and reconnect cannot apply old data

- Given a remote command and file/Git/session operations are in flight
- When SSH is interrupted for 60 seconds, another local tab is used, and the remote workspace reconnects before lease expiry
- Then shell/OpenCode process/session identities and command progress survive, modes, mouse reporting, and alternate screen match the running session without historical replay, old data is visibly stale until the completing resnapshot frame is applied, local input stays closed until that `done` bit is applied and only then becomes usable, no queued terminal input/focus/paste is replayed, authority/trust/root are revalidated, and old-epoch replies cannot override new state

#### Scenario: A short loss is recovered silently

- Given an attached remote tab with a live screen, whose SSH transport drops and returns within a few seconds
- When the transport is lost, the user types and pastes into the tab during the gap, and the first or second silent attempt reattaches
- Then no `Connection lost` card, toast or notice shows, the last screen stays visible and the host badge reads as reconnecting, the typed and pasted input is discarded without being queued, replayed or logged as warnings and starts no Reconnect or `Open shell`, the attempt reattaches the same remote session under a new epoch without a second PTY child, input reopens only when the completing resnapshot is applied, and no earlier input, paste or focus command reaches the session

#### Scenario: Exhausted silent budget shows Reconnect

- Given a lost remote tab whose server stays unreachable
- When the attempts at once, one second and three seconds after the failure before all fail, or an attempt is still unfinished 15 seconds after the loss
- Then the unfinished attempt is cancelled, no further silent attempt starts, the existing `Connection lost` card with Reconnect shows the failure the loss began with, activating Reconnect still works, and diagnostics hold one line per attempt and outcome without private data

#### Scenario: A server restart ends the session

- Given an attached remote tab that shows its terminal (the chat has its own card, CV-20), whose server or container restarts, which ends the session's supervisor
- When the server is reachable again and a silent attempt or Reconnect reaches it
- Then the card says that the session ended or that another Made has it, and that no replacement was started, it offers `Start new session` beside Reconnect, and that action opens a fresh session in the same tab

#### Scenario: Interactive need stops the silent phase

- Given a lost remote tab whose silent attempt is running, and variants whose tab never attached, whose child had exited, or that is closing
- When the attempt needs a password or approval prompt, meets an unknown or changed host key, needs companion consent or an update, fails authentication, is cancelled, or is refused because the session was replaced, expired, unavailable or of another protocol version
- Then the silent phase stops at once without repeating the attempt and the tab shows today's prompt or card, and in the variants no silent attempt starts

#### Scenario: Flapping ends in the card

- Given a remote tab whose transport drops again after each silent reattach
- When it drops before it has stayed attached for 30 seconds with the completing resnapshot applied
- Then the same budget continues and the card with Reconnect shows once it is spent, and only a tab attached for 30 seconds with the resnapshot applied gets a fresh budget at its next loss

#### Scenario: Resnapshot completion is an explicit wire bit

- Given an attached remote session whose PTY continues to produce output, and a reattach whose resnapshot is split across more than one `TerminalOutput` frame
- When the client has applied only a prefix, the transport poll is empty, the completing `done` true frame arrives before any live byte, and later output arrives with `done` false
- Then input stays closed through the empty poll, the completing frame's bytes are still resnapshot, input opens only after that frame is applied, later `done` false output is live and is not appended to the resnapshot, and no new operation or tmux is used

#### Scenario: Missing completion does not reopen input

- Given a reattach that has not delivered `TerminalOutput` with `done` true, including an empty poll and a following `done` false frame
- When the user attempts terminal input
- Then Made accepts no input, does not treat the empty poll or the `done` false frame as the end of the resnapshot, and does not mark the terminal current

#### Scenario: Survival does not depend on tmux

- Given a supported server with tmux absent, and the same fixture with a user-installed tmux that Made did not configure
- When a remote shell or OpenCode loses its SSH frontend and the same tab reattaches before lease expiry
- Then both servers keep the same child PID and session, restore input modes, mouse reporting, and alternate screen without replay, and Made never probes, launches, configures, or falls back to tmux

#### Scenario: Expired or lost session is not a successful reattach

- Given detached lease expiry under an accelerated test clock, online close without an acknowledgement, or loss of the supervisor/server itself
- When expiry/close/reconnect is processed
- Then owned-session cleanup and sibling isolation are verified when reachable, unconfirmed cleanup is labeled honestly, lost/expired sessions are not silently restarted, a replacement requires explicit user action, and no tmux session is used as a substitute survivor

### Requirement: Remote security and private state (SSH-08)

SSH workspaces MUST authenticate the server and MUST NOT disable host-key verification or silently accept a changed key. Made MUST NOT upload SSH private keys or host credential files, forward an agent, or deliver authentication secrets to a remote helper/plugin/workspace; any authentication secret exchange MUST be confined to the SSH authentication method explicitly agreed under Q2. Host-key trust changes and any remote helper/plugin staging into app-owned remote storage MUST require explicit authorization under the clarified workflow; the SSH-10 automatic Grok plugin install and the SSH-14 automatic Antigravity plugin install, which follow a staged or verified companion and need no further authorization, are the two permitted exceptions. Made MUST NOT install OpenCode or Claude Code, persistently modify user SSH/shell/OpenCode/Grok/Claude Code configuration, execute untrusted path/name/report text as commands, or probe, execute, or configure tmux. The single authorized exception is the SSH-10 automatic official Grok plugin install into the remote user's existing Grok home, which runs only after the SSH-06 companion is staged under its staging consent or an existing matching companion is verified and reused, and only when remote grok detection found grok: apart from the user-initiated workspace writes that SSH-03 and SSH-04 permit (inside the tab's current remote root, or a retained document's owning root, including the untracked-file deletions of SSH-04) and the SSH-04 git writes, branch, discard and sync, that git performs for that root's repository (its working tree and git directory), it is the only permitted write outside app-owned remote storage, every other Grok-home byte including `config.toml` MUST remain unchanged, `GROK_HOME` MUST NOT be redirected or set for the remote user, and remote Grok ingestion MUST be bounded reads of only the two Grok-native state files named by SSH-10, never a general remote file API or arbitrary read operation, apart from the SSH-12 session list, which has its own limits. Remote Claude Code ingestion under SSH-11 MUST be bounded reads of only the app-owned per-tab spools and the `pid`, `cwd`, `kind`, `name` and `sessionId` fields of the remote `claude agents --json` listing; the `Claude Code SSH` launch, the resume of a Claude Code session the user opened under SSH-12 and that listing are the only remote Claude Code commands Made runs, and Made MUST NOT read, create, edit or delete any file of the remote user's Claude Code configuration or state, including everything under `~/.claude/**`, except the reads of the SSH-12 session list. Remote app-owned resources MUST have private ownership/access and be distinguished from user workspace/config files. Workspace content MUST travel only through the selected authenticated SSH transport, with one exception: the client requests the remote images of a rendered document from the hosts their URLs name under `Images in rendered documents`; such a request carries only the image URL written in the document and no file content, and the server MUST NOT make it; and git on the server connects, for the SSH-04 sync operations, to the hosts its configuration and the repository's remote name, sending only what that git operation sends, with the server user's own credentials, for which Made MUST NOT forward an agent or deliver a key, password or token; integration listeners MUST remain loopback-only, with per-workspace credentials/routing enforced before any state disclosure. Remote filesystem enforcement MUST happen on the remote authority and reject traversal, outside-root/symlink escapes, non-regular preview reads, saves to non-regular files, writes outside the tab's current root (other than the save of a document kept open across an automatic root change, confined to the root that owned it, and the SSH-04 git writes) and cross-server/tab access. A remote workspace write MUST come only from an explicit user action in the owning tab, except the client-scheduled automatic fetch of SSH-04, which writes only what `Git sync operations` allows a fetch to write; no server message MAY cause one. Requests/results/queues MUST be bounded; malformed or oversized remote responses MUST fail without crashing/blocking the UI. Local keys, tokens, passwords, clipboard payloads and file content MUST NOT appear in diagnostics, copied logs or notices. SSH server content remains untrusted even after authentication.

For Made-generated operations, the client MUST constrain requests to the authorized operation surface, owning authority/tab/current root or explicit grant and MUST validate response routing, paths and bounds before applying results. The remote helper on a trusted server MUST enforce root containment, canonical/symlink validation, file-kind checks and tab-scoped authorization where the filesystem operation executes; client checks MUST NOT replace these guards. Regardless of server honesty, hostile replies MUST NOT cause local command execution, reads on the host or another authority, cross-tab state application, or unbounded processing. A compromised server/helper can forge metadata, root-containment claims and file contents, including well-formed replies; Made MUST NOT promise to detect such lies or prove that this server did not read outside its root. This limitation does not authorize the client to generate out-of-scope requests or the trusted helper to skip any guard.

Registration/authentication, provisioning, paste and lifecycle decisions are resolved by SSH-01/05/06/07; none authorizes removing the filesystem guards or the compromised-server limitation above.

A remote child's request to open a URL in the host browser is untrusted server content and MUST NOT cause any host action by itself. The supervisor MUST set the remote child's `BROWSER` to an app-owned companion helper path in the tab's private runtime directory, preserving a pre-existing `BROWSER` as `MADE_ORIGINAL_BROWSER`, and MUST NOT change the remote user's shell or configuration files to do so. The helper MUST accept only one absolute `http`/`https` URL of at most 2048 bytes with a host and without user information, control, whitespace or bidirectional-formatting characters, and MUST exit non-zero, so the child prints the URL itself, when the tab's endpoint or token is absent or wrong, the URL is refused, or no acknowledgement arrives within 1 second. The acknowledgement means the request was queued to an attached client, not that a card is showing: the client may still coalesce it into its visible card or refuse it under its own rate limit. The supervisor MUST route a request only by the tab's own per-launch token, MUST forward it as one bounded `OpenUrlRequest` frame only to an attached client whose resnapshot completed, MUST coalesce a repeat and drop a different URL within about one second, counting only a request whose frame was actually queued (a request that could not be queued is refused and its retry is new), and, while no client is attached, MUST refuse and drop it: no request is queued for, or replayed on, a later attach or resnapshot. The client MUST validate the frame again, accept it only under the current attach request, and present it only through the user-confirmed URL card of `specs/made-ui-ux.md`; Made MUST open the URL only after that user action, using the host opener with the URL as a single argument, and MUST NOT log the URL. Known limitation: a `BROWSER` assigned by the remote user's shell startup files (for example `~/.bashrc` or `~/.zshrc`) overrides the supervisor's value for that shell's children, which then run the user's command on the server and show no card.

Codex plugin setup MAY register the stable Made-owned local marketplace and install or upgrade Made’s plugin using the Codex CLI. It MUST run only on a host where Codex was detected, after staging was authorized or an existing compatible companion was verified. It MUST preserve any disabled plugin and leave hook trust to Codex.

To find the conversation of a browser command (AB-11, AB-16), and only when one arrives, the server MAY also read of the agents' own files, bounded in size and time and without writing: of a Grok Build session named by the command its kind and the folder of the session that started it, of an OpenCode session its parent, and of a Codex thread when its latest turn began. None of it is sent to Made or logged.

In chat mode (CV-20) the companion also runs the agent's own program with the arguments of its chat interface, connects to the agent's own service on the server's loopback or private socket with that service's credential, and reads the stored conversation that the tab shows. Made asks it to only for the conversation and folder of the tab and after the user trusted the folder. In terminal mode it only reads that conversation, for the artifacts of CV-17, and starts nothing for it. It writes nothing of the agent's files itself.

#### Scenario: Unknown or changed host key

- Given a never-trusted server and then a server whose trusted key has changed
- When a test/launch/reconnect is attempted
- Then no silent trust bypass or data disclosure occurs, changed-key access is refused with actionable feedback, and first-use approval follows the explicit Q2 workflow rather than disabling verification

#### Scenario: Remote injection and containment attacks

- Given a trusted controlled server/helper and hostnames, users, paths, filenames, cwd/session reports or responses containing option-like prefixes, shell metacharacters, controls, traversal, symlink escapes, oversized frames or a foreign workspace identity
- When test/launch/read/save/file-operation/Git/branch/discard/sync/focus processes them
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

#### Scenario: Remote sync uses only the server's credentials

- Given an SSH workspace whose repository remote needs credentials, a host with an SSH agent and a credential helper, and a server user without credentials for that remote
- When the user fetches, pulls and pushes, and 30 minutes pass
- Then each fails on the server as a credential failure without any prompt, no agent is forwarded and no host key, password or token reaches the server, the client makes no connection to the git remote, and automatic fetch stays off for that repository

#### Scenario: Companion upgrades with a previously registered marketplace

- Given a verified companion and a previous Made Codex plugin version
- When a user authorizes staging the new companion
- Then the app-owned marketplace keeps its path and updates the available package
- And a previously disabled plugin remains disabled

### Requirement: Local preservation and truthful parity evidence (SSH-09)

All existing local workflows MUST remain available and MUST NOT wait for SSH test/detection/connectivity or change local path/security semantics. Remote work MUST remain asynchronous and bounded so stalled servers cannot block input/tab switching/preview return/Explorer controls in other workspaces. Diagnostics MUST identify selected authority, cwd/root/source, shell reporting capability, transport versus OpenCode integration status, remote Antigravity status under SSH-14, remote Grok Build tier status under SSH-10, remote Claude Code status under SSH-11, supported versions and actionable failure reasons without adding routine technical chrome. Remote SSH transport reasons MUST be program-neutral under `Program-neutral wording`: `The SSH session is not attached.`, `The SSH connection was lost; the remote session state is unknown until it reconnects.`, and `The SSH session is connected.` for a tab not carrying OpenCode, including a fresh `Terminal SSH` tab before OpenCode is seen; OpenCode integration status stays in the OpenCode row. Acceptance MUST execute real local and remote workflows in a controlled environment, not only inspect source or mock a PTY. Evidence MUST record client/server OS/architecture/shell/OpenCode versions, network profile, workload, tab count, window size and backend, and distinguish automated/model/software-rendered evidence from native GUI evidence and untested combinations.

A scoped implementation archive of this change folder MAY proceed with environment combinations explicitly labeled `UNVERIFIED` and accepted by the requester, such as the unexecuted native reference slice and full client/server matrix; this records an honest evidence limit, does not satisfy the acceptance above, and MUST NOT remove or downgrade any product guarantee. The bounded Linux loopback CI smoke job is regression evidence for the protocol and harness surface only, not a substitute for the approved client/server matrix or native GUI evidence, and full release acceptance MUST remain blocked until the `UNVERIFIED` combinations execute and their results are recorded.

Initial remote targets MUST be Linux glibc x86_64/aarch64 (glibc 2.31 or newer) and macOS arm64 (macOS 12 or newer), with OpenSSH server, POSIX `sh`, sha256sum or shasum, and writable private user app data; a macOS x86_64 (Intel) server is an unsupported target. tmux MUST NOT be a target prerequisite. The companion MUST operate without a display server, GUI runtime, remote system clipboard, or tmux. Made MUST NOT install tmux or a Rust toolchain on the remote, or in a development container, to satisfy this change. bash, zsh and fish MUST support launch-local cwd reporting on these targets when installed; other shells retain honest launch-directory/latest-cwd fallback. Windows remotes and Linux musl targets are unsupported and MUST fail capability preflight explicitly. Client targets remain the existing macOS arm64, Linux x64 X11/Wayland and Windows x64, using installed OpenSSH 8.4 or newer and working interactive prompt support. Remote OpenCode v2 is optional and must be detected on the remote user's executable path; no host executable is reused. Remote grok is likewise optional and detected under SSH-10 on the remote PATH and then in the remote user's install locations, and remote claude is likewise optional and detected only on the remote PATH under SSH-11. Remote python3, or any other interpreter or language runtime, MUST NOT be a prerequisite for any SSH-10 Grok Build tier, for the automatic hook install, for hook activity, or for SSH-11 Claude Code hook activity; its presence or absence MUST NOT change any tier, install outcome or diagnostics state, and Made MUST NOT install python3 or any other interpreter on the remote or in a development container.

Controlled acceptance MUST use at least two allocated client/server CPU cores, 4 GiB RAM, a 10,000-file fixture, three live tabs, RTT at most 50 ms, throughput at least 20 Mbit/s and no packet loss. With prerequisites/artifacts present and authentication completed, remote terminal plus first root listing SHOULD become usable within five seconds; reported cwd/session/view changes and visible file create/delete/rename/preview-change-or-stale MUST appear within two seconds; remote Git status SHOULD update within three seconds. Authentication, explicit consent and first artifact transfer MUST be measured separately and excluded only from the five-second warm-start budget. Nonterminal RPC MUST time out within ten seconds unless it is an explicitly displayed/cancellable auth/provision/upload operation; stalled work MUST NOT block the UI. Under a 250-ms RTT/1% loss profile and a 60-second outage, correctness, stale/unavailable feedback, bounded work and same-session reattach remain required, not the low-latency remote budgets. Existing local responsiveness targets remain unchanged; native hardware evidence and all unverified combinations MUST be labeled honestly.

#### Scenario: Intel Mac server refused
- Given a server whose probe reports `Darwin` and `x86_64`
- When the user tests or attaches it
- Then it is refused with the existing unsupported-target failure, and no companion, plugin or hook is staged on it

#### Scenario: Local regression under a stalled remote server

- Given an existing local shell/OpenCode workspace and an unreachable/stalled remote server
- When the user starts a remote test, then uses local cwd/session follow, explorer/Git/preview, image/text paste, tab switching and layout controls
- Then local behavior and targets remain unchanged, no network call blocks the UI, and diagnostics attribute failures only to the correct remote authority

#### Scenario: Controlled end-to-end parity evidence

- Given disposable controlled SSH servers matching the approved Q4 matrix, real remote shell/Git/OpenCode fixtures and the local baseline
- When the SSH-01 through SSH-11 scenarios and inherited local scenarios are executed, including actual interrupted SSH, wrong host key, bad authentication, denied provisioning, cross-tab spoofing and traversal/symlink attacks
- Then scenario-to-test evidence and measured budgets are recorded, real versus simulated/native evidence is labeled, and unsupported/untested behavior is not certified as parity

#### Scenario: Remote transport reasons are program-neutral

- Given a fresh `Terminal SSH` tab, a `Grok SSH` tab, a tab whose SSH connection drops, and a tab not yet attached
- When the user copies the diagnostics report of each
- Then the transport reason reads `The SSH session is connected.`, `The SSH session is connected.`, `The SSH connection was lost; the remote session state is unknown until it reconnects.` and `The SSH session is not attached.` respectively, none names OpenCode or another program, and OpenCode status appears only in its own row

### Requirement: Remote Grok Build session follow and tab parity (SSH-10)

Remote Grok support MUST mirror the local Grok Build contract for the covered flows. Remote grok detection MUST first be the same bounded metadata-only PATH lookup performed on the server: it MUST ignore empty and relative PATH entries, MUST NOT spawn grok, MUST NOT check a version, MUST NOT install the plugin itself (the separate automatic install below follows detection), MUST NOT write anything on the server, and MUST NOT delay terminal or explorer startup. When that PATH lookup finds no grok, detection MUST fall back to the remote user's install locations `$HOME/.grok/bin/grok`, `$HOME/.local/bin/grok` and `$HOME/.cargo/bin/grok`, in that order, accepting the first one that is an executable regular file, because Grok's installer exposes `~/.grok/bin` only through interactive shell startup files that a non-interactive remote command never reads. The fallback MUST be metadata-only with the same guarantees as the PATH lookup, a grok found on PATH MUST always win over any install location, and a missing, non-executable or non-regular candidate MUST be skipped without failing detection. Whichever executable detection finds MUST be the single grok every consumer uses: the `Grok SSH` offer on the launch bar, the `Grok SSH` launch, the automatic plugin install and the capability report of an attached session MUST NOT disagree, so no consumer may report grok missing when detection found it. Choosing `Grok SSH` MUST start the detected remote grok absolute path with no arguments as SSH-01 defines, and typing `grok` in a remote shell MUST remain valid and MUST NOT be replaced. While remote OpenCode is not connected in the tab, Claude Code is not present in the tab under SSH-11, and the tab's remote target is a living grok process, or the tab's remote shell has at least one open Grok session, the tab MUST use the local Grok Build program label and the official 16px `grok.svg` mark in the leading icon slot, even before any session exists; its tooltip MUST be as `Workspace tab tooltip` of `specs/made-ui-ux.md` defines. When that grok is no longer running and the tab has no open Grok sessions, the tab MUST return to the remote shell label and terminal glyph, unless Claude Code is present, in which case SSH-11 owns them. When remote OpenCode is connected, the label, leading icon and dot MUST stay OpenCode's even when Grok sessions exist. When remote OpenCode is not connected and Claude Code is present under SSH-11, the label, leading icon and dot MUST be Claude Code's even when Grok sessions exist.

Made MUST treat the remote `$GROK_HOME/active_sessions.json` (`~/.grok/active_sessions.json` when `GROK_HOME` is unset on the server) as the inventory of sessions that remote Grok still has open, refreshed about once a second by the owning companion. A row belongs to this tab only when its process id is the tab's managed terminal process or a descendant of it, determined by live remote PID ancestry at read time; a stale, exited or foreign pid MUST NOT count. The inventory supplies session id, directory and attachment order and does not supply status. An unreadable or missing file, a truncated or malformed row, more than one matching interpretation of a malformed row, or a row outside this tab MUST NOT move the explorer or change tab presentation, and ingestion MUST stay bounded. This inventory tier requires no grok-made plugin and no Grok-home write.

Hook ingestion requires a grok-made plugin equal to or newer than the shipped one installed in the remote Grok home: when such a plugin is present, whether the SSH-10 automatic install put it there or the user installed it themselves (in which case Made performs no Grok-home write), Made MUST ingest the remote `$GROK_HOME/made-grok-status.jsonl` lines appended after the current attachment starts, applying the same event semantics as the local contract: session start and prompt submission move the explorer without waiting for the next inventory refresh, a session start shows idle, a prompt submission shows working, questions and permission requests show attention, finished stops and idles show idle, failures show attention, cancellations show idle, session end removes that session's status, and of parallel sessions the tab's one dot shows the most urgent status. Hook data is server-global, so Made MUST apply an event only to a tab whose process ancestry owns that session, and MUST NOT leak sessions, dots or explorer moves between tabs on the same server.

Remote explorer follow MUST behave identically to the local Grok contract: the newest attachment for this tab moves the explorer to that session's directory, a prompt in an older session keeps the explorer there instead of being stolen back, focusing an already-open session without a new attach or prompt MUST NOT move the explorer, and when no Grok session remains open for the tab and no OpenCode, Claude Code, or Antigravity source applies the explorer MUST return to the remote shell-cwd fallback. Remote OpenCode keeps precedence: a connected remote OpenCode session, or its usable sessionless view directory under SSH-06, MUST keep the root and dots. A live owned remote Claude Code session directory, or its agent-view selection, under SSH-11 and a live owned remote Antigravity session directory under SSH-14 MUST also keep the root over Grok, and a usable Grok directory reported while either holds the root MUST be retained until they exit. An open Grok session MUST win over the remote shell cwd only while OpenCode is not connected and the tab has no live owned remote Claude Code session. Every Grok-reported directory MUST be validated against the owning remote authority like any SSH-02 report and MUST NOT be canonicalized, opened or resolved against the host filesystem. Repeated A→B→C switches between Grok sessions, Claude Code sessions, OpenCode sessions and shell directories MUST land on the correct root each time.

Open/close lifecycle MUST be honest: a session appears when it first becomes owned, disappears when its process is gone or its session end is reported, and disconnect or exit clears that tab's stale Grok activity and dots before restoring the presentation above. On reconnect the client MUST discard previous-epoch Grok state and apply a fresh snapshot; events and snapshots from a previous attachment, stale revisions, or identities that do not match the owning tab MUST be discarded, and late or duplicated events MUST NOT double-apply. Corrupt, truncated or oversized ingestion MUST fail bounded and honest without breaking the terminal or filesystem.

Remote Grok activity has exactly two honest capability tiers. Made's own Grok-home write, running the official installer, is automatic: it has no approval card, prompt, setting or per-server/version choice, any previously recorded per-server Grok install approval has no effect, and it is not a precondition for reading hook state that an already-installed plugin supplies. When no grok-made equal to or newer than the shipped one is installed in the remote Grok home, which is the case before the automatic install has completed, when the automatic install failed, or when only an older copy is installed, Made MUST keep the inventory tier: owned session inventory, cwd follow, open/close lifecycle and running indication continue, while hook-driven activity/status dots and prompt-event timing are unavailable; sessions seen only in the inventory MUST show idle, and diagnostics MUST say visibly and honestly that session-status hooks are unavailable and why, without degrading the terminal or filesystem. Made MUST automatically run the official `grok plugin install <staged-plugin> --trust` with the grok executable that detection found, without any prompt or approval, as soon as both of these hold for a server: the companion of the server's current version has been staged under the SSH-06 staging consent, or an existing matching companion has been verified and reused under SSH-06, so that the shipped `plugins/grok-made` package in the private remote version directory has been verified by hash under the SSH-06 staging rules; and remote grok detection under this requirement found grok. Neither condition alone suffices: with no staged or verified companion, including after a refused or cancelled staging consent, which writes nothing as SSH-06 defines, and with a same-version mismatch that still awaits the SSH-06 `Update companion` approval, Made MUST NOT run the installer, and with no detected grok there is nothing to install into. The staged package MUST contain the native session-status hook built for the server's own target, the same Linux glibc or macOS operating system and CPU architecture as the companion staged for that server, with the executable mode SSH-06 requires, so the installed hook runs there with no interpreter or runtime prerequisite. The install MUST run on background work and MUST NOT block, delay or gate terminal or explorer startup, the `Grok SSH` offer or launch, typing `grok` in a remote shell, SSH-06 companion readiness or any remote browse operation, and Grok started before the install completes MUST still start and use the inventory tier. A pre-existing or user-self-installed grok-made equal to or newer than the shipped one MAY supply full hook activity, and because Made then performs no Grok-home write, the installer MUST NOT run. That action MUST be bounded and idempotent per server and version: an installed grok-made version equal to or newer than the shipped one MUST skip the command, a missing or older install MUST run it once, and a newer installed copy MUST be left in place; a failed install MUST NOT be retried in a loop, and only a later explicit attach or companion verification MAY run it again under the same rule. Made MUST NOT run the installer outside this trigger, MUST NOT hand-edit the user's Grok `config.toml` or any other Grok-home file, MUST NOT redirect or set `GROK_HOME` for the remote user, and MUST NOT pass OpenCode's plugin environment to Grok. The installer persistently installs and enables the plugin in the remote user's existing Grok home so existing settings, sessions and authentication remain visible; because plugin hooks attach when Grok starts, they apply only to Grok sessions started after the install, and Made MUST disclose that limit in the remote Grok Build row of the copied diagnostics. The presence or absence of python3 or any other interpreter on the server MUST NOT gate the hook tier or the install, and MUST NOT be reported as a failure reason; uninstall remains the user's own `grok plugin uninstall grok-made --confirm` and Made MUST NOT run it. A failed install MUST still let the user start and use Grok with the inventory tier whenever no grok-made equal to or newer than the shipped one is otherwise installed, MUST be reported as an honest degraded reason, and MUST leave the terminal and inventory follow usable; a refused SSH-06 staging consent leaves no companion and therefore no install, with no Made write on the server.

The diagnostics MUST have the same single Grok Build row for a remote workspace, in the copied report and as the integration notice of `Diagnostics Presentation` in `specs/made-ui-ux.md`, driven by that tab's remote detection, automatic install and running state rather than the host's, using the realized Grok wording for shared states, including the installing, hooks unavailable and ready states, and a bounded honest reason for remote-only states such as inventory-only mode or a failed or absent install, where a failed install names its bounded machine reason (for example the installer's own failure label or that the install needed interactive authentication) and never raw failure text; the installing and ready rows begin with the shared Grok sentence and end with the disclosure that hooks apply only to Grok sessions started after the install; this row MUST be the only place the install outcome is reported, with no separate approval, progress or result card, and MUST stay out of routine chrome. When the SSH session of the tab failed or was lost, the row MUST NOT say that Grok Build or its session failed.

#### Scenario: Remote Grok detection, direct launch and sessionless branding

- Given server A with grok detected on its remote PATH and no session open, and server B without grok
- When the user opens the remote launch choices and chooses `Grok SSH` on A
- Then only A offers the row, the launch starts A's grok executable with no arguments directly in a new tab bound to A and its selected remote directory with no shell first or separate picker, the current tab keeps running, no plugin configuration is injected, the tab is branded `Grok Build` with the official mark before any session exists, and a manual `grok` typed in A's remote shell is not given that argument

#### Scenario: Grok installed only in the user's install location

- Given server A has grok only at `$HOME/.grok/bin/grok`, which its non-interactive remote PATH does not include, and no grok on that PATH, and server B has no grok in any detected location
- When the user selects A on the Open workspace screen, tests the connection, and chooses `Grok SSH`, and the companion is staged or reused so the automatic plugin install runs, then attaches a session
- Then A's launch bar offers `Grok SSH` and B's does not, the launch starts that `$HOME/.grok/bin/grok` binary with no arguments, the automatic install runs with the same binary, the attached session's capability report shows grok present, detection never spawns grok and writes nothing on the server, and claude detection on A is unaffected

#### Scenario: PATH wins and install locations are tried in order

- Given a server with grok both on its remote PATH and at `$HOME/.grok/bin/grok`, a second server with non-executable or non-regular candidates at `$HOME/.grok/bin/grok` and an executable grok at `$HOME/.local/bin/grok`, and a third server with grok only at `$HOME/.cargo/bin/grok`
- When detection runs on each server
- Then the first server uses its PATH grok, the second skips the unusable candidate and uses the `$HOME/.local/bin/grok` binary, the third uses the `$HOME/.cargo/bin/grok` binary, and no grok is spawned or written on any of them

#### Scenario: Inventory-only follow before the plugin is installed

- Given a remote tab whose server has no grok-made equal to or newer than the shipped one installed, because the automatic install is still running, failed or was not reached, with unreadable-inventory, foreign-pid-row and malformed-row variants available
- When sessions start and end for this tab's process tree and the once-a-second inventory refresh runs
- Then owned sessions appear and move the explorer to their directories, foreign, stale and malformed rows change nothing, each owned session shows an idle dot, session end removes the dot and the explorer returns to the remote shell cwd, the inventory read itself installs nothing and asks for nothing, and the terminal and filesystem remain usable

#### Scenario: Automatic install enables hook activity

- Given a supported server with grok present, no python3 or other interpreter installed or on its PATH, no grok-made installed, and a companion of the current version that was just staged under the SSH-06 staging consent
- When Made verifies the staged `plugins/grok-made` hashes, automatically runs the official `grok plugin install <staged-plugin> --trust` with the detected grok executable on background work, and the user starts a new Grok session and submits a prompt
- Then no Grok-specific approval card or prompt ever appears, the install runs exactly once for that version without editing `config.toml`, the new session moves the explorer without waiting for the inventory refresh, its dot shows working and then attention on a question, hooks apply only to sessions started after the install and that limit is disclosed in the copied diagnostics, and the dots match the local Grok Build treatment

#### Scenario: Reused matching companion triggers the install

- Given a server with grok present and no grok-made installed whose matching companion was staged earlier, plus a same-version mismatch variant awaiting the SSH-06 `Update companion` approval
- When the user connects and opens a remote workspace tab and, in the mismatch variant, first refuses and later approves the update
- Then the matching companion is verified and reused without rewriting and the install runs automatically once with no approval of any kind, the mismatch variant runs no install and writes nothing while the update is unapproved, and after the approved update is swapped and verified the install runs automatically once under the same rule

#### Scenario: Staging consent refused means no companion and no install

- Given a server with grok detected, no staged companion and no grok-made installed
- When the user refuses or cancels the SSH-06 companion staging consent
- Then no app-owned remote file is written, no companion and no `plugins/grok-made` package exist on the server, the Grok install command never runs, no Grok-home byte changes, the attempt fails clearly and stays retryable as SSH-06 defines, and no Grok-specific prompt appears

#### Scenario: Automatic install never blocks and reports through diagnostics

- Given one server whose install takes several seconds, and one where the install command fails
- When the tab attaches and the user keeps using the terminal and explorer, chooses `Grok SSH` and types `grok` in a shell before the install ends, then copies the diagnostics report
- Then the terminal, explorer and both Grok launches never wait on the install, a Grok session started before completion starts normally with inventory-tier follow and no hook dots, the Grok row begins with `Installing the Grok Build plugin.` while the install runs and then with `Grok Build session follow is ready.` once the install succeeded and Grok is running, each followed by the disclosure that hooks apply only to Grok sessions started after the install, on the failing server it states that session-status hooks are unavailable because the install failed and ends with the bounded honest reason, the failure is not retried in a loop and never claims hook readiness, and a Grok session started after a successful install produces hook dots

#### Scenario: Staged hook matches each server's target

- Given one Linux glibc aarch64 server and one macOS arm64 server, both supported, with grok present and the companion staged
- When Made stages the shipped package on each and runs the automatic install
- Then each staged and installed grok-made carries the hook built for that server's operating system and architecture, verified by hash and executable mode under SSH-06, and a new Grok session on each server produces hook lines that drive working and attention dots

#### Scenario: Install idempotence and failure keep honest tiers

- Given one server whose installed grok-made equals the shipped version, one with a newer installed copy, and one where the install command fails
- When the companion is staged or reused and detection finds grok on each
- Then equal and newer installs skip the command and stay in place, the failed server records an honest degraded reason, none of them hand-edits Grok configuration or redirects `GROK_HOME`, every variant still lets Grok start with the inventory tier or full hook activity as the installed version allows, and no variant retries in a loop or claims hook readiness it does not have

#### Scenario: OpenCode precedence and Grok tab presentation

- Given a remote tab with a connected remote OpenCode session and two open Grok sessions, and a second remote tab whose OpenCode exited while two Grok sessions remain
- When Grok events and session changes arrive on both tabs
- Then the OpenCode tab keeps the OpenCode program label, icon, dots and root, the other tab shows the Grok Build program label, official mark and Grok dots, each Grok session's directory wins over the shell cwd only in its own tab, and no session, dot or root crosses between the tabs

#### Scenario: Two tabs on one server do not leak Grok sessions

- Given two remote tabs on one server, each with its own Grok session, and the server-global hook log receiving events for both
- When events for both sessions are appended and one tab disconnects
- Then each tab applies only events owned by its own process ancestry, including identical session identifiers disambiguated by ancestry, the disconnected tab clears its stale activity and presentation without touching the other tab, and the surviving tab keeps its own root, dots and terminal

#### Scenario: Disconnect, reconnect and stale Grok state

- Given a remote Grok tab following session B when the SSH transport drops, with hook events appended during the outage
- When the tab reconnects before lease expiry and receives a fresh snapshot
- Then the tab discards pre-disconnect activity and dots, discards events and revisions from the previous attachment, applies the fresh snapshot only after identity and revision checks pass, does not move the explorer for corrupt or truncated ingestion, and preserves terminal continuity under SSH-07

#### Scenario: Remote Grok diagnostics stay honest and out of the chrome

- Given remote workspaces in the inventory-only, installing, ready, not-running and install-failed states
- When the user reveals About diagnostics and copies the report
- Then exactly one Grok Build row per workspace is in the report, driven by that tab's remote state, inventory-only and failure states state the honest reason instead of claiming readiness, no state mentions python3, the card shows the row only in the inventory-only and install-failed states, the row stays out of header/tab/explorer/terminal chrome, and the copied report includes the Grok and OpenCode sentences

### Requirement: Remote Claude Code launch and status (SSH-11)

<!-- specs/ssh-remote-workspaces.md -->
Remote Claude Code support MUST mirror the local Claude Code contract of `specs/claude-code-session-follow.md` for these flows: `Claude Code presence`, `Claude Code launch`, `Program status protocol in the terminal`, the session-only plugin and its `Claude Code session events`, `Claude Code session ownership and liveness`, `Claude Code explorer follow and precedence` including `/cd` follow through `claude agents --json`, `Claude Code agent-view session follow`, `Claude Code tab presentation` including the hook-derived session title and status fallback, `Claude Code channel fallback`, the `Claude Code diagnostics row` and `Claude Code privacy and observation boundary`. In that mirror, "local tab" means the remote tab, the tab's terminal process is the remote managed terminal process that SSH-07's supervisor owns, process ancestry, liveness and the listing are evaluated on the owning server, and every directory is a remote path of that server; the deltas below take precedence over the local wording. Remote claude detection MUST be the same bounded metadata-only remote PATH lookup as SSH-01: it MUST ignore empty and relative PATH entries, MUST NOT spawn claude, MUST NOT check a version, MUST NOT install or load a plugin, and MUST NOT delay terminal or explorer startup.

Choosing `Claude Code SSH` MUST start the detected remote claude absolute path with no arguments directly as a new tab bound to that server and its selected remote directory, with no shell first and no separate folder picker, while the current tab keeps running; that launch MUST NOT receive OpenCode's plugin environment and MUST NOT add any command-line argument; a session opened under SSH-12 starts the same way with only its resume arguments and in the folder that SSH-12 defines. An out-of-date companion that cannot start Claude Code MUST yield the existing update-required state from SSH-06, never a shell fallback. Typing `claude` in a supported remote shell MUST remain valid and MUST NOT be replaced by the menu.

The shipped Claude Code plugin package, with its native session-event hook built for the server's own target (the same Linux glibc or macOS operating system and CPU architecture as the companion staged for that server) and the executable mode SSH-06 requires, MUST be staged and verified as part of the SSH-06 companion artifact set in the private remote version directory, so that the hook runs on the server with no interpreter, language runtime or separately installed package. The staging of the Claude Code package MUST be authorized by the existing SSH-06 per-server/version companion staging consent and needs no separate Claude Code consent; a refused staging consent writes no app-owned remote file, exactly as SSH-06 defines. On the server, Made MUST add the staged plugin's directory to `CLAUDE_CODE_PLUGIN_DIRS` and bind that tab's private remote spool in the environment of every `Claude Code SSH` launch and of every supported remote shell tab, so that `claude` typed in a remote shell loads the plugin as locally typed `claude` does. The variable MUST be composed on the server from the remote user's own value with the local rules: every existing entry kept in its original order, Made's entry added once and not again when already present, and no user entry overwritten, reordered or dropped. The host's value of `CLAUDE_CODE_PLUGIN_DIRS`, the host plugin path and the host spool path MUST NOT be sent to the server. Directly launched remote OpenCode and Grok tabs MUST NOT receive the Claude Code entry or spool binding, and the Grok launch still injects no plugin configuration. When the staged package is missing or unreadable for a tab, including a tab attached to a supervisor started from artifacts that predate the package, Made MUST still start the shell and Claude Code, MUST NOT add an entry that points to it, MUST NOT restart or replace the running supervisor, and MUST record that Claude Code session-status hooks are unavailable for that tab. Made MUST NOT run `claude plugin install` or any `claude` subcommand on the server other than the `claude agents --json` listing below, and Claude Code started on the server outside a Made tab MUST be unaffected. Claude Code parity MUST NOT write anything on the server outside app-owned remote storage: Made MUST NOT create, edit, delete or read any file of the remote user's Claude Code configuration or state, including everything under `~/.claude/**` (the reads of the SSH-12 session list excepted), and SSH-10's automatic Grok install plus SSH-14's automatic Antigravity install remain the only writes outside app-owned storage.

The hook MUST append records to the tab's remote spool with exactly the fields, status derivation, title sanitization, 4 KiB record bound, 1 MiB spool bound and never-block, always-succeed behavior of `Claude Code session events`. Each remote spool MUST be in private app-owned remote storage, never in the workspace or in the remote user's Claude Code home, with directory mode 0700 and file mode 0600, created without following symlinks. The spool MUST be per-session runtime state owned by that tab's supervisor, removed by that supervisor when SSH-07 owned-session teardown ends the tab's managed terminal session and on detached-lease expiry (a Claude Code session ending does not remove it), and swept at helper start only when its owning supervisor is no longer running, leaving every live supervisor's spool intact; while the server is unreachable no removal MUST be claimed. The server side MUST apply only records appended after the tab's managed session started, MUST ignore malformed, truncated or oversized records without moving the explorer or changing presentation, and MUST NOT apply a spool owned by another tab, another Made client, or an earlier managed session.

Ownership and liveness MUST be determined on the server from live remote process ancestry: a session belongs to the tab only when the Claude Code process that ran its hook is that tab's managed terminal process or a descendant of it within 32 parent hops at ingestion; records from a process outside the tab, already exited at first ingestion or unresolvable MUST be ignored, which includes Claude Code started inside a tmux server or another process outside the tab's managed process tree that inherited the tab's environment. Owned processes MUST be checked for exit about once a second, each live owned process MUST have at most one current session, and separate processes MUST remain separate sessions. Hook data from different tabs on the same server, and from different Made clients attached to the same server user, MUST NOT cross tabs.

Only owned-session state MUST cross the SSH transport to the client: session identity, session directory, derived status, the sanitized session title, the recency needed to choose among sessions, and the listing-derived directory and agent-view selection results, scoped to the owning tab, connection epoch and root generation. Prompt text, the protocol `msg` field, notification message text, tool names, inputs and outputs, transcript paths or contents, environment values and any listing field other than `pid`, `cwd`, `kind` and `name` MUST NOT be stored, logged or relayed by the server side and MUST NOT be stored, logged, displayed or copied by the client; the session list of SSH-12 is a separate reading with its own limits and changes nothing here. The client MUST reject relayed state for another tab, a previous epoch or a stale revision, MUST NOT double-apply late or duplicated state, and corrupt, truncated or oversized relay data MUST fail bounded without breaking the terminal or filesystem.

Remote explorer follow MUST apply the local hook-record and listing semantics, including trigger bursts, the listing that confirms the directory of a record, the about 5-second listing age limit and the agent-view selection by the tab's own sanitized and normalized remote terminal title. The listing MUST run on the owning server with the remote claude absolute path found by that server's detection and exactly the arguments `agents --json`, directly without a shell, with standard input closed, as the leader of its own process group, never in parallel with its previous run, killed with its process group after about 2 seconds or when every tab it serves, or the helper, is torn down, and only on the local trigger set for the remote tab, of which the server itself observes a record that names a directory to confirm: the tab starts owning a live session, the user submits input to that tab (Enter or Return, or pasted text containing a newline), or the tab's terminal title, as seen while a Claude Code protocol status is live in that tab, changes. The client MUST detect these triggers for its remote tab, checking input only for a submitted line, and MUST send the server a bounded trigger that carries no input bytes and no title text; one listing worker per server user MUST serve every remote tab of that client on that server, so runs for those tabs never run in parallel and one run serves them all. No listing MUST run while no trigger is pending, an idle live session MUST run none, and when claude was not detected on that server no listing runs and hook-driven follow continues. Any listing failure MUST change nothing. The published listing result kept in private app-owned remote storage MUST be removed when the last supervisor of that server user that can run the listing ends, and swept at helper start when no such supervisor is running. Every reported or listed directory MUST be validated against the owning remote authority like any SSH-02 report and MUST NOT be canonicalized, opened or resolved against the host filesystem; a relative, missing or unreadable directory MUST NOT move the explorer. Under the SSH-09 controlled profile, hook-driven moves and `/cd` follow after Enter MUST appear within the SSH-09 two-second budget, unless no listing answers and the about 3-second wait applies, instead of the local about 250 ms and about one second.

Remote explorer root precedence MUST be: a connected remote OpenCode session directory or its usable sessionless view directory under SSH-06, then the agent-view selection or the live owned remote Claude Code session directory, then live owned remote Antigravity sessions under SSH-14, then open remote Grok sessions under SSH-10, then the latest validated remote shell cwd, then the remote launch directory. A Claude Code directory reported while remote OpenCode holds the root MUST be retained for when OpenCode releases it, a usable Grok directory reported while Claude Code holds the root MUST be retained for when Claude Code exits, and with more than one live owned session the most recently started, prompted or moved session wins. Claude Code presence known only from the status protocol, without a live owned session, MUST NOT move or hold the root. Remote tab presentation MUST be: while remote OpenCode is connected or its directly launched process is alive, OpenCode's label, icon and dots under SSH-06; otherwise, while Claude Code is present, the Claude Code program label, the Claude Code mark, exactly one status dot as `Claude Code tab presentation` defines it (a session the server finds running under another owned session counts with that session's lineage) or exactly one protocol dot, the local status precedence (protocol, then hook-derived, then idle), the local tooltip title rule (the tab's own remote terminal title while a protocol status is live, then the latest owned hook session title, then `Claude Code`) and accessible name, with Grok Build presentation yielding to it; otherwise SSH-10's Grok Build presentation; otherwise the remote shell label and terminal glyph. Every remote tab MUST also carry the SSH host badge, the `SSH: <server display name> (<[user@]host[:port]>)` tooltip line and the `on SSH host <server display name>` accessible-name part defined by `Brand and Workspace Tabs` in `specs/made-ui-ux.md`. The tooltip MUST otherwise be as `Workspace tab tooltip` of `specs/made-ui-ux.md` defines, the server identity MUST remain inspectable under SSH-09, and the OS window title MUST stay `Made`. Repeated switches between OpenCode, Claude Code, Grok sessions and shell directories MUST land on the correct root each time.

Disconnect MUST clear that tab's remote Claude Code protocol status, dots, title and session-driven root before the SSH-07 stale presentation applies. Remote Claude Code and its hooks keep running under SSH-07, and the server side MUST keep that tab's owned-session state while its managed session lives. After reattach, the client MUST discard previous-epoch Claude Code state, MUST apply a fresh snapshot of the tab's live owned sessions, their current directories and hook-derived status only after identity and revision checks pass, MUST wait for a fresh emission rather than replay earlier protocol status, and MUST NOT replay individual records written during the outage. Lease expiry or supervisor loss MUST end the tab's sessions without a successful-reattach claim, under SSH-07.

The diagnostics MUST have the single Claude Code row for a remote workspace, in the copied report and as the integration notice of `Diagnostics Presentation` in `specs/made-ui-ux.md`, with the local states, pills and sentences of `Claude Code diagnostics row`, driven by that tab's remote detection, staged-package state, presence, live owned sessions and observed protocol status rather than the host's: `Checking for Claude Code.` and `Claude Code is not on PATH.` from remote detection, `Claude Code is not running.`, `Claude Code is starting.`, `Claude Code session-status hooks are unavailable.` when the staged package is unavailable for that tab or no live owned session arrived within the grace period, `Waiting for Claude Code status; it appears after the next interaction.` with the inactive pill when the tab attached or re-attached to a Claude Code session that was already live before the attach (the attach-time owned-session snapshot already holds a live owned session) and no status emission has been observed since, ending as soon as one is observed, or when the first hook-derived status change (a non-nested session that starts or whose activity changes) after the attach is at least the grace period old without one, `Claude Code status protocol is unavailable.`, and the ready pill with `Claude Code session follow is ready.` when a live owned session exists and the status protocol is observed. The waiting state is remote-only, MUST NOT cache or replay a status on the server or the client, and MUST NOT apply to a Claude Code that started after the attach. The former remote sentence `Claude Code session-status hooks are unavailable over SSH.` is retired and MUST NOT be shown; a bounded remote-only reason, such as a tab on an older supervisor, MAY appear only in the sectioned diagnostics detail, not in the row sentence. No state mentions python3 or another interpreter, and the row MUST stay out of routine chrome.

#### Scenario: Claude Code SSH row and direct launch load the staged plugin

- Given server A has claude on its remote PATH and a verified staged companion set including the Claude Code package, server B does not have claude, both supported and reachable, and A's remote user has no `CLAUDE_CODE_PLUGIN_DIRS`
- When the user opens each server's remote launch choices and chooses `Claude Code SSH` on A
- Then only A offers `Claude Code SSH`, A's detected claude starts with no arguments directly in a new tab bound to A and its selected remote directory with no shell first or separate picker while the current tab keeps running, that Claude Code loads the server-staged plugin for that session only with a spool bound to that tab, no host path or host variable value is sent, and B's choices omit Claude Code without affecting its terminal

#### Scenario: Shell-typed remote claude and existing plugin directories

- Given a supported remote shell tab on a server whose remote user's `CLAUDE_CODE_PLUGIN_DIRS` already holds two user entries
- When the user types `claude` in that remote shell
- Then Claude Code starts normally, the variable holds the two user entries in their original order plus Made's single server-staged entry, both the user's plugins and Made's plugin load, and no file of the remote user's Claude Code configuration changes

#### Scenario: Remote hook follow and hook-derived status without the protocol

- Given a remote Claude Code session with Made's staged plugin loaded and the status protocol unavailable, for example with `CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1`
- When its session starts in another remote directory, the user submits a prompt, Claude Code requests a permission, the turn stops, and the user renames the session and submits a prompt
- Then the explorer moves to the session's remote directory within the SSH-09 budget, the single dot is idle, busy, attention and idle in turn, the tooltip begins with the renamed title, and the explorer, dots and title of no other tab change

#### Scenario: Remote `/cd` follow through the server listing

- Given a remote tab following a live owned Claude Code session on a server where claude was detected
- When the user types `/cd` to another readable remote directory, presses Enter and submits no prompt
- Then the listing runs on that server, the explorer switches to that remote directory within the SSH-09 budget, the next hook record carrying the same directory leaves it there, and an idle session with no trigger runs no listing

#### Scenario: Remote agent-view session follow

- Given a remote tab with a live owned session, a live protocol status, and a server listing with exactly one background entry named `Spec task` in a remote directory
- When the user opens that session from Claude Code's agent view and the remote terminal title becomes `✳ Spec task`, and later the title changes to `✳ Claude Code`
- Then the explorer follows the background entry's remote directory while the title is unchanged and returns to the owned session's directory after the title change, and duplicate names, no live protocol status or no live owned session select nothing

#### Scenario: Remote precedence matches local precedence

- Given a remote tab with open Grok sessions under SSH-10, and a second remote tab with remote OpenCode connected
- When the user starts Claude Code in each tab and later exits it in the first
- Then the first tab shows `Claude Code`, its mark and only Claude Code dots with the root on the Claude Code session directory while it is present, then returns to `Grok Build`, the Grok mark, Grok dots and the Grok session's directory, and the second tab keeps OpenCode's label, icon, dots and root throughout and moves to the Claude Code session directory if OpenCode disconnects while that session is live

#### Scenario: Foreign, tmux and other-tab processes are not claimed

- Given two remote tabs on one server, a Claude Code started inside a tmux server launched from the first tab's shell, and a Claude Code in a separate SSH login of the same server user with a copied spool binding
- When each Claude Code fires hook events
- Then each tab applies only sessions owned by its own managed process ancestry, the tmux and foreign sessions are claimed by no tab, and no label, dot, title or explorer root crosses between the tabs

#### Scenario: Remote disconnect and reconnect

- Given a remote tab following Claude Code session B with a busy dot when the SSH transport drops, while the remote Claude Code keeps running and its hooks report a prompt and a shell-command `cd` directory change during the outage
- When the tab reconnects before lease expiry
- Then the disconnect clears the Claude Code status, dots, title and session-driven root, no stale dot or previous-epoch state is applied after reconnect, the fresh snapshot after the completing resnapshot frame restores the session's current directory and hook-derived status, protocol status waits for a fresh emission, no outage record is replayed individually, and the same PTY session is preserved

#### Scenario: Out-of-date companion and older supervisor

- Given a server whose staged companion predates the Claude Code package, and separately a tab still attached to a supervisor of an older Made version (a same-version supervisor started from older artifacts is an accepted residual, relying on every release being strictly newer than the last, which the tag-driven release enforces; see the proposal decision index)
- When the user chooses `Claude Code SSH` on the first server, and types `claude` in the older tab's shell
- Then the first shows the existing SSH-06 update-required state without starting a shell or other program and writes nothing for Claude Code before an approved update, any approved update follows the SSH-06 staging rules, and the older tab keeps running unchanged with Claude Code started without a Made plugin entry and its diagnostics row reporting session-status hooks unavailable

#### Scenario: Staging consent declined

- Given a server with claude on its remote PATH and no staged companion
- When the user refuses the SSH-06 companion staging consent, which covers the Claude Code package
- Then no app-owned remote file is written, the attempt fails clearly and stays retryable as SSH-06 defines, and no Claude Code plugin, spool or hook exists on the server

#### Scenario: Remote hooks disabled keep protocol status only

- Given remote claude 2.1.295 or later started with `--bare` in a supported remote shell tab outside tmux
- When Claude Code sends the capability probe, emits `working`, `blocked` and `done`, sets its window title, and later exits
- Then Made answers the probe through that remote terminal, the tab shows `Claude Code`, the Claude Code mark and one dot that is busy, attention and idle in turn, the tooltip starts with the sanitized remote title, the explorer stays on the remote root chosen without Claude Code, the diagnostics row reports session-status hooks unavailable, no other tab changes, and after exit the tab returns to the remote shell label and terminal glyph

#### Scenario: Claude missing or undetected on the server

- Given server A without claude, and server B where the bounded detection did not find claude but the user's interactive remote shell PATH starts a claude
- When the user opens launch choices and works in remote shells on both
- Then neither offers `Claude Code SSH`, A's diagnostics row says `Claude Code is not on PATH.`, B's shell-typed Claude Code still loads the staged plugin and follows hook records, no listing runs on B, and no terminal or explorer behavior breaks on either

#### Scenario: Remote listing failures change nothing

- Given a remote tab following a live owned session, and a server listing that exits non-zero, times out, prints malformed output or has no entry for the session's pid
- When hook records with new remote directories arrive
- Then the explorer follows each of them about 3 seconds after its record, or at once where the server has no `claude` to run, and no listing failure itself moves the explorer or changes presentation

#### Scenario: Remote directories are validated on the server

- Given a remote session whose hook records or listing report a relative path, a missing remote directory, an unreadable remote directory, and a path that exists only on the host
- When the reports are ingested
- Then none moves the explorer, nothing is opened or resolved on the host, and nothing in the report is executed

#### Scenario: Remote privacy markers never retained or relayed

- Given remote Claude Code sessions whose prompts, permission notifications, protocol `msg` fields and tool data contain unique marker strings
- When every remote spool, relay frame, server-side log, client log, diagnostics row and copied diagnostics report is searched
- Then no marker string is found, and the remote user's Claude Code configuration and state files are byte-for-byte unchanged and were not read by Made

#### Scenario: Staged hook matches each server's target

- Given one Linux glibc aarch64 server and one macOS arm64 server, both supported, with no python3 or other interpreter on PATH
- When Made stages the companion set on each and a remote Claude Code session starts there
- Then each staged Claude Code package carries the hook built for that server's operating system and architecture, verified by hash and executable mode under SSH-06, and the hook writes owned records that move the explorer and drive the dot

#### Scenario: Remote Claude Code diagnostics

- Given remote workspaces where claude is undetected, not running, started less than about 10 seconds ago with no live owned session, running with `--bare` for longer than the grace period, running with a live owned session and no session-level emission for longer than the grace period, and running with a live owned session and observed emissions
- When the user copies the diagnostics report
- Then each row is driven by that tab's remote state with `Claude Code is not on PATH.`, `Claude Code is not running.`, `Claude Code is starting.`, `Claude Code session-status hooks are unavailable.`, `Claude Code status protocol is unavailable.` and the ready pill with `Claude Code session follow is ready.` respectively, no row mentions an interpreter, the rows stay out of routine chrome, and the card shows only the two that report something unavailable

#### Scenario: Remote Claude Code login opens only after confirmation

- Given a `Claude Code SSH` tab, or claude typed in a remote shell, that starts a login and runs `$BROWSER` with its sign-in URL
- When the request reaches the attached client
- Then the tab shows the URL card `from <server>` with the host emphasized, the host browser opens that URL only when the user chooses Open, Copy places the URL on the host clipboard, and when the client is detached the helper fails so claude prints the URL in the terminal instead

### Requirement: Remote Open workspace browsing and Git parity (SSH-12)

When the user selects an SSH host on the Open workspace screen, Made MUST connect to that server under the SSH-01 authentication and host-trust rules: an unknown host MUST show the OpenSSH fingerprint and require explicit approval, a changed trusted key MUST be refused, interactive prompts MUST work, and cancelling MUST stop only that attempt while the screen, Local and every tab stay usable. Browsing MUST use the server's companion helper under the existing SSH-06 per-server/version staging consent; when consent is needed it MUST be requested with the existing consent flow, and refusal MUST write nothing and show an actionable non-blocking reason in the screen's notice line while the host stays listed and selectable. Every connection, consent, staging, browse-open and browse-operation failure MUST be shown in that notice line as `Open Workspace Screen` defines.

Remote browsing MUST be an explicit grant scoped to one screen instance and one server user, separate from every tab's root grant. It MUST permit only: listing a directory's entries with their kinds (the screen shows folders) under the 1000-entry cap, checking that an absolute path is an existing readable directory for the address bar and for launch, and the existing read-only Git operations (top level, branch, git and common directory, worktree list, commit id and subject, status) for the launch target and for the worktree paths the repository reports, each hardened as `Hardened read-only git reads` requires, with at most one git read of the grant in flight at a time. It MUST also permit deleting one linked worktree the user confirmed, as `Open Workspace Git Indicator and Worktrees` defines, and, for `Open Workspace New Worktree`, reading the branch list of the launch target's repository with the hardened branch-list read and creating one worktree the user asked for, at the path the server derives, with at most one such write of the grant in flight. It MUST also permit reading the session list of the integrated programs detected on that server, for that server user, by the companion on the server and within `Session list reading boundary` of the UI spec, with at most one such read of the grant in flight, and checking, before a session is opened, whether its folder is a readable directory, is missing or is not readable, and that its program is present, without starting it. It MUST also permit deleting one listed session the user confirmed, by its program and identifier only, on the server and as `Open Workspace Session Deletion` of the UI spec defines, with at most one such deletion of the grant in flight and without holding up other requests. It MUST also permit asking the sources of `Active session sources` of the UI spec what is active, with at most one such request per program of the grant in flight and without holding up other requests, stopping the session of such a deletion as `Active session deletion` defines, opening a tab attached to an active session after the folder and program check above, and asking which sessions go on without a Made (SSH-20). Except for that reading, whose only result is the list, it MUST NOT read or preview file contents, and, those writes apart, it MUST NOT write anything outside app-owned remote storage, start a terminal session or a TUI, or apply results to any tab. The grant MUST end when the screen closes, another host is selected, or the server record is removed; ending it MUST NOT affect any tab on that server. The session list reply MUST carry only the fields that boundary names plus whether each folder is a readable directory, MUST be limited to 200 sessions with bounded text, and MUST be validated again by the client, including every identifier; the reply about active sessions MUST carry only the fields that `Active session sources` allows, for at most 100 sessions, under the same bounds and checks; the server's clock MUST NOT distort ages by more than the difference the client can correct from the reply. Every path MUST be validated on the remote authority and MUST NOT be canonicalized, opened or resolved against the host filesystem; server-supplied names and paths MUST be displayed sanitized and never executed or used as options. Requests and replies MUST be bounded; malformed, oversized or stale replies (previous host, connection epoch, root or launch target) MUST be discarded without blocking the UI.

Remote Open workspace work MUST be asynchronous and bounded under SSH-09: a slow, stalled or failed server MUST NOT block selecting Local or another host, keyboard navigation, Escape/Close, or input, tab switching and Explorer controls in existing workspaces. The git indicator, Worktrees list, preselection, change pills, missing-worktree handling and read-only rules of the UI spec MUST apply to SSH hosts using metadata read on the remote authority, with no remote write and no worktree management other than that deletion and that creation; missing remote git or a non-repository MUST degrade as locally. A remote launch from the screen MUST bind the new tab to that server and the effective launch path, which MUST be revalidated on the server at launch; a directory that vanished or became unreadable MUST cause a contextual failure with no local execution and no other server substituted, except that a listed session whose folder vanished opens as below.

Opening a listed session of an SSH host MUST follow `Open Workspace Session Resume` of the UI spec: the program detected on that server is started there, in the session's folder or, when that one no longer exists, in the home folder of the server's user, and both the folder and the program are checked on the server before the launch, as that program's SSH launch with only its resume arguments. The new tab MUST have the persistence, reattachment, exit and follow-up shell behavior of that SSH launch; a reattachment MUST NOT start the session again. A companion that lacks the session list or the resume launch MUST yield the existing SSH-06 update-required state in the sessions side, never a launch without the session, and MUST leave browsing and launching as they are.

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

#### Scenario: Remote session list

- Given connected server A with claude, codex and opencode detected and sessions of each, Local with other sessions, and server B not connected
- When the user selects A, then B, then Local
- Then A shows only A's sessions with folders shortened by A's home, read by the companion on A with nothing written there; B shows its connection state and then its own list once connected; Local shows only this computer's sessions; and a late reply of A changes nothing

#### Scenario: Remote session resume and reconnect

- Given a listed Claude Code session of server A in `/srv/app`
- When the user activates it, the connection then drops and is restored, and the user later exits Claude Code
- Then claude starts once on A in `/srv/app` with only `--resume` and the identifier, the tab reattaches to that running program without starting it again, and the exit offers what `Claude Code SSH` offers; nothing runs on the host

#### Scenario: Remote session failures stay contained

- Given in turn a companion without session support, a folder that became unreadable on the server after listing, a stalled session read and a hostile reply with 10,000 sessions, option-like identifiers and escape sequences in titles
- When the user opens the sessions side and activates a row where there is one
- Then the side asks for the update, the launch fails in the notice line with nothing started, the read fails after its limit while folders stay browsable, and the hostile reply is rejected within bounded work

### Requirement: Remote Git parity (SSH-04)

Git metadata/status, change diffs and the branch list MUST be observed on the remote authority, off the UI thread, for the selected remote root only. The existing Explorer/Source Control view switching, `REPOS` head, branch/detached-id/subject, linked-worktree icon (per `Git view head label`), grouped Merge/Staged/Changes/Untracked sections, counts, status dots/ring colors, the change diff view, the branch switcher, the discard actions of `Git view discard actions`, and the indicators, strip, operations and automatic fetch of `Git sync indicators`, `Git sync strip`, `Git sync operations` and `Automatic fetch` MUST apply to remote workspaces. Root-relative filtering, ignored-path omission, partially staged/conflict handling and stale-generation rejection MUST remain. Only a closed Git operation surface is permitted: the hardened reads of `Hardened read-only git reads`, including change diffs and the branch list, the branch switch, branch create and branch delete of `Source control writes limited to branches`, hardened as `Hardened git branch writes` requires, the deletion of a branch on its remote of `Branch switcher`, hardened as `Hardened git network operations` requires, the working-tree restore and unstage of `Git view discard actions`, hardened as `Hardened git discard writes` requires, and the fetch, fast-forward-only pull, push and publish of `Git sync operations`, hardened as `Hardened git network operations` requires, each executed on the remote authority. A remote sync operation MUST use only the git, configuration and credentials of the server's user; Made MUST NOT make a network connection of its own for it, and git on the server connects to the hosts the server's configuration and the repository's remote name. Automatic fetch of a remote repository MUST be scheduled and asked for by the client under `Automatic fetch`; the server MUST NOT run a timer or start a fetch by itself, and an automatic fetch MUST carry its 120-second bound to the server, which MUST stop it there when the bound passes, whether or not the connection is still alive. The untracked-file deletions of `Git view discard actions` MUST be executed on the server as permanent deletions under SSH-03's deletion rules, inside the remote root. Commit, stage, any unstage or discard other than those of `Git view discard actions`, `git clean`, reset, merge, rebase, a merge or rebase pull, a forced push, a push of tags or of any branch other than the current one, pruning, submodule fetch or update, a forced switch, a forced branch deletion without the second confirmation of `Branch switcher`, worktree creation/removal and arbitrary Git argument execution MUST NOT be added. This limit covers the tab's remote Git view; the Open workspace worktree deletion and creation under SSH-12 are the only remote worktree writes. A remote branch operation, discard or manual sync operation whose connection is lost before its result arrives MUST be reported as having an unknown outcome until git state is read again after reconnect, and MUST NOT be retried automatically; for an Undo all this covers every step not yet reported. A remote branch write, discard or manual sync operation that outlasts the client's RPC bound while the connection is alive MUST be shown as still running, never as failed or of unknown outcome, and its result MUST be delivered when it finishes. When the server's companion helper does not support change diffs, branch operations, discards or sync operations because the user declined its approved update under SSH-06, those actions MUST be unavailable with a program-neutral reason while the existing remote git view keeps working; without sync support the strip MUST show its controls disabled with that reason on any branch, since the remote count cannot be read, no caret is shown, and no automatic fetch runs. An automatic fetch lost with its connection is a failure under `Automatic fetch` and is not retried before its next due time. An open remote diff MUST be read again when its own file changes, when the status changes, or when either may have changed unseen, and MUST NOT be read again or marked stale because a git refresh that says the same as before ran. A tab that is hidden MUST NOT ask for its diff; what came due meanwhile MUST be read once when the tab is shown. A diff read that is not answered in time MUST show `Diff unavailable` and rest for 30 seconds, doubling with each one in a row up to 300 seconds: after one, the periodic check and what came due during that read wait, while a known or possible change that comes up afterwards is read at once; after two in a row, every reason waits. A diff result or a new connection ends the rest, and a read lost with its connection is not one that timed out: it is read again after the reconnect. For a remote diff this is how `Git change diff view` keeps its promise to update or show that it is stale: a known change marks the diff stale until it is read, also in a hidden tab, and while it rests `Diff unavailable` stands in place of the content, so no outdated content is shown as current. Missing Git/non-repository roots MUST degrade as locally, without preventing file browsing or terminal use.

#### Scenario: Remote repository and worktree presentation

- Given a remote repository fixture with staged/unstaged/untracked/conflicted/ignored paths, changes outside the selected subdirectory, a linked worktree and a detached HEAD variant
- When the user switches between remote tree and Source Control, inspects the head/subject and opens eligible rows
- Then existing local sections/counts/icons/status and diff semantics apply using remote metadata, outside-root and ignored paths are not exposed, no host repository is used, and no remote git write happens unless the user starts one from the branch list, an Undo action or the git sync strip, or an automatic fetch runs under `Automatic fetch`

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
- When the user switches, creates, deletes the merged branch and tries to delete the unmerged branch from the branch list, without the second confirmation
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

#### Scenario: Remote sync operations

- Given a remote repository on a branch 1 ahead and 2 behind its upstream, then a clean branch 0 ahead and 2 behind, a server user with its own SSH key for the git host, and a `pre-push` hook that writes a marker
- When the client shows the tab, the user fetches and turns automatic fetch on and it then comes due, and the user pulls the diverged branch, then pulls the clean branch, then pushes
- Then the fetch, pull and push run on the server with the server user's key, the diverged pull is refused, the clean pull fast-forwards, the push succeeds without force, no marker is written, no host credential or agent reaches the server, and the server starts no fetch on its own

#### Scenario: Connection lost during a push

- Given a remote push in flight
- When the SSH connection is lost and later reconnects
- Then the strip reports that the outcome is unknown, nothing is retried, and after reconnect the counts read from the server show whether the push landed

#### Scenario: Older companion without sync support

- Given a server whose companion helper predates sync operations because the user declined its update
- When the user opens the git view of a repository with an upstream
- Then the existing git view works, the strip shows its controls disabled with a program-neutral reason that the updated server helper is needed, no caret is shown, and no automatic fetch runs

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

### Requirement: Remote Antigravity parity (SSH-14)

Remote Antigravity on a saved SSH server MUST mirror the local contract. `PROBE` in `made-platform/src/ssh.rs` MUST append a 7th output line for `agy`, resolved via `command -v agy` on the sanitized non-interactive remote `PATH` with fallback to `$HOME/.local/bin/agy`; client probe parsers MUST accept 6-line replies from older probes as `agy` absent (`None`). `made-remote/src/antigravity.rs` MUST expose one single `detect_antigravity` resolver shared across capabilities, launch, and `--install-antigravity-plugin`, reading `HOME` from the companion `Environment` (same rule as `made-remote/src/grok.rs`). `SshCommand::InstallAntigravityPlugin` MUST invoke `made-remote --install-antigravity-plugin` with the same hardened stdin validation (`version`, `target`), idempotence, password-cache-only login, and bounded failure reasons (`timeout`, `lock-timeout`, `install-failed`, `needs-interactive-auth`) as `GROK_PLUGIN_INSTALL`, with no separate consent card and no edits to `~/.gemini/antigravity-cli/settings.json`. The SSH companion stage set MUST add the 4 `plugins/antigravity-made` artifacts (`plugin.json`, `README.md`, `hooks.json`, `bin/made-antigravity-status` mode `700`), bringing the set from 14 to 18 artifacts. Additive major-1 protocol operations MUST match `ClaudeSessionSnapshot`/`ClaudeSessionInfo` shape: `AntigravityState` (client request), `AntigravitySnapshot { snapshot: AntigravitySessionSnapshot }` (reply), and `AntigravityEvent { snapshot: AntigravitySessionSnapshot }` (unsolicited push), where `AntigravitySessionSnapshot` carries `revision: u64` (positive, monotonic per epoch), `hooks_available: bool`, and `sessions: Vec<AntigravitySessionInfo>` (bounded by `MAX_SESSIONS`, unique bounded `session_id`, `pid: u32`, optional `cwd: RemotePath`, `activity`, `recency: u64`, `nested: bool`), plus `LaunchTarget::Antigravity`. The client MUST gate sending `AntigravityState` and `LaunchTarget::Antigravity` on `antigravity_ops_supported` (`Capabilities.helper_version`, identical rule to `claude_ops_supported` / `claude_ops_supported_by`); an older supervisor MUST yield `UpdateRequired` on `LaunchTarget::Antigravity` and degrade diagnostics to hooks unavailable. No separate `Capabilities` boolean is added. Remote tab presentation, explorer follow, precedence (`OpenCode` > `Claude Code` > `Antigravity` > `Grok Build` > shell), clean exit to shell (`SSH-05`), and waiting-for-status on reattach MUST match the local contract.

#### Scenario: Remote detection finds agy in ~/.local/bin and stays compatible with 6-line probes
- Given an SSH server whose non-interactive `PATH` omits `~/.local/bin` and where `$HOME/.local/bin/agy` is executable
- When the SSH probe runs
- Then line 7 reports that absolute path, the host button shows the Antigravity mark, and the launch bar offers `Antigravity SSH`; a 6-line probe reply parses cleanly with `agy` absent

#### Scenario: Remote install is idempotent and non-blocking
- Given the 18-artifact SSH companion is staged and remote detection found `agy`
- When Made triggers `SshCommand::InstallAntigravityPlugin`
- Then missing or older versions are installed once, equal or newer versions are skipped, failures end with a bounded reason without prompting or blocking `Antigravity SSH`, and no separate consent card is shown

#### Scenario: Older supervisor version is gated safely
- Given a client connects to an older supervisor whose `Capabilities.helper_version` does not pass `antigravity_ops_supported`
- When a remote tab opens or the user tries `Antigravity SSH`
- Then the client sends no `AntigravityState` operation, degrades the diagnostics row to hooks unavailable, and treats `LaunchTarget::Antigravity` as `UpdateRequired`

#### Scenario: Loopback SSH parity suite covers Antigravity
- Given `tests/ssh/parity.py` runs with a fixture `agy` binary over a loopback `sshd`
- When the Antigravity parity scenarios execute
- Then detection, 18-artifact staging/update replacement, install idempotence, direct launch, metadata-only event relay, ownership isolation, clean exit to shell, and teardown with zero orphan processes all pass

### Requirement: Remote commit history (SSH-15)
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

### Requirement: No dead process left on the server (SSH-16)

Closing an SSH tab or a folder browse, in order and with the connection working, MUST leave no process of Made on the server, dead ones included, except those of a session that goes on under SSH-20, also where process 1 of the server collects none. This MUST hold when Made quits with such connections open, as far as they end within the time that quitting gives them. Closing a tab or quitting Made MUST NOT wait longer for it than SSH-07 allows. While a Linux tab is open, a process that a program in the tab left without a parent MUST be collected within 30 seconds after it ends; it MUST NOT be ended by this, and closing the tab MUST treat it as before. A write of the user that goes on after the close (SSH-07) MUST NOT be stopped by this requirement.

Accepted limits: a dead process can remain after a connection that was lost, after one that was cancelled before the server answered, and for a program that ends after its tab closed or for a helper such as `git` that was still running at that moment; and the tab's supervisor itself where a write of the user kept it running for more than a few seconds after the close.

#### Scenario: Closing tabs in a container without an init
- Given a container whose process 1 is `sleep`, and an SSH tab with a shell that finished starting
- When the user closes the tab, five times over
- Then no process of Made remains in the container, dead or alive

#### Scenario: Browsing folders
- Given the same container
- When the user opens and closes the folder browser of that server ten times
- Then no process of Made remains

#### Scenario: Quitting
- Given an open folder browse of that container
- When the user quits Made
- Then Made ends in the usual time and the server keeps no process of it

#### Scenario: Orphan of a program in the tab
- Given an SSH tab in that container
- When a command in its shell starts a background process that loses its parent and ends later
- Then its entry is gone within 30 seconds, and the shell and its other processes go on

#### Scenario: Results are not lost
- Given a tab in which git runs often and the terminal's program exits with code 3
- When orphans are being collected at that time
- Then every git result arrives and the tab reports the exit code 3

### Requirement: Browser parts of the companion (SSH-17)

The plugin packages staged on a server MUST each carry the `made-browser` skill with its helper, built for the server's platform and the same version, under the staging, verification, consent and replacement rules of SSH-06 and SSH-08. The five packages gain `skills/made-browser/SKILL.md`, `skills/made-browser/bin/agent` and `skills/made-browser/bin/made-browser` (mode `700`), which brings the staged set from 22 to 37 artifacts. An installed plugin of the same version without the skill MUST be treated as older. `agent-browser` itself MUST NOT be part of the staged set: it is sent only under AB-16. Support for the browser MUST be announced by the companion as an additive capability of protocol major 1; a client MUST send nothing of the browser to a companion that does not announce it, and a companion MUST send none to a client that did not ask.

#### Scenario: Skill reaches the server
- Given a server without a companion
- When the user approves its installation and starts any of the five agents in a tab
- Then that agent has the skill `made-browser` and its helper runs on the server

#### Scenario: Older companion
- Given a companion that does not announce the browser
- When this Made opens a tab with it
- Then it works as before and no message of the browser is exchanged

### Requirement: Replaced versions leave the server (SSH-18)

When an SSH tab opens, Made MUST remove from the server, in the background, the releases of its server part that are older than the one the tab runs. The tab MUST NOT wait for it, and a failure MUST NOT affect the tab. No separate consent is needed: SSH-06's consent covers these app-owned files, and its rules for a differing set of the same version are unchanged.

A release MUST be kept while a process that the server lets Made see runs a program from it or names it in its arguments or environment, and for 10 minutes after a tab was last opened with it or it was last stored. Made MUST remove only private folders of the connected user that lie directly in its own folder of versions, are no links, and are named by a plain release number lower than its own, and what is left of such a removal that was interrupted. Development builds MUST remove nothing.

When the connection of the `Open workspace` screen to a server ends, the next connection MUST check that its version is stored there and, under SSH-06, store it again if it is gone.

Accepted limits: a use that the server cannot see, such as a tab on another computer that shares the home folder, does not protect a release; and a Made up to 0.8.2 that stays open while its release is removed cannot browse that server from the `Open workspace` screen until it is restarted or the server's entry is edited.

#### Scenario: Update
- Given a server that holds releases 0.8.0 and 0.8.1, unused for more than 10 minutes, and 0.9.0
- When the user opens an SSH tab with Made 0.8.2
- Then 0.8.0 and 0.8.1 are removed, 0.8.2 and 0.9.0 stay, and the tab opens as fast as before

#### Scenario: Release in use
- Given a tab of Made 0.8.1 that is open for more than 10 minutes, or a background Claude Code session that keeps the plugin path of 0.8.1
- When a tab opens on that server with Made 0.8.2
- Then 0.8.1 stays, and it is removed when a tab opens after that use ended

#### Scenario: Release about to start
- Given another computer whose Made 0.8.1 stored its release on the server a minute ago and starts it next
- When a tab opens there with Made 0.8.2
- Then 0.8.1 stays

#### Scenario: Files that are not a replaced release
- Given a link, a folder that others can read, a development build and Made's other data in the folder of versions
- When a tab opens
- Then all of them stay

#### Scenario: Release removed while the app is open
- Given the `Open workspace` screen of an app whose release was removed from the server
- When the connection fails and the user selects the server again
- Then the release is stored again and the folders are listed

### Requirement: Remote explorer worktrees view (SSH-19)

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

### Requirement: Work goes on without Made (SSH-20)

The session of an SSH tab MUST go on on its server when Made quits, crashes or loses its computer or network while the session works: its agent produces an answer, has background work or waits for the user inside an answer, or its shell runs a command in the foreground. This MUST need no question, setting or other program. When Made quits, a session that does not work ends as SSH-07 defines. Closing the tab of a terminal that was opened without an agent MUST do the same as quitting does for it: a command that its shell runs goes on on the server, which decides that when the tab closes, and otherwise the session ends. The tab of an agent follows CV-15 of `specs/chat-view.md`. An agent whose state its server part cannot know, such as one in the terminal without Made's hooks or status reports, counts as one that does not work. Codex in the terminal does not tell when it waits for the user: it counts as working, and is listed so, until its answer ends.

Without Made, a session MUST go on for as long as its agent works or its command runs, and for 24 hours from the time at which it began to wait for the user. An agent that has finished after Made quit MUST end within about a minute, and its conversation stays in the agent's own store. A shell whose command has finished, and any session that Made left without a word, stays for 24 hours, so that what it shows can be read.

The session list of `Open workspace` MUST show, for the selected server, the sessions of its user that go on without a Made: those that Made left, those without a connection, and those whose connection has been silent for 5 minutes. They are active sessions in the background (`Open Workspace Active Sessions`), a plain terminal included, also on a server without an agent. A terminal without an agent is named by its folder, as its tab is. A session of a tab of this window is not listed as another, and a session whose supervisor is gone is not listed. Made on any computer that signs in as the same user of the server MUST be able to open them, without anything stored on that computer.

Opening such a session MUST bring back the same process, in the mode in which it was, and MUST NOT start the agent, resume the conversation or ask about its folder first. The terminal comes back as after a reattachment. The chat MUST show the conversation as far as the server keeps it, with the answer in progress and the requests that wait, which can be answered. The Made that had the session before MUST lose it: it says so as for a session that is gone, and does not take it back by itself. Messages that waited in that Made and had not been sent to the server are not known there. A message that was sent and that the agent has not accepted, or refused, MUST be shown with its reason. A tab that closes before it has shown what runs in the session, in the chat the conversation, MUST leave the session as it was. A chat whose server part is from a version of Made with another form of the chat MUST be listed and MUST NOT open; its row says that the other version has to open it. Its terminal opens.

The row of a terminal without an agent MUST offer to stop it, after a confirmation. The server MUST then end that session with the command that runs in it, and only if it is still the one that was listed: not when a Made has it, had it since, or an agent runs in it by now. Made MUST take the row away only when the server confirmed the end, and otherwise say that it did not.

What another Made needs to take a session over MUST be kept only in a private file of the server's user, with the session's own runtime files, and MUST be handed out only to a connection that signed in as that user. It MUST name only the session's secret, program, conversation identifier, folder, state and times; it MUST NOT hold a title or anything that the user or the agent wrote. The secret MUST NOT be written to a file, log or diagnostics on the user's computer, nor to an argument or environment of a process. Whoever can read the files of that user on the server can take its sessions over, as they could act as that user anyway.

A session's process MUST prove that it knows the secret before the secret or anything else is sent to its address, because after a restart of the server that address can belong to a program of another user; a session whose address does not prove it counts as gone. The computer MUST refuse a whole list with an invalid conversation identifier, a session twice or more than 64 sessions. A private file that could not be written MUST be written again while its session lives.

#### Scenario: Quit while the agent works
- Given an SSH chat with an answer in progress
- When the user quits Made and the agent goes on to write and then asks for a permission
- Then the agent keeps working on the server without Made, and the request waits for up to 24 hours

#### Scenario: Quit at rest
- Given an SSH tab whose agent rests, and one with an idle shell
- When the user quits Made
- Then both sessions end and nothing of them stays on the server

#### Scenario: Made crashes
- Given an SSH tab with an agent in the terminal
- When Made is killed or its computer is switched off
- Then the program goes on, and another start of Made can open it with what its screen shows by then

#### Scenario: Find a session again
- Given an agent and a shell command that went on after Made quit
- When the user opens `Open workspace` later, also on another computer, and selects the server
- Then both are listed as `In background · Running`, and only the shell has a trash button

#### Scenario: Close a terminal
- Given an SSH terminal whose shell runs a command and one whose shell rests
- When the user closes both tabs
- Then the first goes on on the server and is listed there by the name of its folder, and the second has ended

#### Scenario: Stop a terminal
- Given a listed terminal that goes on, and another that a second Made has opened since the list was read
- When the user confirms to stop each
- Then the first ends with its command and leaves the list, and the second goes on and the notice line says that it was not ended or that its end was not confirmed

#### Scenario: Take a session over
- Given a listed chat with an answer in progress and a request
- When the user opens it
- Then the same agent is there with the whole answer and the request, no question is asked, and the user can answer the request

#### Scenario: Work ends without Made
- Given an agent that finishes its answer after Made quit
- When about a minute has passed
- Then its session has ended, and the conversation is among the recent sessions

#### Scenario: Another program has the address
- Given a session that ended with a restart of the server, and a program of another user that now listens at its address
- When Made lists the sessions, or a tab or another Made tries to go on with it
- Then the session is not listed, the attempt says that it is gone, and that program receives no secret

#### Scenario: Another version
- Given a chat that went on from a version of Made with another form of the chat
- When the user finds it in the list
- Then the row does not open and says that the other version has to open it
