# Change Spec: add-remote-agent-browser

`AB-…` belongs to the domain `agent-browser`, `SSH-…` to `ssh-remote-workspaces` and `REL-…` to `release-distribution`.

## ADDED Requirements

### Requirement: Browser in SSH tabs (AB-16)

A tab of an SSH server MUST offer the browser as a local tab does, running on that server, so that `localhost` in it is the server. AB-01 to AB-15 hold for it, with the differences below; "Made" there is, for commands on the server, the part of Made that runs with the tab, and "a local Made tab" in messages to agents becomes a tab of Made.

**Connection.** Images, input and commands MUST travel only inside the tab's SSH connection: no port is forwarded or opened to the network. They MUST NOT hold up the terminal: with a page that changes all the time, typed text MUST still appear within 250 ms more than without it on a connection with 50 ms round trip and 20 Mbit/s. A hidden panel MUST cause no image traffic.

**Page tools.** A page MUST NOT be offered to the browser of the user's own computer (AB-07), where `localhost` would be another one. The image and text of `Add to message` (AB-14) MUST be sent to the server under the rules of a pasted image (SSH-05), and the message MUST name the file there; when that fails the marks MUST stay and the panel MUST say so.

**First use.** The browser command `agent-browser` of the server's platform comes with Made's desktop package; Made and the server MUST NOT download it. On the first use on a server that lacks it, by the agent or the user, the panel MUST ask before sending it, name the server, the size and that it is kept there for later, and offer `Send to server`; AB-04 governs when the panel appears and how long an agent's command waits. While it is sent the panel MUST show progress. A file that did not arrive whole MUST NOT be run, and a failure MUST show its reason and allow another try. It MUST be stored in the user's private data folder on the server, once for every tab; storing one MUST remove other versions that no tab used for a week. The question MUST NOT come again on that server for the same version while the file is there.

**Chrome.** The Chrome or Chromium installed on the server MUST be used, looked for as AB-04 looks for an installed Chrome on that platform, in a separate instance with a temporary profile. Made MUST NOT download a Chrome to a server: without one, the panel and the agent's command MUST say that the server has no Chrome or Chromium and that one has to be installed there. AB-04 (download), AB-05 and the offers of AB-06 do not apply. Made MUST NOT turn Chrome's sandbox off; `agent-browser` itself runs Chrome without it as root and in Docker, Podman, Kubernetes and LXC containers, where the container is the isolation, and this is accepted and MUST be stated in `wiki/security.md`. Commands of an agent that need no browser run as `agent-browser` runs them, and Made uses nothing that `install` downloads; before `agent-browser` is stored they fail with the advice to run a command that uses the browser first, so that the user is asked.

**Lifetime.** A lost connection MUST NOT end the browser, and the agent's commands MUST keep working meanwhile, except those that need an answer of the user, which MUST fail at once with the advice to try again when Made is connected. When the tab is connected again, its panel MUST show the browser as it is then. Closing the tab MUST end its browsers and discard their profiles as AB-03 says, on the server, and MUST leave no process of them, dead ones included, where SSH-16 holds. Quitting Made, which closes its SSH tabs, does the same. Otherwise a browser ends after 10 minutes without use (AB-02) or with the tab on the server (SSH-07). Quitting it from the panel works as locally.

**Conversations.** A browser belongs to one SSH tab: a conversation shown in two SSH tabs of a server has its browser in the tab where it was first used, and the other tab does not show it (difference to AB-01). When the time of an Enter has to tell the tab (AB-11), only Enters of that tab are known: another tab of the server with an Enter within the same three seconds MAY be given the conversation (accepted limit).

**Older parts.** With a companion on the server that does not support the browser, because the user declined its update or the tab was started by an earlier Made, the tab MUST work as before and show no browser control. The same holds when the desktop package lacks the command for the server's platform.

**Privacy.** AB-12 holds on the server too. `wiki/security.md` MUST list as accepted that other users of the server could connect to the loopback ports of a running browser.

