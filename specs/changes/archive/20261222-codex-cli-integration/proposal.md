# Proposal: Codex CLI Integration

## Intent

Give Codex the same first-class workspace entry points and session-follow experience as the other TUIs in Made. Follow the session the user is viewing, including a different-folder session selected inside the native TUI.

## Scope

Local workspaces and SSH workspaces, including discovery, direct PTY launch, shell-started sessions, tab presentation, explorer follow, diagnostics, companion reconnect, and packaged hook delivery.

## Approach

Register Codex in the static integration catalog. Install the shipped local-marketplace plugin using the Codex CLI. Let Codex handle hook approval. A native hook writes lifecycle metadata to a private per-tab spool. When Codex supplies a native, authenticated terminal report for a saved session, use that session identity and directory before any new prompt. The SSH companion relays validated snapshots.

## Decision index

- **Catalog:** Use the label `Codex`, executable and key `codex`, and rank 275 to preserve existing integrations' relative order.
- **Hook setup:** Use a Made-owned local marketplace with a host path that stays stable across Made versions and an explicit plugin hook manifest. Preserve the user's enablement and approval choices. An unavailable plugin never prevents TUI launch.
- **Status:** Map `SessionStart` to idle, `UserPromptSubmit` to working, `Stop` and `Interrupt` to idle, and `SessionEnd` to release. Codex defers the initial hook until the first turn. The direct tab can display Codex as soon as the process starts.
- **Normal launch:** Use the native executable with no extra arguments or shell interposition. Preserve user choices including shared-daemon usage.
- **Ownership:** Bind the spool in the launch environment of Codex and regular shell tabs. Verify live process ownership and release claims when the owning process exits.
- **Titles:** Use a bounded title from Codex's session metadata once the owning session ID is known. Use the catalog label when there is no title.
- **SSH compatibility:** Add an optional Codex probe result and typed companion messages. Determine support before sending new state requests or launch targets. Reuse the companion's staging and reconnect flow.

## Clarifications

Local and SSH parity are both in scope for the initial delivery. The user approved tracking that contract in this change.
