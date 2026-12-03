# Change Spec: explorer-git-sync

This delta adds to `specs/made-ui-ux.md` the requirements `Git sync indicators`, `Git sync strip`, `Git sync operations`, `Automatic fetch` and `Hardened git network operations`. It modifies `specs/made-ui-ux.md` (`Explorer and source-control icons`, `Minimal Workspace Layout`, `Source control writes limited to branches` and `Hardened read-only git reads`), `specs/opencode-session-follow.md` (`Security and Local-Only Integration`) and `specs/ssh-remote-workspaces.md` (`Remote Git parity (SSH-04)` and `Remote security and private state (SSH-08)`). It removes nothing. `Explorer and source-control icons` replaces the realized requirement. `Minimal Workspace Layout` replaces the text of the active change `explorer-editing-and-git-actions`. `Source control writes limited to branches`, `Hardened read-only git reads`, `Security and Local-Only Integration`, SSH-04 and SSH-08 replace the text of the active change `git-discard-and-rich-preview`, which itself builds on `explorer-editing-and-git-actions`. Each MODIFIED requirement below replaces its source requirement in full, scenarios included; text not named in the proposal's change list is verbatim. This change MUST be archived after `explorer-editing-and-git-actions` and `git-discard-and-rich-preview`; if their text for any requirement modified here changes before this change archives, this delta MUST be reconciled first. `Branch switcher`, `Hardened git branch writes`, `Hardened git discard writes`, `Source-control ring colors`, `Keyboard Focus and Accessibility`, `Responsive and Motion` and the requirements of `specs/resource-efficiency.md` are not modified; the requirements below add to them without relaxing them, except that `Hardened git network operations` sets its own rules on repository configuration, filter drivers and transports for sync operations, which are neither branch writes, discard writes nor reads.

In this delta, the current branch is the local branch HEAD points to; there is none while HEAD is detached. The upstream of the current branch is the remote-tracking reference its git configuration names (`branch.<name>.remote` and `branch.<name>.merge`); it is present when that reference exists in the repository. Ahead is the number of commits reachable from HEAD and not from the upstream; behind is the number reachable from the upstream and not from HEAD. A sync operation is a fetch, pull, push or publish of `Git sync operations`, started by the user or, for fetch only, by `Automatic fetch`. The sync remote is the remote of the upstream when there is one; otherwise it is `origin` when that remote exists, otherwise the only remote, otherwise there is none. A branch whose `branch.<name>.remote` is set to something other than the name of a configured remote (for example a URL) has a foreign upstream: it has no present upstream and no sync remote. A name read from git configuration and used as a git operand (remote name, branch name, upstream branch) is valid when it is non-empty, does not start with `-`, and contains no whitespace or control character; a remote name must also not contain `=`.

## ADDED Requirements

### Requirement: Git sync indicators

When the explorer root is a known git worktree whose current branch has a present upstream, the source-control icon MUST show an up caret while ahead is greater than zero and a down caret while behind is greater than zero, both at once when both are. Each caret MUST be a filled triangle about 4 points wide and 2.8 points high, drawn in `INFO`, inside the icon's 24-point target and about 2 points in from its right edge: the up caret pointing up at the top right, the down caret pointing down at the bottom right. The carets MUST NOT touch the glyph's rings, stem or curve, MUST NOT change the target size or the icon's position, and MUST NOT be recolored by `Source-control ring colors`, hover or the selected fill. They MUST be shown while the file tree is showing and while the git view is showing, at rest, hovered and selected. With no current branch, no present upstream, or both counts at zero, no caret MUST be shown. A caret MUST appear or disappear only when a count read under `Git sync operations` changes it, and MUST NOT wait for the git view to be opened. The files mark MUST NOT show carets.

#### Scenario: Carets follow ahead and behind

- Given a known worktree whose branch is 2 ahead and 0 behind, then 0 ahead and 3 behind, then 2 ahead and 3 behind, then up to date
- When the explorer header is shown with the file tree and then with the git view
- Then the first state shows only the up caret at the top right, the second only the down caret at the bottom right, the third both, the last none, in both views, at rest, hovered and selected, in `INFO`, without moving or resizing the icon

#### Scenario: No carets without a comparison

- Given a detached HEAD, then a branch without upstream that has local commits, then a branch whose upstream reference was deleted
- When the source-control icon is shown
- Then no caret is shown in any of them

#### Scenario: Carets do not take ring colors

- Given a worktree with a new and a deleted change whose branch is 1 ahead and 1 behind
- When the icon is shown at rest, hovered and selected
- Then the rings follow `Source-control ring colors` and both carets stay `INFO`

### Requirement: Git sync strip

While the git view is showing for a known git worktree whose current branch exists and whose repository has at least one remote, a strip MUST be shown directly under the explorer card header and above the change sections, one 24-point row high (compact layout included), using the card's horizontal padding, with no fill of its own and a 1-point separator in `BORDER` at partial opacity below it. With a detached HEAD or no remote the strip MUST NOT be shown and the git view MUST look as it does without this change. The strip MUST NOT be shown while the file tree is showing.

Contents, left to right, when the current branch has a present upstream: the pull control `{behind} to pull` with a down arrow, the push control `{ahead} to push` with an up arrow, the upstream name in monospace `TEXT_TERTIARY` (for example `origin/main`), and the fetch control at the right end. When both counts are zero, the two controls MUST be replaced by the text `Up to date` in `TEXT_TERTIARY`. When the current branch has no upstream, or its upstream is configured but not present, the pull and push controls MUST be replaced by the publish control `Publish` with an up arrow, followed by the sync remote's name, then the fetch control. When there is no sync remote (several remotes and none named `origin`), `Publish` and the fetch control MUST be disabled, no remote name is shown, and their tooltips MUST be `Several remotes and none is origin. Publish from the terminal.` and `Several remotes and none is origin. Fetch from the terminal.`. When the current branch has a foreign upstream, every control of the strip MUST be disabled, the configured value MUST be shown in place of the upstream name, and the tooltips MUST be `Upstream is not a named remote. Sync from the terminal.`. A count above 999 MUST show as `999+`. The upstream name and remote name MUST clip with an ellipsis before the fetch control and MUST never push it out of the card.

Pull, push and publish controls MUST look like labels at rest: no border and no fill, an 8-point arrow, the number in `TEXT_SECONDARY` and the words in `TEXT_TERTIARY` at 10.5 points. Each MUST be one button whose hit target is the full 24-point height of the strip and at least 24 points wide, with its painted fill 18 points high, a pointer cursor, a tooltip (`Pull {n} commits from {upstream}`, `Push {n} commits to {upstream}`, `Publish {branch} to {remote}`, with `commit` for a count of 1) and the accessible names `Pull`, `Push` and `Publish`. On hover, and while it has keyboard focus, a control MUST fade in a `BG_HOVER` fill with a 5-point radius over about 0.14 s, turn its text `TEXT_PRIMARY`, and move its arrow about 1.5 points in the arrow's direction (down for pull, up for push and publish), reversing the same way when the hover ends. Keyboard focus MUST also show the focus ring of `Keyboard Focus and Accessibility`. A control whose count is zero MUST be disabled: 0.45 opacity, no hover change, no pointer cursor, not activatable. This motion is standard control animation under `Responsive and Motion` and carries no information that is not also in the text.

