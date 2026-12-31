# Build and Test

Local development uses the Cargo workspace plus the TypeScript plugin. The Phase 0 gate harness has been removed. The binary target is `made-app`; the product/CLI name is `made`, and an installed build is expected to be named `made`. See [`Cargo.toml`](../../Cargo.toml) and [`README.md`](../../README.md).

## Prerequisites

| Tool | Requirement |
|---|---|
| Rust | Stable via `rustup`; `rust-toolchain.toml` selects stable with `clippy` and `rustfmt`. |
| Node.js | 24.x for the plugin. |
| OpenCode | Optional v2.1.4+ native distribution. Only used when the user runs `opencode`; WSL-hosted OpenCode is out of scope. |
| git | Optional: branch/worktree metadata, diffs and branch switch/create/delete; missing git degrades git features only. Git 2.54+ config-defined hooks are disabled per hook ([Security](../security.md#hardened-git-writes)). |
| Display/GPU | Real X11/Wayland desktop, native macOS/Windows, working wgpu backend. CI installs X11/Wayland/EGL/GL/Vulkan development packages on Linux. |
| Shells | bash verified; zsh/fish/PowerShell source/unit coverage; cmd/unknown explicit fallback. |

## Build and run

```bash
cargo check --workspace
cargo build --workspace

# Explicit workspace (native window)
cargo run -p made-app -- /path/to/workspace

# No argument: platform-resolved home workspace
cargo run -p made-app

# Open workspace screen (--picker)
cargo run -p made-app -- --picker

# --picker with an explicit path: explicit path wins
cargo run -p made-app -- --workspace /path/to/workspace --picker

# CI-style smoke: create window, pump frames, print marker, exit
cargo run -p made-app -- --smoke-test

# Smoke with a workspace and duration
cargo run -p made-app -- --smoke-test 2500 /path/to/workspace
```

`--smoke-test` without a workspace stays on the Open workspace surface and starts no workbench. With a workspace it starts the real workbench and can read real app paths/config; isolate user state for developer smoke:

```bash
root="$(mktemp -d)"
mkdir -p "$root/home" "$root/tmp"
HOME="$root/home" \
XDG_CONFIG_HOME="$root/home/.config" \
XDG_DATA_HOME="$root/home/.local/share" \
XDG_STATE_HOME="$root/home/.local/state" \
XDG_CACHE_HOME="$root/home/.cache" \
TMPDIR="$root/tmp" \
  cargo run -p made-app -- --smoke-test /path/to/workspace
```

For X11 under Xvfb, unset `WAYLAND_DISPLAY`; use `LIBGL_ALWAYS_SOFTWARE=1` and `WINIT_UNIX_BACKEND=x11` for software rendering.

## Tests

```bash
cargo test --workspace
cargo nextest run --workspace   # what CI runs; about 2.6x faster locally
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings

# Focused app suites
cargo test -p made-app --test ui_model
cargo test -p made-app --test workspace_tabs
cargo test -p made-app --test launch_workspace
cargo test -p made-app --test session_follow
cargo test -p made-app --test read_only_ui
cargo test -p made-app --test performance

# Real OpenCode TUI through the PTY when installed; skips otherwise
cargo test -p made-app --test opencode_tui -- --nocapture
```

Plugin:

```bash
cd plugins/opencode-made
npm install
npm test          # node --test tests/lifecycle.test.ts
npm run typecheck # tsc --noEmit
```

Phase 0 gate (historical; Linux, OpenCode v2, Node 24, tmux):

The spike harness was removed after the gate passed. Outcomes are preserved in the [Phase 0 gate record](../records/20261025-phase-0-gate.md), with integration details in [OpenCode bridge](../integration/opencode.md). The gate was integration evidence, not an app UI/revision pass.

## Test a release build locally

`cargo run --release` starts `target/release/made-app` with no `plugins/` directory next to the binary, so the integrations show degraded. To test the installed layout, build the binaries in release and stage them the way [release CI](release-ci.md) does. The stage directory must not exist yet; the script refuses to overwrite it.

```bash
TARGET="$(rustc -vV | sed -n 's/^host: //p')"   # e.g. aarch64-apple-darwin
cargo build --release --locked -p made-app --target "$TARGET"
cargo build --release --locked -p made-grok-hook --target "$TARGET"
cargo build --release --locked -p made-claude-hook --target "$TARGET"
cargo build --release --locked -p made-antigravity-hook --target "$TARGET"
cargo build --release --locked -p made-codex-hook --target "$TARGET"
cargo build --release --locked -p made-platform --bin made-browser --no-default-features --target "$TARGET"
cargo build --release --locked -p made-platform --bin made-desktop --no-default-features --features desktop-helper --target "$TARGET"
python3 .github/scripts/fetch-agent-browser.py --target "$TARGET" --out dist/browser/agent-browser
python3 .github/scripts/fetch-agent-desktop.py --target "$TARGET" --out dist/desktop
python3 .github/scripts/stage-desktop-package.py --profile release --target "$TARGET" \
  --app "target/$TARGET/release/made-app" \
  --hook "target/$TARGET/release/made-grok-status" \
  --claude-hook "target/$TARGET/release/made-claude-status" \
  --antigravity-hook "target/$TARGET/release/made-antigravity-status" \
  --codex-hook "target/$TARGET/release/made-codex-status" \
  --browser-helper "target/$TARGET/release/made-browser" \
  --agent-browser dist/browser/agent-browser \
  --desktop-helper "target/$TARGET/release/made-desktop" \
  --agent-desktop dist/desktop \
  --stage dist/stage
```

On Windows the binaries end in `.exe`. Run `dist/stage/made-app` from a normal terminal, for example `open -a Terminal dist/stage/made-app` on macOS, never from inside a Claude Code session: the inherited `CLAUDE_*` variables (such as `CLAUDE_CODE_CHILD_SESSION`) make a nested Claude Code disable transcripts and the agent view, which invalidates Claude Code integration tests.

When an agent must launch the GUI from its Bash tool for a visual check, unset every `CLAUDE*`/`CLAUDECODE` variable and start the binary in its own session, for example `nohup env -u <each CLAUDE* var> /usr/bin/python3 -I -c 'import os,sys; os.setsid(); os.execv(sys.argv[1], sys.argv[1:])' target/debug/made-app > <log> 2>&1 < /dev/null & disown`. Plain `nohup … & disown` leaves the app in the tool shell's process group, so it later exits; macOS has no `setsid` command.

A terminal launch inherits the shell's `PATH` and does not reproduce a macOS Finder/Dock launch (see [macOS GUI launch PATH](../runtime/terminal-first.md#macos-gui-launch-path)). Reproduce one by opening the installed app, or with `env -i HOME="$HOME" SHELL="$SHELL" PATH=/usr/bin:/bin:/usr/sbin:/sbin <binary>`.

## Test SSH locally with a CI-built companion

A local release build has no `remote/` stage, so SSH browsing and launches fail with a missing companion. To test against a real server without building the Linux companion yourself:

- Download the `ssh-companion-<triple>` artifact from a CI run ([`ci-ssh-remote.yml`](../../.github/workflows/ci-ssh-remote.yml); the macOS one only from a manual run) and put its 37 files, and the server platform's `agent-browser` for the browser, in `target/release/remote/<triple>/` (the lookup is `remote/<target>/` beside the executable, in [`ssh_servers.rs`](../../crates/made-app/src/ssh_servers.rs)).
- Build the helpers next to `target/release/made-app`: `cargo build --release -p made-platform --bin made-askpass --bin made-open --no-default-features --locked`.
- The client does not version-check the companion beyond `APP_VERSION`, so an artifact from a different commit of the same version is accepted; use one from the commit under test.
- Avoid `cargo clean`: it deletes the staged companion and helpers.

The chat over SSH has a test against a real server with OpenCode, [`remote_chat_real.rs`](../../crates/made-app/tests/remote_chat_real.rs); its head says how to run it. A Linux container with `sshd` serves as that server: OpenCode has models that need no sign-in, so no credential goes into it. Build the companion inside with `stage-companion.sh` ([scripts](../../.github/scripts/stage-companion.sh)), which skips the glibc 2.31 rule of releases. Terminals that go on after their tab have one too, [`remote_terminal_real.rs`](../../crates/made-app/tests/remote_terminal_real.rs), which needs no agent on the server. In a debug build each connection there took about 12 s (seen 2026-12-31).

What the installed agents (all but OpenCode) do after Made quit has a test with the real programs, [`quit_real.rs`](../../crates/made-app/tests/quit_real.rs), which uses the signed-in accounts. A program that gets the user's home in such a test must not keep the test's `XDG_*` variables: Claude Code then installs its update in the test's folder and points the user's own `claude` there (seen 2026-12-31). Nor may Made's `plugin install` reach it, and Shift+Tab in Grok changes the user's `config.toml`.

## Offscreen visual checks

On macOS an agent session usually lacks screen-capture permission. Render a frame offscreen instead: run the egui frame, apply the output `textures_delta` to a CPU texture store, call `ctx.tessellate`, and rasterize the meshes on the CPU to a PNG. Without a native backdrop the fallback glass renders opaque, so such captures prove layout and tokens, not vibrancy; native-backdrop visuals still need a real window.

## Environment switches

| Variable / switch | Effect |
|---|---|
| `MADE_NATIVE_BACKDROP=auto` | Default (also unset/unrecognized): attempt native macOS vibrancy/Windows 11 Acrylic (22H2+) once on the first UI frame. Linux/unsupported falls back to in-app glass. |
| `MADE_NATIVE_BACKDROP=off` | Skip the native attempt; use in-app glass with `applied=false` and the disabled reason. Useful for deterministic headless runs. |
| `MADE_SMOKE_TEST_MS` | Enables smoke mode with a duration when the CLI flag is absent (minimum 50 ms). |
| `MADE_PLUGIN_DIR` | Development-only plugin directory override. Release overrides must canonicalize inside the install root. |
| `TRANSLUCENT_WINDOW` | Code constant in [`theme.rs`](../../crates/made-app/src/theme.rs); `false` makes the window opaque and disables transparency. |
| `MADE_SHELL` | Test-only wrapper used by E2E harnesses to run a fake/real OpenCode under the Made PTY. |

Headless example with native backdrop disabled:

```bash
MADE_NATIVE_BACKDROP=off \
DISPLAY=127.0.0.1:99 LIBGL_ALWAYS_SOFTWARE=1 WINIT_UNIX_BACKEND=x11 \
  target/debug/made-app --smoke-test 2500 /path/to/workspace
```

## Display dependencies on Linux

CI installs `libxkbcommon-dev`, `libwayland-dev`, `libx11-dev`, `libegl1-mesa-dev`, `libgl1-mesa-dev`, and `libvulkan-dev`; smoke jobs also use Xvfb or headless Weston and a software Vulkan/GL backend. Xvfb has no window manager and cannot validate native input, IME, clipboard, or OpenCode TUI interaction.

## Related

- [Test strategy](../testing/strategy.md)
- [Platform matrix](../testing/platform-matrix.md)
- [Release and CI](release-ci.md)
- [Architecture](../architecture.md)
