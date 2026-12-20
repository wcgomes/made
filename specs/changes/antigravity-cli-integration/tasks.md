# Tasks: antigravity-cli-integration

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints
- Product catalog (`PRODUCT`) alphabetical order: `[ANTIGRAVITY, CLAUDE_CODE, GROK, OPENCODE]` (`Antigravity CLI`, `Claude Code`, `Grok Build`, `OpenCode`).
- Precedence ranks (independent of catalog order): `OPENCODE` `Rank(100)`, `CLAUDE_CODE` `Rank(200)`, `ANTIGRAVITY` `Rank(250)`, `GROK` `Rank(300)`.
- OSC 7501 app identifier verified on `agy 1.6.1`: `app=antigravity`; probe reply `ESC ] 7501 ; ? BEL`; shared 1-second `PROTOCOL_PROBE_WINDOW`; `title` decoded for `app=antigravity` only (UTF-8 Base64, sanitized, max 120 Unicode scalar values); `msg` never retained or decoded.
- Shared per-user hook event log: `<data_dir>/antigravity/status.jsonl` matching `AppPaths::data_dir()`, rotated over `status.jsonl.1` at 1 MiB under `status.jsonl.lock` (1-second wait, read+write handle), 4 KiB line cap (drop oversized), POSIX `0700`/`0600` + `O_NOFOLLOW | O_NONBLOCK`.
- Plugin manifest at `plugins/antigravity-made/plugin.json` (`"name": "antigravity-made"`, workspace version) and `plugins/antigravity-made/hooks.json` at plugin root (never `hooks/hooks.json`), with `SessionStart`, `PreInvocation`, `PostInvocation`, `PreToolUse`, `PostToolUse`, `Stop`, `async: true`, `timeout: 5`, and `${extensionPath}/bin/made-antigravity-status` (`.exe` on Windows via `stage-antigravity-plugin.sh`).
- Remote companion stage set grows from 14 to 18 artifacts; glibc 2.31 / macOS 12 floors apply to `made-antigravity-status` as to `made-claude-status` and `made-grok-status`.
- Neutrality guard in `crates/made-app/tests/integration_modules.rs`: core files outside `REMOTE_FILES` and `// BEGIN remote-path` … `// END remote-path` regions must not name `antigravity`; keep `"gemini"` in `FORBIDDEN` for declaration lines inside `src/integrations/**` by assembling the config path inside a function body.
- Do not edit `~/.gemini/antigravity-cli/settings.json`, read `~/.gemini/antigravity-cli/**`, or uninstall plugins.

## Interfaces
- Task 1.1 confirms live hook `stdin` payload fields (`conversationId`, `rootConversationId`, `cwd`, `workspacePaths`, `hookEventName`), live OSC 7501 `title=` encoding, and hook `ppid` ancestry (standalone vs. `Shared Server`), consumed by Tasks 2.1, 3.1, and 4.2.
- Task 2.1 produces `ProtocolApp::{ClaudeCode, Antigravity}`, `app`-scoped `Clear`, and sanitized bounded `title: Option<String>` (for `Antigravity` only) on `ProtocolEvent` in `crates/made-terminal/src/emulation.rs`, consumed by Tasks 4.2 and 5.2.
- Task 3.1 produces `crates/made-antigravity-hook` binary `made-antigravity-status` (and JSONL schema + `<data_dir>/antigravity/status.jsonl` resolver), consumed by Tasks 3.2, 4.2, and 5.1. Note: `made-hook-common` does not yet export `pid_chain()`/`parent_of()`; keep it local in `made-antigravity-hook` matching `made-claude-hook` (or extract cleanly if needed).
- Task 3.2 produces `plugins/antigravity-made/{plugin.json, README.md, hooks.json}`, validated with the built binary in Checkpoint 3, consumed by Tasks 4.2, 5.1, and 6.1.
- Task 4.1 produces `crates/made-app/assets/antigravity.svg` (official colored mark with source URL and `viewBox` header comment), consumed by Task 4.2.
- Task 5.1 produces 7-line `PROBE` (backward-compatible with 6-line replies), `SshCommand::InstallAntigravityPlugin`, `made_remote::antigravity::detect_antigravity`, `--install-antigravity-plugin`, `LaunchTarget::Antigravity`, and `AntigravityState`/`AntigravitySnapshot`/`AntigravityEvent` matching `ClaudeSessionSnapshot` shape, consumed by Task 5.2.