#### Scenario: Agent opens a page on the server
- Given an SSH tab to a development container with Chromium and a web server on port 3000 of the container, and `agent-browser` already sent
- When the user asks the agent to open `localhost:3000`
- Then the page appears in the tab's panel, a click of the user on it takes effect, and the agent reads what changed

#### Scenario: First use asks before sending
- Given a server without `agent-browser` and a hidden panel
- When the agent opens a page
- Then the panel appears beside the terminal and asks, nothing was sent, and after `Send to server` the panel shows progress and the same command completes

#### Scenario: Second tab does not ask
- Given a server to which it was sent once
- When a new tab of that server opens a page
- Then the page opens without a question

#### Scenario: No Chrome on the server
- Given a server without an installed Chrome or Chromium
- When the agent or the user opens a page
- Then the panel and the command say so, and nothing is downloaded

#### Scenario: Lost connection
- Given a tab whose agent uses a page with a filled field
- When the connection is lost, the agent runs another command, and the tab connects again
- Then the command worked, and the panel shows the page with the field still filled

#### Scenario: Nothing left after closing
- Given a container whose process 1 collects no ended process, and a tab with a page open
- When the user closes the tab
- Then within 10 seconds no process of the browser remains, dead or alive, its profile folder is gone, and other tabs' browsers run on

#### Scenario: Terminal beside a moving page
- Given a page with an animation on screen in the split panel
- When the user types in the terminal
- Then the text appears within 250 ms more than with the panel hidden, over a connection with 50 ms round trip and 20 Mbit/s

#### Scenario: Comment on a page
- Given a page of an SSH tab with a mark
- When the user adds it to the message
- Then the agent's message field names an image file on the server that shows the mark

#### Scenario: Subagent
- Given an OpenCode or Grok Build conversation in an SSH tab with a page open
- When a subagent of it runs a browser command
- Then it acts on that page

#### Scenario: Two tabs of one server
- Given two SSH tabs of one server with different conversations
- When each agent opens a page and sets a cookie
- Then each panel shows only its own page, and neither sees the other's cookie

#### Scenario: Declined companion update
- Given a server whose companion is older because the user declined its update
- When an SSH tab is opened with it
- Then the terminal and its agent work and no browser control is shown

#### Scenario: Interrupted sending
- Given the browser command is being sent
- When the connection is lost
- Then nothing incomplete is run, and the next use asks again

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

### Requirement: Browser command for servers (REL-13)

Every release package MUST carry the pinned `agent-browser` for each companion platform beside that companion, unchanged and verified against the pinned hash when it is packaged, with its notices. A package without one of them MUST fail the release.

#### Scenario: Package contents
- Given a release package of any desktop platform
- When its companion folders are listed
- Then each of the three has `agent-browser` with the pinned hash

## MODIFIED Requirements

### Requirement: One browser per conversation (AB-01)

Every conversation of an agent in a tab MUST have its own browser, shared by that conversation's agent and the user: both act on the same pages, and each sees what the other does. The panel of a tab MUST show the browser of the conversation that the tab shows, as far as the agent reveals it: by its own report where it makes one, and otherwise by the last conversation that the user started, resumed or prompted in the tab. Activity of a conversation in the background MUST NOT change the panel. While the agent reveals nothing new, the panel MUST keep the last known conversation. When the agent's program shows another conversation in the same tab, the panel MUST switch to that conversation's browser, or to the empty state when it has none, and the browser of the previous one MUST keep running for work that continues in the background. Showing a conversation again, in the same or another tab, MUST show its browser again with its pages and sign-ins while it still runs. Two tabs that show the same conversation MUST show the same browser; different conversations MUST never share one, including those of grouped tabs. Subagents MUST use the browser of the conversation that started them. A browser that the user opened before the agent's conversation had an identifier MUST become the browser of the first conversation that the tab then shows; if that conversation already has one, the earlier browser ends. All of this holds equally for an agent typed in a shell tab. It holds within one running Made: a conversation open in two running Mades can have a browser in each.

