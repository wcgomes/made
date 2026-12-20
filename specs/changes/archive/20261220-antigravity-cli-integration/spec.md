# Change Spec: antigravity-cli-integration

This delta introduces the `antigravity-cli-session-follow` requirements and modifies `specs/agent-integration-architecture.md` (`Single integration list (AIA-03)`, `Extension without core edits (AIA-04)`, `Declared precedence (AIA-05)`, `Declared follow policy (AIA-06)`, `Declared launch policy (AIA-07)`, `Declared diagnostics contribution (AIA-08)`, `Set-pinning tests (AIA-09)`), `specs/opencode-session-follow.md` (`V1 Scope Boundary`), `specs/grok-session-follow.md` (`Catalog-driven new-tab menu`), `specs/made-ui-ux.md` (`Brand and Workspace Tabs`, `Open Workspace Host Bar`, `Open Workspace Launch Bar`), and `specs/ssh-remote-workspaces.md` (`SSH server entry and launch choices (SSH-01)`, `Remote terminal and clipboard parity (SSH-05)`, `Remote OpenCode session and cwd follow (SSH-06)`, `Remote security and private state (SSH-08)`, `Local preservation and truthful parity evidence (SSH-09)`, `Remote Grok Build session follow and tab parity (SSH-10)`, `Remote Claude Code launch and status (SSH-11)`, plus new `Remote Antigravity CLI parity (SSH-14)`). Each `MODIFIED` requirement below replaces the realized requirement of the same name in full, scenarios included.

## ADDED Requirements

### Requirement: Antigravity CLI detection and direct launch
Made MUST detect Antigravity CLI on the local host via the shared metadata-only `PATH` lookup for `agy` without spawning `agy`, checking a version, or installing a plugin during detection (empty and relative `PATH` entries ignored; macOS GUI launch `PATH` applies as for other integrations). When `agy` is detected, the Open workspace launch bar MUST offer a button labeled `Antigravity CLI` painting the official colored mark from `crates/made-app/assets/antigravity.svg` (16px, via `Mark::Image`) at the first position after `Terminal` (alphabetical catalog order). Activating it MUST launch the resolved absolute `agy` path directly with no arguments as the PTY child of a new tab in the effective launch path, with no shell first and no injected OpenCode or Claude Code environment variables. Typing `agy` in a shell tab MUST remain unaffected and covered by session follow when the plugin is installed and OSC 7501 is active.

#### Scenario: Antigravity CLI detected locally
- Given `agy` is on `PATH` and Local is selected with effective launch path `/work/api`
- When the user opens the Open workspace screen and activates `Antigravity CLI`
- Then the launch bar shows `Terminal`, then `Antigravity CLI` with its official colored 16px SVG mark, and Made launches the absolute `agy` path with no arguments in `/work/api` without starting a shell first

#### Scenario: Antigravity CLI absent from PATH
- Given `agy` is not on `PATH` and Local is selected
- When the user opens the Open workspace screen
- Then no `Antigravity CLI` button is shown and no plugin installation is attempted

#### Scenario: Direct launch omits other integrations' env vars
- Given `agy` is on `PATH` and the user launches `Antigravity CLI`
- When the PTY child environment is inspected
- Then neither OpenCode's launch configuration nor `CLAUDE_CODE_PLUGIN_DIRS` / `MADE_CLAUDE_SPOOL` is present

### Requirement: OSC 7501 status and conversation title for Antigravity CLI
Made's terminal parser MUST recognize session-level OSC 7501 emissions with `app=antigravity` alongside `app=claude-code`, reusing the existing capability probe reply (`ESC ] 7501 ; ? BEL`), DA1 reply ordering, shared 1-second echo guard (`PROTOCOL_PROBE_WINDOW`), and 4096-byte sequence limit. Emissions carrying `id=` (sub-task rows) MUST be ignored, including clears. `working` MUST map to busy, `blocked` and `error` to attention, `done` and `idle` to idle, and `state=clear` MUST clear only the targeted app (`app=antigravity` clears Antigravity CLI only, `app=claude-code` clears Claude Code only, bare `state=clear` clears both). For `app=antigravity` emissions that include `title=`, Made MUST Base64-decode it as UTF-8, sanitize it (control characters and newlines replaced with spaces, bidirectional and format control characters removed, reusing the shared sanitizer), and bound it to at most 120 Unicode scalar values (`chars().count()`); malformed Base64 MUST be ignored without discarding the emission's state. For `app=claude-code`, `title=` MUST remain ignored so Claude Code keeps its existing tooltip source. The `msg=` field MUST NEVER be decoded into retained state, stored, displayed, logged, or copied. (Note: Phase 1 live verification confirms `agy` live-turn `title=` encoding; if it differs from Base64 UTF-8, this requirement is updated in place before freezing Task 2.1.)

#### Scenario: Antigravity CLI probe and status transitions
- Given a terminal running `agy` sends `ESC ] 7501 ; ? BEL` followed by `state=working:app=antigravity`, `state=blocked:kind=auth:app=antigravity:msg=U2lnbiBpbiByZXF1aXJlZA==`, `state=done:app=antigravity`, and `state=clear:app=antigravity`
- When Made feeds the PTY output
- Then Made replies once per second with `ESC ] 7501 ; ? BEL`, transitions the tab's Antigravity CLI status through busy, attention, idle, and cleared, and never retains or displays `Sign in required`

