# Terminal-First Runtime

A Made workspace starts as a real shell and explorer in a folder. OpenCode is optional and starts only when the user runs `opencode` in that terminal or explicitly launches it from the Open workspace screen. This page records the runtime behavior implemented in [`app.rs`](../../crates/made-app/src/app.rs), [`workbench.rs`](../../crates/made-app/src/workbench.rs), [`session_follow.rs`](../../crates/made-app/src/session_follow.rs), [`integrations/`](../../crates/made-app/src/integrations/mod.rs), and [`made-platform`](../../crates/made-platform/src/lib.rs). Normative behavior is owned by [`specs/opencode-session-follow.md`](../../specs/opencode-session-follow.md) with the historical v1 design at [`design.md`](../../specs/changes/archive/20261029-opencode-session-follow-v1/design.md) for rationale.

## Launch and default workspace

| Launch input | Result |
|---|---|
| `--workspace <path>` or positional folder | Explicit folder wins over `--picker`; opens a normal workspace. |
| `--picker` | Open workspace screen only; no shell or explorer until a launch button is activated. |
| No workspace argument | Platform-resolved home opens as a normal workspace. |
| Missing/unreadable/unresolvable home | Visible non-blocking error, terminal-only fallback in a usable directory, no blocking screen, no crash. |
| `--smoke-test` without a folder | Test-only Open workspace surface; never starts a real home shell. |