Each browser MUST use a temporary profile, never the user's own Chrome profile, and MUST ignore browser settings of the user, the project or the environment that would select another browser, session or saved profile. A CLI command that acts on every session, such as `close --all`, MUST reach only the browser of its own conversation. The browser of a remote tab runs on its server, under AB-16. When browsers cannot be offered, for example because their files are missing, the terminal and its agent MUST start and work normally, no browser control MUST be shown, and Diagnostics MUST record the reason.

#### Scenario: Agent and user share the page
- Given a tab whose agent opened a page
- When the user types into a field of that page in the panel and the agent then reads the field
- Then the agent reads what the user typed

#### Scenario: Switching conversations in a tab
- Given conversation A with a signed-in page, still working in the background, and conversation B with another page, both opened in one tab
- When the user shows B, then A again, in the agent's own interface while the panel is open
- Then the panel shows B's page, then A's page still signed in, at once where the agent reports the switch and otherwise at the next prompt in A, and A's commands never changed B's page

#### Scenario: Conversation without a browser
- Given a conversation with a page
- When the user starts a new conversation in the same tab
- Then the panel shows its empty state, no browser starts, and the first page remains available when the earlier conversation is shown again

#### Scenario: Conversation shown in another tab
- Given a conversation with a page whose program also runs in the background
- When the user opens that conversation in a second local tab
- Then the second tab's panel shows the same page

#### Scenario: Page opened before the first prompt
- Given a new agent tab whose conversation has no identifier yet, in which the user opened a page
- When the user sends the first prompt and asks the agent to read the page
- Then the agent reads that page

#### Scenario: Grouped tabs stay apart
- Given two tabs in one group with different conversations, each with a page open and a cookie set
- When each agent lists its pages and cookies
- Then each sees only its own

#### Scenario: Closing all sessions
- Given two conversations, each with a page open
- When the agent of one runs `close --all`
- Then the other conversation's browser keeps running

#### Scenario: Browser files missing
- Given a build without the packaged browser files
- When the user opens a shell and an agent tab
- Then both work, neither shows a browser control, and Diagnostics records why

### Requirement: Remote OpenCode session and cwd follow (SSH-06)

Supported remote integration MUST expose the current optional session-map data/actions, activity indicators and focus correlation within the owning remote OpenCode instance. Root precedence MUST remain active OpenCode session directory, then usable connected sessionless view directory when tabs are enabled, then latest validated remote shell cwd, then remote launch directory. Shell cwd MUST continue to be recorded while OpenCode takes precedence. Integration disconnect/normal exit/unsupported state/tabs disabled/new epoch MUST clear view-directory state and resume remote shell fallback without using the host cwd. Worktree/session changes MUST not restart terminal processes or manage worktrees. Missing or incompatible OpenCode/plugin MUST be distinguished from loss of SSH transport; optional integration failure MUST NOT by itself disable a healthy remote filesystem or terminal. Safe shell hooks MUST preserve remote user startup files and existing hooks; unsupported reporting MUST be reported honestly, never replaced by prompt scraping or injected commands in a running shell.

Initial helper/plugin staging, including the Claude Code plugin package and hook of SSH-11, MUST require explicit per-server/version consent before app-owned remote files are written; consent rejection, unsupported artifacts, missing supported-target capability, missing checksum tool, or transfer/integrity failure MUST fail clearly without mutating personal configuration or silently offering terminal-only parity. Existing pre-provisioned matching private artifacts MAY be verified and reused. Made MUST NOT install OpenCode. Made MUST NOT install, probe, execute, configure, or fall back to tmux; a server with tmux absent and a server with a user-installed tmux MUST be treated identically, and that user installation MUST NOT become a dependency, fallback, or hidden prerequisite. The frozen major-1 `Capabilities.tmux` field MUST remain for wire compatibility, MUST be encoded false, and MUST be ignored by every consumer; its presence is not permission to probe or require tmux. Optional OpenCode absence/version/integration failure MUST still leave an otherwise supported terminal/explorer usable. Remote config composition MUST read only remote user config/inline settings and inject only the remote app-owned plugin and remote loopback bridge for that launch; host provider/config/environment secrets MUST NOT be uploaded. Direct OpenCode and manual `opencode` inside a supported remote shell MUST both receive this launch-local integration environment. User shell, OpenCode, SSH, and any pre-existing tmux configuration bytes MUST remain unchanged.

