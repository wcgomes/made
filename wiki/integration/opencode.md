# OpenCode Bridge

Made integrates OpenCode v2 through its official CLI/TUI plugin API and a per-workspace loopback WebSocket bridge. Made never launches OpenCode automatically: the user runs `opencode` in a Made terminal, or explicitly launches it from the Open workspace screen when it is detected on `PATH`, and the plugin loads from configuration injected into the terminal process (the user shell or a directly launched OpenCode TUI). The bridge carries normalized state and focus commands; it is not a remote API. Normative integration requirements live in [`spec.md`](../../specs/changes/archive/20261029-opencode-session-follow-v1/spec.md); field and protocol rationale is in [`design.md`](../../specs/changes/archive/20261029-opencode-session-follow-v1/design.md).

## Launching from Made

`made-platform::detect_programs` performs a metadata-only `PATH` lookup, over the program names of the integration list, on a background thread started at launch. It never spawns the program, verifies its version, or waits for a service, and empty or relative `PATH` segments are ignored rather than resolved against the current directory. Shell and explorer startup never depend on the result. A macOS Finder/Dock launch corrects `PATH` first; see [macOS GUI launch PATH](../runtime/terminal-first.md#macos-gui-launch-path).

The Open workspace launch bar follows the integrated-TUI catalog: Terminal first, then detected programs in catalog order OpenCode, Grok, then Claude Code. The OpenCode button keeps the vendored 16px `opencode.svg` and its launch injection, and starts the absolute path that the same lookup finds, never the bare name `opencode`, as the PTY child of a new tab in the effective launch path, with no shell first, while the current tab keeps running. Revealed About diagnostics use the same short row as Grok; the wording lives in `OpenCode diagnostics wording` of the [Grok session-follow spec](../../specs/grok-session-follow.md), and generic flows never name a program (`Program-neutral wording` in [`made-ui-ux.md`](../../specs/made-ui-ux.md)).

OpenCode ignores `BROWSER` and calls `open`/`xdg-open` directly, so its URLs open without the ask-before-open card; a `PATH` shim was rejected ([ADR 0011](../decisions/0011-browser-helper-url-socket.md)).


## Topology

```text
Made workspace tab
  terminal PTY
    user runs `opencode` (or the Open workspace launch bar starts it directly)
      OpenCode v2 TUI + app-owned plugin
        ws://127.0.0.1:<ephemeral>/made
          made-bridge (one listener per tab)
            normalized SessionSnapshot -> made-app root arbitration
```

Each workspace tab owns its listener, pane id, and 256-bit token. There is no shared multiplexed bridge. A second authenticated connection for the same pane replaces the first with close code `4409`; a cross-pane hello is rejected before replacement or state disclosure.

In an SSH workspace the same bridge runs inside the server-side companion, and normalized state reaches the client only over the SSH transport; the tab's label, icon, dots, and diagnostics come from that tab's remote integration and session state, never from the host. The client requests the companion's `Capabilities` after each attach. Remote transport reasons are program-neutral (SSH-09); OpenCode is named only once observed, and the mapping is `RemoteOpenCodeReport` in [`diagnostics.rs`](../../crates/made-app/src/diagnostics.rs). See SSH-06 in [`specs/ssh-remote-workspaces.md`](../../specs/ssh-remote-workspaces.md).

OpenCode v2 is not a single process. Default `opencode` uses a managed background service, while `opencode --standalone` still starts a private `serve --stdio --port 0`. Made does not own either service lifecycle and does not attach to the user's service. The Phase 0 full session-follow harness used `--standalone`; managed mode was load-tested only.

## Companion updates

The server-side companion ships under one app-owned version path. A missing version target is staged once after the per-server/version consent, and an existing same-version set that verifies exactly is reused without rewriting. A same-version target with missing, corrupt or different artifacts is never repaired silently: Made writes and deletes nothing, reports a sanitized update-required state naming the version and target, and waits for an explicit `Update companion` approval for the current attempt. An approved update writes all 14 shipped artifacts (see [Grok](grok.md#ssh-workspaces)) into a private temporary sibling, verifies every size, hash and required executable mode there, replaces the current version path through a rollback-safe swap, and removes the temporary and replaced app-owned directories, so per-build copies do not accumulate. A failure before the swap leaves the original byte-for-byte intact. A running companion, supervisor or terminal is never signaled and keeps its own OS process lifecycle, while later companion, Grok-install and Claude Code launches resolve the updated path and the next attempt verifies and reuses the updated set exactly.

Each release has a version path of its own, so every update would leave one more on the server. Contract: SSH-18 in [`ssh-remote-workspaces.md`](../../specs/ssh-remote-workspaces.md). The supervisor of a tab removes the releases older than itself in the background when it starts ([`old_versions.rs`](../../crates/made-platform/src/old_versions.rs)). It keeps one that a process still uses by its program, its arguments or its environment (a background Claude Code session keeps the plugin path of the version that started it), and one that a tab was opened with or that was stored within the last 10 minutes, since a connection may be about to start it. Known limit: with a home folder shared with other machines or containers, a tab open there loses its version. The Open workspace screen stores the version only once per app run (`screen_staged` in [`app.rs`](../../crates/made-app/src/app.rs)) and up to 0.8.2 did not recover when it was gone; since then a browse connection that ends makes the next one store it again.

Release rule: a new companion built for an unchanged version string is not silently re-staged. A same-version set that differs is `UpdateRequired` and waits for the user's `Update companion` approval; only a different version string gets a fresh path. A newer companion's additive `Capabilities` fields (`watch_dirs`, `start_shell`) would fail an older app, since `Capabilities` uses `deny_unknown_fields`. A release that changes the companion or its protocol must therefore ship in a release whose tag version is above 0.2.0 (every release has a strictly newer tag version).

A crashed or concurrent attempt is serialized by an owner-token lock, and the fixed `.replace` path preserves the original across a swap; the next attempt restores it before any other work and cleans only demonstrably dead-owned temporary state. Full requirements and scenarios are SSH-06 in [`specs/ssh-remote-workspaces.md`](../../specs/ssh-remote-workspaces.md).

## Plugin package

The plugin lives at [`plugins/opencode-made`](../../plugins/opencode-made/README.md) and must remain a directory package:

```text
package.json      exports "." (server no-op) and "./tui" (TUI entry)
index.ts          no-op server entry
tui.ts            TUI plugin entry; imports @opencode/plugin/tui and solid-js
src/integration.ts testable core; no OpenCode or Solid imports
src/protocol.ts   wire types, option validation, loopback URL check
```

OpenCode v2.1.4 did not load a bare `.ts` path in the Phase 0 probe; it loaded the directory package. The app-owned plugin path is resolved through [`made-platform::AppPaths`](../../crates/made-platform/src/lib.rs), checked to be inside the app-owned root, and injected as a package entry. Release builds require the package under `<install_root>/plugins/opencode-made`; development builds prefer a complete staged package, otherwise the repository package or `MADE_PLUGIN_DIR`.

## Configuration injection

The managed service reads its configuration (`OPENCODE_CONFIG_CONTENT` included) and its skill folders only when it starts, usually before Made does, so what a later launch sets there has no effect. So the browser skill does not go through it: the plugin attaches an instruction entry to each conversation on screen (`createBrowserNote` in [`integration.ts`](../../plugins/opencode-made/src/integration.ts)), which a running service takes at once. The entry is stored with the conversation and stays after Made is closed; subagent sessions do not inherit it: they know of the browser only when their parent tells them, as it did in the one session tried.

The quota of OpenCode Go has two sources for the same reason ([`usage.rs`](../../crates/made-chat/src/opencode/usage.rs)). When an OpenCode account pays (the provider's `integrationID` is `opencode`), the service tells it at `/api/experimental/usage/limits`, whoever started the service. When a Go key pays, it comes from a server plugin that Made injects, so it shows only once Made's own configuration started the service; the plugin gets nothing for an account. A button to restart the service was considered and dropped: it would stop conversations open elsewhere.

Made composes `OPENCODE_CLI_CONFIG_CONTENT` in memory for the launch; it never edits the user's `cli.json`:

1. Read the user's `cli.json` as a read-only base, if present.
2. Merge an existing `OPENCODE_CLI_CONFIG_CONTENT` overlay, if present. At the top level, plugin arrays are combined; nested objects merge and other values replace.
3. Force `tabs.mode: "on"` and `tabs.scope: "global"` for this launch so the plugin sees all open root sessions and worktrees.
4. Remove any pre-existing Made plugin entry, then append one package entry with namespaced options:

```json
{
  "plugins": [{
    "package": "/absolute/path/to/plugins/opencode-made",
    "options": {
      "made": {
        "bridgeUrl": "ws://127.0.0.1:54321/made",
        "token": "<per-launch secret>",
        "paneId": "pane-1",
        "protocolVersion": 1,
        "appVersion": "0.1.0"
      }
    }
  }]
}
```

Composition runs off the UI thread and fails open: if the base or overlay is invalid, the shell keeps its original environment, OpenCode runs without Made's plugin, and Diagnostics reports configuration failure rather than blocking the terminal. [`ConfigGuard`](../../crates/made-bridge/src/config_guard.rs) hashes the user config before the session and verifies it afterward; the hash is evidence, not a repair mechanism.

## Protocol

Transport is WebSocket at `ws://127.0.0.1:<ephemeral>/made`. The listener is always `127.0.0.1:0`; the path must be `/made`; the `Host` header must match the loopback authority and an `Origin` header is rejected. No state is emitted before authentication.

| Direction | Messages |
|---|---|
| plugin → app | `hello`, `state`, `focus_result`, `pong`, `error`, `goodbye` |
| app → plugin | `welcome`, `focus`, `request_state`, `ping` |

Handshake and limits implemented in [`server.rs`](../../crates/made-bridge/src/server.rs) and [`security.rs`](../../crates/made-bridge/src/security.rs):

- `hello` must arrive within one second of the accepted socket, covering the WebSocket handshake. Validation checks token, pane id, protocol major, and OpenCode major.
- Close codes: `4401` invalid token/pane/malformed hello, `4402` protocol or OpenCode version mismatch, `4403` handshake deadline, `4409` replaced by a newer authenticated connection, `1009` oversized message.
- Messages are capped at 256 KiB; snapshots at 64 sessions, 512-character titles, 4096-character paths, and 128-character IDs. A malformed frame closes with a protocol error; unknown fields are ignored.
- `revision` increases per sent snapshot and resets to `1` on a new authenticated epoch. The app discards stale revisions and coalesces one pending snapshot per epoch.
- `state` carries an optional nullable `viewDirectory` for the folder selected in OpenCode's Home/new-session view. It is additive within protocol major 1; older plugins omit it and older apps ignore it. The bridge validates it like a session directory.
- Heartbeat is every 5 seconds with a 3-missed-pong limit. Focus requests time out after 5 seconds and fail non-blockingly.
- The bridge never sends `goodbye`; the plugin tolerates one for forward compatibility.

## Plugin behavior

The React/Solid integration in [`src/integration.ts`](../../plugins/opencode-made/src/integration.ts) observes `context.ui.tabs.enabled()`, `context.ui.tabs.list()`, and `context.location` inside an injected reactive effect. Each tab's directory comes synchronously from `context.data.session.get(sessionID)`. Rapid changes are coalesced with a 60 ms debounce; full snapshots are sent on accepted change, `request_state`, and reconnect.

- `context.location` tracks the folder selected in OpenCode's Home/new-session view (also `/cd` and `/worktrees`), including before any session exists, and may briefly be `undefined` during synchronization. While tabs are enabled and no session is active, the plugin retains the last known value across that transient, validates it as an absolute local path within the protocol path limit, and sends it as optional `viewDirectory`; otherwise it sends `null`. An invalid path is treated as absent and reported as a non-fatal `error`; the plugin stays connected.
- `unread` is derived as `promptPulse > 0` because OpenCode v2.1.4 exposes no unread field; `attention` is the real attention signal.
- Before focusing, the plugin checks the current tab list. A closed or missing session returns `focus_result {ok:false, error:"session not open"}` and is not reopened.
- Unexpected closes reconnect with bounded exponential backoff (100 ms base, 5 s cap, jitter). Auth/protocol rejection, replacement, and fatal plugin-error closes are terminal for that instance; `1008`/`1009` retries are limited to three consecutive attempts.
- Backoff and fatal-rejection budgets reset only after a connection has held both `welcome` and a sent state for five seconds.
- The plugin never logs the token; error text is truncated and token-redacted. It does not run shell commands or read arbitrary files.

## Observed OpenCode API divergences

The Phase 0 gate ran against OpenCode v2.1.4; sessionless `context.location` behavior was verified on OpenCode v2.2.0. These are the durable differences from the original design:

| Assumption | Observed |
|---|---|
| Import `@opencode/plugin` | TUI plugins import `@opencode/plugin/tui`; `@opencode/plugin` is the server plugin API. |
| `tabs.list()` includes `unread` | No `unread` field; returns `sessionID`, `title`, `active`, `promptPulse`, `attention`, `busy`, `renaming`. |
| `session.get()` is async | Synchronous and reactive in 2.1.4. |
| `tabs.focus()` focuses only open tabs | It can open a closed tab; the plugin now checks the list and refuses closed sessions. |
| `context.location` is only the launch cwd | Reactive to the folder selected in OpenCode's Home/new-session view (also `/cd` and `/worktrees`), not the launch directory. `process.cwd()` is the launch directory; per-tab directories come from `session.get().location.directory`. |
| A `.ts` file can be injected | A directory package with `tui.ts` loads; a bare `.ts` entry did not. |
| `tabs.enabled` is enough | Current settings are `tabs.mode` (`on`/`auto`/`off`) and `tabs.scope` (`cwd`/`global`); legacy `tabs.enabled` is still accepted. |
| Focus changes state atomically | A transient `activeSessionID: null` (~20 ms observed) can occur during transitions; the app must tolerate it. |

The plugin is pinned to this observed surface. Bridge protocol version gates major drift, but minor OpenCode API changes remain a risk; failures should surface as `unsupported` or `degraded` rather than crashing the TUI.

## Managed versus standalone

- **Standalone (`opencode --standalone`):** the TUI starts a private `serve --stdio --port 0`. The Phase 0 gate used this to avoid the user's service on port 49374.
- **Default managed mode:** OpenCode uses a managed background service. A separate isolated load probe showed the plugin loads, but full session follow was not repeated in managed mode.
- **Made's position:** the terminal runs the user's command; Made does not choose the topology, launch a service, or attach to one. A managed service may outlive Made and may conflict with another user service; that is OpenCode-owned behavior.

## Evidence and limits

- Plugin tests pass, plus typecheck (`plugins/opencode-made`).
- Phase 0 gate: 19/19 gate plus 5/5 supporting checks against OpenCode v2.1.4; see the [Phase 0 gate record](../records/20261025-phase-0-gate.md). The harness was removed after the gate.
- App-level live session switching on the revised terminal-first build is still pending; the current evidence for bridge/config/root precedence is test-level plus historical real-OpenCode runs.
- Connected view-directory follow is TUI-only; a folder selected in the OpenCode desktop app's own picker is not observable.
- WSL-hosted OpenCode, ACP, and other agents are out of scope.
- SSH remote workspaces are covered by [`specs/ssh-remote-workspaces.md`](../../specs/ssh-remote-workspaces.md). Made does not depend on tmux; the native supervisor is the chosen mechanism. Remote tab presentation and diagnostics consume that tab's remote integration and session state, never the host's. Host-companion tests run over a real loopback `sshd` with the release companion; the live plantsuite/native GUI matrix remains pending, and no external-server validation is claimed.

Related: [Security](../security.md), [Runtime terminal-first](../runtime/terminal-first.md), [Phase 0 record](../records/20261025-phase-0-gate.md).
