# Antigravity Session Follow Specification

## Purpose

Defines Made's local Antigravity (`agy`) integration: metadata-only detection and direct launch, OSC 7501 status and Base64 title handling, the shipped native hook plugin and private rotated event log, automatic idempotent plugin installation, and per-tab explorer follow, presentation, and diagnostics. Remote SSH parity is owned by `Remote Antigravity parity (SSH-14)` in `specs/ssh-remote-workspaces.md`.

## Requirements

### Requirement: Antigravity detection and direct launch

<!-- specs/antigravity-cli-session-follow.md -->
Made MUST detect Antigravity on the local host via the shared metadata-only `PATH` lookup for `agy` without spawning `agy`, checking a version, or installing a plugin during detection (empty and relative `PATH` entries ignored; macOS GUI launch `PATH` applies as for other integrations). When `agy` is detected, the Open workspace launch bar MUST offer a button labeled `Antigravity` painting the official colored mark from `crates/made-app/assets/antigravity.svg` (16px, via `Mark::Image`) at the first position after `Terminal` (alphabetical catalog order). In terminal mode (CV-01 of `specs/chat-view.md`) activating it MUST launch the resolved absolute `agy` path directly with no arguments as the PTY child of a new tab in the effective launch path, with no shell first and no injected OpenCode or Claude Code environment variables. Typing `agy` in a shell tab MUST remain unaffected and covered by session follow when the plugin is installed and OSC 7501 is active.

#### Scenario: Antigravity detected locally
- Given `agy` is on `PATH` and Local is selected with effective launch path `/work/api`
- When the user, with terminal mode as remembered choice, opens the Open workspace screen and activates `Antigravity`
- Then the launch bar shows `Terminal`, then `Antigravity` with its official colored 16px SVG mark, and Made launches the absolute `agy` path with no arguments in `/work/api` without starting a shell first

#### Scenario: Antigravity absent from PATH
- Given `agy` is not on `PATH` and Local is selected
- When the user opens the Open workspace screen
- Then no `Antigravity` button is shown and no plugin installation is attempted

#### Scenario: Direct launch omits other integrations' env vars
- Given `agy` is on `PATH` and the user launches `Antigravity`
- When the PTY child environment is inspected
- Then neither OpenCode's launch configuration nor `CLAUDE_CODE_PLUGIN_DIRS` / `MADE_CLAUDE_SPOOL` is present

### Requirement: OSC 7501 status and conversation title for Antigravity
Made's terminal parser MUST recognize session-level OSC 7501 emissions with `app=antigravity` alongside `app=claude-code`, reusing the existing capability probe reply (`ESC ] 7501 ; ? BEL`), DA1 reply ordering, shared 1-second echo guard (`PROTOCOL_PROBE_WINDOW`), and 4096-byte sequence limit. Emissions carrying `id=` (sub-task rows) MUST be ignored, including clears. `working` MUST map to busy, `blocked` and `error` to attention, `done` and `idle` to idle, and `state=clear` MUST clear only the targeted app (`app=antigravity` clears Antigravity only, `app=claude-code` clears Claude Code only, bare `state=clear` clears both). For `app=antigravity` emissions that include `title=`, Made MUST Base64-decode it as UTF-8, sanitize it (control characters and newlines replaced with spaces, bidirectional and format control characters removed, reusing the shared sanitizer), and bound it to at most 120 Unicode scalar values (`chars().count()`); malformed Base64 MUST be ignored without discarding the emission's state. For `app=claude-code`, `title=` MUST remain ignored so Claude Code keeps its existing tooltip source. The `msg=` field MUST NEVER be decoded into retained state, stored, displayed, logged, or copied.

#### Scenario: Antigravity probe and status transitions
- Given a terminal running `agy` sends `ESC ] 7501 ; ? BEL` followed by `state=working:app=antigravity`, `state=blocked:kind=auth:app=antigravity:msg=U2lnbiBpbiByZXF1aXJlZA==`, `state=done:app=antigravity`, and `state=clear:app=antigravity`
- When Made feeds the PTY output
- Then Made replies once per second with `ESC ] 7501 ; ? BEL`, transitions the tab's Antigravity status through busy, attention, idle, and cleared, and never retains or displays `Sign in required`

#### Scenario: App-scoped clear does not cross apps
- Given a terminal has active status for both `claude-code` and `antigravity`
- When `state=clear:app=antigravity` arrives
- Then only Antigravity's status clears; a subsequent bare `state=clear` clears the remaining status

#### Scenario: Base64 title updates session name safely
- Given an accepted `app=antigravity` emission contains a Base64-encoded UTF-8 `title` with embedded control characters or longer than 120 Unicode scalar values
- When the tab updates its presentation
- Then the tab displays the sanitized, 120-char-bounded title (or `Antigravity` when absent, empty, or invalid Base64) and keeps its `state` intact

