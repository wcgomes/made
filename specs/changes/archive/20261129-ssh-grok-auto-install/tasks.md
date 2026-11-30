# Tasks: ssh-grok-auto-install

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## 1. Model and persisted state
- [x] 1.1 Add failing tests that the remote Grok install is never gated by a stored approval: a stored per-server approval, a missing one and a legacy corrupt one all behave identically, and old records keep their other fields byte-identical (path: crates/made-app/tests/ssh_servers.rs, replacing `grok_install_consent_is_distinct_persistent_and_edit_cleared` and `legacy_grok_field_absent_and_corrupt_grok_consent_preserve_originals`)
- [x] 1.2 Stop reading and writing the per-server Grok approval and its edit-clearing, tolerating the legacy field on load (path: crates/made-app/src/ssh_servers.rs)

## Checkpoint
- [x] verify Install idempotence and failure keep honest tiers (crates/made-remote/tests/grok.rs `install_skips_equal_and_newer_and_installs_missing_or_older_exactly_once`, `failed_and_unreached_installs_change_nothing_in_the_grok_home`; pass)

## 2. Automatic trigger and background execution
- [x] 2.1 Add failing tests: install is requested when the companion is staged or reused and grok is detected; not requested after refused or cancelled staging consent, with no detected grok, or while a same-version mismatch awaits update approval; requested once after the approved update (path: crates/made-app/tests/workspace_tabs.rs)
- [x] 2.2 Replace the approve/refuse card state with the automatic trigger and keep the install off the UI thread (path: crates/made-app/src/app.rs)
- [x] 2.3 Remove the `Grok Build plugin install` card and its Approve and Refuse controls (path: crates/made-app/src/ui.rs)
- [x] 2.4 Update the card tests so no Grok install card exists in any state (path: crates/made-app/tests/ui_model.rs, near `Grok Build plugin install`)

## Checkpoint
- [x] verify Automatic install enables hook activity (component tests pass: crates/made-app/tests/workspace_tabs.rs `grok_install_starts_automatically_once_per_staged_or_reused_companion`; crates/made-remote/tests/grok.rs `install_runs_without_any_interpreter_prerequisite`, `hooks_arm_after_the_install_completes_without_replaying_history`; real-SSH part manually tested and confirmed by the user on 2026-11-29; environment details (server, OS/architecture, Grok version) not recorded)
- [x] verify Reused matching companion triggers the install (model-level tests: crates/made-app/tests/workspace_tabs.rs `staged_or_reused_companion_requests_the_grok_install_only_when_grok_was_detected`, `same_version_update_waits_for_separate_approval_and_reports_the_real_reason`; pass)
- [x] verify Staging consent refused means no companion and no install (`staged_or_reused_companion_requests_the_grok_install_only_when_grok_was_detected`; crates/made-remote/tests/grok.rs `failed_and_unreached_installs_change_nothing_in_the_grok_home`; pass)
- [x] verify Automatic install never blocks and reports through diagnostics (unit test in crates/made-app/src/app.rs `a_background_install_never_shows_a_card_and_fails_on_an_unanswerable_prompt`; pass. No direct test launches Grok during an install; non-blocking rests on the worker-thread structure)

## 3. Diagnostics and disclosure
- [x] 3.1 Add failing tests that the remote Grok row reports installing, hooks unavailable and ready for the automatic install and carries the after-install disclosure (path: crates/made-app/tests/diagnostics.rs)
- [x] 3.2 Report outcomes and the disclosure only through the diagnostics row (path: crates/made-app/src/diagnostics.rs)

## Checkpoint
- [x] verify Remote Grok diagnostics stay honest and hidden until revealed (crates/made-app/tests/diagnostics.rs `remote_grok_rows_follow_the_owning_tab_tier_honestly`; pass)

## 4. Security boundary
- [x] 4.1 Add a failing test that a successful, failed and unreached (staging refused) install changes nothing but the official installer's own grok-made files and never touches `config.toml` or `GROK_HOME` (path: crates/made-remote/tests/grok.rs)
- [x] 4.2 Align the remote install path with the automatic trigger and the idempotence rule (path: crates/made-remote/src/grok.rs)

## Checkpoint
- [x] verify Automatic Grok install is the only personal-Grok-home mutation (verified with a fake installer; real-SSH part manually tested and confirmed by the user on 2026-11-29; environment details (server, OS/architecture, Grok version) not recorded)
- [x] verify Staged hook matches each server's target (no local automated test; CI only asserts binary identity; real-SSH part manually tested and confirmed by the user on 2026-11-29; environment details (server, OS/architecture, Grok version) not recorded)
