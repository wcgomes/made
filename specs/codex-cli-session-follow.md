# Codex Session Follow Specification

## Purpose

Defines Made’s local and SSH Codex launch, session presentation, directory follow, hook setup, and companion compatibility.

## Requirements

### Requirement: Codex launch

<!-- specs/codex-cli-session-follow.md -->
Made MUST offer Codex when the selected host exposes the `codex` executable. In terminal mode (CV-01 of `specs/chat-view.md`) the launch action MUST open the native TUI directly in a new tab in the selected directory with normal Codex arguments, configuration, and backend selection. Closing the TUI MUST follow the existing workspace exit behavior, including the SSH-05 shell fallback.

#### Scenario: Detected and undetected hosts

- Given a local workspace in terminal mode, or a saved SSH workspace, with an available Codex executable
- When the user opens a workspace with Codex
- Then its PTY starts the executable in the selected directory and the existing tabs keep running
- And a host where Codex is absent offers no Codex launch button

### Requirement: Codex session presentation and follow

Made MUST use the white OpenAI Blossom from the official Codex lockup as the catalog and tab mark. Made MUST show session state and available session title for an owned session launched from the workspace picker or its shell. After confirmation of a usable directory, the explorer and Git view MUST follow the owning session under the integration precedence rules. The TUI MUST remain usable while hook setup or approval is pending. The copied diagnostics MUST distinguish confirmed working hooks from pending or unavailable status, and the About card MUST show that nothing was reported yet, with where to approve the hooks, and the unavailable status as the integration notice of `Diagnostics Presentation` in `specs/made-ui-ux.md`.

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