An explicit workspace does not require OpenCode installation, detection, a version wait, plugin readiness, a probe, or automatic launch. The [Open workspace screen](../ui/layout-and-controls.md#open-workspace-screen) is also the add-workspace (`+`) surface and the state after the final tab closes.

Launch buttons follow the integrated-TUI catalog: Terminal first, then detected programs in the order of the static `PRODUCT` list in [`integrations/mod.rs`](../../crates/made-app/src/integrations/mod.rs) (OpenCode, Grok, Claude Code); root precedence is separate (see Root precedence). A TUI starts from its absolute path, never the bare name, as the PTY child of a new tab in the chosen folder or worktree (the effective launch path): no shell first, and the current tab keeps running. OpenCode keeps its launch injection; Grok gets no plugin config or Grok config write; Claude Code gets no arguments and no config edit, and its session-only plugin is composed into the environment (see [Claude Code](../integration/claude-code.md)). Launch contracts: `Open Workspace Launch Bar` in [`made-ui-ux.md`](../../specs/made-ui-ux.md) and AIA-07 in [`agent-integration-architecture.md`](../../specs/agent-integration-architecture.md). Detection is a metadata-only `PATH` lookup on a background thread started at launch; it never spawns the program, never verifies its version, and never delays shell or explorer startup. On macOS a Finder/Dock launch first corrects `PATH` (see macOS GUI launch PATH).

The home/`--picker`/explicit-path policy is an accepted product decision; see [ADR 0005](../decisions/0005-home-default-startup.md). Implementation lives in [`workspace.rs`](../../crates/made-app/src/workspace.rs) and [`cli.rs`](../../crates/made-app/src/cli.rs).

## macOS GUI launch PATH

Status: shipped in v0.1.2 (PR #20). v0.1.1 lacks it: a Finder/Dock launch shows no OpenCode, Grok or Claude Code in the catalog, and Claude Code explorer follow (`/cd`, agent view) silently does nothing because the bare-name `claude` lookup fails. That was the root cause of follow not working in Finder/Dock-launched v0.1.1 builds (a terminal launch had a full `PATH`); check `PATH` first when a Finder-launched build misses a CLI that works from a terminal.

- A Finder/Dock launch inherits launchd's `PATH` `/usr/bin:/bin:/usr/sbin:/sbin`, which hides user-installed CLIs (`~/.local/bin`, `~/.opencode/bin`, `~/.grok/bin`, Homebrew).
- First thing in `run()`, `made_platform::adopt_login_shell_path` acts only when `PATH` is unset, empty or exactly that launchd default; terminal launches (at least `path_helper`'s `PATH`), Linux and Windows are untouched.
- It runs `$SHELL -ilc` (absolute executable `SHELL`, else `/bin/zsh`) with stdin null, in its own process group, and reads `PATH` between per-call sentinel markers. It is interactive because many users export `PATH` only in `~/.zshrc`. The probe sets `MADE_RESOLVING_SHELL_ENV=1`, so rc files can skip heavy work and a nested Made skips the probe.
- After ~3 s the shell's process group is killed; on timeout or unparseable output the inherited `PATH` is the base. Missing fallback dirs are then appended: `$HOME/.local/bin`, `.opencode/bin`, `.grok/bin`, `.cargo/bin`, `/opt/homebrew/bin`, `/usr/local/bin`.
- The process `PATH` is set once, before any thread starts (it mutates the environment). Detection stays a plain `PATH` lookup and PTY children inherit the corrected `PATH`.
- Accepted cost: a Finder/Dock launch waits for the user's interactive rc files, bounded by ~3 s. Manual reproduction: [Build and Test](../operations/build-and-test.md#test-a-release-build-locally). Source: [`macos.rs`](../../crates/made-platform/src/macos.rs).

## Shell cwd reporting

`made-platform::shell_integration` prepares a launch-local plan for supported shells. It sources the user's real startup files and appends an app-owned OSC 7 emitter without writing the user's files. The launch plan can carry environment and arguments for paths; it does not interpolate commands into the running shell. Besides the report at each prompt there is one when the shell's folder changes while a command runs (zsh `chpwd_functions`, fish `--on-variable PWD`, bash wrappers of `cd`, `pushd` and `popd` unless the user has their own). It is marked (`OSC 7;+file://…` locally, the companion's `cd-report` over SSH), counts only after `CWD_SETTLE` and is never taken for a prompt, which Claude Code presence relies on. PowerShell and cmd report at the prompt only.

| Shell | Current capability |
|---|---|
| bash | Verified with a real installed shell, including spaces/Unicode, profile preservation, and unchanged rc hash. |
| zsh | Source/unit coverage; real installed-shell run pending. |
| fish | Source/unit coverage; real installed-shell run pending. |
| PowerShell/pwsh | Source/unit coverage; real installed-shell run pending. |
| `cmd` (Windows only) | Launch-local OSC 7 through a `PROMPT` environment variable (`$E]7;file://localhost/$P$E\` plus the user's `PROMPT`, or `$P$G`); no files written, and `/d` is the only extra argument allowed. `made-terminal` accepts the raw cmd `$P` path form (explicit `localhost`, `X:\`) and then applies the existing local-path checks. Native Windows run pending; a cmd AutoRun that resets `PROMPT` defeats it. |
| Unknown / restricted launch | Explicit unsupported capability and reason; shell remains usable at the latest known cwd or launch folder. |

`made-terminal` validates OSC 7 as a bounded local absolute path, decodes URI escapes/Unicode, and rejects remote, relative, malformed, or oversized data. Cwd is never derived from terminal titles, prompts, or injected discovery commands. The latest validated shell cwd is retained independently of OpenCode.

## SSH remote runtime

Contracts live in [`specs/ssh-remote-workspaces.md`](../../specs/ssh-remote-workspaces.md); this section records implementation facts that are not visible from one file.

- Selecting an SSH host on the Open workspace screen opens a screen-scoped browse grant (SSH-12), separate from every tab's root grant; trust boundary in [Security](../security.md#remote-browse-grant). [`remote_workspace.rs`](../../crates/made-app/src/remote_workspace.rs) must never touch the host filesystem: `tests/remote_workspace.rs` fails on `PathBuf::from(`, `std::fs`, `.canonicalize(` or `GitRunner` in that file, so remote path keys go through `open_workspace::remote_key`.

- Remote shell cwd arrives as companion `ShellCwd` frames, not OSC 7. The workbench `pump_remote_client` routes them before the `waiting_attach` match, and the supervisor re-emits the cwd on reattach.
- `tick_remote` returns before the local idle repaint cadence, so any new remote event source needs an explicit wake through `RemoteClient::set_wake`.
- Remote PTY locale: the supervisor ensures a UTF-8 `LC_CTYPE` chosen from the server's `locale -a`; it never invents one and leaves `LC_ALL` untouched. It prefers `C.UTF-8` and checks an existing UTF-8 locale against `locale -a`.
- Local PTY locale: `with_utf8_ctype` in [`workbench.rs`](../../crates/made-app/src/workbench.rs) gives the main spawn and the fallback-cwd retry a UTF-8 `LC_CTYPE` (not on Windows). A non-empty `LC_ALL` is left alone even when not UTF-8, since it overrides `LC_CTYPE`. Otherwise the first non-empty of `LC_CTYPE`/`LANG` is trusted by name if it says utf-8/utf8; else `LC_CTYPE` comes from the cached host `locale -a`, preferring `en_US.UTF-8` (macOS `ssh_config` `SendEnv LC_*` forwards it, and older servers lack `C.UTF-8`), then `C.UTF-8`, then the first UTF-8 entry. Nothing is invented when none is installed. Why: macOS `/bin/bash` 3.2 readline drops 8-bit input (`é`) without a UTF-8 locale, and Finder-launched apps get no `LANG` from launchd.
- Local and remote differ on purpose: macOS `locale -a` lists `C.UTF-8` and `en_US.UTF-8` but not plain `UTF-8`, which libc accepts and Terminal.app sets, so the local check trusts the name. Shared code is [`locale.rs`](../../crates/made-platform/src/locale.rs); `made-remote` re-exports `ensure_utf8_locale`/`installed_locales` from it.
- Reattach: the resnapshot carries SGR attributes, and a rows-1 resize nudge forces full-screen children to redraw. It no longer emits `ESC[2J`, which pushed a blank line into the client's scrollback that a taller pane later pulled back as a blank first row; `paint_history` scrolls history in explicitly instead.
- Remote TUI exit ([`ssh-tui-exit-shell`](../../specs/changes/archive/20261128-ssh-tui-exit-shell/proposal.md), decision index there): a clean exit of a launch-bar TUI starts the follow-up shell in the same pane through the additive `StartShell`/`ShellStarted` operations. They are gated on `Capabilities.start_shell`, not `helper_version`: the version is still 0.2.0, so it cannot protect an already-released helper, which would treat the unknown op as a fatal decode error. The shell's environment equals a fresh `Terminal SSH` shell via `launch::compose`, with the OpenCode bridge and Claude spool created lazily. An unclean end while the link is alive shows `Open shell`; transport loss keeps Reconnect. Nothing local ever runs in a remote tab (the old remote banner Reconnect used to spawn a local shell).
- Rules behind it: the supervisor reports a child's exit once per child and attachment (it used to resend `TerminalExit` every loop pass), and `TerminalExit` travels the data lane. A client reset (`reset_pending`, the root-change reset) discards pending replies, so a state change a reply carries must also be applied on every alternative path: `child_replaced()` on every shell adoption, `rearm_shell_start` after a root change. "Link alive" for a remote tab means Connected or Exited. Reattach adoption relies on `Capabilities.shell_cwd` being true only once the follow-up shell runs.
- Remote live refresh: companion watch notifications are a stream after the ack. Pushes were once rejected as Identity errors and silently dropped. Each expanded folder gets a non-recursive `WatchDir`/`UnwatchDir` (cap `MAX_DIR_WATCHES` = 32; order: root, the open preview's folder, the folder of the open diff's file, then expanded folders newest first), plus git-dir watches reported as `GitChanged`, gated on `Capabilities.watch_dirs`; an older companion falls back to the root-only `Watch`. Replaced or moved watched directories are re-armed.
- Refresh pacing: the safety-net refresh runs only while the tab is visible (3 s for uncovered, 15 s for covered folders); hidden tabs only mark dirty. Git reads are spaced `max(500 ms, 2×last)` up to 5 s, with back-off for repos that refuse. Workspace in-flight budget is 14 against the client's 16, and `Limit` is back-pressure, never a disconnect. `GitReads` run on one serial thread and skip stale epochs/generations. After a write the app itself made (a finished discard), `note_written` clears the gap so Git is read at once.
- Open file under refresh ([`remote_workspace.rs`](../../crates/made-app/src/remote_workspace.rs), [`workbench.rs`](../../crates/made-app/src/workbench.rs)): a file held by unsaved edits is never closed by a listing, and a truncated listing never proves a file absent. Closing would release its folder's watch and re-watching would stale the listing again, which caused endless requests for a deleted file; a listing re-reads the held file only when it says something else than the last read did; a notification for the file and the safety net (15 s, 3 s where no watch covers the folder) read it as any open file. An open image or font is never transferred again by the safety net (a read moves all its bytes and restarts the picture): a watch keeps it current, otherwise it is marked stale until a change or Refresh.
- Open diff under refresh: it follows its own file and is read again only for a changed Git status, its file or its folder's reload, plus the safety net. A hidden tab collects reasons and sends nothing. Git projection entries are emptied while a refresh is Loading, so the status hash is compared only when Freshness is Current. A timed-out `DiffRead` can keep the server's heavy worker busy (`Cancel` stops neither a running git nor its worker, it only drops the answer), so the client rests after a timeout, doubling from 30 s to 5 min: the safety net's reads rest after one timeout, any reason after two in a row; a new connection forgets it. The diff is closed by a root change, as locally; selecting the same root again is not one. On SSH a generation change is not always a root change, so the client compares the folder, through a counter of moves to another folder (`root_moves()` in [`remote_workspace.rs`](../../crates/made-app/src/remote_workspace.rs)).
- SSH root changes ([`remote_workspace.rs`](../../crates/made-app/src/remote_workspace.rs)): one root change is on its way at a time and only the root asked for last is sent after its answer (`next_root`); a change that another waits for times out after 10 s (`RPC_BOUND`), one alone after 120 s (`RPC_TIMEOUT`), and a late answer to a request that is over is ignored. A change lost with the connection is not replayed: `disconnect` keeps the root it asked for (`lost_root`) and the resnapshot settles it on reattach. After `reset_pending` and `set_root`, which drop every in-flight reply, the helper's capabilities are asked again while still unknown (`ask_capabilities_again` in [`workbench.rs`](../../crates/made-app/src/workbench.rs)). The reconnecting client is built with `workspace.root()`, not the launch folder. `RetainRoot`/`ReleaseRoot` do not time out while the client still holds them unsent. The named-generation rule for refusals is in [Security](../security.md#remote-root-generations).
- macOS FSEvents restarts its stream on every watch/unwatch (seconds under load, events lost), so a registration burst is followed by one coalesced server rescan. Measured: nested write about 0.2 s on the companion (0.24 s end to end), `git add` 0.15-0.4 s. Known limits: a change in an unexpanded folder reaches git only via the 3 s net; Linux inotify `DELETE_SELF`/`MOVE_SELF` re-arm is not verified on Linux.
- Open decisions about a clean file view over SSH (current behaviour, not settled): a listing that says the previewed file is missing closes the preview, where a local tab keeps the page (`remote_workspace.rs`, the `!held && !listed && !truncated` branch); for a file held by unsaved edits the `listed == missing` guard avoids endless requests. A clean file view also closes after a silent reconnect, because the resnapshot clears the preview and the open file (`clear_root_projection`); only a kept document survives it.
- Closing an SSH tab: closing threads die with the process, so what must reach a server at quit is waited for in `AppModel::shutdown` ([`app.rs`](../../crates/made-app/src/app.rs)), all tabs together within 2 s (`CLOSE_TIMEOUT`). Confirmed queued writes go out before `Close`, which has a slot of its own (`reset_for_close` in [`client.rs`](../../crates/made-remote/src/client.rs)). Known limit: a permanent deletion running on the server when `Close` arrives is not waited for (the supervisor drains only a git write, `write_running`), so it stops half way when the supervisor ends.
- Reattach requests the previous pane's size (`remote_open_size()` in [`workbench.rs`](../../crates/made-app/src/workbench.rs)), not the 120x36 default, so the supervisor's redraw nudge repaints the TUI at its real size. A second resize after reattach corrupted TUI rendering.
- The companion frontend (`made-remote --stdio`) exits promptly when the supervisor closes the socket (a blocked stdin read no longer keeps it alive) and exits 0 after a confirmed `Closed` or when the client ends stdin; any other end is non-zero and surfaces as `SshFailureKind::Io` ("ssh connection failed"), so a frontend relay error still looks like a network drop; it prints `made-remote: attachment ended: <step>, <io error kind>` on stderr first. Exit 76 with `MADE-SESSION-UNAVAILABLE` is the separate `SessionUnavailable` class, but only for an Attach whose runtime directory holds no endpoint; an older companion exits 1 and is retried like any loss, and so is a stale endpoint left by a dead supervisor (server or container restart), a known limit. The relay treats write `TimedOut`/`WouldBlock`/`Interrupted` on the 2 s socket send timeout as backpressure (byte-exact retry, 120 s no-progress limit, matching the 120 s heartbeat/RPC timeout); the read side retries only `Interrupted`.
- Defects found while chasing the field drops on a localhost devcontainer, all fixed: the VT state captured the primary screen at every ESC (a stall under heavy TUI output; it now captures only at the final byte of a `?1049h` entry), two Claude processes reporting one session id made a frame the wire refuses, and a late reply to a cancelled or expired request ended the attachment as an identity error (`State::abandoned` remembers the last 256 ids). None is confirmed as the cause of the field drops. The detached supervisor of a running session keeps its old binary until the tab is closed, but ssh starts the `--stdio` frontend on every attach, so frontend fixes reach an existing session at its next reattach.
- Order hazard: `take_observed_failure` first drains the client's queued replies and terminal output (`pump_remote_client`, `pump_remote_terminal`; the reply drain runs only while the client still reports itself connected) and only then acts on the ssh failure, so a refusal or child exit that arrived with the end is not turned into a retry. Each reattach attempt asks for `max(workspace epoch, client epoch) + 1`, also after an earlier attempt failed once its attach had reached the server.
- Silent reconnection: a tab that had attached retries by itself before the card shows ([`start_reconnect`](../../crates/made-app/src/workbench.rs) is shared with the Reconnect action); contract, budget and exclusions in the silent-reconnection paragraph of SSH-07 in [`ssh-remote-workspaces.md`](../../specs/ssh-remote-workspaces.md).
- The terminal core (alacritty) enters the alternate screen only on `?1049`; `?47` and `?1047` are ignored. The supervisor's primary-screen retention relies on that, and `tests/supervisor.rs` compares it against the core over every mode number, so a core that honours another mode fails there.
- On `Io` failures Made logs the last two sanitized lines of ssh stderr (at most 240 chars) as `ssh connection ended: …` in the local diagnostics log only; the card text stays program-neutral. Host and user names may appear in that local log; passwords cannot, since authentication goes through askpass. That log reaches disk only when the workbench shuts down, and its entries carry no timestamps (the record header has one unix time); Copy diagnostics gives the live buffer.
- These fixes are Linux-tested only; live-SSH validation is pending (see the [platform matrix](../testing/platform-matrix.md)).
- Editing, media, file operations, diffs, branch writes and discards reach SSH tabs through new companion operations (SSH-03/SSH-04 in [`specs/ssh-remote-workspaces.md`](../../specs/ssh-remote-workspaces.md)); a client never replays a write after reconnect. A document kept open across an automatic root change pins its old root on the server with `RetainRoot`/`ReleaseRoot` (one root at a time, honored only for a root that tab held). `reset_pending` keeps both, sent or not, and they go out once, in order and ahead of `RootSelect` ([`client.rs`](../../crates/made-remote/src/client.rs) `declared`); never send them again on the assumption that a reset dropped them. A branch write is `BranchWriteStart` plus `BranchWriteStatus` polling instead of one RPC. Trust: [Security](../security.md#hardened-git-writes).

## Root precedence

Precedence is each integration's declared rank (OpenCode 100, Claude Code 200, Grok 300; lower wins), never the position in `PRODUCT`. The OpenCode session channel owns the lowest rank; Claude Code and Grok report directories ranked against each other by a declared follow policy, with differences (unusable directory, behavior while outranked) kept in each integration module. See [Adding an integration](../integration/adding-an-integration.md) and [ADR 0009](../decisions/0009-static-integration-modules.md).

1. A connected OpenCode active session directory wins while an active session exists; an unavailable active directory is shown as unavailable, not replaced by the view directory or shell cwd.
2. Otherwise, a connected OpenCode view directory selected in the Home/new-session view wins while tabs are enabled, no session is active, and the directory is usable.
3. Otherwise, while OpenCode is not connected, the directory of this tab's most recent live owned Claude Code session (or its agent-view selection) wins, local or remote ([Claude Code SSH](../integration/claude-code.md#ssh)).
4. Otherwise, the directory of this tab's newest open Grok session wins, local or remote; a prompt in an older Grok session keeps the explorer there.
5. Otherwise, the latest validated shell cwd wins.
6. Otherwise, the launch folder (from the CLI or the Open workspace screen) or platform-resolved home.
7. A stale OpenCode root is never retained ahead of a newer shell cwd.

While OpenCode is authoritative, shell cwd reports continue to be recorded. A connected view directory applies only while tabs are enabled and no session is active; an absent view directory leaves the latest shell cwd or launch folder in effect, while an invalid, missing, or unreadable one falls back to the latest shell cwd, then the launch folder, and is reported in Diagnostics. The view directory is cleared when OpenCode disconnects or exits, when integration is unsupported, when session tabs become unavailable, or on a new connection epoch. On OpenCode disconnect or normal exit, the root returns to this tab's live Claude Code session, then its newest open Grok session, if one exists, otherwise the latest shell cwd; if no shell cwd exists, it returns to the launch folder. Shell-owned roots that are deleted or become unreadable are revalidated by a low-frequency background worker, marked unavailable once, and recover when the path returns. Agent-owned roots are unaffected by bad shell reports.

The root model distinguishes effective path, display name, source, git/worktree metadata, and availability. Root changes increment a generation, clear open preview, and invalidate stale tree/preview results. See [`session_follow.rs`](../../crates/made-app/src/session_follow.rs) and [`root_switch.rs`](../../crates/made-explorer/src/root_switch.rs).

## Workspace tabs and process lifecycle

`AppModel` holds an ordered list of live workspaces and one active id. Each `Workbench` owns its own:

- PTY/process session and shell bootstrap;
- terminal state and bounded output/scrollback;
- explorer root, generation, tree, watcher, and preview;
- bridge listener, token, pane id, and optional OpenCode connection;
- session map, focus state, explorer width/visibility, and left-surface mode.

Switching tabs marks the previous workbench invisible and the target visible, resets terminal focus/composition state, and never stops either process. Hidden workspaces continue bounded polling/output consumption and bridge liveness, but they do not paint grids. Preview input is isolated from its hidden terminal.

Closing a tab terminates/reaps only that workbench's process group, stops its listener/watchers, cancels pending loads, and releases its token/bootstrap state. Late callbacks are rejected by workspace id and generation. Closing the last tab shows the Open workspace screen and starts no shell or TUI. Window close shuts down all workbenches. There is no tab persistence across restart.

Process cleanup lives in `made-platform`:

- Unix captures the shell's process group, re-queries `tcgetpgrp` at cleanup to catch a foreground job after shell exit, skips PID 1/Made's group, and sends SIGHUP then SIGKILL.
- Windows workspace-scoped Job Object cleanup is implemented and cross-compiled; native runtime evidence is still pending. Immediate-child-only behavior is not claimed as full descendant cleanup.

## Clipboard paste

Terminals have no standard inbound image-clipboard channel, so Made cannot hand raw image bytes to the child process. `Cmd+V`/`Ctrl+V` with an image on the clipboard forwards `Ctrl+V` (`0x16`) so the child TUI — OpenCode, Claude Code, and similar agent TUIs — reads the image natively; text-only clipboards keep bracketed paste. `Cmd+Shift+V`/`Ctrl+Shift+V` saves the image as a PNG under `AppPaths::temp_dir/clipboard-images/` and pastes the absolute path, which agent TUIs that attach local image paths can consume. When both text and an image are present, the image wins. Native image forwarding shows no hint; in a remote tab the first successful image upload shows the one-time notice "Image uploaded to the server; its file path was pasted." Images are capped at 128 MiB RGBA and 16384 px per side. App-generated clipboard PNGs are pruned after 7 days and capped at 64 files; cleanup runs after a successful save and when a workbench starts, and the just-saved image survives. macOS is user-confirmed (2026-11-01); Linux X11/Wayland and Windows have not yet been tested, with no known defect. The contract is the Clipboard image paste and Clipboard image retention requirements in [OpenCode Session Follow](../../specs/opencode-session-follow.md).

## Clipboard copy (OSC 52)

Programs in local and SSH panes copy to the OS clipboard with OSC 52; the contract is "OSC 52 clipboard copy" in [OpenCode Session Follow](../../specs/opencode-session-follow.md) and SSH-05 in [`ssh-remote-workspaces.md`](../../specs/ssh-remote-workspaces.md).

- Path: alacritty `Event::ClipboardStore` → `TerminalCore::take_clipboard_store` ([`emulation.rs`](../../crates/made-terminal/src/emulation.rs)) → `TerminalPane::apply_clipboard_store` ([`terminal_view.rs`](../../crates/made-app/src/terminal_view.rs)), called each tick after the output pump.
- Queries are refused through `Osc52::OnlyCopy`; the remote supervisor discards stores, so only the client applies them. Selector, size (`PASTE_BYTE_LIMIT`) and latest-wins rules are in the spec.
- Residual: vte buffers a raw OSC sequence without bound before dispatch, so the 1 MiB limit applies to the decoded store, not to buffering.

## Replacing a TerminalCore

Anything that swaps in a new `TerminalCore` (`apply_resnapshot`, relaunch) drops state buffered in the old core's event listener: title, replies, bell, and the OSC 52 store. Take what must survive before the swap and carry it on the pane, as `TerminalPane.carried_clipboard_store` does; a store fed after the swap wins over the carried one.

## URL open requests

TUIs that run `$BROWSER <url>` get an ask-before-open card instead of a browser. Contracts: "URL Open Confirmation Card" in [`made-ui-ux.md`](../../specs/made-ui-ux.md), AIA-07 in [`agent-integration-architecture.md`](../../specs/agent-integration-architecture.md), and SSH-05/SSH-08/SSH-11 in [`ssh-remote-workspaces.md`](../../specs/ssh-remote-workspaces.md). Rationale: [ADR 0011](../decisions/0011-browser-helper-url-socket.md).

- Local: a core launch contribution (applied after every integration's, so it wins) sets `BROWSER` to the `made-open` helper beside the executable, plus `MADE_URL_SOCKET` and a per-launch `MADE_URL_TOKEN`. The helper ([`made-open.rs`](../../crates/made-platform/src/bin/made-open.rs)) validates the URL and sends `{token,url}` over a same-user Unix socket or named pipe; it exits 0 only on ack, otherwise the TUI prints the URL itself. App side: [`url_open.rs`](../../crates/made-app/src/url_open.rs).
- Remote: the supervisor symlinks `<runtime>/made-open` to `made-remote`, which runs in helper mode by argv0, and forwards `Operation::OpenUrlRequest` only to the attached client. Ack means queued, not shown; a request while detached is dropped and never replayed on reattach or resnapshot.
- Card: a dialog centered over the requesting pane's terminal body with a scrim; the grid is not resized, the whole pane body is excluded from terminal pointer input while it is up, and it never takes keyboard input, so keys keep reaching the TUI. Host whole on its own line, full URL scrollable, arming delays and the narrow-pane rule are in the spec. The host opener strips `MADE_URL_*` and restores `MADE_ORIGINAL_BROWSER`.
- Coverage: Claude Code and Grok honor `BROWSER`; OpenCode does not (it calls `open`/`xdg-open`), and a `PATH` shim was rejected. A `BROWSER` set in `~/.bashrc`/`~/.zshrc` overrides Made's, so no card appears. URLs are never logged.

## Bridge isolation

Each tab owns a separate loopback bridge and credential set. Events carry the owning endpoint and connection epoch. A snapshot, focus result, disconnect, or goodbye from another workspace is ignored; a cross-workspace hello is rejected before replacement or state disclosure. A stale epoch cannot overwrite a healthy workspace. See [Security](../security.md) and [OpenCode bridge](../integration/opencode.md).

## Optional OpenCode behavior

- Normal shell use is `inactive`, not degraded; detection is a background metadata lookup only, with no version wait, probe, or automatic launch.
- A valid plugin hello and snapshot move the tab to `connected`.
- A lost connection, heartbeat timeout, or plugin error moves it to `degraded` and resumes shell cwd.
- A protocol or OpenCode major mismatch is `unsupported`; the terminal remains usable.
- Sessions are observed only. Made does not create/merge/prune worktrees (it can delete a linked one from the Open workspace screen) or replace the OpenCode TUI.
- The optional session map is hidden by default and scoped to the selected workspace.

## Practical implications

- Do not make shell startup depend on OpenCode readiness or detection.
- Keep shell cwd valid while OpenCode is authoritative.
- Do not retain an agent root after disconnect.
- Do not share bridge state, tokens, preview state, or focus across tabs.
- When adding platform behavior, keep OS code in `made-platform` and preserve the per-tab shutdown boundary.

Related: [Architecture](../architecture.md), [Testing strategy](../testing/strategy.md), [ADR 0002](../decisions/0002-terminal-first-workspace-tabs.md).