Initial staging and exact reuse MUST remain unchanged: a missing version target is staged once after per-server/version consent, and an existing target whose shipped artifacts verify successfully is reused without rewriting. When an existing same-version target contains a missing, corrupt or different artifact set, Made MUST detect the mismatch, MUST NOT overwrite, delete or repair anything before a separate explicit `Update companion` approval for the current attempt, and MUST report a sanitized update-required state naming the affected version and target instead of a generic `ssh connection failed` or an app-version bump recommendation. The existing per-server/version staging consent remains valid for initial staging and exact reuse but does not authorize changed bytes; refusal or cancellation of the update approval MUST perform no remote write or delete and MUST leave the prior state actionable and retryable.

An approved same-version update MUST run through the fixed staging script: write all 37 shipped artifacts (the companion, the five OpenCode plugin files, the grok-made `plugin.json`, `README.md`, `hooks/hooks.json` and native session-status hook executable built for that target, the claude-code-made `.claude-plugin/plugin.json`, `README.md`, `hooks/hooks.json` and native session-event hook executable built for that target, the antigravity-made `plugin.json`, `README.md`, `hooks.json` and native session-status hook executable built for that target, the codex-made `marketplace.json`, and its `plugin.json`, `hooks/hooks.json` and native session-status hook executable built for that target, and in each of the five packages the three files of the browser skill (SSH-17)) into a private temporary sibling of the existing target, verify every size, hash and required permission/executable mode there, then replace the existing target path through the narrowest practical atomic or rollback-safe swap; only after the verified swap may Made remove the temporary and replaced app-owned artifact directories so no per-build copies accumulate. Any failure before the verified swap MUST leave the original target byte-for-byte untouched; after classifying a failed update, Made MUST preserve the actionable failing phase and reason and keep the original reusable or update-required as appropriate. This update path MUST NOT add an arbitrary remote delete, rename or exec API. The companion and Grok-install commands MUST continue resolving the same current version and target path after an update, `plugins/grok-made` MUST remain present there for the SSH-10 automatic installer, `plugins/claude-code-made` MUST remain present there for the SSH-11 launch environment, and exact reuse of the updated set MUST be verified on the next attempt.

Updating artifacts MUST NOT terminate a running companion, its supervisor, its PTY or its terminals: an already-running process keeps its own OS process lifecycle and open files, while subsequent launches resolve the updated path; reattach semantics, protocol major 1 and existing tabs MUST remain unchanged. A staging or companion-open failure before attach MUST surface a bounded Explorer unavailable/failure state with the actionable update or provisioning reason, MUST NOT display a perpetual `Loading folder…`, MUST NOT claim the Explorer is usable when it is not, and MUST NOT spawn a companion after a failed stage; optional OpenCode/Grok/Claude Code integration failure is not this provisioning state and still leaves a healthy terminal/filesystem usable. Routine SSH chrome MUST NOT be added for this state.

Remote OpenCode workspace-tab presentation and diagnostics MUST match the local presentation for these flows: while the owning remote OpenCode integration is connected, or a directly launched remote OpenCode process is still alive, the workspace tab MUST use the local OpenCode program label, the vendored 16px `opencode.svg` leading icon and the same busy/attention/idle status dot derived from that tab's remote session map, with the local size, placement, pulse, colors, tooltip-word and accessible-name treatment, and revealed diagnostics MUST report that tab's remote integration status honestly instead of the local host integration state. Manual `opencode` in a supported remote shell and direct `OpenCode SSH` launch MUST receive this presentation identically. When the remote integration disconnects or remote OpenCode exits normally, stale session activity and the dot MUST be cleared and the tab MUST return to the normal remote presentation, without losing terminal continuity and without changing server or tab scoping; the server identity MUST remain inspectable under SSH-09 in the tab tooltip. This paragraph changes only labeling/activity presentation and diagnostics sourcing; SSH-07 attach, resnapshot and input gating remain unchanged.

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
- When the tab strip and revealed diagnostics render for both tabs
- Then each tab shows the OpenCode program label, the vendored 16px `opencode.svg` icon and one busy/attention/idle dot per remote session with the local treatment, the directly launched tab keeps that presentation while its process is alive, diagnostics report each tab's own remote integration status rather than the host integration state, and the server identity remains inspectable without a workspace path in the tooltip

