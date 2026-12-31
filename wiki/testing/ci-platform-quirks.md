# CI Platform Quirks

Distilled from the 2026-10-27/28 cross-platform CI stabilization. These are non-obvious harness and product behaviors; read the linked tests/source before changing them, and do not weaken product behavior to satisfy a harness.

## Windows ConPTY

- conhost and PowerShell emit a cursor-position DSR (`ESC[6n`) at startup and block until the terminal replies `ESC[1;1R`; answer every query, including ones that arrive after commands are queued, or the shell never reaches a prompt. Scan with a carry buffer across reads so a query split between reads is not missed.
- Whole-line harness input uses CRLF on Windows; the product's physical-Enter encoding is one `\r`. Keep the test submission distinct from the product encoding.
- The ConPTY output pipe stays open until the pseudoconsole closes, so the reader gets no EOF after the child exits (`PtySession::reader_ends_with_child` is false on Windows, [`lib.rs`](../../crates/made-platform/src/lib.rs)); `PtyProcess::poll` in [`pty.rs`](../../crates/made-terminal/src/pty.rs) therefore reports `Exited` once output has been quiet for `exit_output_quiet` (150 ms) after the exit, never while a read chunk is still in flight. Do not drop this wait as redundant with the exit monitor: output still in flight would be lost.
- `exit_output_ceiling` (500 ms, all platforms) caps the wait for any reader that stays open after the exit (a surviving descendant on Unix, continuous output on ConPTY), and applies only once nothing is in flight. Output can still be cut when it arrives past the ceiling, or after a quiet gap longer than `exit_output_quiet` on ConPTY. The 150 ms is empirical: exercised only on Windows CI runners, not native interactive use.
- Coverage: [`pty.rs`](../../crates/made-terminal/tests/pty.rs) `answer_console_dsr`/`settle_console`, [`shell_integration.rs`](../../crates/made-platform/tests/shell_integration.rs), [`contract.rs`](../../crates/made-platform/tests/contract.rs). Exit settling: scripted non-ending-reader tests `a_reader_that_never_ends_*`/`where_the_reader_never_ends_*` (all platforms) and the Windows-only real-ConPTY `a_clean_exit_is_reported_after_its_output_without_waiting_for_the_ceiling` in [`tests/pty.rs`](../../crates/made-terminal/tests/pty.rs).

## Windows GUI subsystem

- `made-app` `main.rs` carries `#![cfg_attr(windows, windows_subsystem = "windows")]`, the one accepted OS `cfg` outside `made-platform` (a crate-root attribute). CLI actions and `--smoke-test` attach to the parent console; GUI runs detach inside the `run_native` creator closure, after nulling console-backed std handles.
- Every non-PTY console child must go through `made_platform::hide_console_window` (`CREATE_NO_WINDOW`) or it pops a console window.
- Interactive cmd/PowerShell do not wait for `made --version` or `--update` output; piped and CI invocations do.
- Source: [`main.rs`](../../crates/made-app/src/main.rs), [`lib.rs`](../../crates/made-platform/src/lib.rs).

## macOS bash 3.2 prompt hooks

- macOS `/bin/bash` 3.2 executes only element 0 of a `PROMPT_COMMAND` array. The shell hook appends natively on bash 5.1+, but flattens existing hooks through `IFS=$'\n'` and `"${PROMPT_COMMAND[*]}"` on older shells so every user hook runs before `__made_cwd`.
- Regression: [`pty.rs`](../../crates/made-terminal/tests/pty.rs) `bash_prompt_command_array_keeps_every_hook_in_order` asserts two hooks run in order; set `MADE_TEST_BASH32` to exercise a 3.2 binary locally. Source: [`shell_integration.rs`](../../crates/made-platform/src/shell_integration.rs).

## macOS bash 3.2 non-ASCII input

- bash 3.2 readline drops 8-bit input without a UTF-8 locale. Any test that spawns `/bin/bash` 3.2 and types non-ASCII text must pin a UTF-8 locale and isolate `INPUTRC`/`HOME`, or it fails on a locale-less runner. Product rule: [terminal-first](../runtime/terminal-first.md) (Local PTY locale).
- Known open case: 2 tests in [`shell_integration.rs`](../../crates/made-platform/tests/shell_integration.rs) still fail without a runner locale (not fixed yet).

## macOS FSEvents metadata