## 1. Live runtime verification (authenticated session)
- [ ] 1.1 With user consent, run one isolated authenticated `agy` turn with the scratch probe plugin to verify live hook `stdin` JSON fields (`conversationId`, `rootConversationId`, `cwd`, `workspacePaths`, `hookEventName`), live OSC 7501 `title=` encoding, and hook `ppid` ancestry in standalone mode (and note `Shared Server` behavior); update `proposal.md`/`spec.md` in place if any field differs (executor: main)

## Checkpoint
- [ ] Live payload fields, `title=` encoding, and ancestry match `spec.md` before Tasks 2.1 and 3.1 freeze decoder logic.

## 2. OSC 7501 parser (`made-terminal`)
- [ ] 2.1 Write failing unit tests in `crates/made-terminal/src/emulation.rs` covering `app=antigravity` status transitions, app-scoped vs. bare `state=clear`, shared 1-second `PROTOCOL_PROBE_WINDOW`, Base64 UTF-8 `title` decoding/sanitization/120-char bound for `app=antigravity` only, invalid Base64 keeping `state`, `app=claude-code` ignoring `title`, `msg` never retained, `id=` sub-task rows ignored, and 4096-byte cap; then implement `ProtocolApp` and `title` parsing and update callers in `crates/made-app/src/integrations/claude_code/{follow,agents}.rs` and `crates/made-app/src/ui.rs` (executor: builder, tier: standard)

## Checkpoint
- [ ] `cargo test -p made-terminal` passes and verifies `OSC 7501 status and conversation title for Antigravity CLI`.

## 3. Native hook crate and plugin package
- [ ] 3.1 Add `crates/made-antigravity-hook` to workspace `Cargo.toml` reusing `made-hook-common`; write failing tests first (metadata-only decoding without `deny_unknown_fields`, dropping `lastUserInput`/`transcriptPath`/tool args, `cwd` vs. `workspacePaths[0]` fallback, 4 KiB line drop, 1 MiB rotation to `status.jsonl.1` under `status.jsonl.lock`, symlink-safe `0700`/`0600` write, ancestry up to 32 hops, empty stdout/stderr, exit 0), then implement the hook library and binary (executor: builder, tier: standard)
- [ ] 3.2 Create `plugins/antigravity-made/{plugin.json, README.md, hooks.json}` (path: `plugins/antigravity-made/`) (executor: builder, tier: light)

## Checkpoint
- [ ] `cargo test -p made-antigravity-hook` passes and `agy plugin validate --strict` passes with zero errors and zero warnings against a staged copy containing the built `made-antigravity-status` binary; verifies `Antigravity CLI plugin package, native hook, and private event log`.

## 4. Local integration module and catalog reorder (`made-app`)
- [ ] 4.1 Add the official colored mark `crates/made-app/assets/antigravity.svg` sourced from `https://antigravity.google` (or Wikimedia Commons `https://commons.wikimedia.org/wiki/File:Google_Antigravity_Logo.svg` if the site mark is not standalone vector), recording exact source URL and `viewBox` in the SVG header comment [P] (path: `crates/made-app/assets/antigravity.svg`) (executor: main)
- [ ] 4.2 Add `crates/made-app/src/integrations/antigravity/{mod.rs, tab.rs, follow.rs, diagnostics.rs, plugin.rs}` implementing `Integration`, `AppState`, `TabState`, idempotent `agy plugin install` worker (dotted-numeric compare, name check, `CONFIG_CONTENT_ENV` stripped, console hidden on Windows, config path assembled inside a function body so `"gemini"` stays absent from declaration lines), offset/rotation-aware ingestion of `<data_dir>/antigravity/status.jsonl`, ancestry check, `root_conversation_id` nested-dot lineage collapse, OSC 7501 status/title join, explorer follow (`Rank(250)`, `FollowPolicy` reject+retain), diagnostics row with exact spec sentences/pills, and smoke marker `antigravity`; register `ANTIGRAVITY` in `crates/made-app/src/integrations/mod.rs` with alphabetical `PRODUCT = &[ANTIGRAVITY, CLAUDE_CODE, GROK, OPENCODE]`; update `crates/made-app/tests/integration_modules.rs` (`product_list_holds_exactly_the_three_integrations_in_catalog_order`, `every_descriptor_field_of_the_product_list_is_pinned`, `rank_is_independent_of_catalog_order` inverting `position(GROK) < position(CLAUDE_CODE)` to `position(CLAUDE_CODE) < position(GROK)`, `the_integration_set_is_a_compile_time_list`, plus `antigravity` neutrality coverage), `crates/made-app/tests/fake_integration.rs`, `crates/made-app/tests/diagnostics.rs`, and `crates/made-app/tests/ui_model.rs` (executor: builder, tier: standard)