#### Scenario: Sub-task rows and oversized sequences are ignored
- Given an OSC 7501 sequence contains `id=task-1` or exceeds 4096 bytes
- When Made parses the sequence
- Then no status or title update is produced

### Requirement: Antigravity plugin package, native hook, and private event log
Made MUST ship `plugins/antigravity-made` containing `plugin.json` (carrying the workspace version and `"name": "antigravity-made"`), `README.md`, `hooks.json` at the plugin root (never `hooks/hooks.json`), and the native executable `bin/made-antigravity-status` (`.exe` on Windows) built from `crates/made-antigravity-hook` reusing `made-hook-common` with no interpreter dependency. `hooks.json` MUST register `SessionStart`, `PreInvocation`, `PostInvocation`, `PreToolUse`, `PostToolUse`, and `Stop` with `async: true`, `timeout: 5`, and the command `bin/made-antigravity-status`, relative to the plugin folder in which Antigravity runs hooks (staged with `.exe` suffix for `x86_64-pc-windows-msvc` by `stage-antigravity-plugin.sh`), and MUST pass `agy plugin validate --strict` with zero errors and zero warnings. The hook MUST read one JSON object from `stdin` within the shared 2-second deadline, deserialize into a fixed metadata-only struct without `#[serde(deny_unknown_fields)]` (ignoring unknown fields and never serializing `lastUserInput`, `transcriptPath`, `artifactDirectoryPath`, `modelName`, or tool arguments/results), and emit one JSONL record containing timestamp (`YYYY-MM-DDTHH:MM:SSZ`), `conversation_id`, `root_conversation_id`, `event`, derived `status` (`SessionStart`/`Stop`→`idle`; `PreInvocation`/`PostInvocation`/`PreToolUse`/`PostToolUse`→`working`), `cwd` (`cwd` when non-empty, else first non-empty `workspacePaths` entry), and `pids` (process ancestry chain up to 32 hops). The hook MUST drop any serialized line exceeding 4 KiB rather than corrupting or truncating JSON mid-line. Both the hook and Made readers (`made-app`, `made-remote`) MUST resolve the shared per-user event log to `<data_dir>/antigravity/status.jsonl`, matching `AppPaths::data_dir()` (`$XDG_DATA_HOME/made` or `$HOME/.local/share/made` on Linux, `$HOME/Library/Application Support/Made` on macOS, `%APPDATA%\Made` on Windows; Windows runtime behavior `UNVERIFIED` until tested on Windows). On Unix, the directory MUST be `0700` and files `0600`, opened with `O_NOFOLLOW | O_NONBLOCK`, rejecting symlinks and non-regular files; on Windows, symlink/reparse-point targets MUST be rejected. Appends MUST take an advisory lock on `<data_dir>/antigravity/status.jsonl.lock` (read+write handle, 1-second wait) and rotate `status.jsonl` directly over `status.jsonl.1` when the next line would exceed 1 MiB (same semantics as `made_platform::append_private_log_rotated`). The log is shared per user and MUST NOT be deleted on tab close; readers track byte offset plus file identity/size across rotations and ignore malformed, oversized, or pre-tab-start lines. The hook MUST print nothing to stdout or stderr and always exit 0.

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

