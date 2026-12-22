# Change Spec: codex-cli-integration

## ADDED Requirements

### Requirement: Codex launch

Made MUST offer Codex when the selected host exposes the `codex` executable. The launch action MUST open the native TUI directly in a new tab in the selected directory with normal Codex arguments, configuration, and backend selection. Closing the TUI MUST follow the existing workspace exit behavior, including the SSH-05 shell fallback.

#### Scenario: Detected and undetected hosts

- Given a local or saved SSH workspace with an available Codex executable
- When the user opens a workspace with Codex
- Then its PTY starts the executable in the selected directory and the existing tabs keep running
- And a host where Codex is absent offers no Codex launch button

### Requirement: Codex session presentation and follow

Made MUST show the Codex mark, session state, and available session title for an owned session launched from the workspace picker or its shell. After confirmation of a usable directory, the explorer MUST follow the owning session under the integration precedence rules. The TUI MUST remain usable while hook setup or approval is pending. Diagnostics MUST distinguish confirmed working hooks from pending or unavailable status.

#### Scenario: Launch before hook approval

- Given a detected Codex with unavailable hooks or a plugin awaiting trust
- When the user launches it
- Then the native TUI opens and its direct tab is identified as Codex
- And diagnostics indicate that live status is unavailable or pending

#### Scenario: Approved plugin and concurrent tabs

- Given an approved Codex plugin and two open workspace tabs
- When Codex starts a turn from either direct launch or the tab's shell, reports a directory, completes the turn, and exits
- Then only the owning tab receives that Codex session's working and idle state, title if available, and eligible directory
- And exit releases its explorer claim and restores shell presentation when the shell survives

#### Scenario: Switch to a saved session in another repository

- Given a Codex tab showing a session in repository A and a saved session in repository B
- When the user selects the second session through the native TUI and Codex reports that active session to the owning terminal
- Then the explorer and Git view switch to repository B without requiring a new prompt
- And selecting the first session again restores repository A
- And another tab keeps its own explorer root
- And if Codex cannot report the active session, Made indicates pending or unavailable status without assigning another tab's session

### Requirement: Private and compatible delivery

The shipped local and companion packages MUST supply the hook for their supported targets. Setup MUST use the Codex CLI, preserve existing user configuration and trust decisions, and fail open. Session transport MUST retain only bounded metadata necessary for ownership, presentation and directory follow. SSH peers without the capability MUST continue to support their existing features. Reconnecting to a compatible peer MUST recover current Codex state without duplicating sessions.

#### Scenario: Packaged setup and safe metadata

- Given the installed desktop package or verified SSH companion and a supported Codex CLI
- When the setup runs twice and an approved hook receives a payload with a prompt and transcript path
- Then setup reuses the installed version, does not approve hooks, and the plugin makes only its bounded session metadata available to Made

#### Scenario: Legacy and current companion

- Given an old peer or a current peer with a live Codex tab
- When Made negotiates support or reconnects after a transport interruption
- Then the old peer remains usable for its supported targets
- And the current peer supplies the latest owned session state without replaying stale state

## MODIFIED Requirements

### Requirement: Single integration list (AIA-03)

The product list MUST contain exactly Antigravity CLI, Claude Code, Codex, Grok Build, and OpenCode, in that order. This list replaces the four-entry enumeration in AIA-03, `V1 Scope Boundary`, `Catalog-driven new-tab menu`, `Open Workspace Host Bar`, and `Open Workspace Launch Bar`. Codex is removed from the excluded-agent list in `V1 Scope Boundary`. The existing detection and catalog rules apply to Codex.

#### Scenario: Catalog with all TUIs detected

- Given all five binaries are available
- When the launch bar or host marks render
- Then Codex appears between Claude Code and Grok Build

### Requirement: Declared precedence (AIA-05)

Codex MUST have rank 275 and root-source identifier `codex`. The existing local and remote precedence rules MUST place it between Antigravity CLI and Grok Build.

#### Scenario: Codex competes with existing integrations

- Given Codex, Antigravity CLI, and Grok hold usable directories
- When Antigravity releases
- Then Codex owns the root and presentation until it releases, after which Grok is eligible

### Requirement: Declared launch policy (AIA-07)

Local shell and direct Codex targets MUST get a private Codex spool binding when available. Other targets MUST strip inherited Codex spool bindings. Remote targets MUST obtain their binding on the remote host.

#### Scenario: Child environment is tab scoped

- Given two shell or direct Codex tabs and a direct target for another agent
- When the launch environments are composed
- Then both Codex-eligible tabs get distinct bindings and the other target receives none

### Requirement: Declared diagnostics contribution (AIA-08)

Codex MUST declare copied-report keys `codex status` and `codex` and a `codex` smoke marker, ordered by the catalog.

#### Scenario: Diagnostics inventory

- Given a diagnostics report with the product catalog
- When the report is copied
- Then the Codex row appears between Claude Code and Grok Build

### Requirement: Set-pinning tests (AIA-09)

Set-derived guards and explicit pins MUST cover the Codex entry, with executable, key, menu ID, scope ID, and root-source ID `codex`, label and scope name `Codex`, and rank 275.

#### Scenario: Product inventory regression

- Given a build where the Codex entry is missing or out of order
- When the set-pinning tests run
- Then the tests fail

### Requirement: Remote security and private state (SSH-08)

Codex setup is an additional permitted post-stage plugin install. It MUST run only after the user authorizes staging or Made verifies a compatible existing companion, and only where Codex was detected. Setup MAY register the stable app-owned marketplace and install or upgrade Made's plugin via the official Codex CLI. It MUST preserve a disabled plugin and MUST leave hook trust decisions to Codex.

#### Scenario: Companion upgrades with a previously registered marketplace

- Given a verified companion and a previous Made Codex plugin version
- When a user authorizes staging the new companion
- Then the app-owned marketplace keeps its path and updates the available package
- And a previously disabled plugin remains disabled

### Requirement: SSH server entry and launch choices (SSH-01)

A peer whose probe detected Codex MUST offer Codex SSH through the companion staging flow. Made MUST verify a compatible companion before issuing its direct Codex launch. If staging is declined or unavailable, the Codex launch MUST report that it needs an update and existing SSH launch choices MUST remain usable. Reattaching to a legacy supervisor MUST continue without Codex status requests.

#### Scenario: Codex SSH with an old installation

- Given the server has Codex and the on-disk companion predates Codex support
- When the user chooses Codex SSH
- Then accepting the verified upgrade permits launch, and declining it leaves the other SSH choices available