#### Scenario: Remote OpenCode exit or disconnect restores remote presentation

- Given a remote OpenCode tab showing the OpenCode program label, icon and session dots
- When the remote integration disconnects or the remote OpenCode exits normally, and the tab later reattaches per SSH-07
- Then stale dots and session activity are cleared at the transition, the tab returns to the remote shell label and terminal glyph, no pre-disconnect session state is applied after reconnect before a fresh snapshot, and the same PTY session and terminal continuity are preserved

### Requirement: Remote security and private state (SSH-08)

SSH workspaces MUST authenticate the server and MUST NOT disable host-key verification or silently accept a changed key. Made MUST NOT upload SSH private keys or host credential files, forward an agent, or deliver authentication secrets to a remote helper/plugin/workspace; any authentication secret exchange MUST be confined to the SSH authentication method explicitly agreed under Q2. Host-key trust changes and any remote helper/plugin staging into app-owned remote storage MUST require explicit authorization under the clarified workflow; the SSH-10 automatic Grok plugin install and the SSH-14 automatic Antigravity plugin install, which follow a staged or verified companion and need no further authorization, are the two permitted exceptions. Made MUST NOT install OpenCode or Claude Code, persistently modify user SSH/shell/OpenCode/Grok/Claude Code configuration, execute untrusted path/name/report text as commands, or probe, execute, or configure tmux. The single authorized exception is the SSH-10 automatic official Grok plugin install into the remote user's existing Grok home, which runs only after the SSH-06 companion is staged under its staging consent or an existing matching companion is verified and reused, and only when remote grok detection found grok: apart from the user-initiated workspace writes that SSH-03 and SSH-04 permit (inside the tab's current remote root, or a retained document's owning root, including the untracked-file deletions of SSH-04) and the SSH-04 git writes, branch, discard and sync, that git performs for that root's repository (its working tree and git directory), it is the only permitted write outside app-owned remote storage, every other Grok-home byte including `config.toml` MUST remain unchanged, `GROK_HOME` MUST NOT be redirected or set for the remote user, and remote Grok ingestion MUST be bounded reads of only the two Grok-native state files named by SSH-10, never a general remote file API or arbitrary read operation, apart from the SSH-12 session list, which has its own limits. Remote Claude Code ingestion under SSH-11 MUST be bounded reads of only the app-owned per-tab spools and the `pid`, `cwd`, `kind`, `name` and `sessionId` fields of the remote `claude agents --json` listing; the `Claude Code SSH` launch, the resume of a Claude Code session the user opened under SSH-12 and that listing are the only remote Claude Code commands Made runs, and Made MUST NOT read, create, edit or delete any file of the remote user's Claude Code configuration or state, including everything under `~/.claude/**`, except the reads of the SSH-12 session list. Remote app-owned resources MUST have private ownership/access and be distinguished from user workspace/config files. Workspace content MUST travel only through the selected authenticated SSH transport, with one exception: the client requests the remote images of a rendered document from the hosts their URLs name under `Images in rendered documents`; such a request carries only the image URL written in the document and no file content, and the server MUST NOT make it; and git on the server connects, for the SSH-04 sync operations, to the hosts its configuration and the repository's remote name, sending only what that git operation sends, with the server user's own credentials, for which Made MUST NOT forward an agent or deliver a key, password or token; integration listeners MUST remain loopback-only, with per-workspace credentials/routing enforced before any state disclosure. Remote filesystem enforcement MUST happen on the remote authority and reject traversal, outside-root/symlink escapes, non-regular preview reads, saves to non-regular files, writes outside the tab's current root (other than the save of a document kept open across an automatic root change, confined to the root that owned it, and the SSH-04 git writes) and cross-server/tab access. A remote workspace write MUST come only from an explicit user action in the owning tab, except the client-scheduled automatic fetch of SSH-04, which writes only what `Git sync operations` allows a fetch to write; no server message MAY cause one. Requests/results/queues MUST be bounded; malformed or oversized remote responses MUST fail without crashing/blocking the UI. Local keys, tokens, passwords, clipboard payloads and file content MUST NOT appear in diagnostics, copied logs or notices. SSH server content remains untrusted even after authentication.

