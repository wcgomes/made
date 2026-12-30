# Proposal: Open files outside the workspace and Codex chat title

## Intent
Let the user open files that an agent names outside the workspace, including images in the chat and artifacts panel and file links in answers, locally and over SSH, without losing the workspace path guard for writes. Files under the supported TUIs' root folders open directly read-only; any other outside folder asks once per folder and remembers the answer for as long as Made is open. Also let a Codex chat tab show the stored thread title when Codex has one and the first prompt otherwise, matching the Codex terminal tab and recent sessions rows.

## Scope
- **Local and SSH file opens from chat:** image views, artifact panel opens and file references in chat answers that resolve outside the current root.
- **Read-only outside access:** files opened outside the root never become editable documents and cannot be saved, refreshed into a write path or used for explorer file operations. Saves and workspace writes keep the existing root and retained-owner guards.
- **Known TUI roots:** the supported TUIs' root folders (Antigravity, Claude Code, Codex, Grok Build, OpenCode, using their documented relocation environment variables) open read-only without a question, including every subfolder.
- **Prompt and session memory:** other outside folders show a confirmation naming the folder; allowing or declining is remembered per folder for the whole app session, across local tabs and per SSH server, and is not persisted.
- **SSH parity:** additive major-1 protocol operations carry an explicit read grant for an outside folder; companion capability gating leaves older helpers on the existing refusal. Read grants are read-only and never authorize saves or file operations.
- **Codex chat title:** when a Codex `thread/start` or `thread/resume` reply has no `name`, the chat uses the thread's `preview` (the first user message) as the title and still updates it on `thread/name/updated`.

## Non-goals
- Editing, creating, renaming, deleting or saving files outside the workspace.
- Persisting outside-folder choices across Made restarts.
- Opening outside folders in the explorer tree or changing the explorer root.
- Granting arbitrary execution, terminal access or remote shell access.

## Approach
The local path guard gains a shared read-only allowlist, separate from its writable roots. Preview, media, refresh and rendered-document image readers use the read-only resolution and mark outside text as non-writable; saves and explorer operations keep using the strict guard. Chat opens check the target against the current root, the supported TUI roots and the app-wide session decisions stored with the shared tab modes; a new outside folder waits for the presentation prompt in the tab and carries out the open after the answer. Over SSH, the companion advertises its TUI roots and whether it accepts an explicit read grant on the read operations; the client sends the remembered or confirmed folder with those read requests only, and the server confines the read to that canonical folder with a fresh read guard and forces read-only results. Codex chat emits a title from `name` or `preview` at thread open.

## Decision index
- **Read-only only:** user chose preview only; no outside write path is added.
- **Known roots:** any path under the supported TUIs' root data folders opens directly; other folders ask. The shared root list follows documented environment overrides (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `GROK_HOME`, XDG directories).
- **Memory:** per canonical folder, app-wide for local tabs and per server for SSH, in memory only.
- **SSH:** local and SSH share the same prompt and folder-memory behavior; protocol additions are gated by a new capability flag and existing major-1 compatibility rules.
- **No `design.md`:** the change fits the existing path guard, shared tab-mode state and additive protocol patterns.

## Clarifications
- **Q:** May outside files be edited and saved? **A:** No, view-only.
- **Q:** Which folders open without asking? **A:** Any subfolder under the supported TUIs' root folders; everything else asks.
- **Q:** Memory scope? **A:** Per folder, for the whole app while open.
- **Q:** SSH too? **A:** Yes, local and SSH.
- **Q:** Record the change in specs? **A:** Yes, under `open-external-files`.