The fetch control MUST be an icon-only control with the existing refresh glyph drawn in a 20-point box centered in a 24 × 24-point target, the icon color of header icons at rest, `BG_HOVER` fill and `TEXT_PRIMARY` on hover, a 45-degree glyph rotation over about 0.3 s while hovered, accessible name `Fetch`, and a tooltip `Fetch · last fetched {relative time}`, the time of the last successful fetch, or `Fetch · never fetched`, followed by a second line `Automatic fetch off` while automatic fetch is off or not yet chosen for the repository, or with the reason when the last automatic fetch failed. While a manual fetch or a pull runs, the glyph MUST spin continuously, except while that pull waits for an automatic fetch to end. While an automatic fetch runs, the glyph MUST stay still and the tooltip MUST read `Fetching…`, so an automatic fetch runs no frame unless its result changes what is shown; activating the control then joins that fetch under `Git sync operations`, and the glyph spins from then on.

Running state: while a pull, push or publish runs, its control MUST show a spinner in `ACCENT` and `Pulling…`, `Pushing…` or `Publishing…` in place of its text and arrow, and every other sync control of the strip MUST be disabled until the operation ends. While a branch write or a discard of the same tab runs, every sync control MUST be disabled. The strip MUST keep its height and its controls' positions stable while a state changes, except that the width of a control's text may change.

Errors: when a manual sync operation fails or is refused, a dismissible notice MUST appear directly under the strip, inside the card, with git's message or Made's reason sanitized and bounded to three lines, and, for a credential, passphrase or host-key failure, the line `Made cannot ask for credentials. Run the command in the terminal.`. The notice MUST be removed by its dismiss control, by the next sync operation that starts, and by a root change. A failed automatic fetch MUST NOT show a notice.

#### Scenario: Strip with counts

- Given a known worktree on `main` tracking `origin/main`, 2 ahead and 3 behind, with the git view showing
- When the strip is inspected
- Then it is one 24-point row under the header with `3 to pull`, `2 to push`, `origin/main` and the fetch icon, in that order, the counts look like text, and the change sections start below it

#### Scenario: Hover shows a button

- Given the strip with both counts non-zero
- When the pointer enters `2 to push`, leaves it, and keyboard focus moves to `3 to pull`
- Then the push control fades in its fill over about 0.14 s, its text turns primary and its arrow moves up about 1.5 points, all reverse on leave, and the focused pull control shows its fill, primary text, downward arrow move and focus ring

#### Scenario: Zero count is disabled

- Given 0 behind and 2 ahead
- When the user hovers and clicks `0 to pull` and tabs through the strip
- Then it does not change on hover, does nothing on click, is not activated by keyboard, and shows 0.45 opacity

#### Scenario: Up to date

- Given both counts at zero with an upstream
- When the strip is shown
- Then it shows `Up to date`, the upstream name and the fetch control, and no pull or push control

#### Scenario: Branch without upstream shows Publish

- Given a branch with no upstream in a repository with remotes `origin` and `fork`, then the same branch whose upstream was deleted on the remote and pruned locally
- When the strip is shown
- Then both show `Publish` followed by `origin` and the fetch control, and no counts

#### Scenario: No sync remote or a foreign upstream

- Given a branch without upstream in a repository with remotes `a` and `b`, then a branch whose `branch.<name>.remote` is a URL
- When the strip is shown and the user hovers and activates its controls
- Then the first shows `Publish` and the fetch control disabled with the several-remotes tooltips and no remote name, the second shows every control disabled with the configured URL and the not-a-named-remote tooltip, and no git process starts in either

#### Scenario: Strip hidden without a branch or remote

- Given a detached HEAD, then a repository with no remote
- When the git view is shown
- Then no strip is shown and the change sections start directly under the header

#### Scenario: Running and failed operations

- Given the strip with `2 to push`
- When the user activates push and the push is rejected because the remote has new commits
- Then while it runs the control shows a spinner and `Pushing…` and the other sync controls are disabled, then the notice under the strip shows git's rejection message, and starting the next sync operation removes it

#### Scenario: Long names do not push out the fetch control

- Given an upstream named with 80 characters in a 288-point explorer
- When the strip is shown
- Then the name ends in an ellipsis before the fetch control and every control stays inside the card

### Requirement: Git sync operations

Made MUST offer exactly four sync operations, each on the current branch of the tab's repository, each started from the git sync strip (fetch also by `Automatic fetch`), each running off the UI thread and hardened as `Hardened git network operations` requires:

- Fetch: fetch the sync remote with those of its configured fetch refspecs whose destination lies under `refs/remotes/<sync remote>/` (the default refspec when none does), without pruning (whatever the configuration says) and without fetching submodules. It MUST write only objects, references under `refs/remotes/<sync remote>/`, tags that do not exist locally yet (git's tag auto-follow; a remote configured to fetch all tags is fetched with no tags at all) and git's own fetch bookkeeping; it MUST NOT update or delete an existing tag, a local branch, the index or the working tree.
- Pull: fetch the upstream's remote as fetch does, then fast-forward the current branch and working tree to the upstream. When the branch has diverged (both ahead and behind after the fetch), Made MUST NOT merge, rebase, stash (including git's automatic stash) or reset, and MUST refuse with the message that the branch has diverged and must be integrated in the terminal; the fetch part stays done. When git refuses the fast-forward because local changes would be overwritten, git's message MUST be shown and nothing MUST be changed.
- Push: push the current branch to its upstream branch on the upstream's remote, never forced (no `--force`, `--force-with-lease`, `+` refspec or mirror), without tags (whatever the configuration says), without other branches and without pushing submodules. A remote configured as a mirror MUST be refused. A rejection MUST show git's message and change nothing locally except the remote-tracking reference git updates on success.
- Publish: push the current branch to a branch of the same name on the sync remote, under the same rules as push, and on success set that branch as the upstream of the current branch. With several remotes and none named `origin`, publish MUST be disabled with the tooltip `Several remotes and none is origin. Publish from the terminal.`.

Counts: ahead and behind MUST be read locally, without any network transport, as hardened reads under the rules of `Hardened read-only git reads`, after every git status read of the repository, after every sync operation ends (successfully or not), and after a branch write or discard ends. A count read MUST NOT start a sync operation. A failed count read MUST hide the carets and the pull, push, publish and `Up to date` texts, so the strip shows only the upstream name and the fetch control, until the next successful read.

Concurrency: at most one git write MUST run per tab at a time, sync operations, branch writes and discards together, and on one repository, across all tabs of the same authority, a sync operation MUST NOT start while any git write runs, and a branch write or discard MUST NOT start while a sync operation runs; the waiting control is disabled until the running write ends, except during an automatic fetch, when a branch write or discard control keeps its look and an activation is refused with the busy message, so an automatic fetch alone changes nothing shown. A manual fetch requested while an automatic fetch of the same repository runs MUST join it and show its result. A manual pull, push or publish MUST NOT start while any fetch of the same repository runs: during a manual fetch its control is disabled until the fetch ends; during an automatic fetch its control keeps its look, and an activation waits for that fetch to end and then starts, showing its running state from the moment of the activation, so an automatic fetch alone changes nothing shown.

Lifetime: a fetch started by `Automatic fetch` MUST be stopped if it runs for more than 120 seconds, and its failure is an automatic failure. A manual sync operation MUST have no deadline and MUST NOT be killed except by app quit, or over SSH by the rules of SSH-04. After any sync operation ends, the git status, counts, branch list data and head line MUST be read again, so a pull's working-tree updates show in the file tree, the git view and any open clean file view under the existing refresh rules, and an open file view with unsaved edits keeps them and shows the disk-change band as it does for any disk change.

#### Scenario: Fetch updates counts only

- Given a branch 0 behind, and a commit pushed to its upstream by someone else
- When the user activates fetch
- Then the fetch control spins, the remote-tracking reference moves, `1 to pull` appears and the down caret is shown, and no local branch, index entry or working-tree file changes

#### Scenario: Fast-forward pull

