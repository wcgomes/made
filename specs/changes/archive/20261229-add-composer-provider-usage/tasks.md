# Tasks: add-composer-provider-usage

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

Archive decision (2026-12-29): The user accepted the macOS validation and automated tests for this change and deferred further live setup-specific verification to follow-up in their environment. The remaining live checks below stay unchecked as a record of coverage, and CV-21 retains its local and SSH requirements.

## Global constraints

- The feature is complete only after positive coverage of Codex, Claude Code, Antigravity, Grok Build, and OpenCode, with local and SSH checks and documented setup-specific limits.
- Source validation uses supported agent interfaces and sanitized fixtures. A source gap is recorded for the integration and resolved before claiming the required positive coverage.
- Keep collection off the rendering path. Prefer notifications and bound, deduplicate, and back off background reads for a proven scope.

## Interfaces

- 1.1 defines `Event::ProviderUsage(Option<ProviderUsage>)` and the in-memory conversation projection shared by all adapters, the composer, and SSH. A snapshot contains the provider label, optional plan, applicable windows with snapshot-stable window IDs, labels, optional duration and reset, and remaining percentage when known, optional applicable balance with explicit unit, confirmed billing source, automatic fallback status when known, the ID set of windows confirmed to trigger active paid fallback when known, and freshness. Use an internal session/scope generation to reject late readings. Only display metadata is serialized.

## 1. Shared state and first integration

- [x] 1.1 Add state, normalization, pending-read responsiveness, no-inference, and credential/raw-response sentinel checks first, then implement the shared snapshot and Codex adapter. Use the existing App Server connection, initial `account/rateLimits/read`, `account/rateLimits/updated`, and account changes. Preserve buckets by ID and validate credit semantics separately from balance (paths: `crates/made-chat/src/{event,conversation,lib}.rs`, `crates/made-chat/src/codex/`, `crates/made-chat/tests/codex/`). (executor: main)
- [x] 1.2 Add composer checks first for the visual states, placement, pointer/keyboard access, and the crowded 360 px case. Implement the vertical meters, blue outline and dollar-sign glyph, separate hit regions, and bounded popover (paths: `crates/made-app/src/chat_view/composer.rs`, `crates/made-app/src/chat_view/tests/`). (executor: main)
- [x] 1.3 Add reconnect, metadata, and compatibility checks first. Carry the snapshot through the remote state/replay path and bump the chat wire version when required by the compatibility contract (paths: `crates/made-remote/src/{chat_host,chat_link,chat_panel}.rs`, `crates/made-app/src/workbench/remote_chat.rs`). (executor: main)

## Checkpoint

- [ ] Verify Included usage and additional windows, One window, Paid fallback confirmed, Hidden trigger and partial window, API billing only, Balance without windows, Compact composer, Billing scope changes, Missing source and expired reading, Nonblocking collection and sanitized output, and Remote isolation and coverage for Codex.

## 2. Remaining integrations

- [x] 2.1 Verify the supported Claude Code stream's `rate_limit_event`, plan metadata, and status-line availability for the execution modes Made uses. Reuse the documented inputs where attributable to the session and preserve custom status-line settings. Capture fixtures and add partial-window and billing checks before mapping the data (paths: `crates/made-chat/src/claude/`, `crates/made-chat/tests/`). [Status line](https://code.claude.com/docs/en/statusline) · [Agent SDK](https://code.claude.com/docs/en/agent-sdk/typescript) (executor: main)
- [x] 2.2 Verify `agy usage --json` under the actual chat launch environment and map the active model group. Add tests for different window schedules, separately reported extra usage, and missing data before implementing (paths: `crates/made-chat/src/acp/antigravity.rs`, `crates/made-chat/src/acp/`, `crates/made-chat/tests/`). [CLI reference](https://antigravity.google/docs/cli/reference/) · [Plans](https://antigravity.google/docs/plans/) (executor: main)
- [x] 2.3 Read `_x.ai/billing` on the current Grok ACP connection after checking the session environment for custom routing. Fall back to a capability-checked `grok --no-leader usage --json` when ACP cannot report usage. Verify reported windows, prepaid credits, API-only CLI responses, and unavailable sources separately (paths: `crates/made-chat/src/acp/grok/`, `crates/made-chat/src/acp/session/usage.rs`, `crates/made-chat/tests/acp/`). [Grok billing handler](https://github.com/xai-org/grok-build/blob/main/crates/codegen/xai-grok-shell/src/extensions/billing.rs) · [Grok commands](https://github.com/xai-org/grok-build/blob/main/crates/codegen/xai-grok-pager/docs/user-guide/04-slash-commands.md#usage) (executor: main)
- [x] 2.4 Verify OpenCode Go's usage endpoint with the active provider and its existing auth in the agent environment before selecting a collection path. Test 5-hour, weekly, and monthly windows plus a provider switch. Only enable other OpenCode provider paths with an attributable supported source (paths: `crates/made-chat/src/opencode/`, `plugins/opencode-made/` if the established plugin path supplies the needed session binding, `crates/made-chat/tests/opencode/`). [OpenCode Go usage](https://opencode.ai/docs/console/go/#usage) (executor: main)

## Checkpoint

- [ ] Verify Remote isolation and coverage for all five integrations and repeat applicable quota, billing, and missing-source scenarios against the sanitized fixtures. Compare live values with each provider's documented response or native view, record supported combinations and remaining gaps, then run the affected chat, app, and remote test suites.

## Validation record

- Live read-only checks returned quota data from Codex 0.180.0, Claude Code 2.1.358, and Antigravity 1.6.5. Billing transitions and incomplete data are covered by scripted fixtures. A provider response that only reports a balance does not establish that credits are being used.
- An authenticated local session using Grok Build 1.0.122 emitted normalized plan, weekly renewal, and prepaid balance metadata through the Made adapter without an inference request. The ACP response omitted the percentage and supplied no confirmation of active paid fallback. That installation directed the standalone probe to interactive /usage. Weekly and monthly percentages, API-only CLI responses, scope invalidation, and unavailable data have fixture coverage. Authenticated CLI fallback, active paid fallback, and live SSH readings remain unverified.
- OpenCode 2.6.7 loaded the bundled server RPC in an isolated service with mock billing responses. The key stayed inside the service, all 34 stock Go models could be verified against the mock, and a second global plugin remained loaded with the inline configuration. Authenticated Go billing, OAuth configurations, and services without the running usage plugin remain unverified or unavailable as applicable.
- SSH fixtures exercise the versioned usage metadata path and reconnect. A read-only Grok ACP probe also returned normalized usage from the existing account through real loopback SSH on macOS. Coverage on a separate host and under different account configurations remains open.
- The isolated official Grok 2.0.31 binary accepted `--no-leader usage --json` and required login. The positive authenticated 2.x result, live OpenCode Go usage, and observed transition into paid credits remain follow-up checks.