## Checkpoint
- [ ] `cargo test -p made-app --test integration_modules`, `cargo test -p made-app --test fake_integration`, and `cargo test -p made-app` pass; verifies `Antigravity CLI detection and direct launch`, `Automatic idempotent Antigravity CLI plugin install`, `Antigravity CLI explorer follow, tab presentation, and diagnostics`, `AIA-03`–`AIA-09`, `V1 Scope Boundary`, `Catalog-driven new-tab menu`, `Open Workspace Host Bar`, `Open Workspace Launch Bar`, and `Brand and Workspace Tabs`.

## 5. SSH remote parity (`made-platform`, `made-remote`, `made-app`)
- [ ] 5.1 Extend `PROBE` with 7th line for `agy` (`command -v agy` + `$HOME/.local/bin/agy`, parsing 6-line legacy replies as `None`), add `SshCommand::InstallAntigravityPlugin` / `ANTIGRAVITY_PLUGIN_INSTALL`, and expand companion staging/verification from 14 to 18 artifacts (mode `700` on `made-antigravity-status`) in `crates/made-platform/src/ssh.rs`; add `crates/made-remote/src/antigravity.rs` (`detect_antigravity` using `Environment` `HOME`, `--install-antigravity-plugin`, server-side `<data_dir>/antigravity/status.jsonl` ingestion and ancestry); extend `crates/made-remote/src/protocol.rs`, `main.rs`, and `supervisor.rs` with `LaunchTarget::Antigravity` and `AntigravityState`/`AntigravitySnapshot`/`AntigravityEvent` matching `ClaudeSessionSnapshot` shape; write tests first for 6- vs. 7-line probe parsing, 18-artifact stage and update-required replacement (`consent-v2-update`), resolver, install idempotence, and metadata-only relay (executor: builder, tier: standard)
- [ ] 5.2 Add `TerminalTarget::RemoteAntigravity { authority }` in `crates/made-app/src/tui.rs` and `antigravity_ops_supported` / `antigravity_ops_supported_by` in `crates/made-app/src/workbench.rs` (matching `claude_ops_supported`); wire remote launch (`UpdateRequired` on older supervisor), auto-install, waiting-for-status (`live_at_attach` + 10 s grace), diagnostics row, tab branding/dots/title, clean exit to shell (`SSH-05`), and explorer follow in `ssh_servers.rs`, `remote_workspace.rs`, `remote_session.rs`, `app.rs`, `diagnostics.rs`, `workbench.rs`, `ui.rs`, and `terminal_view.rs`; update `REGION_COUNTS`/`EXEMPT_LINE_COUNTS` in `crates/made-app/tests/integration_modules.rs` only where a `remote-path` region changes (note: `terminal_view.rs` currently has 0 regions) (executor: builder, tier: standard)
- [ ] 5.3 Add fixture-`agy` loopback SSH parity scenarios in `tests/ssh/parity.py` covering detection (including `~/.local/bin`), 18-artifact stage/update replacement, idempotent install, direct launch, metadata-only event relay, ownership isolation, clean exit to shell, and clean teardown with zero orphan processes (executor: builder, tier: standard)

## Checkpoint
- [ ] `cargo test -p made-platform -p made-remote -p made-app` and `tests/ssh/parity.py` Antigravity CLI scenarios pass; verifies `Remote Antigravity CLI parity (SSH-14)`, `SSH-01`, `SSH-05`, `SSH-06`, `SSH-08`, `SSH-09`, `SSH-10`, and `SSH-11`.

## 6. Packaging, versioning, CI, and full verification
- [ ] 6.1 Create `.github/scripts/stage-antigravity-plugin.sh` (with `.exe` rewrite in `hooks.json` for `x86_64-pc-windows-msvc`) and update `scripts/bump-version.sh`, `.github/scripts/{stage-companion.sh, assemble-desktop-package.py, build-linux-companion.sh, build-macos-companion.sh, check-versions.py}`, `.github/workflows/{ci-artifacts.yml, ci-ssh-remote.yml, release.yml}`, and `.github/scripts/test_*.py` to stamp, build, verify (ELF/minos/Windows imports), and package `made-antigravity-status` and `plugins/antigravity-made` (executor: builder, tier: standard)
- [ ] 6.2 Run full verification (`cargo test --workspace`, Python packaging/version tests, `agy plugin validate --strict` on staged package, clippy/hygiene on touched crates), perform manual smoke checks on local and SSH `agy`, then run `verify` against this spec (executor: main)

## Checkpoint
- [ ] All automated suites and manual smoke checks pass; ready to ask the user about updating `wiki/integration/` and archiving the spec.