- Given a clean working tree 0 ahead and 3 behind
- When the user activates `3 to pull`
- Then the branch and working tree fast-forward to the upstream, the counts become `Up to date`, the down caret disappears, and the file tree and git view show the updated files

#### Scenario: Diverged pull is refused

- Given a branch 1 ahead and 2 behind
- When the user activates `2 to pull`
- Then nothing is merged, rebased, stashed or reset, the notice says the branch has diverged and must be integrated in the terminal, and the counts still show 1 ahead and 2 behind

#### Scenario: Pull blocked by local changes

- Given a modified file that the incoming commits also change
- When the user activates pull
- Then git's refusal is shown in the notice and no file, index entry or branch changes

#### Scenario: Push and rejected push

- Given a branch 2 ahead and 0 behind, then a second case where the remote received another commit after the last fetch
- When the user activates `2 to push` in each case
- Then the first pushes only the current branch to its upstream, without force or tags, and shows `Up to date`; the second is rejected with git's message, nothing is forced, and the next fetch shows the commit to pull

#### Scenario: Publish sets the upstream

- Given a branch `feature` with no upstream and remotes `origin` and `fork`, then a repository whose only remote is `upstream`, then a repository with remotes `a` and `b`
- When the user activates `Publish` in each
- Then the first pushes `feature` to `origin/feature` and sets it as upstream, after which the strip shows counts; the second publishes to `upstream`; the third offers `Publish` disabled with the terminal tooltip

#### Scenario: Count read failure hides counts

- Given a strip showing `2 to push` and a count read that then fails
- When the strip and the icon are shown
- Then no caret, count, `Publish` or `Up to date` is shown, the upstream name and the fetch control remain, and the next successful read restores them

#### Scenario: Fetch writes only what it may

- Given a repository whose configuration sets `fetch.prune`, `remote.origin.prune`, `fetch.pruneTags`, `remote.origin.tagOpt=--tags`, an extra fetch refspec into `refs/heads/*`, `merge.autoStash`, a global `push.followTags`, `gc.auto=1` and `gc.autoDetach`, and a remote that moved an existing tag
- When fetch, pull and push run
- Then no remote-tracking branch or tag is pruned, no local branch is written by the fetch, no tag is fetched from the remote configured with `tagOpt=--tags`, the existing tag is not moved, no stash is created, no tag is pushed, and no maintenance or garbage collection runs, in the foreground or detached

#### Scenario: Automatic fetch bound

- Given a remote that accepts the connection and never answers, locally and on an SSH server, with automatic fetch on, and a manual fetch to the same remote
- When an automatic fetch runs for 120 seconds, on SSH also with the connection dropped after 10 seconds, and then the manual fetch runs for 10 minutes
- Then the automatic fetch is stopped at about 120 seconds (on the server even after the connection dropped) and counts as an automatic failure, and the manual fetch keeps running until the user quits Made or the remote answers

#### Scenario: One write at a time

- Given an automatic fetch running and a branch switch possible from the branch list
- When the user activates fetch, then push, then tries a branch switch while the push runs
- Then fetch joins the running fetch, push waits until the fetch ends, and the branch switch is unavailable until the push ends, also from a second tab on the same repository

### Requirement: Automatic fetch

Automatic fetch MUST be off for a repository until the user turns it on for that repository (same git common directory on the same authority; for an SSH tab, on the same server), and Made MUST remember the user's choice across restarts. Made MUST NOT contact a remote on its own for a repository where automatic fetch is off. A manual sync operation succeeds when it ends without failure or refusal; a pull refused because the branch diverged does not succeed, even though its fetch part is done. After a manual sync operation succeeds on a repository for which the user has not chosen yet, Made MUST ask in the tab that ran it, through a question notice in the place of the error notice of `Git sync strip`, with the same layout, the text `Fetch automatically every 5 minutes?`, the buttons `Turn on` and `Not now` (label-style text buttons with 24-point targets, in that keyboard order, followed by the close control) and the same dismiss control as the error notice. `Turn on` turns automatic fetch on and `Not now` keeps it off; either choice is remembered and the question is never shown again for that repository. The question MUST be removed without a choice, leaving the repository unchosen so that it is asked again after its next successful manual sync, by its close control, by the next sync operation that starts (whose error notice, if it fails, takes the place), and by a root change. A choice is per repository: when it is made in any tab, every question shown for that repository in any tab MUST be removed, and every tab's menu item and tooltip MUST follow it. Whenever the fetch control is shown, including while it is disabled by a running operation, it MUST open, by secondary click and by Shift+F10 or the context-menu key while it has keyboard focus, a context menu like the explorer's with one checkable item `Fetch automatically`, checked while automatic fetch is on, which turns it on or off for the repository and counts as the user's choice; the item MUST be disabled, with its current check state, while automatic fetch cannot run for the strip (no sync remote, a foreign upstream, or an SSH companion without sync support). Turning it off does not stop an automatic fetch already running, which ends normally; no other starts. Turning it on starts the 5-minute interval from the end of the last fetch of that repository, at once if none has run in the session.

For each repository open in a tab whose current branch exists, whose repository has a sync remote and on which automatic fetch is on, Made MUST fetch automatically: once after the first successful git status read of that repository in the session (including after a root change to it), and afterwards every 5 minutes, measured from the end of the last fetch of that repository, manual or automatic. An automatic fetch MUST run only while the window has OS focus and the tab is the shown tab of its window; when it comes due otherwise it MUST wait, and MUST run at once when the window regains focus or the tab is shown if it came due meanwhile. Tabs on the same repository (same git common directory, on the same authority) MUST share one schedule and one fetch.

Failures: after an automatic fetch fails, the next one MUST wait 10, then 20, then 30 minutes for consecutive failures, and 30 minutes afterwards, until one succeeds, which restores 5 minutes. A failure caused by missing or rejected credentials, a passphrase that would be needed, or an unknown or changed host key MUST stop automatic fetch for that repository until a manual sync operation on it succeeds, its tab's root changes, or Made restarts. A refusal by `Hardened git network operations` (configuration-defined hooks that cannot be listed, or an invalid name) MUST stop it the same way. Turning automatic fetch on again from the question or the context menu also ends a stop. While automatic fetch is stopped the fetch tooltip MUST say so and why.

Automatic fetch MUST NOT start while any git write of a tab on that repository runs; it MUST then run when that write ends if it is due. It MUST NOT run for a repository with no sync remote, for a detached HEAD, while the explorer root is not a known git worktree, or for an SSH tab whose companion does not support sync. Its schedule is a real deadline under RE-01 and RE-08 of `specs/resource-efficiency.md`: it MUST NOT run frames or wake threads before it is due, and a fetch that changes no count, reference shown or tooltip text MUST NOT run a frame.

#### Scenario: Fetch on open, then every 5 minutes

- Given a repository with an upstream on which the user turned automatic fetch on, opened after a restart in a focused, shown tab
- When the first status read completes and then 5 and 10 minutes pass
- Then a fetch runs right after the first status read and again about 5 and 10 minutes after the end of the previous fetch

#### Scenario: Off until the user turns it on

- Given a freshly cloned repository with an upstream, never synced from Made, opened in a focused, shown tab
- When 30 minutes pass, then the user's manual fetch fails, then a manual pull succeeds and the user closes the question without choosing, then a later manual fetch succeeds and the user chooses `Turn on`, then Made restarts and opens it again
- Then no git process contacts the remote except the manual operations, the question first appears after the successful pull and again after the later fetch, automatic fetch runs every 5 minutes after `Turn on`, and it runs after the restart without being asked again

#### Scenario: Not now and the fetch menu