#### Scenario: App-scoped clear does not cross apps
- Given a terminal has active status for both `claude-code` and `antigravity`
- When `state=clear:app=antigravity` arrives
- Then only Antigravity CLI's status clears; a subsequent bare `state=clear` clears the remaining status

#### Scenario: Base64 title updates session name safely
- Given an accepted `app=antigravity` emission contains a Base64-encoded UTF-8 `title` with embedded control characters or longer than 120 Unicode scalar values
- When the tab updates its presentation
- Then the tab displays the sanitized, 120-char-bounded title (or `Antigravity CLI` when absent, empty, or invalid Base64) and keeps its `state` intact

#### Scenario: Sub-task rows and oversized sequences are ignored
- Given an OSC 7501 sequence contains `id=task-1` or exceeds 4096 bytes
- When Made parses the sequence
- Then no status or title update is produced

### Requirement: Antigravity CLI plugin package, native hook, and private event log
Made MUST ship `plugins/antigravity-made` containing `plugin.json` (carrying the workspace version and `"name": "antigravity-made"`), `README.md`, `hooks.json` at the plugin root (never `hooks/hooks.json`), and the native executable `bin/made-antigravity-status` (`.exe` on Windows) built from `crates/made-antigravity-hook` reusing `made-hook-common` with no interpreter dependency. `hooks.json` MUST register `SessionStart`, `PreInvocation`, `PostInvocation`, `PreToolUse`, `PostToolUse`, and `Stop` with `async: true`, `timeout: 5`, and `${extensionPath}/bin/made-antigravity-status` (staged with `.exe` suffix for `x86_64-pc-windows-msvc` by `stage-antigravity-plugin.sh`), and MUST pass `agy plugin validate --strict` with zero errors and zero warnings. The hook MUST read one JSON object from `stdin` within the shared 2-second deadline, deserialize into a fixed metadata-only struct without `#[serde(deny_unknown_fields)]` (ignoring unknown fields and never serializing `lastUserInput`, `transcriptPath`, `artifactDirectoryPath`, `modelName`, or tool arguments/results), and emit one JSONL record containing timestamp (`YYYY-MM-DDTHH:MM:SSZ`), `conversation_id`, `root_conversation_id`, `event`, derived `status` (`SessionStart`/`Stop`→`idle`; `PreInvocation`/`PostInvocation`/`PreToolUse`/`PostToolUse`→`working`), `cwd` (`cwd` when non-empty, else first non-empty `workspacePaths` entry), and `pids` (process ancestry chain up to 32 hops). The hook MUST drop any serialized line exceeding 4 KiB rather than corrupting or truncating JSON mid-line. Both the hook and Made readers (`made-app`, `made-remote`) MUST resolve the shared per-user event log to `<data_dir>/antigravity/status.jsonl`, matching `AppPaths::data_dir()` (`$XDG_DATA_HOME/made` or `$HOME/.local/share/made` on Linux, `$HOME/Library/Application Support/Made` on macOS, `%APPDATA%\Made` on Windows; Windows runtime behavior `UNVERIFIED` until tested on Windows). On Unix, the directory MUST be `0700` and files `0600`, opened with `O_NOFOLLOW | O_NONBLOCK`, rejecting symlinks and non-regular files; on Windows, symlink/reparse-point targets MUST be rejected. Appends MUST take an advisory lock on `<data_dir>/antigravity/status.jsonl.lock` (read+write handle, 1-second wait) and rotate `status.jsonl` directly over `status.jsonl.1` when the next line would exceed 1 MiB (same semantics as `made_platform::append_private_log_rotated`). The log is shared per user and MUST NOT be deleted on tab close; readers track byte offset plus file identity/size across rotations and ignore malformed, oversized, or pre-tab-start lines. The hook MUST print nothing to stdout or stderr and always exit 0.

#### Scenario: Strict plugin validation passes
- Given the staged `plugins/antigravity-made` directory
- When `agy plugin validate --strict` runs against it
- Then validation exits 0 with zero errors and zero warnings

#### Scenario: Hook drops sensitive and unknown fields and exits 0
- Given a JSON event payload on `stdin` containing `conversationId`, `cwd`, `workspacePaths`, `hookEventName`, `lastUserInput`, `transcriptPath`, tool arguments, and an unknown future field
- When `made-antigravity-status` executes
- Then stdout and stderr are empty, exit status is 0, and the written JSONL line contains only the bounded metadata fields

#### Scenario: Hook handles directory fallback and oversized lines
- Given a payload whose `cwd` is empty and `workspacePaths` is `["/work/app", "/work/shared"]`, and a second payload whose serialized record exceeds 4 KiB
- When `made-antigravity-status` runs for each
- Then the first records `/work/app` and the second is dropped without writing a partial line