### Requirement: Automatic idempotent Antigravity plugin install
After local metadata-only `PATH` detection finds `agy`, Made MUST run a one-shot background worker that compares the version of `<home>/.gemini/config/plugins/antigravity-made/plugin.json` (resolved via `Platform::home_dir()`, never `HOME` alone) against the staged `<install_root>/plugins/antigravity-made/plugin.json`, verifying `"name": "antigravity-made"` and comparing dotted numeric cores (ignoring prerelease/build suffixes, matching Grok's `cmp_dotted`). When missing or older, Made MUST execute `agy plugin install <canonical_shipped_path>` with no shell, stripping `CONFIG_CONTENT_ENV` and hiding the console window on Windows, with a bounded timeout; when equal or newer, Made MUST skip installation, except that a copy of equal version that lacks the `made-browser` skill of the shipped package MUST be treated as older. An explicit catalog without detection MUST NOT run the installer. On Windows, if `agy` resolves to a `.cmd`/`.bat` shim, launching it directly MUST NOT invoke an arbitrary shell command line (fail closed as install unavailable if direct execution fails; Windows behavior `UNVERIFIED`). Made MUST NOT edit `~/.gemini/antigravity-cli/settings.json`, redirect configuration directories, or uninstall the plugin. Install failure MUST NOT block launching `agy` and MUST surface hooks unavailable in diagnostics.

#### Scenario: Missing or older plugin installs once
- Given `agy` is detected locally and the installed `antigravity-made` plugin is missing or older than the shipped version
- When background initialization completes
- Then Made runs `agy plugin install <canonical_shipped_path>` once and records success; an already-current, newer, or different-name installed manifest is handled without overwriting a newer copy

#### Scenario: Install failure fails open
- Given `agy plugin install` exits non-zero or the staged package is missing
- When the user launches `Antigravity`
- Then `agy` still launches normally and the Antigravity diagnostics row reports hooks unavailable

### Requirement: Antigravity explorer follow, tab presentation, and diagnostics
A tab owns an Antigravity hook record only when live process ancestry ties the record's `pids` chain (within 32 hops) to the tab's root pid; records from an external `agy` or a detached `Shared Server` whose ancestry does not reach the tab are ignored (accepted limitation). When `root_conversation_id` is non-empty and differs from `conversation_id`, the session is marked `nested` and joins its root conversation's lineage (matching Claude Code's `nested` rule). Each live owned session's directory follows its latest hook record's usable directory and feeds the follow coordinator under `Rank(250)` with `FollowPolicy { on_unusable: Reject("Antigravity directory is not usable"), under_session_channel: Retain, under_higher_directory: Retain }`. While OpenCode is not active and Claude Code is not present, an Antigravity tab (live direct launch, live owned hook session, or live `app=antigravity` OSC 7501 status) MUST paint the 16px official colored `antigravity.svg` mark, display the sanitized bounded OSC 7501 `title` (else `Antigravity`), and render exactly one status dot, for the most urgent status among its live owned session lineages (OSC 7501 status wins for the tab's current session lineage; hook fallback otherwise). The copied diagnostics MUST have one `Antigravity` row in catalog order (before `Claude Code`, `Grok Build`, and `OpenCode`), which the About card shows only as the integration notice of `Diagnostics Presentation` in `specs/made-ui-ux.md`. Its lines MUST use keys `antigravity status` and `antigravity` (with smoke marker `antigravity=<state>`). The first applicable diagnostics state wins, using these exact sentences and pills (`ANTIGRAVITY_GRACE` = 10 s; remote `waiting for status` uses `live_at_attach && live_session && !protocol_observed && hook_event_age.is_none_or(|age| age < ANTIGRAVITY_GRACE)`):
- Checking: `Inactive` — `Checking for Antigravity.`
- Not on PATH (or explicit catalog without detection): `Inactive` — `Antigravity is not on PATH.`
- Remote transport down: `Inactive` — `Antigravity remote status unavailable.`
- Installing (local): `Inactive` — `Installing Antigravity hooks.`
- Installing (remote): `Inactive` — `Installing Antigravity hooks. Plugin hooks apply only to Antigravity sessions started after the install.`
- Install failed (remote, bounded reason `timeout` | `lock-timeout` | `install-failed` | `needs-interactive-auth`): `Degraded` — `Antigravity session-status hooks are unavailable (<reason>).`
- Hooks unavailable (missing package, failed local install, older remote supervisor, or no live owned session after grace): `Degraded` — `Antigravity session-status hooks are unavailable.`
- Not running (available, not present in this tab): `Inactive` — `Antigravity is not running.`
- Waiting for status (remote reattach with session already live at attach): `Inactive` — `Waiting for Antigravity status; it appears after the next interaction.`
- Starting (present, missing a channel, within 10 s grace): `Inactive` — `Antigravity is starting.`
- Status protocol unavailable (hooks live, no `app=antigravity` emission after grace): `Degraded` — `Antigravity status protocol is unavailable.`
- Ready (local): `Ready` — `Antigravity session follow is ready.`
- Ready (remote): `Ready` — `Antigravity session follow is ready. Plugin hooks apply only to Antigravity sessions started after the install.`

#### Scenario: Explorer follows hook directory by rank
- Given a local tab with no OpenCode or Claude Code holder and a live owned Antigravity session reporting `/work/service`
- When the tab polls the follow report
- Then the explorer root switches to `/work/service` with root source `antigravity`, and if Grok also holds `/work/other`, Antigravity wins until it releases

#### Scenario: Tab shows OSC 7501 title and status dot over hook fallback
- Given an Antigravity tab has a live owned session whose hook says `idle` and a live `app=antigravity` emission with `state=working` and title `Fix login`
- When the tab renders
- Then the leading slot paints `antigravity.svg`, the label is `Fix login`, and the status dot reflects busy

#### Scenario: Nested conversation shares root status
- Given a live owned hook record has `conversation_id: "child-1"` and `root_conversation_id: "root-1"` alongside live owned session `"root-1"`
- When the tab computes its status
- Then both count as one lineage

#### Scenario: Unowned hook record is ignored
- Given an `agy` instance running outside the tab (or under a detached `Shared Server`) writes a valid metadata line to `status.jsonl`
- When the tab ingests new lines
- Then the tab ignores that record and neither its explorer root nor its dot changes

#### Scenario: Diagnostics row states and ordering
- Given the diagnostics report is copied
- When checking, missing, installing, failed remote install, waiting-for-status, starting, degraded, inactive, and ready states occur
- Then the `Antigravity` row appears first with the exact sentence and pill above, contains no prompt/message/title content, and matches copied report keys `antigravity status` and `antigravity`
