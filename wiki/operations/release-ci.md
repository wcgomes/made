# Release and CI

Made produces **unsigned development builds** on pull requests and by hand, and **unsigned, installable, self-updating releases** from `v*` tags (see [Releases](#releases)). There is no signing, notarization, or package repository. CI proves compilation, contract/PTY tests, smoke markers, and artifact assembly; it does not certify native UX. The five CI workflows were observed green on Linux, macOS arm64/x64, and Windows x64 at the 2026-10-28 snapshot; `release.yml` and `upgrade-check.yml` are covered by the [v0.1.0](../records/20261106-v0-1-0-release.md), [v0.1.1](../records/20261125-v0-1-1-release.md) and [v0.1.2](../records/20261126-v0-1-2-release.md) release records; see [`.github/workflows`](../../.github/workflows) and the [platform matrix](../testing/platform-matrix.md).

## Workflows

| Workflow | Trigger | Coverage |
|---|---|---|
| [`ci.yml`](../../.github/workflows/ci.yml) | PR, manual | Format, clippy, version sites, script and plugin tests on one Linux machine; the whole suite on macOS arm64, Linux x64, Windows x64. |
| [`ci.yml`](../../.github/workflows/ci.yml), job `cache` | Push to main | Builds the workspace and its tests on each system and stores the cache that PRs start from; checks the version sites. No tests. |
| [`ci-macos.yml`](../../.github/workflows/ci-macos.yml), [`ci-windows.yml`](../../.github/workflows/ci-windows.yml), [`ci-linux.yml`](../../.github/workflows/ci-linux.yml) | PR, manual | One machine per system with one build: app smoke (Linux: Xvfb X11 and headless Weston Wayland), the ignored live browser and `live_desktop_*` tests with the pinned tools, packaged hooks without Python, attempted native OpenCode install. macOS also builds and tests the companion, and Windows the askpass. TUI interaction manual. |
| [`ci-ssh-remote.yml`](../../.github/workflows/ci-ssh-remote.yml) | PR, manual, called by `release.yml` and `ci-artifacts.yml` | Linux companions on glibc 2.31 and the SSH smoke; the macOS companion and the Windows askpass outside PRs only. |
| [`ci-artifacts.yml`](../../.github/workflows/ci-artifacts.yml) | Manual | Debug development artifact packaging for every target. |
| [`release.yml`](../../.github/workflows/release.yml) | `v*` tag push | Gate, release build and Velopack pack per target, installed smoke, publish (protected `release` environment), post-publish upgrade check. |
| [`upgrade-check.yml`](../../.github/workflows/upgrade-check.yml) | Manual, called by `release.yml` | Installs the previous published release per target/form and updates it in place to the latest; one machine per system does all its forms, starting clean each time. |

### Why few machines

macOS machines are scarce: GitHub cancels a job that gets none within about 15 minutes. So a workflow asks for few, on every system alike, and what can share a build shares a machine. Two run side by side on each system, because the suite alone takes most of the time. When you add a test that needs the app, add a step to the job of its system, not a job.

- A step there runs even if an earlier one failed, so one run shows every failure.
- `main` runs no tests: a PR is tested on the result of its merge. If `main` moved after the PR's last run, start the five workflows of a PR by hand (**Run workflow**) before a release: `ci.yml`, `ci-macos.yml`, `ci-windows.yml`, `ci-linux.yml` and `ci-ssh-remote.yml`.
- One cache per system, written only by `main`: a cache saved by a PR serves no other PR, and the repository has 10 GB for all. The environment variables `RUST*` and `CARGO*` are part of its key, so they are the same in every workflow that uses the cache. The companion jobs have no cache: they took as long with one.
- On macOS and Linux the suite runs eight tests at a time on three or four processors, because most tests wait more than they compute. Windows runs four: with eight, a different test ran out of time in each of three runs (2026-12-30). The libraries are built optimized in debug builds too (`Cargo.toml`): the tests that draw spent most of their processor time in the layout code of egui. See [how the tests that measure time are kept apart](../testing/ci-platform-quirks.md#timing-and-budgets).

CI jobs deliberately record “manual validation required” instead of claiming native behavior they cannot exercise.

## Artifacts

| Artifact | Contents |
|---|---|
| `made-macos-arm64`, `made-linux-x64`, `made-windows-x64` | `dist/made-app` (or `.exe`) from the build/test matrix; 7-day retention. |
| `made-development-<target>` | Debug `made-app`, README, Cargo metadata/toolchain, `plugins/opencode-made`, `version.json`; 14-day retention. |
| `made-linux-smoke-logs`, `made-macos-arm64-smoke-logs`, `made-windows-smoke-logs` | Logs of the smoke, the live tests and the OpenCode install. |

The development artifact stages the plugin at `<artifact_root>/plugins/opencode-made`, matching release `AppPaths` resolution. It removes `node_modules` and includes no `/plugin` directory. CI assembled these artifacts at the 2026-10-28 snapshot, but the staged layout has not been launched end-to-end.

Desktop packages also carry the pinned `agent-browser`, its notices and the `made-browser` helper with the skill in each agent plugin. Staging refuses a program whose hash is not the pinned one; updating it is a [procedure of its own](update-agent-browser.md).

## Release limits

- Artifacts and releases are unsigned (macOS bundles are ad-hoc signed only); Gatekeeper and SmartScreen warn on first run. Because the ad-hoc signature changes with every build, macOS may re-request privacy permissions (TCC) after an update.
- No notarization or package repository; GitHub Releases is the only channel.
- The packaged/staged layout has **not been launched end-to-end**.
- CI is observed green on Linux, macOS arm64/x64, and Windows x64 at the 2026-10-28 snapshot; artifacts are assembled but remain unlaunched, and green CI is not native UX evidence.
- CI does not validate native window managers/compositors, native input/IME/clipboard, native shell hooks, Windows Job Object cleanup, native OpenCode TUI interaction, native macOS/Windows backdrop rendering, or hardware-GPU pacing.
- WSL-hosted OpenCode is out of scope; Windows support means native OpenCode/ConPTY.

## Deterministic/headless runs

Use `MADE_NATIVE_BACKDROP=off` to skip the native material attempt and keep in-app glass with an honest disabled reason. Use `--smoke-test` with an isolated `HOME`/`XDG_*`/`TMPDIR`; the folder-less smoke keeps the Open workspace surface and starts no workbench. On Linux X11 under Xvfb, unset `WAYLAND_DISPLAY` and use a software backend.

```bash
MADE_NATIVE_BACKDROP=off \
DISPLAY=127.0.0.1:99 LIBGL_ALWAYS_SOFTWARE=1 WINIT_UNIX_BACKEND=x11 \
  target/debug/made-app --smoke-test 2500 /path/to/workspace
```

## Releases

Releases are produced only by pushing a `v<major>.<minor>.<patch>` tag; branch pushes and pull requests never create or modify a release. `[workspace.package].version` in `Cargo.toml` is the single version source, and `ci.yml` fails on any drift of the other sites. Committed sources always carry the placeholder `0.0.0-dev` at every version site; a release takes its version from the tag alone and no version is ever committed.

### Cut a release

Releases are strictly increasing, so a supervisor staged from an older release is always older than the app (see [Claude Code SSH](../integration/claude-code.md#ssh)); the tag decides the version, so there is no bump pull request.

1. Merge the release content to `main` through a pull request, as for any change.
2. Check that the merge commit has the same files as the PR that passed CI (`git diff <PR head> <sha>` is empty). If not, start the five workflows of a PR by hand on `main` and wait until they are green. The gate does not check CI status; this is the maintainer's responsibility.
3. Tag that commit and push the tag: `git tag vX.Y.Z <sha> && git push origin vX.Y.Z` (stable versions only; `<sha>` must be on `main`).
4. CI then runs, in order: the version gate (`release-gate.py`: refuses prerelease or build tags, a tag whose commit is not an ancestor of `origin/main`, a version not greater than the newest published stable release, an already published tag, or any version-site disagreement); the SSH companions and the release build and Velopack pack for Windows x64, macOS arm64 and Linux x64 with the glibc 2.35, `NEEDED`, import and minimum-OS checks; the installed-layout smoke of every target and macOS form; then the publish job waits for approval in the `release` environment.
5. Approve the pending `release` deployment (the run's **Review deployments** button). Publish then removes any stale draft, creates the draft with every asset and `SHA256SUMS` and notes from `.github/release-notes.md`, publishes it with `make_latest=true`, and runs the post-publish upgrade check from the previous release. A failure before publish leaves at most an unpublished draft.
6. A failed upgrade check is remedied by publishing a fixed, newer release. The failing release is never modified or replaced.

Stamping: `.github/scripts/stamp-release-version.sh` runs `scripts/bump-version.sh` with the tag's version inside the runner checkout, then `check-versions.py --tag`. It runs in every release job that builds, packs or gates (the `release.yml` gate, build and publish jobs, and the `ci-ssh-remote.yml` companion jobs when `inputs.release` is set) and is never committed or pushed. `bump-version.sh` is a CI stamping tool: maintainers do not run it and open no bump pull request. A prerelease or build tag fails at the stamp step with the script's usage message.

If the gate refuses the tag, read its message, then delete the refused tag locally and remotely (`git tag -d vX.Y.Z && git push origin :refs/tags/vX.Y.Z`) and tag again: a commit not yet on `main` needs merging first, a version that is not greater needs a higher one. Never re-tag a version that was published.

### App icon

The source of truth is `crates/made-app/assets/app-icon/made-icon.svg`: a dark full-bleed window tile with a mint `>_` prompt, a mint asterisk spark for the agent, and a dark-green explorer sidebar on the right. `scripts/gen-app-icon.py` regenerates `made-icon.ico` (16–256), `made-icon.icns`, `made-icon-512.png`, `made-icon-256.png` and `made-icon-macos-512.png`; it needs local headless Chrome and Pillow, and its output is byte-reproducible. `.github/scripts/test_release_workflow.py` asserts the icon wiring for all three platforms.

- **macOS:** Velopack ignores `vpk pack --icon` when `--packDir` is a prebuilt `.app`, so `.github/scripts/compose-macos-bundle.py --icon` owns the bundle icon: it copies `Contents/Resources/Made.icns` and sets `CFBundleIconFile=Made`. eframe's runtime icon (`with_icon` in `app.rs`) overrides the bundle icon in the Dock, so the embedded macOS PNG must itself follow Apple's icon grid (824px body inside 1024).
- **Windows:** `vpk --icon` must be a `.ico` and covers only `Setup.exe` and `Update.exe`. `made-app.exe` gets its icon (the one shortcuts show) from `build.rs` through `embed-resource` and `made-app.rc`, gated on `CARGO_CFG_TARGET_OS=windows`; a missing rc compiler fails the Windows build on purpose. The Windows target cannot be cross-checked from macOS (`ring` needs MSVC).
- **Linux:** `vpk --icon` takes the 512 PNG, which is copied into the AppImage. On Wayland the compositor ignores the window icon.
- Not yet verified on a real Windows runner or by an actual `vpk pack`.

### Transient runner failures

GitHub-hosted runners fail release and upgrade jobs for reasons unrelated to Made. Observed during [v0.1.1](../records/20261125-v0-1-1-release.md):

- A `macos-15` (arm64) job sits queued without a runner and is cancelled after about 16 to 18 minutes ("The job was not acquired by Runner ... even after multiple attempts").
- `gh release download` reports "release not found" for an existing release.

Rerun only the failed jobs: `gh run rerun <run-id> --failed`. For `release.yml` this is safe on the same tag: no re-tag is needed, and nothing is published until the publish job succeeds. If publish already ran, the rerun repeats only the failed upgrade jobs; an infrastructure failure there is not the failed upgrade check of step 6.

### Repository settings

All three are configured (done after `v0.1.0` was published):

- The `release` environment requires approval by the maintainer (`wcgomes`) as required reviewer and accepts deployments only from `v*` tags.
- Ruleset "main: PR only" (id 26664378): a pull request is required with 0 approvals, and force-push and deletion are blocked.
- Ruleset "release tags" (id 26664379): creating, updating and deleting `v*` tags is restricted; repository admins bypass. Rulesets cannot key on release state, so never re-tagging a published version stays a procedure.

Optional, manual, not enabled: GitHub immutable releases (**Settings › General › Releases**). It may be enabled now that `v0.1.0` is published.

### Rollout cleanup (done)

The outcome is in the [2026-11-06 release record](../records/20261106-v0-1-0-release.md). The temporary iteration releases cut during implementation (`v0.1.0` to `v0.1.9`) and their tags were deleted, and `v0.1.0` was released again from the final `main`. Machines that installed an iteration release need Made uninstalled first (`0.1.0` is lower than the installed version), `grok plugin uninstall grok-made --confirm` run locally and on each SSH server where Made installed it, and Made's staged remote version directories removed on each SSH server.

## Release-blocking boundary

Do not treat a green CI build as UX validation. The exit test is every spec scenario with passing evidence summarized in the [evidence record](../records/20261026-v1-evidence.md); native Linux, macOS, Windows, real shells, live OpenCode switching, native input, and packaged launch remain open. See [Platform matrix](../testing/platform-matrix.md) and [CI platform quirks](../testing/ci-platform-quirks.md).

Related: [Build and test](build-and-test.md), [Testing strategy](../testing/strategy.md), [CI platform quirks](../testing/ci-platform-quirks.md), [v1 evidence](../records/20261026-v1-evidence.md).