- FSEvents reports access/atime and metadata-only changes (`INODE_META_MOD`), including chmod and touch. Preview refresh ignores both, so permission-only changes do not re-read while content writes still do. This is intentional; the preview can remain stale until the next content event or explicit refresh.
- Source: [`preview_refresh.rs`](../../crates/made-explorer/src/preview_refresh.rs) `is_content_event`; tests: [`preview_refresh.rs`](../../crates/made-explorer/tests/preview_refresh.rs).

## macOS pipe inheritance

- std creates pipes non-atomically on macOS (`pipe()`, then a later `CLOEXEC`), so a process spawned concurrently by another thread can inherit another child's pipe write end. The pipe then never reaches EOF while that process lives, and a runner that waits for EOF stalls to its deadline though the child exited.
- `GitRunner` and the two `claude agents --json` runners (`run_with_timeout` in `claude.rs` and in the app's `agents.rs`) therefore read through `ChildPipe` until the child exits and drain what is left instead of waiting for EOF (on Unix; elsewhere the EOF is still awaited). Another EOF-waiting spawn site is still exposed: `probe_opencode_version` in `detach.rs` joins a `read_to_end` reader after the child exits, so a holder of its pipe stalls it.
- Source: [`git.rs`](../../crates/made-remote/src/git.rs) `Capture`, [`claude.rs`](../../crates/made-remote/src/claude.rs) and [`agents.rs`](../../crates/made-app/src/integrations/claude_code/agents.rs) `run_with_timeout`, [`pipe.rs`](../../crates/made-platform/src/pipe.rs) `ChildPipe`.

## macOS FSEvents pre-stream events

- FSEvents can deliver events for changes made just before a stream opened (a just-created tree's events were seen about 150 ms later) to the new stream, so a rescan-count test must not assume silence. First settle the tree: write a marker under a subscribed directory and wait for its event, which arrives after everything created before it.
- Example: [`watch_dirs.rs`](../../crates/made-remote/tests/watch_dirs.rs) `a_burst_of_registrations_is_followed_by_one_rescan`.
- Test programs in a `target/debug/deps` with very many files (176,000 on 2026-12-28) get their events late, on `main` too: `supervisor_idle` and made-explorer's `watch` idle tests then fail, and pass with a new target folder.

## Canonical path spelling

- `canonicalize` yields `/private/var` on macOS and `\\?\C:\...` on Windows, while watcher events may use `/var` or plain `C:\...`; normalize event paths to the canonical root before comparing, including deletion events (canonicalize the parent plus file name).
- Only the shell-launch cwd strips the Windows extended-length prefix (`\\?\UNC\` becomes `\\`, `\\?\` becomes plain), because shells reject it. Keep canonical paths for app identity and security checks.
- Sources: [`watch.rs`](../../crates/made-explorer/src/watch.rs) `normalize_event_path`, [`lib.rs`](../../crates/made-platform/src/lib.rs) `shell_compatible_cwd`.

## Bridge close drain

- Windows resets a TCP socket dropped with unread receive data; that reset can replace a flushed close frame and lose code 1009 (size) or 4409 (replaced). Finish closes by enqueueing `Disconnected`, signalling the replacement `done`, then flushing, draining input for a bounded time, and half-closing the write side before drop. `Disconnected` must precede the replacement's `Connected`.
- Source: [`server.rs`](../../crates/made-bridge/src/server.rs) `finish_close`; tests: [`protocol.rs`](../../crates/made-bridge/tests/protocol.rs) `oversized_message_closes_with_1009` and `newer_connection_replaces_older_with_4409_in_event_order`.

## macOS trash in tests

- The macOS Trash cannot be relocated by `HOME`: `NSFileManager` ignores it, so a test that moves entries to the trash would put them in the developer's real Trash. Tests that exercise a real trash move use a throw-away `hdiutil` APFS image (its per-volume `.Trashes/<uid>` is the trash for items on it, and a read-only attach gives an unusable trash). Sources: [`trash.rs`](../../crates/made-platform/tests/trash.rs), [`file_ops.rs`](../../crates/made-explorer/tests/file_ops.rs), [`explorer_file_ops.rs`](../../crates/made-app/tests/explorer_file_ops.rs).
- `hdiutil create` is flaky when several images are created in parallel; the helpers retry a few times and skip with a message when it keeps failing.

## Timing and budgets

- egui creates tooltip areas one pass after hover; loaded runners need retries until the exact text appears. Retry readiness, never relax the assertion.
- The 10k-row selection guard (median of three p95 batches) is 16 ms on Windows debug runners and 5 ms on Linux and macOS arm64; the no-rebuild assertion guards every platform. The product contract remains frame p95 below 16.667 ms. Treat the test guard as runner headroom, not the product budget.
- CI runs more tests at a time than there are processors on macOS and Linux. When a test that asserts how soon something happens is late only there, add its binary to the `threads-required` list of [`nextest.toml`](../../.config/nextest.toml), so that fewer tests run beside it; do not raise its limit instead.
- A test that finds a control and then presses it must first wait for what a thread still fills in: the name of the computer widens its button and moves the next ones (`Headless::render` in `ui_model.rs`).
- Sources: [`ui_model.rs`](../../crates/made-app/tests/ui_model.rs) `hover_until_text`, [`explorer_view.rs`](../../crates/made-app/src/explorer_view.rs), [Performance](../performance.md).

## Terminal view selection tests

- Selection and copy tests in `terminal_view.rs` must not run the user's real shell. Tests drain PTY output into the grid only through the first frame's resize pump (`TerminalPane::resize` pumps, then returns early on an unchanged size), so whether shell startup output lands in the grid depends on whether it arrives before that first frame; macOS `/bin/bash`'s leading blank line before its zsh notice can then blank the selected cells. An empty selection copies nothing (`copy_selection` returns `None`); that is correct product behavior, not the bug.
- Use the `spawn_quiet_pane` test helper: on unix it runs `/bin/sh` with `stty -echo`, waits for a `ready` marker, then clears screen and scrollback before the test feeds text. Windows still uses the native shell.
- In made-terminal (`alacritty_terminal` 0.26), ED 2 (`ESC[2J`) moves the screen into scrollback and a later taller resize pulls those lines back into view; send ED 3 (`ESC[3J`) as well to blank a test grid before a resize.
- Source/Test: [`terminal_view.rs`](../../crates/made-app/src/terminal_view.rs) `resize`, `copy_selection`, `spawn_quiet_pane`.

## Windows watched-root deletion

- Recursive deletion can fail with a sharing violation while a watcher handle is open even though `notify` uses `FILE_SHARE_DELETE`. The unavailable-root test renames the root on Windows and deletes recursively on Unix; this simulates loss of the watched path without weakening product cleanup.
- `notify` before 8.2.2 could hang the program: a stopped watch read again through its closed handle, whose number Windows had given to another open folder, and both threads waited for ever. A hung child whose threads are all in `Wait Executive` or `Wait Unknown`, with no process below it, looks like this; `cdb` on the runner (`Windows Kits\10\Debuggers\x64`) shows the stacks.
- Test: [`workspace_tabs.rs`](../../crates/made-app/tests/workspace_tabs.rs).

## Windows CRLF checkouts

- Windows CI runners used to check out files with CRLF line endings because the repository had no `.gitattributes`; the root [`.gitattributes`](../../.gitattributes) now keeps sources LF (`* text=auto eol=lf`) and leaves assets and test fixtures byte-exact (`-text`). Test repositories set `core.autocrlf=false` themselves. Tests that scan source text for multi-line literals or `\n`-joined patterns must normalize `\r\n` or match line by line.
- The integration neutrality scans do the latter through a line-based `production_part`. Source: [`integration_modules.rs`](../../crates/made-app/tests/integration_modules.rs).

## Windows folder renames and current directories

- On Windows a directory watch is an open handle, and it denies renaming, moving or removing any folder above it; `notify` closes it asynchronously after the watcher is dropped. Rename, move, Trash and permanent delete therefore call `pause_watches_under(entry)` ([`preview_refresh.rs`](../../crates/made-explorer/src/preview_refresh.rs)) first, which releases every preview watch at or under the entry in all tabs of the process and waits up to 1 s on the worker. The UI ends the pause after applying the effects of the operation: the watch is put back at the new or the old path and the file is read once more. A watch whose folder is missing stays wanted and is retried at the end of any pause and by a slow poll (one short thread per second, only for a preview whose folder a pause saw go). Known limits: another tab's root or a terminal's current directory inside the entry, and renames by other programs.
- Rename and move on a root with Windows name rules still retry the whole guarded operation, bounded to five retries with waits of 20 to 320 ms, when the system denies it or reports a sharing violation (`past_a_passing_reader` and `is_sharing_violation` in [`explorer_file_ops.rs`](../../crates/made-app/src/explorer_file_ops.rs)); a listing, a preview being read or a virus scanner can hold something open for an instant. This is no longer the only defense: the watch pause above is the main one.
- Windows does not remove a folder that is a process's current directory, so a branch switch can leave such a folder empty instead of removed.
- Unproven until the Windows jobs of CI are green: the Windows native smoke job passed at `d82d806`, but it does not exercise folder renames, and the main CI job was still running. Treat the three points above as unverified on Windows.

## Hidden files in uploaded artifacts

- `actions/upload-artifact` (v7) omits files and directories whose names start with `.` unless `include-hidden-files: true`. The staged Claude Code plugin keeps its manifest at `.claude-plugin/plugin.json`, so a companion upload without it fails the downstream `sha256sum -c`. Any upload of a staged plugin directory needs the flag.
- Source: [`ci-ssh-remote.yml`](../../.github/workflows/ci-ssh-remote.yml).

## Root in Linux companion containers

- The glibc 2.31 companion job runs its tests as root in a container, where a mode-000 path stays readable. A permission-denial assertion must first check that the permission is enforced and skip otherwise, as the other unreadable-path tests do. Tests that feed a host temp path as a remote POSIX path, or use the Unix `:` separator, are gated to Unix.
- Test: [`claude.rs`](../../crates/made-remote/tests/claude.rs).

## Git versions and configuration in test environments

- The Linux companion container runs as root with git 2.30 (Debian 11), so tests of newer git behavior need the fake-old-git helpers or a skip; see also the root note above. Proven by CI: the Linux companion jobs (glibc 2.31, x86_64 and aarch64) passed at `f539458` and `d82d806`.
- macOS runners have git-lfs in the system git configuration. The fake old gits of the branch and discard tests export `GIT_CONFIG_NOSYSTEM=1` so the system configuration cannot change what they exercise ([`git_branch.rs`](../../crates/made-remote/tests/git_branch.rs)). Proven by CI: both macOS companion jobs passed at `d82d806` (the x86_64 one failed once at `f539458`).
- CI clippy can be newer than the local one: a lint that passes locally can fail there (seen in CI, per the maintainers; not checked in the logs).
- SSH smoke on Linux (29 cases): it passed at `f539458` and failed at `d82d806`, with one race of the harness named as the cause (maintainers; not checked in the logs). It is a harness race, not product evidence either way.

## Hidden remote tab listings

- A hidden remote tab may keep a `Stale` listing until it is shown; macOS reports a just created folder as changed late, so a test that expects the listing to be current without showing the tab can fail there. (From the maintainers; not reproduced in code.)

## Stale helper binaries in target/

- Tests that expect `made-askpass` to be absent can pass or fail depending on a stale copy left in `target/debug/deps/` by an earlier build. A test that needs the helper uses `isolated_with_askpass` in [`workspace_tabs.rs`](../../crates/made-app/tests/workspace_tabs.rs), which copies the test executable plus a fake helper into a temp directory, so the result never depends on what `target/` holds.

## Fork-inherited lock fds

- `Command::new("mkfifo")` (any program spawned by name from a test) forks first, so the child briefly inherits the parent's flock'd fds and can keep the Claude Code spool `owner.lock` held after the test released it. A single cleanup sweep may therefore leave the spool in place. Spool tests use the bounded `sweep_until_removed` in [`claude_spool.rs`](../../crates/made-app/tests/claude_spool.rs) instead of asserting a single sweep.

## Known flaky and location-dependent tests

- Running the suite from a terminal inside Made leaks `BROWSER` (Made's `made-open`) into `launch_env_characterization`, whose snapshots then list `BROWSER` as removed and fail; run it with `env -u BROWSER`. On macOS (2026-12-05) made-explorer's `preview_refresh::a_lost_folder_that_another_program_brings_back_is_watched_again_and_reported_once` also failed alone, in a change that did not touch made-explorer or made-platform.

- `claude_agents` is location-dependent: its result can change with the checkout location, so compare against a clean HEAD in the same location.
- Under load: the `workspace_tabs` root and preview tests, `unavailable_root`, and made-explorer's `oversized_file_is_reclassified…` can time out. Re-run alone before treating a failure as a regression; never relax the assertion. Also load-flaky on macOS (2026-12-03), each passing alone: `made-app` `explorer_file_ops` rename, permanent-delete, drag and watched-rename tests, `made-remote` `grok::the_inventory_is_read_every_second…`, the workbench test `a_nested_write_and_a_git_add_reach_the_projection_through_a_real_supervisor`, `remote_workspace` `discard_on_a_server::*` and `document_on_a_server::*` (real supervisor children), `idle_wake` and `idle_repaint` (retried in CI only, by [`nextest.toml`](../../.config/nextest.toml), so their limits stay short enough to tell a wake from a timer), and `made-remote` filesystem watch and `supervisor_watch` tests.

## CI invocation

- CI runs `cargo nextest run --workspace --no-fail-fast --profile ci` on all three targets, so every failing test reports in one run; fix the aggregate rather than assuming the first failure is the only one. Linux no longer runs serially: the serial run was added to locate a hang (fixed in `b6ebfe9`), not for a process-group conflict, and nextest gives each test its own process group.
- The `made-app` suite runs on Windows only in the `windows-2025` entry of the `ci.yml` workspace test matrix. [`ci-windows.yml`](../../.github/workflows/ci-windows.yml) runs targeted package tests (platform contract, PTY, the hook crates), the smoke, and of `made-app` only the ignored live tests.
- Clippy runs only on Linux (the `checks` job of `ci.yml`). Locally on macOS, `cargo clippy --workspace --all-targets --locked -- -D warnings` fails with four dead-code errors in [`ui_model.rs`](../../crates/made-app/tests/ui_model.rs) for items used only under `#[cfg(target_os = "linux")]`; that is a host difference, not a regression.
- Also on macOS (2026-11-27), three host-dependent tests fail on a clean HEAD: `real_bash_reports_initial_and_cd_preserving_rc_hooks_and_relaunch_cleanup` in [`pty.rs`](../../crates/made-terminal/tests/pty.rs), and `private_cwd_sink_reports_without_any_terminal_output_and_keeps_profiles` and `real_installed_shells_preserve_startup_files_and_emit_local_reports` in [`shell_integration.rs`](../../crates/made-platform/tests/shell_integration.rs); compare against clean HEAD before treating them as regressions. On the same host the timing-sensitive `claude_agents::agents_are_listed_only_after_input_or_a_title_change` in `made-app` also failed on clean HEAD (2026-11-28); rerun it alone before blaming a change. Likewise `preview_refresh::oversized_file_is_reclassified_with_size_and_limit` in [`made-explorer`](../../crates/made-explorer/tests/preview_refresh.rs) used to time out under FSEvents-heavy parallel load (5-45 s stream setup) and now waits up to 60 s, and the `made-app` `workspace_tabs` preview tests are load-flaky and also fail on clean HEAD; rerun them alone.
- Workflow: [`ci.yml`](../../.github/workflows/ci.yml).

## Window chrome and egui hit testing

- egui 0.37 lets a click-only widget above a drag widget keep the click while the drag reaches the widget below (`hit_test.rs` `hit_test_on_close`). A control over a tab, or a large window-drag handle under controls, would start the wrong drag: overlapping targets must sense both click and drag, or be geometry-disjoint. The title-bar drag handles are disjoint rectangles, not one band-sized widget.
- `Sense::click_and_drag()` is focusable. Use `Sense::CLICK | Sense::DRAG` for regions that must not be Tab stops (band handles, resize ring).
- winit's macOS `WinitView` inherits `mouseDownCanMoveWindow` = YES, so content drags can move a window with a transparent title bar. `made-platform` overrides it to NO once; the `BOOL` encoding comes from `Bool::ENCODING` because it differs between arm64 and x86_64. The app moves the window itself via `ViewportCommand::StartDrag`.
- `TerminalView::process_pointer` reads raw input events, so it ignores presses, moves and releases of a drag owned by another widget (`foreign_drag`).
- egui-winit refreshes `ViewportInfo.maximized` only off macOS; the macOS zoom toggle calls `NSWindow::zoom` through `made-platform`.
- `cross_platform.rs` forbids `cfg(target_os)` and `[target.*]` outside `made-platform`, so OS calls for window chrome live there.
- Headless egui double-click tests must advance time first (`double_click_at` in `ui_model.rs`), or the click joins an earlier press sequence.
- egui `animate_bool*` returns the target on an id's first call, so a fade-in from nothing needs its own start timestamp (`motion_time` in `ui.rs`).
- Sources: [`window_chrome.rs`](../../crates/made-app/src/window_chrome.rs), [`made-platform window_chrome.rs`](../../crates/made-platform/src/window_chrome.rs), [`terminal_view.rs`](../../crates/made-app/src/terminal_view.rs), [`cross_platform.rs`](../../crates/made-platform/tests/cross_platform.rs).