- Given a repository whose question appears after a successful manual push
- When the user chooses `Not now`, later syncs manually again, then opens the fetch control's context menu by secondary click and by Shift+F10 and checks `Fetch automatically`, then unchecks it
- Then the question does not return, the item is unchecked until the user checks it, automatic fetch runs while it is checked and stops when it is unchecked, and the choice survives a restart

#### Scenario: No fetch while unfocused or hidden

- Given the same tab, then the window losing focus for 20 minutes, then a second tab on another repository shown for 7 minutes
- When focus returns and the first tab is shown again
- Then no automatic fetch runs while the window is unfocused or the tab hidden, and one runs at once when focus returns or the tab is shown

#### Scenario: Backoff and stop on credentials

- Given a remote that is unreachable, then one whose server asks for credentials Made cannot give
- When automatic fetches come due
- Then for the unreachable remote they come 10, 20, 30 and 30 minutes apart after consecutive failures without any notice, and for the credential case automatic fetch stops, the fetch tooltip says why, and a later successful manual fetch restores the 5-minute schedule

#### Scenario: Shared schedule across tabs

- Given two tabs whose roots are folders of the same repository
- When automatic fetch comes due
- Then one fetch runs for both and both strips and icons update from it

#### Scenario: Idle window stays idle

- Given an idle focused window showing the git view with `2 to push`, for a repository whose fetches bring nothing new
- When an automatic fetch runs
- Then no frame runs because of it, the strip and icon look the same before, during and after it, and no thread wakes before its deadline

### Requirement: Hardened git network operations

Every sync operation, locally and on an SSH server, MUST run through the same hardened runner as `Hardened git branch writes`, but, unlike branch writes and reads, it MUST use the repository's git configuration as git in a terminal would (the repository's own SSH command, credential helpers, proxies, transport settings and filter drivers included), because the user starts a sync operation or turns automatic fetch on for that repository. It keeps the following guarantees, which replace for sync operations the rules of `Hardened git branch writes`, `Hardened git discard writes` and `Hardened read-only git reads` about repository configuration, filter drivers, lazy fetching and transports, and the rule that a started write is never killed at a time limit (only the automatic fetch is stopped, at 120 seconds; manual operations keep that rule).

