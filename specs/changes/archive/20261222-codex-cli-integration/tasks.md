# Tasks: codex-cli-integration

Readiness: `analyze` must pass before implementation. Review runs `verify` against the persisted spec.

## Interfaces

- The native `made-codex-status` hook reads documented JSON on stdin. The tab binds the private spool path using `MADE_CODEX_SPOOL`.
- Shared hook records carry `session_id`, `cwd`, normalized `state` (`idle`, `working`, `ended`), and at most 32 hook-time ancestor PIDs, nearest first. Maximum record size is 4 KiB. Legacy peers do not get new status messages.
- Plugin ID is `made-codex@made-local`. Publish the marketplace to a stable Made data directory on each host before invoking Codex. The marketplace root contains `.agents/plugins/marketplace.json` and `plugins/made-codex`.

## 1. Hook component

- [x] Write decoder and output tests, observe the red check, then add `crates/made-codex-hook` and the local marketplace under `plugins/codex-made`. Use the existing native hook protections. (executor: builder, tier: scoped)
- [x] Check that actual Codex installs the marketplace and discovers its hooks in a temporary home without writing trust, then approve and exercise one hook in the scratch home only. (executor: main)

## 2. Local workspace

- [x] Add a bounded reader for Codex's native OSC 7577 active-session reports using the documented verification scheme. Supply a fresh credential per terminal from the host owning the PTY. Use only verified session ID and cwd as metadata. Never execute any reported command. Test A→B→A before a new prompt, invalid and cross-tab reports, release, and the Codex cases that do not supply reports. (executor: builder, tier: standard)

- [x] Add failing catalog, launch, and two-tab lifecycle checks. Register Codex in `crates/made-app/src/integrations` and implement bounded metadata tracking, explorer follow, tab presentation and diagnostics. Use a bounded background `thread/read` with `includeTurns: false` for owned session titles and retain only the sanitized `thread.name`. Share the Codex installer and tracker with the companion in `crates/made-remote/src/codex.rs`. (executor: main)
- [ ] Verify direct and shell launches, graceful and abrupt exit, consumption after the hook wrapper exits, pending setup, malformed records, metadata privacy, title retrieval, precedence, catalog pins and diagnostics report order. (executor: main)

## 3. SSH and packaging

- [x] Extend the SSH probe, protocol, supervisor, and client for detection, launch, spool ownership, snapshots and reconnect. Cover additive capability negotiation and marketplace upgrade. (executor: main)
- [ ] Exercise a Codex-specific declined upgrade and legacy supervisor reattach end to end. (executor: main)
- [x] Stage the matching executable and marketplace in desktop and companion packages. Verify stable marketplace replacement across versions and disabled plugin preservation. Update packaging fixtures, version checks, and platform-specific assembly under `.github` and `scripts`. (executor: main)
- [ ] Run the loopback SSH scenarios for legacy peers, direct and shell launches, reconnect, exit fallback, and cross-tab isolation. Run workspace, lint, packaging and version checks. (executor: main)

## 4. Delivery

- [ ] Run independent review and verify each scenario against the observed results. (executor: main)

## Verification evidence

- Codex CLI 0.179.0 in a disposable home installed the marketplace and required explicit hook approval. The approved hooks produced lifecycle metadata. A native `/resume` selection emitted the new session ID and working directory before a prompt with both standalone and default backend selection. The same terminal probe with SSH environment variables emitted no native report.
- The SSH loopback fixture passed with a simulated Codex CLI, the native hook and a real companion. It covered direct and shell launches, cross-tab isolation, reattach, exit, and shell fallback. It did not verify immediate resume with the real Codex CLI over SSH.
- A current tab keeps the ordinary Codex CLI launch, including its normal backend selection. When Codex omits a terminal report, directory follow needs an approved hook that Made can assign to the tab. This can delay the directory change until a turn, and a daemon with no affiliation to the tab can leave it unavailable.
- The focused platform suites passed 8 architecture checks and 43 SSH checks. Desktop packaging passed 19 checks. The SSH harness passed 24 checks and skipped one that expects the companion at its default build path.

## Archive verification

Focused tests passed for the product catalog, SSH capability negotiation, isolated tab bindings and supported resume behavior. Native Windows and a Codex-specific declined upgrade and legacy reattach remain unverified end to end. The full workspace rerun used older SSH probe expectations for two tests that passed when rerun from the final branch.