For Made-generated operations, the client MUST constrain requests to the authorized operation surface, owning authority/tab/current root or explicit grant and MUST validate response routing, paths and bounds before applying results. The remote helper on a trusted server MUST enforce root containment, canonical/symlink validation, file-kind checks and tab-scoped authorization where the filesystem operation executes; client checks MUST NOT replace these guards. Regardless of server honesty, hostile replies MUST NOT cause local command execution, reads on the host or another authority, cross-tab state application, or unbounded processing. A compromised server/helper can forge metadata, root-containment claims and file contents, including well-formed replies; Made MUST NOT promise to detect such lies or prove that this server did not read outside its root. This limitation does not authorize the client to generate out-of-scope requests or the trusted helper to skip any guard.

Registration/authentication, provisioning, paste and lifecycle decisions are resolved by SSH-01/05/06/07; none authorizes removing the filesystem guards or the compromised-server limitation above.

A remote child's request to open a URL in the host browser is untrusted server content and MUST NOT cause any host action by itself. The supervisor MUST set the remote child's `BROWSER` to an app-owned companion helper path in the tab's private runtime directory, preserving a pre-existing `BROWSER` as `MADE_ORIGINAL_BROWSER`, and MUST NOT change the remote user's shell or configuration files to do so. The helper MUST accept only one absolute `http`/`https` URL of at most 2048 bytes with a host and without user information, control, whitespace or bidirectional-formatting characters, and MUST exit non-zero, so the child prints the URL itself, when the tab's endpoint or token is absent or wrong, the URL is refused, or no acknowledgement arrives within 1 second. The acknowledgement means the request was queued to an attached client, not that a card is showing: the client may still coalesce it into its visible card or refuse it under its own rate limit. The supervisor MUST route a request only by the tab's own per-launch token, MUST forward it as one bounded `OpenUrlRequest` frame only to an attached client whose resnapshot completed, MUST coalesce a repeat and drop a different URL within about one second, counting only a request whose frame was actually queued (a request that could not be queued is refused and its retry is new), and, while no client is attached, MUST refuse and drop it: no request is queued for, or replayed on, a later attach or resnapshot. The client MUST validate the frame again, accept it only under the current attach request, and present it only through the user-confirmed URL card of `specs/made-ui-ux.md`; Made MUST open the URL only after that user action, using the host opener with the URL as a single argument, and MUST NOT log the URL. Known limitation: a `BROWSER` assigned by the remote user's shell startup files (for example `~/.bashrc` or `~/.zshrc`) overrides the supervisor's value for that shell's children, which then run the user's command on the server and show no card.

Codex plugin setup MAY register the stable Made-owned local marketplace and install or upgrade Made’s plugin using the Codex CLI. It MUST run only on a host where Codex was detected, after staging was authorized or an existing compatible companion was verified. It MUST preserve any disabled plugin and leave hook trust to Codex.

To find the conversation of a browser command (AB-11, AB-16), and only when one arrives, the server MAY also read of the agents' own files, bounded in size and time and without writing: of a Grok Build session named by the command its kind and the folder of the session that started it, of an OpenCode session its parent, and of a Codex thread when its latest turn began. None of it is sent to Made or logged.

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