Kept guards: sync processes, like every process of the runner, MUST NOT inherit variables that redirect git to another repository or inject configuration (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_CONFIG*` and the like), and MUST run with `core.fsmonitor` off and signature display off; lazy fetching of a partial clone follows the configuration.

Hooks and maintenance: no hook MUST run, whether from the hooks directory or defined in configuration, including `pre-push`, `post-merge`, `post-checkout` and `reference-transaction`, exactly as `Hardened git branch writes` requires. No sync operation MUST start repository maintenance or garbage collection, in the foreground or detached. Submodules MUST NOT be fetched, updated or pushed.

Transports: sync operations follow git's own transport policy, including what the configuration allows; the no-transport value that reads and other writes carry MUST NOT be applied to them.

Operands: a remote or branch name read from configuration MUST be valid as defined above and MUST be passed where git cannot read it as an option; an invalid one MUST refuse the operation before git runs.

Prompts: neither Made, git nor SSH MUST ask for a username, password, token, passphrase or host-key approval during a sync operation, on a terminal or through an askpass program; an operation that would need such a prompt MUST fail, and that failure MUST be classified as a credential or host-key failure for `Git sync strip` and `Automatic fetch`. No askpass program MUST run, whether named by configuration or by the environment; git and SSH MUST run without a controlling terminal, and no console or terminal window MUST appear on any platform: progress shows only in the strip. Made MUST NOT supply a credential of its own and MUST NOT disable or relax host-key verification; an unknown host key is handled as the user's SSH configuration says, without a prompt. A credential helper or SSH agent the user or the repository configured MAY show its own window (for example a keychain access dialog, a pinentry or a password manager approval), as it would for git in a terminal; Made does not suppress it. The child environment MUST NOT inherit askpass programs or tracing that could write secrets (at least `GIT_ASKPASS`, `SSH_ASKPASS`, `GIT_TRACE*` and `GIT_CURL_VERBOSE`).

Output: git's standard output and error MUST be bounded, sanitized before display, and MUST NOT be written to diagnostics or logs beyond a sanitized, credential-free summary; a URL in a message MUST have any user information removed before display.

#### Scenario: Hooks never run

- Given a repository with `pre-push`, `post-merge`, `post-checkout` and `reference-transaction` hooks in its hooks directory and a configuration-defined `reference-transaction` hook, each writing a marker, a local `core.fsmonitor` program writing a marker, and Made started with `GIT_DIR` and `GIT_CONFIG_PARAMETERS` set in its environment
- When fetch, pull and push run, locally and on an SSH server
- Then no marker is written, no `core.fsmonitor` program runs, inherited `GIT_DIR` and `GIT_CONFIG_PARAMETERS` do not reach git, and each operation completes

#### Scenario: Repository and user settings apply

- Given a repository whose local configuration sets `core.sshCommand` and a credential helper, a user with a global credential helper and an SSH agent holding the key, and a remote reached through the local `file` transport
- When the user fetches and pushes a repository with an `ssh` remote, one with an `https` remote and the `file` remote
- Then each succeeds using the repository's and the user's settings, as git in a terminal would

#### Scenario: Option-like names are refused

- Given a repository whose current branch has `branch.<name>.remote` set to `--receive-pack=<program that writes a marker>`, then a remote named `-x`
- When the strip is shown and the user activates its controls
- Then no git process receives the name as an option, no marker is written, and the operation is refused with a reason

#### Scenario: Nothing prompts

- Given an `https` remote that requires a password with no credential helper, a global `core.askPass` program that writes a marker, an `ssh` remote whose key needs a passphrase with no agent, and an `ssh` remote whose host key is unknown while the user's SSH configuration asks before accepting new keys
- When fetch and push run for each, with Made started from a terminal
- Then no prompt appears anywhere, no marker is written, each fails, the manual failure shows the credentials line, and the host key is not added to any known-hosts file

#### Scenario: Credentials stay out of messages and logs

- Given a remote URL with user information and a server error that echoes it
- When the operation fails and diagnostics are copied
- Then the notice shows the URL without user information and the diagnostics contain no URL user information, token or password

## MODIFIED Requirements

### Requirement: Explorer and source-control icons

When the explorer root is a known git worktree, the explorer header MUST show two icon-only controls: a files mark of two offset rounded sheets, the back sheet up-left and the front sheet down-right, whose tooltip and accessible name are "Explorer", and the existing source-control icon whose accessible name is "Source Control". That mark MUST NOT be a folder and MUST NOT be a tree. That accessible name MUST remain "Source Control". Its tooltip MUST always include the text "Source Control". When no changes are open and no sync text applies under `Git sync indicators`, the tooltip MUST be exactly "Source Control". When changes are open, the tooltip MUST be "Source Control - " followed by each visible section as "{title} ({count})", joined by " · ", in section order. Empty sections MUST be omitted from the tooltip. When the current branch is ahead or behind its present upstream under `Git sync indicators`, the tooltip MUST add, after the sections (or directly after "Source Control - " when no changes are open), `{ahead} to push` and `{behind} to pull`, omitting a zero count and joined by " · " to the sections and to each other. The accessible name MUST stay exactly "Source Control". The files mark's tooltip and accessible name MUST stay "Explorer". Those names MUST NOT swap. The source-control icon MUST stay the rightmost, and the files mark MUST sit immediately to its left with a 4px gap. The head line and the root name MUST clip before both icons. The active view's icon MUST use the existing selected fill, and the other icon MUST NOT. Activating the active icon MUST NOT switch away. Activating the other icon MUST switch only the explorer body. While the file tree is showing, the header title MUST be `EXPLORER` and the header MUST show the root name. While the git view is showing, the header title MUST be `REPOS` in the same section-label treatment as `EXPLORER`, the header MUST show the head line in place of the root name, and the root name MUST NOT be shown. Each icon MUST NOT hide the explorer, change the left surface, or replace the window Explorer toggle, which remains the hide and restore control. Both icons MUST remain icon-only actions with a visible focus state and MUST NOT be text buttons. When the folder is not a known git worktree, the header MUST show neither icon. Ring colors MUST still apply to the source-control icon in both views. The files mark MUST NOT be recolored by those rings. The source-control icon MAY carry the sync carets of `Git sync indicators` inside its target, which MUST NOT change its size, position or names; the files mark MUST NOT carry them.

#### Scenario: Known worktree shows both icons

- Given the explorer root is a known git worktree and the file tree is showing
- When the explorer header is inspected
- Then a files mark named "Explorer" sits immediately left of the source-control icon named "Source Control" with a 4px gap, the source-control icon is rightmost, the files mark uses the selected fill, the source-control icon does not, the names do not swap, the root name clips before both icons, the header title is `EXPLORER`, and no text action button is shown

#### Scenario: Explorer header icon is a files mark

- Given a known git worktree
- When the explorer header is shown
- Then the left icon is two offset rounded sheets, the back sheet up-left and the front sheet down-right, not a folder and not a tree; its tooltip and accessible name are "Explorer"; and it sits immediately left of the source-control icon with a 4px gap

#### Scenario: The other icon switches only the explorer body

- Given both icons are visible and the file tree is showing
- When the user activates the files mark, then activates the source-control icon, then activates the source-control icon again
- Then the first activation does not switch away; the second makes the body the git view, gives the source-control icon the selected fill, and leaves the files mark without that fill, with the title `REPOS` and the head line in place of the root name, and that head line clips before both icons; the third activation does not switch away; the names stay "Explorer" and "Source Control"; the explorer stays visible; the left surface is unchanged; and the window Explorer toggle still hides and restores the explorer

#### Scenario: Unknown folder has neither icon

- Given the explorer root is not a known git worktree
- When the explorer is shown
- Then neither the files mark nor the source-control icon is present, the body is the file tree, and the header title remains `EXPLORER`

#### Scenario: Ring colors stay on the source-control icon

- Given a known git worktree with a new change, first while the file tree is showing and then while the git view is showing
- When the header icons are shown
- Then only the source-control icon uses the ring colors in both views, and the files mark is not recolored

#### Scenario: Sync carets stay on the source-control icon

- Given a known git worktree with one modified change whose branch is 2 ahead and 3 behind its upstream
- When the explorer header is shown with the file tree and the source-control icon is hovered
- Then the source-control icon shows both carets, the files mark shows none, both icons keep their size, position and names, and the tooltip is "Source Control - Changes (1) · 2 to push · 3 to pull"

### Requirement: Source control writes limited to branches

The only git writes Made MUST offer or perform are the branch switch, branch create (including setting the upstream of a local branch created from a remote-tracking branch) and safe branch delete of `Branch switcher`, each started by an explicit user action in the branch list and hardened as `Hardened git branch writes` requires, and the restore of a "Changes" row's working-tree file to its staged content and the unstage of a "Staged Changes" row of `Git view discard actions`, each started by an explicit, confirmed Undo or Undo all in the git view and hardened as `Hardened git discard writes` requires, and the fetch, fast-forward-only pull, push and publish of `Git sync operations`, each started by an explicit user action in the git sync strip (fetch also by `Automatic fetch`) and hardened as `Hardened git network operations` requires. Deleting an untracked file through Undo is a filesystem deletion, not a git write. Made MUST NOT offer or perform stage, any other unstage, discard or revert, a discard or unstage of a conflicted path, a hunk or a line, `git clean`, commit, amend, stash, reset (in any form; the unstage of `Git view discard actions` restores index entries and is not a reset), merge, rebase, cherry-pick, the tag command (creating, moving or deleting a tag; a fetch's auto-follow of new tags under `Git sync operations` is not one), a merge or rebase pull, a forced push, a push of tags or of any branch other than the current one, pruning remote-tracking branches, fetching or updating submodules, a forced switch, a forced branch deletion, a branch rename, or any worktree change, and MUST NOT show a commit box. The diff view is read-only, and saves and explorer file operations MUST NOT invoke git, except the read-only recoverability determination of a permanent deletion under `Explorer File Operations`. The explorer header MUST NOT add Wider, Narrower, Reload, Hide, or any other text action button, and the git view MUST NOT add a routine manual refresh control. The fetch control of `Git sync strip` is a network sync action, not a routine refresh: local git state keeps being refreshed automatically and MUST NOT depend on it. The existing bans on those controls remain in force.

#### Scenario: No other git write is offered

- Given the git view showing changed files, an open diff and an open branch list
- When the user inspects the explorer header, the git view, the diff view and the branch list
- Then only switch, create (including from a remote-tracking branch) and safe delete of local branches, the per-row Undo of "Changes", "Staged Changes" and "Untracked" rows, `Undo all changes`, and the pull, push, publish and fetch controls of the git sync strip are offered, and no stage, commit, stash, reset, merge, rebase, forced push, tag push, prune, forced or worktree action, no Undo in the diff view and no commit box exists

#### Scenario: Discard actions stay closed

- Given a conflicted path, a partially staged file whose diff is open, and an untracked file
- When the user inspects the git view rows, the diff view and the explorer header by pointer and keyboard
- Then the conflicted row offers no Undo, no hunk or line action exists, the only header addition is the `Undo all changes` icon button, and Undo on the untracked file runs no git write

#### Scenario: Banned explorer actions stay absent

- Given the git view is showing
- When the user inspects or navigates the explorer header
- Then Wider, Narrower, Reload, and Hide are absent, and no routine manual refresh control is offered

### Requirement: Minimal Workspace Layout

Made MUST present a terminal-first workspace in one native window: workspace tabs above the content area, a selected left surface that is either the terminal or the full-left preview (a file view with editing, or a change diff), and a full-height explorer in the right column. Persistent header icon actions MUST be icon-only buttons with tooltips and accessible labels: Open workspace (`+`), Explorer toggle, and the optional Sessions action when shown, joined on Windows and Linux by the three caption buttons of `Windows and Linux Window Controls`, which are icon-only with tooltips and accessible names as well; Made MUST NOT show a `Servidores SSH` header action, because SSH host management lives in the Open workspace screen under SSH-01. The Open workspace action MUST live in the workspace tab strip immediately after the last visible tab and before the overflow trigger, use an app-drawn `+` glyph, reserve its width in the tab-fitting budget, and remain reachable with the overflow trigger when tabs overflow. The app-drawn `+` MUST retain its tab-strip placement, MUST use the tooltip and accessible name `Open workspace`, and activating it MUST open the Open workspace screen directly with no menu, whether or not any integrated TUI is detected or any SSH server is saved; local and remote choices are offered by that screen (`Open Workspace Screen`). Existing confirmation semantics remain unchanged for local launches. The remaining right icon group MUST order Sessions (when shown), Explorer left-to-right, keeping Explorer rightmost among the header icon actions; on Windows and Linux the three caption buttons follow it after a 12px (8px compact) gap. The top header MUST NOT show text labels for those icon actions; the Made identity and workspace-tab labels remain text, and workspace tabs MUST retain a close affordance. The header controls MUST float directly over the window clear/native backdrop and, except the Windows and Linux caption buttons of `Windows and Linux Window Controls`, which span the whole band height, MUST share one vertical center and square hit targets, with vertically centered glyphs and the last icon’s glyph centered in its target. Workspace tabs MUST start at the window gutter/card left edge, except on macOS outside native fullscreen, where they start after the traffic-light clearance of `macOS Traffic Lights`. The header control row MUST span the window gutter to `width - gutter` with no extra horizontal padding (the Windows and Linux caption buttons excepted), so on macOS the last right-side icon’s 26/24 target, selected/hover fill, and focus ring end at the explorer/terminal card right edge with no gutter overhang; on Windows and Linux that icon ends 12px (8px compact) before Minimize and the caption buttons end the row flush to the window's top-right corner. The 14px glyph MUST remain centered inside its target with normal optical padding on both sides, so its visible edge is inset from the card border. The wordmark MUST sit to the right of the tab strip immediately before the right icon group. The tab-fitting budget MUST reserve a 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark; with few tabs the visible flexible space between the last visible control and the wordmark is larger because the boundary is reserved, not measured from the last control. The wordmark-to-first-right-icon gap MUST be exactly 24px wide / 18px compact. The whole right cluster (including the caption buttons on Windows and Linux) MUST be reserved so tabs, `+`, and overflow never overlap it, and the wordmark MUST NOT paint a tab fill, hover fill, or selection treatment. The MADE wordmark MUST be the persistent About trigger. While a workspace is active, activating the wordmark by pointer or keyboard MUST open and close the About card; when no workspace is active, activation MUST NOT open or toggle the About card. The wordmark MUST keep its two-tone MADE brand identity, MUST show a pointer cursor over its target, MUST expose the tooltip and accessibility name `About`, or `About, update ready` while the update indicator is shown, MUST provide a target of at least 24×24, MUST show a visible keyboard focus ring, and MUST activate on Enter or Space. While an installed build has a verified update ready to install (REL-07), the wordmark MUST show one discreet app-drawn accent dot as its update indicator; the indicator MUST NOT add a text label, banner, pill, tab fill, hover fill or selection treatment, MUST NOT change the wordmark target, the documented gaps or the reserved right-cluster width, and MUST be absent in every other state. The indicator appears only on the header wordmark while a workspace is active; the picker wordmark (the brand-only MADE wordmark on the folder picker shown when no workspace is active) never shows it, and a ready update is indicated again once a workspace becomes active. The top workspace strip and workspace tabs MUST both be 26/24 high while session-map metrics remain unchanged. Header icon actions, optional session tabs, explorer rows and picker rows share one interaction system: hover uses a `BG_HOVER` filled rounded rect with radius 6 and no border; selection uses a `BG_SELECTED` filled rounded rect with no border or accent bar; inactive icons use reduced opacity that returns to full on hover or selection; the member icons of a group tab are the exception: their hover paints a rounded fill clear of every tab fill and never changes the icon's color or opacity (`Workspace Tab Groups`). The wordmark trigger is the deliberate exception: it paints no hover or selection fill and conveys focus with its focus ring. Workspace tabs use the dedicated selected/hover/idle-fill treatment and the OpenCode icon and session status dots defined by the Brand and Workspace Tabs requirement. Expanded explorer folders MUST be marked by a small app-drawn disclosure triangle and a brighter label only, with no border, accent side bar or extra expansion fill. Explorer rows MUST use 24px height, a 4px horizontal inset, 6px radius, a 16px icon slot inset 4px within the painted row fill (slot starts 8px from the row's left edge) and text starting 28px from the row's left edge, with depth adding 14px; files keep a quiet app-drawn bullet. Text and disclosure/bullet markers MUST be vertically centered on one optical center in the row. Selection and focus in the tree MUST be conveyed by the inset `BG_SELECTED` fill and `TEXT_PRIMARY` label only, with no focus outline around the row or the tree container. When the tree container receives keyboard focus with no row selected, the first visible row MUST become selected with that same fill and primary text, without opening a preview or changing pointer row activation. Every scroll area (explorer tree, picker list, preview, About) and the terminal scrollback bar MUST use hover-only floating overlay bars: no track or thumb at rest, a thumb-only fade over about 120–160 ms when the area is hovered, expansion on bar hover/drag with a faint track only then, fade-out on leave, zero allocated width and no layout shift, and no always-on track. Routine integration, shell-running, watcher, version, branch, revision and performance statuses MUST NOT consume persistent banners, pills, path/status rows or empty session strips; the strip of `Git sync strip`, shown only in the git view, is an action row and not such a status row, including while it shows `Up to date`; technical details belong in the About card's on-demand diagnostics detail. Update checking, downloading and check failures are routine statuses under this rule; the only persistent update cue is the wordmark update indicator, and update detail belongs in the About Updates section. Real shell/input, file/root and explicitly requested action errors MUST remain contextual and non-blocking. The explorer MUST occupy the full right content column with no preview below it, MUST be hideable/restorable through the header Explorer toggle, and MUST have a resizable width constrained to leave a usable left pane. Explorer width MUST be adjusted only by pointer-dragging its divider; the explorer header MUST NOT contain Wider, Narrower, Reload or Hide text actions and MUST NOT offer a routine manual refresh control. The left surface and the explorer card MUST be separated by a 4px pane gap in both layouts. At rest the divider MUST NOT paint a persistent line or grip; hover or drag MAY fade in only a small filled, fully rounded 2×32 capsule centered in that gap, using muted `BORDER_CONTROL` (and `ACCENT` at restrained opacity while dragging), with no full-height line and no boxed grip, while retaining a comfortable pointer hit area, with a fade-out on leave. Hiding it MUST give the left surface the reclaimed width without killing the shell, resetting the root or losing tree/preview state; restoring MUST reconcile changes that occurred while hidden. Width and visibility need only be retained for that live workspace, not across app restart. Keyboard reachability, accessible names, visible focus, target sizing and the pointer-only divider exception are owned by the Keyboard Focus and Accessibility requirement; the wordmark trigger behavior is owned here; essential controls MUST NOT clip or introduce noisy default technical chrome.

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

### Requirement: Hardened read-only git reads

Every read-only git invocation Made runs, locally or through the remote helper, for the explorer git view, file-tree change dots, the git-view head label, the change diff view, the branch list, worktree metadata, the Open workspace screen, the recoverability determination of a permanent delete under `Explorer File Operations` and the checks of a discard under `Hardened git discard writes`, MUST be hardened as follows. It MUST pass `-c core.fsmonitor=false`, `-c log.showSignature=false`, `-c protocol.allow=never` and `-c protocol.<name>.allow=never` for each of `file`, `git`, `ssh`, `http`, `https`, `ftp`, `ftps`, `ext` and `fd`. Its child environment MUST set `GIT_NO_LAZY_FETCH=1`, `GIT_OPTIONAL_LOCKS=0` and a `GIT_ALLOW_PROTOCOL` that allows no transport, and MUST NOT inherit `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE`, `GIT_OBJECT_DIRECTORY`, `GIT_ALTERNATE_OBJECT_DIRECTORIES`, `GIT_COMMON_DIR`, `GIT_NAMESPACE`, any `GIT_CONFIG*` variable (so a user-set `GIT_CONFIG_GLOBAL` is not honored by these reads), `GIT_EXTERNAL_DIFF`, `GIT_DIFF_OPTS`, `GIT_EXEC_PATH`, `GIT_ATTR_SOURCE` or any `GIT_REDIRECT_*` variable. The `GIT_REDIRECT_*` rule MUST hold for every git process Made runs through the same hardened runner, writes included, because such a variable replaces a process's standard input and output on Windows. That `GIT_ALLOW_PROTOCOL` MUST be a value that names no transport and that a repository cannot predict (at least 128 bits from the operating system's random source, letters and digits only, new at each start), not an empty one, because git runs the helper of a transport the repository names like the allowed value, and an empty value allows a transport with an empty name. It MUST reach git on every platform and MUST be set for every git process Made runs through the same hardened runner, writes included (except the sync operations of `Hardened git network operations`, which follow git's own transport policy), because repository configuration can otherwise allow a custom transport whose helper program git would run, and git older than 2.45 ignores `GIT_NO_LAZY_FETCH`. Status MUST be read with `--ignore-submodules=dirty`. A diff read MUST NOT run an external diff program or a textconv conversion, whether configured by the repository, the user or the environment, and its output MUST be bounded to 2 MiB.

Filter drivers: before a status read, Made MUST read the scope of every `filter.<driver>.*` configuration key. A driver whose keys come only from the global or system scope MUST run normally (for example git-lfs). A driver with any key from a repository-controlled scope (local, worktree, or any other non-global, non-system scope) MUST be neutralized for that read: its `clean` and `process` set to empty and `required` set to false. This includes repository-local LFS setups (`git lfs install --local`, the older `git lfs init`, or any repository-local `filter.lfs.*` key), so files those drivers track whose stat information is dirty MAY appear as modified; this fails safe rather than running repository-defined code. When the installed git does not support `--show-scope` (git older than 2.26, detected by git rejecting that option), Made MUST instead neutralize every configured filter driver for that read, whatever its scope (`clean` and `process` empty, `required` false), and MUST still run status; on such git, files that a trusted global filter (for example git-lfs) would normally clean MAY show as modified. Any other failure to read driver scopes or names, malformed scope output, or a driver name that cannot be expressed as a `-c` override MUST fail closed: the status read MUST NOT run, and the read MUST be reported as failed, so the git view shows "Git status unavailable" and the Open workspace screen shows no pills for that working tree. A diff read that compares working-tree files MUST follow the same driver rules as a status read: scope-based neutralization, neutralization of every configured driver on git without scope support, and the fail-closed rule, under which the diff does not run and the diff view shows `Diff unavailable`. These guarantees add to, and do not relax, `Source control writes limited to branches`, SSH-04 and SSH-08: the driver-scope read is a read-only configuration query run only inside a status or diff read; the sync count reads of `Git sync operations` are hardened reads under this requirement; it is not a separate user-visible operation, every read stays within the closed operation surface of SSH-04, and no read performs a git write, a fetch or a repository-defined command.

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

### Requirement: Security and Local-Only Integration

For local workspaces, Made MUST accept integration connections only over the loopback interface, on a randomly assigned port, authenticated by a per-workspace-instance secret. Credentials and routing MUST isolate workspace tabs: a valid client for one tab MUST NOT mutate, focus, replace the connection of, or disclose state from another tab. Made MUST reject unauthenticated or unauthorized clients before disclosing state. Made MUST NOT persistently modify user shell or OpenCode configuration files. Made MUST load integration code from an app-owned location. Made MUST restrict workspace-content reads to the owning tab's current root and paths the user explicitly selects, and MUST reject path traversal outside those roots; the local images a rendered document references under `Images in rendered documents` MUST be read only inside that document's owning root. Workspace-content writes are only the explicit saves of `File View and Editing`, the explorer operations of `Explorer File Operations` and the confirmed discards of `Git view discard actions`, including their untracked-file deletions; Made MUST restrict them to the owning tab's current root, except the save of a document kept open across an automatic root change under `Unsaved Edits Protection`, which MUST stay confined to the root that owned that document, MUST reject traversal and symlink escapes for them, and MUST perform them only on an explicit user action in that tab. No integration client, terminal output, agent or session report, or remote server message MAY cause a workspace write. Git writes are limited to `Source control writes limited to branches`. The fetch of `Automatic fetch` is the one git write that runs without a user action, and only for a repository on which the user turned automatic fetch on; it MUST write only what `Git sync operations` allows a fetch to write (objects, remote-tracking references, new tags and git's own fetch bookkeeping), never a local branch, the index or a workspace file. Explicit folder selection, the default home workspace, and validated local cwd, session, or view-directory reports authorize root changes only for their owning local tab; they MUST NOT authorize arbitrary file reads or any write in other tabs. Read-only user configuration composition and app-owned resources remain separate from workspace-content reads. The integration bridge MUST NOT be reachable from non-loopback interfaces. SSH workspaces extend this local-only scope exclusively through the selected authenticated SSH authority as defined by SSH-02 and SSH-08; they MUST NOT require a publicly reachable bridge, accept remote reports as host paths or weaken local authentication/containment. Remote integration provisioning requires the consent and app-owned scope of SSH-06, with the trusted-helper and compromised-server limits of SSH-08.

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
- Then no workspace file is written, created, renamed, moved or deleted, and no git write runs other than an automatic fetch, on a repository where the user turned automatic fetch on, that writes only what `Git sync operations` allows a fetch to write, until the user saves, starts an explorer operation, confirms a discard or starts a sync operation in the owning tab

#### Scenario: Write path traversal blocked

- Given a path outside the active root, a symlink inside the root pointing outside it, and a name containing `..` or a path separator
- When a save, create, rename, move, delete or discard would reach outside the root through any of them
- Then the owning filesystem guard refuses it, nothing outside the root is written or removed (other than a retained document's save in its owning root), and the tab stays usable

#### Scenario: Rendered documents read only inside their root

- Given a rendered Markdown document whose images and links point inside the root, outside it, and through a symlink inside the root to a file outside it
- When the document renders and the user activates the links
- Then only the targets inside the owning root are read or opened, nothing outside it is read, and no workspace file is written

### Requirement: Remote Git parity (SSH-04)

Git metadata/status, change diffs and the branch list MUST be observed on the remote authority, off the UI thread, for the selected remote root only. The existing Explorer/Source Control view switching, `REPOS` head, branch/detached-id/subject, linked-worktree name/icon, grouped Merge/Staged/Changes/Untracked sections, counts, status dots/ring colors, the change diff view, the branch switcher, the discard actions of `Git view discard actions`, and the indicators, strip, operations and automatic fetch of `Git sync indicators`, `Git sync strip`, `Git sync operations` and `Automatic fetch` MUST apply to remote workspaces. Root-relative filtering, ignored-path omission, partially staged/conflict handling and stale-generation rejection MUST remain. Only a closed Git operation surface is permitted: the hardened reads of `Hardened read-only git reads`, including change diffs and the branch list, the branch switch, branch create and safe branch delete of `Source control writes limited to branches`, hardened as `Hardened git branch writes` requires, the working-tree restore and unstage of `Git view discard actions`, hardened as `Hardened git discard writes` requires, and the fetch, fast-forward-only pull, push and publish of `Git sync operations`, hardened as `Hardened git network operations` requires, each executed on the remote authority. A remote sync operation MUST use only the git, configuration and credentials of the server's user; Made MUST NOT make a network connection of its own for it, and git on the server connects to the hosts the server's configuration and the repository's remote name. Automatic fetch of a remote repository MUST be scheduled and asked for by the client under `Automatic fetch`; the server MUST NOT run a timer or start a fetch by itself, and an automatic fetch MUST carry its 120-second bound to the server, which MUST stop it there when the bound passes, whether or not the connection is still alive. The untracked-file deletions of `Git view discard actions` MUST be executed on the server as permanent deletions under SSH-03's deletion rules, inside the remote root. Commit, stage, any unstage or discard other than those of `Git view discard actions`, `git clean`, reset, merge, rebase, a merge or rebase pull, a forced push, a push of tags or of any branch other than the current one, pruning, submodule fetch or update, a forced switch, a forced branch deletion, worktree creation/removal and arbitrary Git argument execution MUST NOT be added. This limit covers the tab's remote Git view; the Open workspace worktree deletion and creation under SSH-12 are the only remote worktree writes. A remote branch operation, discard or manual sync operation whose connection is lost before its result arrives MUST be reported as having an unknown outcome until git state is read again after reconnect, and MUST NOT be retried automatically; for an Undo all this covers every step not yet reported. A remote branch write, discard or manual sync operation that outlasts the client's RPC bound while the connection is alive MUST be shown as still running, never as failed or of unknown outcome, and its result MUST be delivered when it finishes. When the server's companion helper does not support change diffs, branch operations, discards or sync operations because the user declined its approved update under SSH-06, those actions MUST be unavailable with a program-neutral reason while the existing remote git view keeps working; without sync support the strip MUST show its controls disabled with that reason on any branch, since the remote count cannot be read, no caret is shown, and no automatic fetch runs. An automatic fetch lost with its connection is a failure under `Automatic fetch` and is not retried before its next due time. An open remote diff MUST be read again when its own file changes, when the status changes, or when either may have changed unseen, and MUST NOT be read again or marked stale because a git refresh that says the same as before ran. A tab that is hidden MUST NOT ask for its diff; what came due meanwhile MUST be read once when the tab is shown. A diff read that is not answered in time MUST show `Diff unavailable` and rest for 30 seconds, doubling with each one in a row up to 300 seconds: after one, the periodic check and what came due during that read wait, while a known or possible change that comes up afterwards is read at once; after two in a row, every reason waits. A diff result or a new connection ends the rest, and a read lost with its connection is not one that timed out: it is read again after the reconnect. For a remote diff this is how `Git change diff view` keeps its promise to update or show that it is stale: a known change marks the diff stale until it is read, also in a hidden tab, and while it rests `Diff unavailable` stands in place of the content, so no outdated content is shown as current. Missing Git/non-repository roots MUST degrade as locally, without preventing file browsing or terminal use.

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

### Requirement: Remote security and private state (SSH-08)

SSH workspaces MUST authenticate the server and MUST NOT disable host-key verification or silently accept a changed key. Made MUST NOT upload SSH private keys or host credential files, forward an agent, or deliver authentication secrets to a remote helper/plugin/workspace; any authentication secret exchange MUST be confined to the SSH authentication method explicitly agreed under Q2. Host-key trust changes and any remote helper/plugin staging into app-owned remote storage MUST require explicit authorization under the clarified workflow; the SSH-10 automatic Grok plugin install, which follows a staged or verified companion and needs no further authorization, is the single exception. Made MUST NOT install OpenCode or Claude Code, persistently modify user SSH/shell/OpenCode/Grok/Claude Code configuration, execute untrusted path/name/report text as commands, or probe, execute, or configure tmux. The single authorized exception is the SSH-10 automatic official Grok plugin install into the remote user's existing Grok home, which runs only after the SSH-06 companion is staged under its staging consent or an existing matching companion is verified and reused, and only when remote grok detection found grok: apart from the user-initiated workspace writes that SSH-03 and SSH-04 permit (inside the tab's current remote root, or a retained document's owning root, including the untracked-file deletions of SSH-04) and the SSH-04 git writes, branch, discard and sync, that git performs for that root's repository (its working tree and git directory), it is the only permitted write outside app-owned remote storage, every other Grok-home byte including `config.toml` MUST remain unchanged, `GROK_HOME` MUST NOT be redirected or set for the remote user, and remote Grok ingestion MUST be bounded reads of only the two Grok-native state files named by SSH-10, never a general remote file API or arbitrary read operation. Remote Claude Code ingestion under SSH-11 MUST be bounded reads of only the app-owned per-tab spools and the `pid`, `cwd`, `kind` and `name` fields of the remote `claude agents --json` listing; the `Claude Code SSH` launch and that listing are the only remote Claude Code commands Made runs, and Made MUST NOT read, create, edit or delete any file of the remote user's Claude Code configuration or state, including everything under `~/.claude/**`. Remote app-owned resources MUST have private ownership/access and be distinguished from user workspace/config files. Workspace content MUST travel only through the selected authenticated SSH transport, with one exception: the client requests the remote images of a rendered document from the hosts their URLs name under `Images in rendered documents`; such a request carries only the image URL written in the document and no file content, and the server MUST NOT make it; and git on the server connects, for the SSH-04 sync operations, to the hosts its configuration and the repository's remote name, sending only what that git operation sends, with the server user's own credentials, for which Made MUST NOT forward an agent or deliver a key, password or token; integration listeners MUST remain loopback-only, with per-workspace credentials/routing enforced before any state disclosure. Remote filesystem enforcement MUST happen on the remote authority and reject traversal, outside-root/symlink escapes, non-regular preview reads, saves to non-regular files, writes outside the tab's current root (other than the save of a document kept open across an automatic root change, confined to the root that owned it, and the SSH-04 git writes) and cross-server/tab access. A remote workspace write MUST come only from an explicit user action in the owning tab, except the client-scheduled automatic fetch of SSH-04, which writes only what `Git sync operations` allows a fetch to write; no server message MAY cause one. Requests/results/queues MUST be bounded; malformed or oversized remote responses MUST fail without crashing/blocking the UI. Local keys, tokens, passwords, clipboard payloads and file content MUST NOT appear in diagnostics, copied logs or notices. SSH server content remains untrusted even after authentication.

For Made-generated operations, the client MUST constrain requests to the authorized operation surface, owning authority/tab/current root or explicit grant and MUST validate response routing, paths and bounds before applying results. The remote helper on a trusted server MUST enforce root containment, canonical/symlink validation, file-kind checks and tab-scoped authorization where the filesystem operation executes; client checks MUST NOT replace these guards. Regardless of server honesty, hostile replies MUST NOT cause local command execution, reads on the host or another authority, cross-tab state application, or unbounded processing. A compromised server/helper can forge metadata, root-containment claims and file contents, including well-formed replies; Made MUST NOT promise to detect such lies or prove that this server did not read outside its root. This limitation does not authorize the client to generate out-of-scope requests or the trusted helper to skip any guard.

Registration/authentication, provisioning, paste and lifecycle decisions are resolved by SSH-01/05/06/07; none authorizes removing the filesystem guards or the compromised-server limitation above.

A remote child's request to open a URL in the host browser is untrusted server content and MUST NOT cause any host action by itself. The supervisor MUST set the remote child's `BROWSER` to an app-owned companion helper path in the tab's private runtime directory, preserving a pre-existing `BROWSER` as `MADE_ORIGINAL_BROWSER`, and MUST NOT change the remote user's shell or configuration files to do so. The helper MUST accept only one absolute `http`/`https` URL of at most 2048 bytes with a host and without user information, control, whitespace or bidirectional-formatting characters, and MUST exit non-zero, so the child prints the URL itself, when the tab's endpoint or token is absent or wrong, the URL is refused, or no acknowledgement arrives within 1 second. The acknowledgement means the request was queued to an attached client, not that a card is showing: the client may still coalesce it into its visible card or refuse it under its own rate limit. The supervisor MUST route a request only by the tab's own per-launch token, MUST forward it as one bounded `OpenUrlRequest` frame only to an attached client whose resnapshot completed, MUST coalesce a repeat and drop a different URL within about one second, counting only a request whose frame was actually queued (a request that could not be queued is refused and its retry is new), and, while no client is attached, MUST refuse and drop it: no request is queued for, or replayed on, a later attach or resnapshot. The client MUST validate the frame again, accept it only under the current attach request, and present it only through the user-confirmed URL card of `specs/made-ui-ux.md`; Made MUST open the URL only after that user action, using the host opener with the URL as a single argument, and MUST NOT log the URL. Known limitation: a `BROWSER` assigned by the remote user's shell startup files (for example `~/.bashrc` or `~/.zshrc`) overrides the supervisor's value for that shell's children, which then run the user's command on the server and show no card.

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
