# Update agent-browser

The Agent Browser runs a pinned `agent-browser` release: version and SHA-256 per platform in [`agent-browser.json`](../../.github/scripts/agent-browser.json). Each desktop package also carries the one of every server platform, in `remote/<target>/`, for SSH tabs. It changes only with a Made release. `agent-browser upgrade` cannot change it: that command acts on a global npm, Homebrew or Cargo install. Chrome for Testing is separate and moves on its own: Made runs `agent-browser install` weekly for users who downloaded it.

Because the CLI is pinned, the agent's [skill](../../plugins/made-browser/SKILL.md) can only go stale in this procedure. Reviewing it is part of every update.

## Procedure

1. Read the [changelog](https://github.com/vercel-labs/agent-browser/blob/main/CHANGELOG.md) from the pinned version on. Look for changes to the commands in the skill and to the [undocumented details](#undocumented-details-made-relies-on) below.
2. Set `version` and the hashes in that file. GitHub publishes each asset's digest: `gh api repos/vercel-labs/agent-browser/releases/tags/v<version> --jq '.assets[] | .name + " " + .digest'`.
3. Regenerate the licenses with [`browser-notices.py`](../../.github/scripts/browser-notices.py), whose header has the command, and commit [`third-party/agent-browser.txt`](../../third-party/agent-browser.txt), with the new version in [`THIRD-PARTY-NOTICES.md`](../../THIRD-PARTY-NOTICES.md). `check-versions.py` fails while it names another version. Look at the components printed as having no license text.
4. Build the workspace, run `scripts/stage-browser.sh`, then the tests, including the ones that drive the real CLI and Chrome: `cargo test -p made-app --lib browser -- --include-ignored`.
5. Review the skill:
   - Run every command it contains against a local page that logs to the console, throws, has a form and makes a failing request. Compare with `--help` for renamed flags.
   - Keep it to core commands for development and debugging that `--help` alone would not lead to quickly. Everything else stays in `--help`.
   - Add a new command only when it replaces several steps of a common task.
6. Use the browser in a release build: open a page, scroll, type, switch tabs, answer a `prompt`, quit. Debug builds are too slow to judge fluidity.

7. Do the same in an SSH tab to a Linux container with Chromium and an agent. Close the tab and check with `ps` that nothing is left, dead processes included.

## Skill rules that upstream contradicts

The CLI's own guide (`skills get core`) is not shipped: it is written for a browser the agent owns. Do not copy these parts of it.

- It tells agents to create a session and pass `--session`. In Made that opens a browser the user does not see.
- It tells agents to `close` when done. In Made the user may be looking at the page.
- `size_view.rs` lists the sizes of the CLI's devices, measured with `set device` and the `status` message. An unknown device name makes the CLI list the names it knows. The stream tells 1280×720 for a new browser, whose page measures less by the frame of Chrome's window (1280×633 on macOS and Linux, 1264×625 on Windows; `live_page_size` prints it); Made takes both for nobody's choice (`START`, `FRAME` in `viewport.rs`). The CLI keeps a size for each tab but tells one for all and cuts all images to it; a tab made with `tab new` starts with the last size and emulated device, one that the page opens with the size of Chrome's window (at least 500 wide), and `set viewport` ends that device's touch and scale. Check these after an update. `set device` changes the browser's name for good, so Made sets only sizes.
- `set viewport` without a scale tells the page that a point has one pixel, so that it loads images for a coarser screen; the skill therefore restores width, height and scale.

## Undocumented details Made relies on

A release can break these without a changelog entry. The code is in [`browser/`](../../crates/made-app/src/browser/mod.rs).

| Detail | Symptom when it changes |
|---|---|
| `stream status` starts the background process and no Chrome. On a server Made runs it before the agent's first command, so that the process descends from `made-remote`, which then collects it when it ends | Dead browser processes stay in containers whose first process collects none |
| `/.dockerenv` and the like, or root, make the CLI start Chrome without its sandbox | Chrome does not start in containers |
| Files `b.pid` and `b.stream` of the session `b` in `AGENT_BROWSER_SOCKET_DIR` | The panel never shows a page, or browsers outlive their tab |
| Chrome makes a socket in a folder of its own in `TMPDIR`, and on Linux ends at once when that path is over 107 bytes; the process number in the folder's name counts too. `run_folder` moves the browsers to `/tmp/made-browser-<uid>` where Made's temporary folder is too deep, as on servers without `XDG_RUNTIME_DIR` | `Socket path too long`, on servers with a long home folder or once process numbers pass 1,048,575 |
| Stream messages (`frame`, `tabs`, input events) on the loopback WebSocket | Blank page, dead mouse or keyboard |
| Chrome chooses how the images of `frame` are encoded, and a new Chrome can change it without a new CLI: Chrome 160 sends brightness and colors in separate scans with the colors at half size, which `zune-jpeg` up to 0.5.15 shows as green | Page in wrong colors, on servers first, where the installed Chrome is used |
| Only `--force-device-scale-factor`, given when Chrome starts, sets the density of the images; `set viewport` changes only what the page is told | Blurry page |
| `status` tells each new page size, also of `set device`, but not its scale. Under 500 points, the least width of Chrome's window, Chrome may send images as wide as its window and leaves out the one after the change; Made cuts them to the page and connects to the stream again after 300 ms, and also when a narrow page changes its address and no image follows within 1 s (`GivenSize`). Setting the size again would also bring the images back, but `set viewport` ends the phone that `set device` made | A narrow page has an empty strip or stays on what it showed before |
| `set media` reaches the tab on screen and those that the CLI opens later, not the other tabs nor those a page opens; nothing reports the look a tab has, and an open question of the page refuses it. Another `AGENT_BROWSER_COLOR_SCHEME` than at the start restarts the browser, so Made keeps the one it started with | A tab in the wrong theme, or open pages vanish when the system's look changes |
| `alert` and leave questions are accepted by default | A page stops without a visible reason |
| `CI` in the environment starts Chrome without its sandbox; Made and the helper remove it | An unprotected browser |
| Without `AGENT_BROWSER_HIDE_SCROLLBARS=false` the CLI hides every scrollbar | Nobody sees that a part of a page scrolls |
| A command that a hanging page does not answer keeps all others waiting for about 30 s, and the next one that times out puts a blank tab in its place (`page_wedged`). What Made asks often, such as the pointer's shape (`pointer_shape.rs`), therefore goes to Chrome's own port and not through the CLI | A page is lost because the user moved the mouse |
| Any command starts Chrome when none runs; Made checks the pid file first | Browsers start by themselves |
| Only commands and input reset the idle timer, not streaming; Made sends a command now and then while the page is watched | The browser closes under the user |
| `install` prints `10/192 MB (5%)` and extracts to `~/.agent-browser/browsers/chrome-<version>`; its output says `Downloading Chrome <version> for` and `installed successfully`, and it extracts in place. The CLI takes the highest name as text (`.40` before `.192`), so Made names the program itself, by the paths of `chrome_binary_in_dir` | No progress, repeated question, an old Chrome, a download that About cannot remove; on servers too |
| `install --with-deps` installs Chrome's system libraries on Linux and uses `sudo` itself unless it runs as root; the panel gives the user this command | A server without the libraries has no way out |
| A command whose background process went away starts another one, and the folder it needs; a file in the folder's place stops it | A hidden browser stays after Quit |
| Such a command says so in stderr (`launched browser`), or with `--json` in `data.lifecycle.launched`, but only when it succeeds; one that fails with `it was not retried` started none. Made ends such a browser | A browser that ended comes back by itself |
| `AGENT_BROWSER_ARGS` takes one argument per line; a comma only separates before another `--`. Made gives `about:blank` as the first page, in place of Google's new tab page, which the CLI hides from its tab list | Blurry page, or an unknown first tab |
| `set headers` with `User-Agent` names the browser in requests of the tab on screen and of those the CLI opens later, not of those a page opens nor of workers and embedded pages of other sites, and `{}` takes it back. `--user-agent` would change it everywhere, but starts the browser again, without its pages and sign-ins | The ordinary name (`name.rs`) has no effect on sites that refuse `HeadlessChrome`, such as those of HubSpot |
| A command with another `AGENT_BROWSER_EXECUTABLE_PATH` than the running browser's relaunches it; Made keeps the one it started with | Open pages and sign-ins vanish |
| The text `Navigation failed: net::ERR_ABORTED`. Chrome on Windows drops the first page while it starts, so Made asks once more when `DevToolsActivePort` is seconds old; `b.pid` stays as it was when the CLI starts Chrome again | The first page of an agent fails on Windows |
| A background process whose Chrome did not start stays, with its files | "Opening…" for ever: Made asks `get url` once after each start |
| Errors `driver_failed_to_start:` with `Chrome stderr`, and `engine_not_installed:` | A raw error instead of the reason and "Download browser" |

Tab titles and icons do not come from the CLI, whose `tabs` message carries stale titles, but from Chrome's own `/json/list`, at the port that Chrome notes in `DevToolsActivePort` of its profile, a folder that the CLI makes in `TMPDIR` (`TMP` on Windows).

## Related

- [Build and test](build-and-test.md)
- [Release and CI](release-ci.md)