#### Scenario: Rotation bounds disk usage under advisory lock
- Given `status.jsonl` is just under 1 MiB and a new valid line would push it past 1 MiB
- When `made-antigravity-status` appends the line
- Then `status.jsonl` rotates to `status.jsonl.1` under `status.jsonl.lock`, the new line starts a fresh `status.jsonl`, and total retained size stays bounded to ~2 MiB

### Requirement: Automatic idempotent Antigravity CLI plugin install
After local metadata-only `PATH` detection finds `agy`, Made MUST run a one-shot background worker that compares the version of `<home>/.gemini/config/plugins/antigravity-made/plugin.json` (resolved via `Platform::home_dir()`, never `HOME` alone) against the staged `<install_root>/plugins/antigravity-made/plugin.json`, verifying `"name": "antigravity-made"` and comparing dotted numeric cores (ignoring prerelease/build suffixes, matching Grok's `cmp_dotted`). When missing or older, Made MUST execute `agy plugin install <canonical_shipped_path>` with no shell, stripping `CONFIG_CONTENT_ENV` and hiding the console window on Windows, with a bounded timeout; when equal or newer, Made MUST skip installation. An explicit catalog without detection MUST NOT run the installer. On Windows, if `agy` resolves to a `.cmd`/`.bat` shim, launching it directly MUST NOT invoke an arbitrary shell command line (fail closed as install unavailable if direct execution fails; Windows behavior `UNVERIFIED`). Made MUST NOT edit `~/.gemini/antigravity-cli/settings.json`, redirect configuration directories, or uninstall the plugin. Install failure MUST NOT block launching `agy` and MUST surface hooks unavailable in diagnostics.

#### Scenario: Missing or older plugin installs once
- Given `agy` is detected locally and the installed `antigravity-made` plugin is missing or older than the shipped version
- When background initialization completes
- Then Made runs `agy plugin install <canonical_shipped_path>` once and records success; an already-current, newer, or different-name installed manifest is handled without overwriting a newer copy

#### Scenario: Install failure fails open
- Given `agy plugin install` exits non-zero or the staged package is missing
- When the user launches `Antigravity CLI`
- Then `agy` still launches normally and the Antigravity CLI diagnostics row reports hooks unavailable

### Requirement: Antigravity CLI explorer follow, tab presentation, and diagnostics
A tab owns an Antigravity CLI hook record only when live process ancestry ties the record's `pids` chain (within 32 hops) to the tab's root pid; records from an external `agy` or a detached `Shared Server` whose ancestry does not reach the tab are ignored (accepted limitation). When `root_conversation_id` is non-empty and differs from `conversation_id`, the session is marked `nested` and joins its root conversation's dot lineage (matching Claude Code's `nested` dot rule). Each live owned session's directory follows its latest hook record's usable directory and feeds the follow coordinator under `Rank(250)` with `FollowPolicy { on_unusable: Reject("Antigravity CLI directory is not usable"), under_session_channel: Retain, under_higher_directory: Retain }`. While OpenCode is not active and Claude Code is not present, an Antigravity CLI tab (live direct launch, live owned hook session, or live `app=antigravity` OSC 7501 status) MUST paint the 16px official colored `antigravity.svg` mark, display the sanitized bounded OSC 7501 `title` (else `Antigravity CLI`), and render one status dot per live owned session lineage (OSC 7501 status wins for the tab's current session lineage; hook fallback otherwise). The revealed About diagnostics MUST show one `Antigravity CLI` row in catalog order (before `Claude Code`, `Grok Build`, and `OpenCode`), and the copied report lines MUST use keys `antigravity status` and `antigravity` (with smoke marker `antigravity=<state>`). The first applicable diagnostics state wins, using these exact sentences and pills (`ANTIGRAVITY_GRACE` = 10 s; remote `waiting for status` uses `live_at_attach && live_session && !protocol_observed && hook_event_age.is_none_or(|age| age < ANTIGRAVITY_GRACE)`):
- Checking: `Inactive` — `Checking for Antigravity CLI.`
- Not on PATH (or explicit catalog without detection): `Inactive` — `Antigravity CLI is not on PATH.`
- Remote transport down: `Inactive` — `Antigravity CLI remote status unavailable.`
- Installing (local): `Inactive` — `Installing Antigravity CLI hooks.`
- Installing (remote): `Inactive` — `Installing Antigravity CLI hooks. Plugin hooks apply only to Antigravity CLI sessions started after the install.`
- Install failed (remote, bounded reason `timeout` | `lock-timeout` | `install-failed` | `needs-interactive-auth`): `Degraded` — `Antigravity CLI session-status hooks are unavailable (<reason>).`
- Hooks unavailable (missing package, failed local install, older remote supervisor, or no live owned session after grace): `Degraded` — `Antigravity CLI session-status hooks are unavailable.`
- Not running (available, not present in this tab): `Inactive` — `Antigravity CLI is not running.`
- Waiting for status (remote reattach with session already live at attach): `Inactive` — `Waiting for Antigravity CLI status; it appears after the next interaction.`
- Starting (present, missing a channel, within 10 s grace): `Inactive` — `Antigravity CLI is starting.`
- Status protocol unavailable (hooks live, no `app=antigravity` emission after grace): `Degraded` — `Antigravity CLI status protocol is unavailable.`
- Ready (local): `Ready` — `Antigravity CLI session follow is ready.`
- Ready (remote): `Ready` — `Antigravity CLI session follow is ready. Plugin hooks apply only to Antigravity CLI sessions started after the install.`

#### Scenario: Explorer follows hook directory by rank
- Given a local tab with no OpenCode or Claude Code holder and a live owned Antigravity CLI session reporting `/work/service`
- When the tab polls the follow report
- Then the explorer root switches to `/work/service` with root source `antigravity`, and if Grok also holds `/work/other`, Antigravity CLI wins until it releases

#### Scenario: Tab shows OSC 7501 title and status dot over hook fallback
- Given an Antigravity CLI tab has a live owned session whose hook says `idle` and a live `app=antigravity` emission with `state=working` and title `Fix login`
- When the tab renders
- Then the leading slot paints `antigravity.svg`, the label is `Fix login`, and the status dot reflects busy

#### Scenario: Nested conversation shares root dot
- Given a live owned hook record has `conversation_id: "child-1"` and `root_conversation_id: "root-1"` alongside live owned session `"root-1"`
- When the tab computes its status dots
- Then both share one lineage dot

#### Scenario: Unowned hook record is ignored
- Given an `agy` instance running outside the tab (or under a detached `Shared Server`) writes a valid metadata line to `status.jsonl`
- When the tab ingests new lines
- Then the tab ignores that record and neither its explorer root nor its dots change

#### Scenario: Diagnostics row states and ordering
- Given About diagnostics are revealed
- When checking, missing, installing, failed remote install, waiting-for-status, starting, degraded, inactive, and ready states occur
- Then the `Antigravity CLI` row appears first with the exact sentence and pill above, contains no prompt/message/title content, and matches copied report keys `antigravity status` and `antigravity`

### Requirement: Remote Antigravity CLI parity (SSH-14)
Remote Antigravity CLI on a saved SSH server MUST mirror the local contract. `PROBE` in `made-platform/src/ssh.rs` MUST append a 7th output line for `agy`, resolved via `command -v agy` on the sanitized non-interactive remote `PATH` with fallback to `$HOME/.local/bin/agy`; client probe parsers MUST accept 6-line replies from older probes as `agy` absent (`None`). `made-remote/src/antigravity.rs` MUST expose one single `detect_antigravity` resolver shared across capabilities, launch, and `--install-antigravity-plugin`, reading `HOME` from the companion `Environment` (same rule as `made-remote/src/grok.rs`). `SshCommand::InstallAntigravityPlugin` MUST invoke `made-remote --install-antigravity-plugin` with the same hardened stdin validation (`version`, `target`), idempotence, password-cache-only login, and bounded failure reasons (`timeout`, `lock-timeout`, `install-failed`, `needs-interactive-auth`) as `GROK_PLUGIN_INSTALL`, with no separate consent card and no edits to `~/.gemini/antigravity-cli/settings.json`. The SSH companion stage set MUST add the 4 `plugins/antigravity-made` artifacts (`plugin.json`, `README.md`, `hooks.json`, `bin/made-antigravity-status` mode `700`), bringing the set from 14 to 18 artifacts. Additive major-1 protocol operations MUST match `ClaudeSessionSnapshot`/`ClaudeSessionInfo` shape: `AntigravityState` (client request), `AntigravitySnapshot { snapshot: AntigravitySessionSnapshot }` (reply), and `AntigravityEvent { snapshot: AntigravitySessionSnapshot }` (unsolicited push), where `AntigravitySessionSnapshot` carries `revision: u64` (positive, monotonic per epoch), `hooks_available: bool`, and `sessions: Vec<AntigravitySessionInfo>` (bounded by `MAX_SESSIONS`, unique bounded `session_id`, `pid: u32`, optional `cwd: RemotePath`, `activity`, `recency: u64`, `nested: bool`), plus `LaunchTarget::Antigravity`. The client MUST gate sending `AntigravityState` and `LaunchTarget::Antigravity` on `antigravity_ops_supported` (`Capabilities.helper_version`, identical rule to `claude_ops_supported` / `claude_ops_supported_by`); an older supervisor MUST yield `UpdateRequired` on `LaunchTarget::Antigravity` and degrade diagnostics to hooks unavailable. No separate `Capabilities` boolean is added. Remote tab presentation, explorer follow, precedence (`OpenCode` > `Claude Code` > `Antigravity CLI` > `Grok Build` > shell), clean exit to shell (`SSH-05`), and waiting-for-status on reattach MUST match the local contract.

#### Scenario: Remote detection finds agy in ~/.local/bin and stays compatible with 6-line probes
- Given an SSH server whose non-interactive `PATH` omits `~/.local/bin` and where `$HOME/.local/bin/agy` is executable
- When the SSH probe runs
- Then line 7 reports that absolute path, the host button shows the Antigravity CLI mark, and the launch bar offers `Antigravity CLI SSH`; a 6-line probe reply parses cleanly with `agy` absent

#### Scenario: Remote install is idempotent and non-blocking
- Given the 18-artifact SSH companion is staged and remote detection found `agy`
- When Made triggers `SshCommand::InstallAntigravityPlugin`
- Then missing or older versions are installed once, equal or newer versions are skipped, failures end with a bounded reason without prompting or blocking `Antigravity CLI SSH`, and no separate consent card is shown

#### Scenario: Older supervisor version is gated safely
- Given a client connects to an older supervisor whose `Capabilities.helper_version` does not pass `antigravity_ops_supported`
- When a remote tab opens or the user tries `Antigravity CLI SSH`
- Then the client sends no `AntigravityState` operation, degrades the diagnostics row to hooks unavailable, and treats `LaunchTarget::Antigravity` as `UpdateRequired`

#### Scenario: Loopback SSH parity suite covers Antigravity CLI
- Given `tests/ssh/parity.py` runs with a fixture `agy` binary over a loopback `sshd`
- When the Antigravity CLI parity scenarios execute
- Then detection, 18-artifact staging/update replacement, install idempotence, direct launch, metadata-only event relay, ownership isolation, clean exit to shell, and teardown with zero orphan processes all pass

## MODIFIED Requirements

### Requirement: Single integration list (AIA-03)
Exactly one static list in code MUST name the integrations of the product, in alphabetical catalog order by display label: Antigravity CLI, Claude Code, Grok Build, OpenCode. Every core seam that needs the set of integrations (menu rows, detection, launch environment composition, app-wide and per-tab state, polling, follow ranking, tab presentation, diagnostics rows, About rows, copied report lines, smoke markers and the scope declaration) MUST iterate that list, or a list of the same type passed in by a test, instead of naming integrations. The constructors that accept an injected list MUST be reachable only from code (hidden test-support entry points), never from configuration, environment, files or user input. There MUST NOT be a runtime registry, discovery, dynamic loading, external manifest, or selection of integrations by configuration, environment variable or file. No direct dependency of any workspace crate provides dynamic loading; transitive platform or graphics dependencies (for example `libloading` through the graphics stack) are out of scope. The product build MUST contain exactly these four integrations, consistent with `V1 Scope Boundary`.

#### Scenario: List order is catalog order
- Given Antigravity CLI, Claude Code, Grok and OpenCode are all on PATH
- When the user activates `+`
- Then the menu is Terminal, Antigravity CLI, Claude Code, Grok Build, OpenCode, and the order comes from the list

#### Scenario: Nothing outside the build adds an integration
- Given a configuration file, environment variable or directory that names another agent program
- When Made starts
- Then the set of integrations offered, launched, followed and diagnosed is still Antigravity CLI, Claude Code, Grok Build and OpenCode

#### Scenario: Product list is exact
- Given a release or development build
- When its integration list is inspected by test
- Then it contains exactly Antigravity CLI, Claude Code, Grok Build and OpenCode in that order and no test-only integration

### Requirement: Extension without core edits (AIA-04)
All realized rules of `Extension without core edits (AIA-04)` remain unchanged for the four product integrations (Antigravity CLI, Claude Code, Grok Build, OpenCode). The neutrality guard in `crates/made-app/tests/integration_modules.rs` MUST also forbid `antigravity` in core files outside `REMOTE_FILES` and `// BEGIN remote-path` … `// END remote-path` regions, and MUST keep `"gemini"` forbidden in declaration lines inside `src/integrations/**` (Antigravity CLI constructs its config path inside a function body).

#### Scenario: Neutrality guard covers all four integrations
- Given `crates/made-app/tests/integration_modules.rs` runs
- When core files and `src/integrations/**` are scanned
- Then no core file outside remote paths names `antigravity`, `claude`, `grok`, or `opencode` outside approved rows, and no declaration line in `src/integrations/**` contains `"gemini"`

### Requirement: Declared precedence (AIA-05)
Each integration MUST declare a precedence rank, and ranks MUST be unique within a list. The core MUST derive local explorer-root precedence and local tab-presentation precedence from these ranks, never from catalog order or a hard-coded chain. The declared ranks MUST be: `opencode` `Rank(100)`, `claude-code` `Rank(200)`, `antigravity` `Rank(250)`, `grok` `Rank(300)`, giving root follow OpenCode > Claude Code > Antigravity CLI > Grok > shell, and local tab presentation OpenCode active > Claude Code present > Antigravity CLI present > Grok open > folder. When a holder releases, the root MUST return to the highest-ranked remaining holder with a usable directory, else the shell. Remote explorer-root and remote tab-presentation precedence MUST follow the same order, as SSH-06, SSH-10, SSH-11, and SSH-14 of `specs/ssh-remote-workspaces.md` define it, with the remote shell cwd and remote launch directory in place of the shell directory and the remote shell label and terminal glyph in place of the local shell label; the delimited remote paths of AIA-02 MAY implement it directly. Root-source identifiers MUST stay `shell`, `opencode`, `claude-code`, `antigravity`, and `grok`.

#### Scenario: Precedence by rank
- Given a local tab where OpenCode, Claude Code, Antigravity CLI, and Grok each hold a usable directory
- When holders release one at a time in any order
- Then the effective root source is always the highest-ranked remaining holder (`opencode`, `claude-code`, `antigravity`, `grok`), then `shell`

#### Scenario: Rank is independent of catalog order
- Given the alphabetical catalog order Antigravity CLI, Claude Code, Grok Build, OpenCode
- When Claude Code and Antigravity CLI both hold a directory and OpenCode holds none
- Then Claude Code owns the root and the tab presentation, although Antigravity CLI is earlier in the menu

#### Scenario: Duplicate rank rejected
- Given an injected list in which two integrations declare the same rank
- When the list is validated by test
- Then the validation fails

#### Scenario: Remote order equals local order
- Given a remote tab where remote OpenCode, Claude Code, Antigravity CLI, and Grok each hold a usable remote directory
- When holders release one at a time
- Then the remote root and tab presentation always belong to the highest-ranked remaining holder, then the remote shell cwd and remote shell label, matching the local order

### Requirement: Declared follow policy (AIA-06)
All realized follow policies for OpenCode, Claude Code, and Grok Build remain unchanged. Antigravity CLI MUST declare `FollowKind::Directory` with `on_unusable: OnUnusable::Reject("Antigravity CLI directory is not usable")`, `under_session_channel: WhileOutranked::Retain`, and `under_higher_directory: WhileOutranked::Retain`.

#### Scenario: Antigravity CLI rejects an unusable directory and retains under higher holders
- Given Antigravity CLI holds `/work/a` or is outranked by OpenCode or Claude Code
- When it reports a missing directory or a usable directory `/work/b`
- Then the unusable directory is rejected keeping `/work/a`, and a usable directory reported while outranked is retained until higher-ranked holders release

### Requirement: Declared launch policy (AIA-07)
All realized launch policies for OpenCode, Claude Code, and Grok Build remain unchanged. Antigravity CLI MUST declare empty `launch_args()` and `EnvPolicy::NONE` (no launch env variables injected or stripped).

#### Scenario: Antigravity CLI launch injects no env vars
- Given Antigravity CLI is launched directly
- When its launch arguments and environment contribution are inspected
- Then `launch_args()` is empty and `env_policy()` is `EnvPolicy::NONE`

### Requirement: Declared diagnostics contribution (AIA-08)
All realized diagnostics contribution rules remain unchanged, extended with Antigravity CLI's `DiagnosticsDecl::Row` declaring `status_key: "antigravity status"`, `sentence_key: "antigravity"`, initial `Inactive` / `"Antigravity CLI is not on PATH."`, and smoke marker `antigravity`. Diagnostics rows, About rows, and copied report lines follow alphabetical catalog order: Antigravity CLI, Claude Code, Grok Build, OpenCode.

#### Scenario: Copied diagnostics report order matches catalog
- Given diagnostics are copied
- When the report lines are inspected
- Then `antigravity status` and `antigravity` precede `claude status`, `claude`, `grok status`, and `grok`

### Requirement: Set-pinning tests (AIA-09)
`crates/made-app/tests/integration_modules.rs` MUST pin the exact four-entry product list in alphabetical order (`antigravity`, `claude-code`, `grok`, `opencode`) with every descriptor field (key, program, label, menu item id, scope id, scope name, root source id, mark, rank) and launch args verified verbatim, and validate that `OPENCODE` stays the lowest-ranked `SessionChannel` owner while `position(CLAUDE_CODE) < position(GROK)` reflects the new alphabetical catalog order.

#### Scenario: Descriptor pins cover four entries alphabetically
- Given `integration_modules` runs
- When the product list assertions execute
- Then `PRODUCT` has length 4 in order `[ANTIGRAVITY, CLAUDE_CODE, GROK, OPENCODE]` with every field pinned

### Requirement: V1 Scope Boundary
Made MUST support Antigravity CLI (`antigravity-cli-session-follow`), Claude Code (`specs/claude-code-session-follow.md`), Grok Build (`specs/grok-session-follow.md`), and OpenCode v2. The `+` menu MUST be where Antigravity CLI, Claude Code, Grok Build, and OpenCode are offered, each only when detected on PATH. Made MUST NOT integrate with any other agent TUI. Made MUST NOT require remote, SSH, or WSL-hosted Antigravity CLI, Claude Code, Grok, or OpenCode. Made MUST NOT provide an AI or chat UI that replaces any of these TUIs. Made MUST NOT create, remove, merge, or orchestrate worktrees. Made MUST NOT require a separate agent server process.

#### Scenario: Unsupported agent not offered
- Given the `+` menu
- When the user looks for agent integrations
- Then Antigravity CLI, Claude Code, Grok Build, and OpenCode are the only agent rows the menu can offer, and Codex, ACP, and any other agent integration are not presented

#### Scenario: No replacement chat UI
- Given the Made interface
- When the user looks for an AI or chat surface
- Then no AI or chat UI replaces the Antigravity CLI, Claude Code, Grok Build, or OpenCode TUI

#### Scenario: Direct launch
- Given a user wants to use Antigravity CLI, Claude Code, Grok Build, or OpenCode with Made
- When they run that command directly in the Made terminal
- Then follow works without Made starting a separate server or attach process, and the `+` menu does not replace that direct launch

### Requirement: Catalog-driven new-tab menu
The `+` control MUST keep its tab-strip placement with the tooltip and accessible name `Open workspace` and MUST open the Open workspace screen directly with no menu (`Open Workspace Screen` in the UI spec). The screen's launch bar MUST be driven by the integrated-TUI catalog rather than by a special case for one program. Detecting a catalog entry on the local host MUST be a metadata-only PATH lookup that never spawns the program, never checks a version, and never installs a plugin, and that lookup MUST NOT delay shell or explorer startup. Empty and relative PATH segments MUST be ignored. The launch bar MUST show Terminal first, using the existing terminal glyph and opening a plain workspace tab in the effective launch path, then one button for each integrated TUI detected on the selected host in alphabetical catalog order: Antigravity CLI, Claude Code, Grok Build, OpenCode; a program not detected on the selected host MUST be omitted, and with no TUI detected it MUST show Terminal alone. Choosing a local TUI button MUST start that executable's absolute path directly as the child of a new tab whose launch folder and explorer root are the effective launch path chosen on the screen, with no shell first and no further selection surface, and the current tab MUST keep running. Made MUST NOT launch an integrated TUI unless the user chooses its button. Grok's label, `grok.svg` mark, `dashboard` argument, and manual-launch behavior remain unchanged. OpenCode's vendored `opencode.svg` and launch injection remain unchanged. Claude Code's label, mark, and launch remain owned by `specs/claude-code-session-follow.md`. Antigravity CLI's label, mark, and launch are owned by `Antigravity CLI detection and direct launch`. Codex and any other agent TUI MUST stay out of the catalog.

#### Scenario: No detected TUI shows Terminal alone
- Given no integrated TUI is on PATH and Local is selected
- When the user activates `+`
- Then the Open workspace screen opens with no menu and its launch bar shows Terminal alone

#### Scenario: Catalog launch bar lists detected TUIs in alphabetical order
- Given Antigravity CLI, Claude Code, Grok, and OpenCode are all on PATH and Local is selected
- When the user activates `+`
- Then the launch bar is Terminal, Antigravity CLI, Claude Code, Grok Build, OpenCode

#### Scenario: Only Grok is installed
- Given Grok is on PATH and no other catalog TUI is, and Local is selected
- When the user activates `+`
- Then the launch bar is Terminal, then Grok Build, and the other entries are omitted

### Requirement: Open Workspace Host Bar
The top of the Open workspace screen MUST show one row of host buttons: Local first, always present and never removable, then one button per saved SSH server in saved-record order, then a `+ Add host` button last. All host-selection, glyph, truncation, tooltip, accessible-name, scrolling, and keyboard rules of the realized requirement remain unchanged. Each host button, Local included, MUST show the marks of the catalog TUIs detected on that host, in alphabetical catalog order (Antigravity CLI, Claude Code, Grok Build, OpenCode), at 12px after the name, omitting undetected programs; while that host's detection has not completed it shows no marks and its tooltip says detection is pending. Detection results of one host MUST NOT be shown on another.

#### Scenario: Per-host state and detected TUIs
- Given Local has Antigravity CLI, Claude Code, and OpenCode detected, server A is connected with Grok detected, and server B failed authentication
- When the host bar is inspected without color
- Then Local shows the Antigravity CLI, Claude Code, and OpenCode marks in that order, A shows the Grok Build mark and a connected state glyph with `Connected` in its tooltip, B shows no marks and a failure glyph with `Connection failed:` and the reason in its tooltip, and no host shows another host's marks

### Requirement: Open Workspace Launch Bar
All realized layout, styling, focus, keyboard, and enablement rules of `Open Workspace Launch Bar` remain unchanged, except the catalog order and set of TUI buttons after `Terminal`: alphabetical catalog order — `Antigravity CLI` (`antigravity.svg`), `Claude Code` (`claude-code.svg`), `Grok Build` (`grok.svg`), `OpenCode` (`opencode.svg`), omitting programs not detected on the selected host.

#### Scenario: Terminal first, then detected TUIs in alphabetical order
- Given Local with all four TUIs on PATH, then Local with only Claude Code, then server A with only Grok detected
- When each host is selected
- Then the launch bar is `Terminal`, `Antigravity CLI`, `Claude Code`, `Grok Build`, `OpenCode`; then `Terminal`, `Claude Code`; then `Terminal`, `Grok Build`; each button shows its 16px mark and label

### Requirement: Brand and Workspace Tabs
All realized rules of `Brand and Workspace Tabs` remain unchanged, extended so that a tab where Antigravity CLI is present (and neither OpenCode is active nor Claude Code is present) uses the label, official colored 16px `antigravity.svg` leading mark, dots, tooltip, and accessible name owned by `Antigravity CLI explorer follow, tab presentation, and diagnostics`.

#### Scenario: Antigravity CLI tab yields to Claude Code and OpenCode
- Given a tab where Antigravity CLI is present
- When Claude Code becomes present or OpenCode becomes active
- Then the tab adopts the higher-ranked program's leading mark, label, tooltip, and dots, and returns to Antigravity CLI once those higher-ranked holders leave

### Requirement: SSH server entry and launch choices (SSH-01)
All realized rules of `SSH server entry and launch choices (SSH-01)` remain unchanged, extended so that when remote detection finds `agy` on the selected SSH server, the Open workspace launch bar offers `Antigravity CLI SSH` in alphabetical catalog order among the detected remote TUIs (`Terminal SSH`, `Antigravity CLI SSH`, `Claude Code SSH`, `Grok SSH`, `OpenCode SSH`), launching the detected remote `agy` path directly with no arguments and no shell first via `LaunchTarget::Antigravity` (`TerminalTarget::RemoteAntigravity { authority }`).

#### Scenario: Remote launch bar lists detected TUIs alphabetically
- Given a connected SSH server has `agy`, `claude`, `grok`, and `opencode` detected
- When the user selects that server on the Open workspace screen
- Then the launch bar shows `Terminal SSH`, `Antigravity CLI SSH`, `Claude Code SSH`, `Grok SSH`, `OpenCode SSH` in that order

### Requirement: Remote terminal and clipboard parity (SSH-05)
All realized rules of `Remote terminal and clipboard parity (SSH-05)` remain unchanged, extended so that a clean exit of a directly launched remote `Antigravity CLI SSH` tab returns to the remote shell just as OpenCode, Grok Build, and Claude Code do.

#### Scenario: Clean exit of remote Antigravity CLI returns to shell
- Given a connected SSH tab launched directly as `Antigravity CLI SSH`
- When the remote `agy` process exits cleanly
- Then the tab transitions cleanly to the remote shell without closing the tab or losing the SSH connection

### Requirement: Remote OpenCode session and cwd follow (SSH-06)
All realized rules of `Remote OpenCode session and cwd follow (SSH-06)` remain unchanged, except the staged companion artifact set grows from 14 to 18 shipped artifacts by adding `plugins/antigravity-made/plugin.json`, `plugins/antigravity-made/README.md`, `plugins/antigravity-made/hooks.json`, and `plugins/antigravity-made/bin/made-antigravity-status` (mode `700`). Older 14-artifact staged installations MUST trigger the existing update-required replacement path.

#### Scenario: Staging verifies all 18 artifacts
- Given a remote server receives the companion staging payload
- When staging and verification run
- Then all 18 artifacts are written and verified with mode `700` on `made-remote`, `made-grok-status`, `made-claude-status`, and `made-antigravity-status`, and a 14-artifact install triggers update replacement

### Requirement: Remote security and private state (SSH-08)
All realized rules of `Remote security and private state (SSH-08)` remain unchanged, except the permitted writes outside app-owned remote storage are now the two automatic plugin installs: `SSH-10` Grok Build (`grok plugin install`) and `SSH-14` Antigravity CLI (`agy plugin install`). Neither edits the agent's config/settings file, redirects its home directory, or uninstalls the plugin.

#### Scenario: Only two automatic installs leave app-owned storage
- Given a remote server with Grok and Antigravity CLI detected
- When companion staging and plugin installs complete
- Then the only writes outside app-owned remote storage are the official `grok plugin install` and `agy plugin install` outputs

### Requirement: Local preservation and truthful parity evidence (SSH-09)
All realized rules of `Local preservation and truthful parity evidence (SSH-09)` remain unchanged, extended to cover diagnostics rows and acceptance evidence for `SSH-01` through `SSH-14`, including the `Antigravity CLI` remote row and loopback fixture-`agy` parity evidence.

#### Scenario: Remote diagnostics and evidence cover SSH-14
- Given the SSH parity suite runs
- When results are reported
- Then `SSH-14` loopback scenarios are tracked separately from unverified live external-server or Windows behavior

### Requirement: Remote Grok Build session follow and tab parity (SSH-10)
All realized rules of `Remote Grok Build session follow and tab parity (SSH-10)` remain unchanged, except remote precedence now places `Antigravity CLI` (`Rank(250)`) between `Claude Code` (`Rank(200)`) and `Grok Build` (`Rank(300)`).

#### Scenario: Remote Grok yields to remote Antigravity CLI
- Given a remote tab holds usable directories for both remote Antigravity CLI and remote Grok Build
- When OpenCode and Claude Code hold none
- Then Antigravity CLI owns the remote root and tab presentation until it releases

### Requirement: Remote Claude Code launch and status (SSH-11)
All realized rules of `Remote Claude Code launch and status (SSH-11)` remain unchanged, except the reference to the single automatic plugin install outside app-owned storage now acknowledges `SSH-14`'s `agy plugin install` alongside `SSH-10`'s `grok plugin install`, and remote precedence places `Antigravity CLI` between `Claude Code` and `Grok Build`.

#### Scenario: Remote Claude Code outranks remote Antigravity CLI
- Given a remote tab holds usable directories for both remote Claude Code and remote Antigravity CLI
- When OpenCode holds none
- Then Claude Code owns the remote root and tab presentation until it releases
