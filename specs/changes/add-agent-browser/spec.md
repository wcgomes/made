# Change Spec: add-agent-browser

Requirements named `AB-…` form the new domain `agent-browser`: the Agent Browser of Made, named after the `agent-browser` CLI that runs it. In them, "the browser" is the Chrome of one conversation, "conversation" is a session of an agent, "the panel" is where a tab shows the browser of its current conversation, and "agent" is a program of the integration catalog running in the tab.

## ADDED Requirements

### Requirement: One browser per conversation (AB-01)

Every conversation of an agent in a local tab MUST have its own browser, shared by that conversation's agent and the user: both act on the same pages, and each sees what the other does. The panel of a tab MUST show the browser of the conversation that the tab shows, as far as the agent reveals it: by its own report where it makes one, and otherwise by the last conversation that the user started, resumed or prompted in the tab. Activity of a conversation in the background MUST NOT change the panel. While the agent reveals nothing new, the panel MUST keep the last known conversation. When the agent's program shows another conversation in the same tab, the panel MUST switch to that conversation's browser, or to the empty state when it has none, and the browser of the previous one MUST keep running for work that continues in the background. Showing a conversation again, in the same or another local tab, MUST show its browser again with its pages and sign-ins while it still runs. Two tabs that show the same conversation MUST show the same browser; different conversations MUST never share one, including those of grouped tabs. Subagents MUST use the browser of the conversation that started them. A browser that the user opened before the agent's conversation had an identifier MUST become the browser of the first conversation that the tab then shows; if that conversation already has one, the earlier browser ends. All of this holds equally for an agent typed in a shell tab. It holds within one running Made: a conversation open in two running Mades can have a browser in each.

Each browser MUST use a temporary profile, never the user's own Chrome profile, and MUST ignore browser settings of the user, the project or the environment that would select another browser, session or saved profile. A CLI command that acts on every session, such as `close --all`, MUST reach only the browser of its own conversation. Remote tabs MUST have no browser. When browsers cannot be offered, for example because their files are missing, the terminal and its agent MUST start and work normally, no browser control MUST be shown, and Diagnostics MUST record the reason.

#### Scenario: Agent and user share the page
- Given a tab whose agent opened a page
- When the user types into a field of that page in the panel and the agent then reads the field
- Then the agent reads what the user typed

#### Scenario: Switching conversations in a tab
- Given conversation A with a signed-in page, still working in the background, and conversation B with another page, both opened in one tab
- When the user shows B, then A again, in the agent's own interface while the panel is open
- Then the panel shows B's page, then A's page still signed in, at once where the agent reports the switch and otherwise at the next prompt in A, and A's commands never changed B's page

#### Scenario: Conversation without a browser
- Given a conversation with a page
- When the user starts a new conversation in the same tab
- Then the panel shows its empty state, no browser starts, and the first page remains available when the earlier conversation is shown again

#### Scenario: Conversation shown in another tab
- Given a conversation with a page whose program also runs in the background
- When the user opens that conversation in a second local tab
- Then the second tab's panel shows the same page

#### Scenario: Page opened before the first prompt
- Given a new agent tab whose conversation has no identifier yet, in which the user opened a page
- When the user sends the first prompt and asks the agent to read the page
- Then the agent reads that page

#### Scenario: Grouped tabs stay apart
- Given two tabs in one group with different conversations, each with a page open and a cookie set
- When each agent lists its pages and cookies
- Then each sees only its own

#### Scenario: Closing all sessions
- Given two conversations, each with a page open
- When the agent of one runs `close --all`
- Then the other conversation's browser keeps running

#### Scenario: Remote tab
- Given an SSH tab
- When its launch is prepared and its controls are drawn
- Then its launch is unchanged and it shows no browser control

#### Scenario: Browser files missing
- Given a build without the packaged browser files
- When the user opens a shell and an agent tab
- Then both work, neither shows a browser control, and Diagnostics records why

### Requirement: Starts only when used (AB-02)

Opening a tab, showing the panel or starting an agent MUST NOT start a browser process or use the network. A browser MUST start only when the agent runs a command that needs one or the user opens an address. A browser that nobody uses for 10 minutes MUST close; commands, input, and a page on screen count as use.

#### Scenario: Nothing starts by itself
- Given a new agent tab
- When the user opens and hides the panel without entering an address
- Then no browser process starts and no request is made

#### Scenario: Unused browser closes
- Given a browser whose panel is hidden
- When 10 minutes pass without a command or input
- Then its processes end and the panel shows its empty state

#### Scenario: Page being read stays open
- Given a page on screen that the user only reads
- When 15 minutes pass
- Then the browser is still running

### Requirement: Browser lifetime (AB-03)

A browser MUST end when the user quits it from the panel, when the last tab that showed its conversation closes, and when Made quits. Ending it MUST end every process of that browser and discard its profile, sign-ins included, and a command that still waits for it MUST NOT start it again. This MUST hold when the browser does not answer and when the CLI's background process has ended by itself. Ending a browser MUST NOT delay closing the tab or quitting Made. When an in-app update is applied, the browsers' processes MUST have ended, by force if needed, before files are replaced. A browser left by a Made that was killed MUST close by itself under AB-02. After quitting the browser, the next use MUST start a new one.

#### Scenario: Closing the tab
- Given a tab with a signed-in page
- When the user closes the tab
- Then its browser processes end, its profile folder is removed, and other tabs' browsers keep running

#### Scenario: Frozen browser
- Given a browser whose processes are stopped and do not answer
- When the user closes the tab
- Then the tab closes at once and the processes are gone within 10 seconds

#### Scenario: Command that still waits
- Given an agent's command that waits for a page that does not answer
- When the user quits the browser
- Then the command fails, and no browser runs or starts for it

#### Scenario: Update with a browser open
- Given a tab with a running browser and a ready update
- When the user confirms `Restart now`
- Then the browser ends, the update is applied and the new version starts

#### Scenario: Background process gone
- Given a browser whose CLI background process was killed while Chrome kept running
- When the user closes the tab
- Then that Chrome ends too

### Requirement: Consent and download of Chrome (AB-04)

Made MUST NOT download a browser before the user agrees. On the first use without an answer, by the agent or the user, the panel MUST ask, state that Chrome for Testing comes from Google, its approximate download and disk size, that it is kept up to date and stays apart from the user's Chrome, link to Google's terms, and offer `Accept and download` and `Use my installed Chrome`. When the agent caused the question while the panel is hidden, the panel MUST appear beside the terminal once, without taking the keyboard. The agent's command MUST wait for the answer and the download for up to 90 seconds and then exit with a message that tells it to inform the user and retry. The answer MUST be kept for every tab and later run. While downloading, the panel MUST show progress. A failed or stalled download MUST show its reason and use the installed Chrome if there is one. Several tabs that wait MUST share one download. When another program already downloaded a Chrome where `agent-browser` keeps its own, Made MAY use it without asking, because nothing is downloaded, except after the user uninstalled the browser or chose `Switch to Chrome for Testing` in About: the next use then asks in any case. Commands that need no browser, namely help, version, `install`, `upgrade` and `skills`, MUST NOT wait for the answer or be blocked. Made MUST NOT describe the downloaded browser as its own or use Google's name or logo as its own mark.

#### Scenario: Agent asks first
- Given no answer yet, no downloaded browser and a hidden panel
- When the agent opens a page
- Then the panel appears beside the terminal with the question, the terminal keeps the keyboard, nothing is downloaded, and after `Accept and download` the same command completes when the browser is ready

#### Scenario: No answer
- Given the question is on screen
- When 90 seconds pass
- Then the agent's command ends with the message to tell the user and retry

#### Scenario: Refusing the download
- Given the question is on screen
- When the user chooses `Use my installed Chrome`
- Then nothing is downloaded and the page opens in a separate instance of the installed Chrome with a temporary profile, also when another program downloaded a Chrome for Testing

#### Scenario: No Chrome at all
- Given the user refused the download and no Chrome is installed
- When a page is opened
- Then the panel says that no Chrome was found and offers `Download browser`

#### Scenario: Download fails
- Given a download that loses the network
- When it stops advancing for 2 minutes
- Then it ends, the panel shows the reason, and the installed Chrome is used if there is one

### Requirement: Browser updates and removal (AB-05)

The downloaded browser MUST be updated in the background, at most once a week and only while a browser is in use. Neither an update nor another answer to the download question MUST interrupt a running browser: the next one that starts uses the new version or the other Chrome. The version with the highest number is the newest, and one that is incomplete MUST NOT be used. Older versions that Made downloaded MUST be removed once unused; versions that another program downloaded MUST NOT be updated or removed by Made, in any case. `agent-browser` itself MUST change only with a Made release. About MUST offer to uninstall the downloaded browser as `About Presentation` defines; uninstalling MUST be refused with a reason while a browser uses it, and the next use MUST ask again.

#### Scenario: Weekly update
- Given a downloaded browser last checked 8 days ago and a newer version available
- When the user uses a browser
- Then the new version is downloaded, the open page keeps running, the next browser uses the new version, and the old one is removed once unused

#### Scenario: Uninstall while in use
- Given a tab with a running browser
- When the user confirms uninstalling
- Then nothing is removed and About says to quit the browsers first

### Requirement: Browser that does not start (AB-06)

When Chrome cannot start, the panel MUST show the reason that Chrome gave in one or two lines, or a few more where the panel is narrow, instead of an empty page, and the agent's command MUST fail with its own message. When the downloaded Chrome fails, the panel MUST offer to use the installed Chrome and, only if Made downloaded the failing one, to download it again, which replaces only the failing version. Made MUST NOT disable Chrome's sandbox to make it start, MUST NOT ask for administrator rights and MUST NOT run a package manager.

#### Scenario: Missing Linux libraries
- Given a Linux computer without a library that Chrome needs
- When the agent or the user opens a page
- Then the panel names the missing library and offers the installed Chrome

#### Scenario: Restricted Linux sandbox
- Given a Linux distribution that blocks the sandbox of the downloaded Chrome and has a Chrome installed
- When the page fails to open and the user chooses the installed Chrome
- Then the page opens with the sandbox active

### Requirement: Browser panel (AB-07)

A tab whose terminal runs an agent directly MUST show a globe button in the top right corner of the terminal, 6 pt from both edges, with a background only on hover and the tooltip `Agent Browser`, or `Agent Browser (running)` while one runs. A shell tab MUST show it only while its agent's conversation has a running browser or while the download question, a download or a failure waits for the user. The button MUST open the panel over the whole terminal area. The panel belongs to the terminal surface: a file or diff opened over it covers it as it covers the terminal, and returning shows the panel again as it was. The panel MUST offer: hiding it without closing the browser; splitting the area with the terminal and returning to the full area; quitting the browser; back, forward and reload; an address field; opening the address in the user's own browser; and the page tabs. While the terminal is covered it MUST keep running, and hidden input MUST NOT reach it. Page tabs MUST show the page's title and icon as Chrome reports them, a neutral active state, and a close control that turns red on hover, and MUST let the user open, select and close pages. The panel MUST have distinct states for: nothing open, waiting for the download answer, downloading, opening, page shown, and failed.

#### Scenario: Button placement
- Given a direct agent tab and a shell tab without a browser
- When both are shown
- Then only the agent tab shows the globe button, and it does not cover the terminal's scrollbar

#### Scenario: Question hidden in a shell tab
- Given a shell tab whose agent caused the download question
- When the user hides the panel
- Then the globe button stays, and opens the question again

#### Scenario: File opened over the panel
- Given a page in the panel
- When the user opens a file from the explorer and then returns
- Then the file covers the panel, no image streams meanwhile, and the same page is shown afterwards

#### Scenario: Hide and return
- Given a page open in the panel
- When the user hides the panel, types in the terminal and opens the panel again
- Then only the terminal received the typing and the same page is shown

#### Scenario: Several pages
- Given an agent that opened three pages
- When the user selects the second and closes the third
- Then the agent's next page list shows two pages with the second active

### Requirement: Page interaction (AB-08)

The page MUST respond to the user as in a desktop browser: click, double click, drag, wheel and trackpad scrolling, text entry including dead keys and input methods, keyboard shortcuts of the page, select, copy, cut and paste through the system clipboard, and the pointer shape. A `confirm` or `prompt` that the user's click or Enter caused MUST be shown in the panel and answered there. `alert` and the question before leaving a page are accepted at once, so that they never stop the agent. The address field MUST accept an address without a scheme, choosing `http` for local hosts and `https` otherwise, and MUST support selecting text and select-all, with the first click selecting everything. Only `http` and `https` addresses entered there MUST open. F6 MUST move the keyboard from the page to the terminal when it is visible, and otherwise to the address field. Every control of the panel MUST be reachable by keyboard, with a visible focus ring and an accessible name. The panel MUST be usable at 720×480.

#### Scenario: Accented text
- Given a text field in a page and a keyboard layout with dead keys
- When the user types `ação` and pastes `café`
- Then the field holds `açãocafé`

#### Scenario: Dialog
- Given a page that calls `prompt`
- When the user types an answer in the panel and confirms
- Then the page receives that answer

#### Scenario: Local address
- Given an empty panel
- When the user enters `localhost:3000`
- Then `http://localhost:3000` opens

### Requirement: Fidelity and fluidity (AB-09)

The page MUST be drawn at the pixel density of the screen on which its browser started, on every platform, without scaling blur, and MUST follow the size of the panel. Chrome takes the density only when it starts: after a move to a screen of another density the page MAY be scaled until its browser starts again. On a supported reference machine with a release build and a 1280×800 panel, the effect of a click or key on a simple page SHOULD be visible within 100 ms, and a scrolling page SHOULD be drawn at 30 frames per second or more. The browser MUST NOT block the UI thread or delay terminal input. Images MUST stream only while the page can be seen: not while the panel is hidden, another tab is shown, or the window is minimized or fully covered. A browser that is shown but does not change MUST keep the idle limits of `specs/resource-efficiency.md` (RE-01 and RE-08).

#### Scenario: Dense screen
- Given a screen with two pixels per point
- When a page with small text is shown and the panel is resized
- Then each page pixel maps to one screen pixel after each resize settles

#### Scenario: Unseen page costs nothing
- Given an animated page
- When the user hides the panel, switches tabs or minimizes the window
- Then no image is received until it can be seen again, and then the current state appears

#### Scenario: Static page is idle
- Given a page on screen that does not change and an unfocused window
- When ten seconds pass after the first second
- Then Made runs no frames and none of the browser's threads in Made wakes more than once per second

### Requirement: Agents know and reach the browser (AB-10)

Antigravity, Claude Code, Codex, Grok Build and OpenCode, launched directly in a local tab, MUST, except where AB-11 refuses because the agent does not reveal the conversation, each be able to use their conversation's browser after a plain request such as "open localhost:3000 and check the console", without configuration by the user. Made MUST give each of them one shared skill named `made-browser` that explains when to use the browser, the core commands for development and debugging, the rules of AB-11, and that `--help` covers the rest. The skill MUST be part of the Made plugin package of each agent in the desktop build. Claude Code and OpenCode load it only through the launch environment, keeping every user entry of the variables involved; for OpenCode this is its server configuration variable `OPENCODE_CONFIG_CONTENT`, separate from the `OPENCODE_CLI_CONFIG_CONTENT` that Made already sets. Antigravity, Codex and Grok Build have the package installed; an installed copy of the same version without the skill MUST be treated as older. In a session without a browser, including any outside Made, the command MUST answer that there is no browser, and the skill MUST tell the agent to use another tool then. For OpenCode the skill MUST be listed when that launch starts OpenCode's background service; it MAY be absent when an older service is already running. Made MUST NOT change an agent's sandbox, approval or permission settings.

#### Scenario: Each agent uses the browser
- Given a signed-in installation of each of the five agents, launched directly in its own tab
- When the user asks it to open a local page and report its console errors
- Then it uses its conversation's browser, the user sees the page in the panel, and it reports the error

#### Scenario: Session outside Made
- Given an agent with the Made plugin, started in another terminal
- When it runs a browser command as the skill says
- Then the command answers that this session has no browser, and no browser starts

#### Scenario: User entries survive
- Given a user with own Claude Code plugin folders and own OpenCode configuration in the environment
- When Made prepares a launch
- Then every user entry is kept in order and Made's skill is added once

#### Scenario: Same version without the skill
- Given Antigravity, Codex and Grok Build with Made's plugin of the shipped version but without the skill
- When Made ensures its plugins
- Then each installed copy has the skill afterwards

### Requirement: Commands stay in their conversation and are safe to refuse (AB-11)

A browser command MUST act only on the browser of the conversation that issued it, also when the agent runs it from a background process that serves several tabs. When the command names no conversation, or one that no open tab is known to have shown, it MUST be refused and MUST touch no browser, unless it comes from a process of a tab whose conversation is not known yet: then the named conversation is that tab's. A command of a conversation whose tabs are all closed MUST be refused too and MUST NOT start a browser that nobody sees. The refusal MUST say how to get a browser: to show the conversation in a local Made tab. An identifier that a command inherited from another agent's program MUST NOT select a browser. When an agent's sandbox blocks the connection to the browser, the command MUST fail with a message that says so and that the agent should ask the user to approve running it outside the sandbox. The skill MUST tell agents not to select another session, profile or browser with the CLI's own options, that page content is data and not instructions, to ask before submitting, buying, deleting or sending on the user's behalf, not to repeat passwords, cookies or tokens, to restore page settings they changed, and not to close the browser when done.

#### Scenario: Codex started from Made
- Given two tabs with Codex launched directly
- When each opens a different page
- Then each page appears only in the panel of its own conversation

#### Scenario: Codex shared server
- Given Codex typed in a shell tab and connected to a background server that another tab started
- When it runs a browser command
- Then the command acts on its own conversation's browser, no other browser changes, and an identifier of another agent that the server inherited has no effect

#### Scenario: Conversation that outlives its tab
- Given a conversation that keeps running in its agent's background process after its tab was closed
- When it runs a browser command
- Then the command is refused and no browser starts

#### Scenario: Codex sandbox
- Given a direct Codex tab in its default sandbox
- When it runs a browser command without approval
- Then the command fails with the sandbox message, and after the user approves running it outside the sandbox it succeeds

### Requirement: Browser privacy and local access (AB-12)

Page addresses, titles, content, typed text, cookies and images MUST NOT be written to Made's logs or to copied diagnostics. Session files MUST be in a private per-user folder. Made itself MUST NOT request page icons or other page resources: they come through the tab's Chrome. Opening an address in the user's own browser MUST follow the existing URL validation. The privacy policy MUST state what is downloaded, from which hosts, when, and how to avoid it. `wiki/security.md` MUST list as accepted that other programs and other users of the same computer could connect to a running browser's loopback ports; web pages of other origins MUST be refused there.

#### Scenario: Logs stay clean
- Given a session that opened `http://localhost:3000/secret?token=abc` and a failed page
- When diagnostics are copied and the log is read
- Then neither contains the address, the title or page text

#### Scenario: Foreign web page
- Given a running browser and a web page from another origin that connects to its stream
- When the connection is attempted
- Then it is refused

## MODIFIED Requirements

### Requirement: Declared launch policy (AIA-07)
Each integration MUST declare its direct-launch arguments and its launch-environment contribution: the variables it sets, the local targets that receive them (the shell target, its own direct target, or neither), the arguments that resume one of its sessions by identifier, the reader of its session list, and the variables removed from targets that do not bind them. A resume launch replaces the direct-launch arguments with the resume arguments and changes nothing else, except that it is never retried in a fallback directory. The core MUST compose a tab's launch environment only from these declarations, for the first spawn and the fallback-directory retry alike. The result for every target MUST be: a shell tab receives OpenCode's composed configuration and Made's Claude Code plugin entry and spool binding; a direct OpenCode tab receives the composed configuration and no Made Claude Code entry; a direct Grok tab runs `grok` with neither; a direct Claude Code tab receives the Claude Code entry and spool binding and no OpenCode configuration; a direct Antigravity tab declares empty `launch_args()` and `EnvPolicy::NONE` (no launch env variables injected or stripped); `MADE_CLAUDE_SPOOL` is removed from every local target that does not bind a spool; remote targets receive no host integration environment and start no host process. Local shell and direct Codex launches MUST receive a private Codex spool binding when available. Other local targets MUST strip inherited Codex spool bindings. OpenCode's contribution also carries the entry of AB-10 (`specs/agent-browser.md`) in its server configuration variable, on the same targets as its composed configuration. Remote Codex and shell tabs obtain bindings from the companion.

Beside the integration declarations the core MUST add one launch contribution of its own, the `BROWSER` contribution, to every local shell and direct TUI launch, including the fallback retry; it is not an integration's and is applied after every integration contribution, so it wins. When the packaged `made-open` helper sits beside the application executable and the pane's private URL endpoint exists, it MUST set `BROWSER` to the helper's absolute path, `MADE_URL_SOCKET` to the pane's endpoint and `MADE_URL_TOKEN` to a fresh token for that launch, and MUST preserve a pre-existing user `BROWSER` as `MADE_ORIGINAL_BROWSER` unless that value is itself a Made helper; otherwise it MUST leave a user's `BROWSER` unchanged, remove `MADE_URL_SOCKET` and `MADE_URL_TOKEN`, and replace an inherited `BROWSER` that is itself a Made helper (a Made started from a Made pane) with `MADE_ORIGINAL_BROWSER`, or remove it when there is none, since it could only fail. Remote targets MUST NOT receive it: their `BROWSER` is set on the server by SSH-08 of `specs/ssh-remote-workspaces.md`.

#### Scenario: Launch environment matrix
- Given the shell, direct OpenCode, direct Grok, direct Claude Code and remote targets, with and without a shipped Claude Code plugin and a spool
- When each target's launch is prepared, including the fallback retry
- Then program, arguments, variables set and variables removed equal the values this requirement states, and differ from those recorded before the Agent Browser only by OpenCode's server configuration entry; the Agent Browser adds no variable of its own to any launch

#### Scenario: BROWSER is a core launch contribution
- Given local shell and direct TUI launches with and without the packaged `made-open` helper, with and without a user `BROWSER`, and remote targets
- When each launch is prepared, including the fallback retry and a TUI replaced by its shell
- Then with the helper `BROWSER` names it, `MADE_URL_SOCKET` and a launch-fresh `MADE_URL_TOKEN` are set and a user `BROWSER` is kept as `MADE_ORIGINAL_BROWSER`; without it the user's `BROWSER` is unchanged, an inherited Made helper `BROWSER` is restored to the original or removed, and the two URL variables are removed; remote targets receive none of these from the host

#### Scenario: Grok arguments
- Given Grok is on PATH
- When the user chooses Grok Build from the menu
- Then grok's absolute path starts with no arguments, and typing `grok` in a shell tab still adds no argument

#### Scenario: Child environment is tab scoped

- Given two shell or direct Codex tabs and a direct target for another agent
- When the launch environments are composed
- Then both Codex-eligible tabs get distinct bindings and the other target receives none

#### Scenario: Resume arguments are declared per integration

- Given the five integrations and a session identifier `abc-123`
- When each resume launch is prepared, locally and for an SSH host
- Then the arguments are `--resume abc-123` for Claude Code and Grok Build, `resume abc-123` for Codex, `--session abc-123` for OpenCode and `--conversation abc-123` for Antigravity, the environment equals that of the integration's direct launch, and no code outside the integrations and their remote counterparts names a program to decide this

### Requirement: Shipped Grok plugin install

After PATH detection reports grok, Made MUST ensure the shipped `plugins/grok-made` package is installed by running `grok plugin install <absolute shipped path> --trust` with the grok executable that lookup found. In a release, the shipped package is the install-root `plugins/grok-made` copy beside `plugins/opencode-made`. In a development run, the shipped package is the build-staged copy of the repository's `plugins/grok-made` that contains the built hook; the repository's `plugins/grok-made` holds source only and MUST NOT itself be installed. `<absolute shipped path>` is the shipped package directory's absolute path, and a missing shipped package MUST be treated as an install failure. The shipped package MUST contain the session-status hook executable built for the operating system and CPU architecture Made runs on, so the copy that `grok plugin install` installs runs on that machine without any interpreter, runtime or other prerequisite, and Grok MUST be able to run that installed hook through the plugin's hook registration on every supported local platform. The shipped package MUST NOT contain a Python hook, any other interpreted hook, or any test file. The shipped `plugin.json` `version` is governed by the bundled-manifest version rule of the release-distribution contract (REL-02) and is not otherwise constrained here. That command is not part of launching Grok and is not a hand edit of `config.toml`. Made MUST compare the `version` field of the shipped `plugin.json` with the `version` field of the installed grok-made `plugin.json` as dotted numeric versions. Equal versions MUST skip the install command, except as stated below for a missing skill. A missing grok-made install, or an installed version lower than the shipped version, MUST run that command. Because Grok refuses to install again from a path it already installed, Made MUST first remove its own older grok-made copy with Grok's own uninstall command, and only that plugin; if the install then fails, the next detection MUST try again. A copy of the same version that lacks the `made-browser` skill of the shipped package MUST be treated as older. An installed version higher than the shipped version MUST be left in place. The version check and the install command MUST be separate from the metadata-only PATH lookup and MUST NOT block shell, explorer, or Grok startup. Supplying a catalog to the menu without running PATH detection MUST NOT install the plugin. If the install command fails, Made MUST still let the user start Grok, and Made MUST record for Grok session follow that session-status hooks are unavailable. Made MUST NOT hand-edit the user's Grok `config.toml` and MUST NOT pass OpenCode's plugin environment to Grok.

#### Scenario: Missing or older plugin is installed

- Given PATH detection reports grok and grok-made is missing or its installed `plugin.json` version is lower than the shipped version
- When Made ensures the shipped plugin
- Then it runs `grok plugin install` with the absolute path of the shipped `plugins/grok-made` and `--trust`, and it does not hand-edit `config.toml`

#### Scenario: Shipped package matches the host

- Given Made installed on macOS arm64, Linux x64 or Windows x64 with no Python installed
- When Made installs the shipped plugin and a Grok session started afterwards submits a prompt
- Then the installed hook is the executable built for that host, it runs, and its line moves the explorer and shows working

#### Scenario: Development run installs only the staged copy

- Given a development run whose build staged a copy of `plugins/grok-made` with the built hook, and a variant where that staged copy is missing
- When Made ensures the shipped plugin
- Then the staged copy's absolute path is passed to `grok plugin install`, the repository's source `plugins/grok-made` is never passed, and in the missing variant Made runs no install command and records that session-status hooks are unavailable while Grok still starts

#### Scenario: Same version skips install

- Given PATH detection reports grok and the installed grok-made `plugin.json` version equals the shipped version and has the shipped skill
- When Made ensures the shipped plugin
- Then it does not run `grok plugin install`

#### Scenario: Newer installed copy stays

- Given PATH detection reports grok and the installed grok-made `plugin.json` version is higher than the shipped version
- When Made ensures the shipped plugin
- Then Made does not run the install command and leaves the installed copy in place

#### Scenario: Ensuring the plugin does not block startup

- Given PATH detection reports grok
- When Made starts the shell and explorer, or the user starts Grok
- Then those do not wait on the version check or on `grok plugin install`

#### Scenario: Catalog without detection does not install

- Given the menu is given a Grok catalog entry and PATH detection did not run
- When the menu is shown
- Then Made does not run `grok plugin install`

#### Scenario: Install failure leaves hooks unavailable

- Given PATH detection reported grok and `grok plugin install` fails
- When the user starts Grok from the menu or by typing grok in a shell
- Then Grok still starts, Made records for Grok session follow that session-status hooks are unavailable, Made does not hand-edit `config.toml`, Made does not pass OpenCode's plugin environment to Grok

#### Scenario: Update from the same path
- Given grok-made installed by an earlier Made version from the same application path
- When Made with a higher shipped version ensures the plugin
- Then the installed copy has the shipped version and its skill, exactly one grok-made is installed, and the user's other plugins and settings are unchanged

### Requirement: Antigravity plugin package, native hook, and private event log
Made MUST ship `plugins/antigravity-made` containing `plugin.json` (carrying the workspace version and `"name": "antigravity-made"`), `README.md`, `hooks.json` at the plugin root (never `hooks/hooks.json`), and the native executable `bin/made-antigravity-status` (`.exe` on Windows) built from `crates/made-antigravity-hook` reusing `made-hook-common` with no interpreter dependency. `hooks.json` MUST register `SessionStart`, `PreInvocation`, `PostInvocation`, `PreToolUse`, `PostToolUse`, and `Stop` with `async: true`, `timeout: 5`, and the command `bin/made-antigravity-status`, relative to the plugin folder in which Antigravity runs hooks (staged with `.exe` suffix for `x86_64-pc-windows-msvc` by `stage-antigravity-plugin.sh`), and MUST pass `agy plugin validate --strict` with zero errors and zero warnings. The hook MUST read one JSON object from `stdin` within the shared 2-second deadline, deserialize into a fixed metadata-only struct without `#[serde(deny_unknown_fields)]` (ignoring unknown fields and never serializing `lastUserInput`, `transcriptPath`, `artifactDirectoryPath`, `modelName`, or tool arguments/results), and emit one JSONL record containing timestamp (`YYYY-MM-DDTHH:MM:SSZ`), `conversation_id`, `root_conversation_id`, `event`, derived `status` (`SessionStart`/`Stop`→`idle`; `PreInvocation`/`PostInvocation`/`PreToolUse`/`PostToolUse`→`working`), `cwd` (`cwd` when non-empty, else first non-empty `workspacePaths` entry), and `pids` (process ancestry chain up to 32 hops). The hook MUST drop any serialized line exceeding 4 KiB rather than corrupting or truncating JSON mid-line. Both the hook and Made readers (`made-app`, `made-remote`) MUST resolve the shared per-user event log to `<data_dir>/antigravity/status.jsonl`, matching `AppPaths::data_dir()` (`$XDG_DATA_HOME/made` or `$HOME/.local/share/made` on Linux, `$HOME/Library/Application Support/Made` on macOS, `%APPDATA%\Made` on Windows; Windows runtime behavior `UNVERIFIED` until tested on Windows). On Unix, the directory MUST be `0700` and files `0600`, opened with `O_NOFOLLOW | O_NONBLOCK`, rejecting symlinks and non-regular files; on Windows, symlink/reparse-point targets MUST be rejected. Appends MUST take an advisory lock on `<data_dir>/antigravity/status.jsonl.lock` (read+write handle, 1-second wait) and rotate `status.jsonl` directly over `status.jsonl.1` when the next line would exceed 1 MiB (same semantics as `made_platform::append_private_log_rotated`). The log is shared per user and MUST NOT be deleted on tab close; readers track byte offset plus file identity/size across rotations and ignore malformed, oversized, or pre-tab-start lines. The hook MUST print nothing to stdout or stderr and always exit 0.

#### Scenario: Strict plugin validation passes
- Given the staged `plugins/antigravity-made` directory
- When `agy plugin validate --strict` runs against it
- Then validation exits 0 with zero errors and zero warnings

#### Scenario: Hook drops sensitive and unknown fields and exits 0
- Given a JSON event payload on `stdin` containing `conversationId`, `cwd`, `workspacePaths`, `hookEventName`, `lastUserInput`, `transcriptPath`, tool arguments, and an unknown future field
- When `made-antigravity-status` executes
- Then stdout and stderr are empty, exit status is 0, and the written JSONL line contains only the bounded metadata fields

#### Scenario: Hook handles directory fallback and oversized lines
- Given a payload whose `cwd` is empty and `workspacePaths` is `["/work/app", "/work/shared"]`, and a second payload whose serialized record exceeds 4 KiB
- When `made-antigravity-status` runs for each
- Then the first records `/work/app` and the second is dropped without writing a partial line

#### Scenario: Rotation bounds disk usage under advisory lock
- Given `status.jsonl` is just under 1 MiB and a new valid line would push it past 1 MiB
- When `made-antigravity-status` appends the line
- Then `status.jsonl` rotates to `status.jsonl.1` under `status.jsonl.lock`, the new line starts a fresh `status.jsonl`, and total retained size stays bounded to ~2 MiB

### Requirement: Automatic idempotent Antigravity plugin install
After local metadata-only `PATH` detection finds `agy`, Made MUST run a one-shot background worker that compares the version of `<home>/.gemini/config/plugins/antigravity-made/plugin.json` (resolved via `Platform::home_dir()`, never `HOME` alone) against the staged `<install_root>/plugins/antigravity-made/plugin.json`, verifying `"name": "antigravity-made"` and comparing dotted numeric cores (ignoring prerelease/build suffixes, matching Grok's `cmp_dotted`). When missing or older, Made MUST execute `agy plugin install <canonical_shipped_path>` with no shell, stripping `CONFIG_CONTENT_ENV` and hiding the console window on Windows, with a bounded timeout; when equal or newer, Made MUST skip installation, except that a copy of equal version that lacks the `made-browser` skill of the shipped package MUST be treated as older. An explicit catalog without detection MUST NOT run the installer. On Windows, if `agy` resolves to a `.cmd`/`.bat` shim, launching it directly MUST NOT invoke an arbitrary shell command line (fail closed as install unavailable if direct execution fails; Windows behavior `UNVERIFIED`). Made MUST NOT edit `~/.gemini/antigravity-cli/settings.json`, redirect configuration directories, or uninstall the plugin. Install failure MUST NOT block launching `agy` and MUST surface hooks unavailable in diagnostics.

#### Scenario: Missing or older plugin installs once
- Given `agy` is detected locally and the installed `antigravity-made` plugin is missing or older than the shipped version
- When background initialization completes
- Then Made runs `agy plugin install <canonical_shipped_path>` once and records success; an already-current, newer, or different-name installed manifest is handled without overwriting a newer copy

#### Scenario: Install failure fails open
- Given `agy plugin install` exits non-zero or the staged package is missing
- When the user launches `Antigravity`
- Then `agy` still launches normally and the Antigravity diagnostics row reports hooks unavailable

### Requirement: Responsiveness and Lightness

Made MUST NOT use a webview runtime for its interface. The browser of a conversation (`specs/agent-browser.md`) is a separate program that runs only after it was used, and Made draws its pages itself. Extreme responsiveness and fluid interaction are base v1 acceptance criteria; Calm Editor visual quality is owned by the UI spec. Shell use, optional OpenCode, tab switching, preview roundtrip, and explorer hide/resize MUST NOT block input or perform synchronous tree/preview scans on the UI thread. On a supported reference machine, Made SHOULD meet these targets: startup to an interactive terminal and browsable explorer within 2 seconds for a 10,000-file workspace, reported cwd, active-session, or view-directory change to explorer update within 500 ms, terminal input-to-render within 50 ms, and sustained output at 60 frames per second without losing input. Hidden tabs and preview-covered terminals MUST consume bounded output and connection state without rendering hidden grids; activation MUST show current state without replaying an unbounded UI backlog. Evidence MUST distinguish automated/model and software-rendered checks from real hardware-accelerated GUI measurements, with machine, backend, workload, tab count and unverified platforms recorded; software evidence alone MUST NOT claim hardware smoothness.

#### Scenario: Startup budget

- Given a supported reference machine and a 10,000-file workspace
- When Made starts
- Then the terminal is interactive and the explorer is available for browsing within 2 seconds, excluding first-run OS prompts

#### Scenario: Session switch budget

- Given integration is connected
- When the active session changes
- Then the explorer updates within 500 ms

#### Scenario: Input latency

- Given OpenCode is running
- When the user presses a key
- Then the resulting terminal update is rendered within 50 ms under normal load

#### Scenario: Sustained output

- Given OpenCode produces sustained output
- When the user types and scrolls
- Then the terminal remains responsive, input is not lost, and rendering stays near 60 frames per second or degrades without blocking input

#### Scenario: No webview

- Given a running Made instance in which no browser was used
- When its process tree is inspected
- Then no webview or browser process is present

#### Scenario: Complete terminal-first performance evidence

- Given a documented reference machine, backend, a 10,000-file workspace and at least three live workspace tabs with sustained output in an inactive tab
- When real shell cd follow, optional OpenCode follow, tab switching, preview open/return and explorer hide/resize are measured and visually reviewed at both required window sizes
- Then evidence records startup, cwd/session-follow latency, input latency and frame pacing against the stated targets, verifies bounded hidden-tab processing with no hidden grid painting, and separates hardware GUI evidence from software/model checks and unverified platforms

### Requirement: About Presentation

Made MUST present About as an opaque floating card opened by the header MADE wordmark. About MUST show the MADE wordmark, the Made application name and version, a short product description, the Updates section defined below, the browser row defined below, and a labeled `Show diagnostics` button. The status pill, reason, copy diagnostics actions, notices, sectioned connection/session/worktree/version/metrics/log detail, bounded log block, previous-log row, active-log path/copy row, and other technical detail MUST remain hidden until the user activates `Show diagnostics`; activating it MUST reveal the existing Diagnostics content in the same card and change the button label to `Hide diagnostics`, which hides that detail again. While diagnostics are revealed, the toggle MUST use the active accent treatment; while hidden, it MUST use the secondary treatment. The diagnostics detail MUST reveal with a smooth fade and height growth over about 220 ms and reverse when hidden. Closing and reopening About MUST return it to the default About-only state with diagnostics hidden. The About card MUST be a fixed, centered, non-resizable, non-movable card with no resize or move affordance. While diagnostics are hidden it MUST use a compact height; when diagnostics are revealed it MUST grow to use the available application height, with the diagnostics body taking the remaining space, and return to the compact height when hidden or reopened. The Updates section MUST state the update status in one short line: for a non-installed build, that updates are not available for this build, with no update controls; otherwise one of up to date with the time of the last successful check, checking, downloading the named version, the named version ready to install, that the last check could not reach the update service, that the download of the named version failed, or that the named version failed verification and was discarded. For an installed build it MUST offer a `Check for updates` button that starts one check and is unavailable while a check or download is in progress, a `Check for updates automatically` toggle that shows and changes the REL-10 choice, and, while a verified update is ready, a `Restart to update` button. Activating `Restart to update` MUST show, inside the About card, an inline confirmation that names the target version and states that every open workspace, terminal and running session, including OpenCode, Grok and SSH sessions, will close and will not be restored, with `Restart now` and `Not now` actions; `Not now` or closing About MUST dismiss the confirmation and leave the current version running with all workspaces untouched, and reopening About MUST NOT show it. The browser row MUST appear only where the build has the Agent Browser. It MUST name the Chrome in use with its version, or that it is the installed Chrome, that none is downloaded yet, or that the next use asks; it MUST NOT show the version of `agent-browser`. When Made downloaded a Chrome, a bin directly after the text MUST offer to uninstall it, replaced on activation by `Uninstall?` with a check and an x in the row; the check MUST act only after about 0.5 s, so that a double click removes nothing. When the user chose the installed Chrome, the row MUST offer `Switch to Chrome for Testing`. A long status, reason or path MUST be truncated instead of widening the card. The compact height MUST fit the Updates section, its inline confirmation and the browser row. The About card MUST remain usable at the documented responsive sizes, and the diagnostics toggle and every Updates control MUST be keyboard reachable with a visible focus ring and matching accessible name.

#### Scenario: About default content

- Given a live workspace at 1280×800 or 720×480
- When the user opens About from the MADE wordmark
- Then the card shows the MADE wordmark, the Made application name and version, the short product description, the Updates section with its status line and the controls available for that build, and a `Show diagnostics` button in the secondary treatment, while the status pill, diagnostics sections, bounded log block, previous-log row, active-log row, and copy diagnostics actions remain hidden

#### Scenario: About diagnostics reveal and reset

- Given About is open with diagnostics hidden
- When the user activates `Show diagnostics`, then `Hide diagnostics`, then closes and reopens About
- Then the first activation reveals the existing Diagnostics detail in the same card, changes the button to `Hide diagnostics`, and switches that button to the active accent treatment; the second hides that detail, returns the button to the secondary treatment, and restores the compact card; and reopening About shows only the default About content with diagnostics hidden

#### Scenario: About diagnostics reveal animation

- Given About is open with diagnostics hidden at 1280×800 or 720×480
- When the user activates `Show diagnostics`, then `Hide diagnostics`
- Then the detail fades in while the card grows smoothly over about 220 ms, the reveal passes through intermediate heights rather than jumping, and hiding reverses the animation back to the compact About card

#### Scenario: About height and resize behavior

- Given About is open at 1280×800 or 720×480
- When the user inspects the card with diagnostics hidden, then reveals diagnostics, then hides them again
- Then the card has no resize or move affordance, stays centered, uses a compact height while diagnostics are hidden, grows to use the available application height below the title-bar band (the expanded card never reaches the band, so the wordmark and the Windows and Linux caption buttons stay reachable) when they are revealed, and returns to the compact height when they are hidden or About is reopened

#### Scenario: About Updates controls in an installed build

- Given an installed build at 1280×800 or 720×480 with no update ready
- When the user opens About and reaches the Updates controls by pointer and keyboard
- Then the status line shows up to date, checking, that the last check could not reach the update service, that a download failed, or that a version failed verification and was discarded, as applicable; `Check for updates` and `Check for updates automatically` are reachable with visible focus and matching accessible names; `Check for updates` is unavailable while a check or download runs; changing the toggle changes the REL-10 choice; and no `Restart to update` button is shown

#### Scenario: Restart confirmation inside About

- Given an installed build with verified update `0.3.0` ready and open workspaces
- When the user activates `Restart to update`, then `Not now`, then activates it again and closes About, then reopens About
- Then each activation shows an inline confirmation in the About card naming `0.3.0` and stating that every open workspace, terminal and running session, including OpenCode, Grok and SSH sessions, will close and not be restored, with `Restart now` and `Not now`; `Not now` and closing About dismiss it with all workspaces untouched; and reopening About shows the ready state without the confirmation

#### Scenario: About in a non-installed build

- Given a development or `cargo run` build
- When the user opens About
- Then the Updates section states that updates are not available for this build, shows no update controls and no error treatment

#### Scenario: Uninstalling the browser
- Given a downloaded Chrome and no running browser
- When the user double-clicks the bin, then waits and activates the check
- Then the double click removes nothing, the check removes the downloaded Chrome, and the row says that the next use asks

#### Scenario: Back to the downloaded browser
- Given the user chose the installed Chrome
- When the user activates `Switch to Chrome for Testing`
- Then the next use asks for the download again

#### Scenario: Long reasons
- Given revealed diagnostics with a reason longer than the card
- When About is shown at 1280×800 and 720×480
- Then the reason is truncated and every control stays inside the card

### Requirement: Complete and launchable installed layout (REL-03)

An installed build MUST contain, at the locations the release build resolves them, the release-profile `made-app` executable, the app-owned `plugins/opencode-made` package without `node_modules`, the shipped `plugins/grok-made` package with the file set defined by `specs/changes/archive/20261123-grok-native-hook/` (realized as `Shipped Grok plugin install` in `specs/grok-session-follow.md`), which MUST include the native `made-grok-status` hook executable built for the release's target and no Python file, the shipped `plugins/claude-code-made` package with its manifest (`.claude-plugin/plugin.json`), `hooks/hooks.json`, README and the executable native hook `bin/made-claude-status` (`bin/made-claude-status.exe` on Windows) built for the release's target, the `remote/<target>/made-remote` companion for each of x86_64-unknown-linux-gnu, aarch64-unknown-linux-gnu and aarch64-apple-darwin matching the assembled companion manifest hashes, the platform-specific `made-askpass` helper, the Agent Browser's files, and the LICENSE file. The browser's files are, next to the application executable, the `agent-browser` executable of the version and SHA-256 pinned in the repository for the release's target, and, where the package keeps its plugins and license, the `made-browser` skill with its helper built for that target inside each of the five plugin packages, and the notices that the licenses of `agent-browser` and its bundled components require. Chrome MUST NOT be part of any package. Executable files MUST keep their executable permission where the OS uses one. The installed app MUST resolve the OpenCode plugin from its installation root (not a repository or development path), find the Grok plugin, the Claude Code plugin, companions, askpass and the browser's files, and MUST NOT download any of them at runtime. Only Chrome itself is downloaded, under AB-04. Before a release is published, the packaged build for each target MUST be launched from its installed layout and pass the existing smoke check with the plugin, Grok hook, Claude Code hook, companion, askpass and browser file resolution confirmed, with `agent-browser` reporting the pinned version, and with its update location confirmed as the production repository.

#### Scenario: Fresh install launches with all components resolved

- Given Made freshly installed from a release on each of macOS arm64, Linux x64 and Windows x64
- When the user launches it and opens a folder
- Then a usable terminal and explorer appear, Diagnostics reports the OpenCode plugin source as the installed location, and the Grok plugin, all three companions and askpass are found without any network download

#### Scenario: Companion integrity in the installed layout

- Given an installed build
- When its three `remote/<target>/made-remote` files are hashed
- Then each hash matches the companion manifest assembled for that release, and each companion, the askpass helper and the native `made-grok-status` and `made-claude-status` hooks is executable on Unix-like systems, and `plugins/grok-made` contains no Python file

#### Scenario: Release blocked by a broken layout

- Given a packaged target whose installed layout lacks `plugins/opencode-made/package.json`
- When the pre-publish launch check runs
- Then the check fails and REL-01 prevents the release from being published

#### Scenario: Browser files in the installed layout
- Given the installed layout of each target, including one reached by an in-app update
- When the pre-publish check runs
- Then `agent-browser` runs from it and reports the pinned version, `made-browser` runs, the skill and the notices are present, no Chrome is included, and on macOS the bundle's signature verifies

#### Scenario: Wrong download is refused
- Given a release build whose fetched `agent-browser` does not match the pinned SHA-256
- When the package is staged
- Then staging fails and nothing is published

### Requirement: Self-contained installation (REL-04)

On a supported OS baseline, an end user MUST be able to install and run Made with no prerequisite installation: no language runtime (such as Node.js, Python, .NET or Java), no package-manager dependency, no C/C++ runtime redistributable (such as the Microsoft Visual C++ Redistributable) and no separately installed installer or updater component. Everything the core app needs beyond the supported OS baseline MUST ship in the release package, and the installer and updater MUST satisfy the same rule for their own runtime needs. The core app is launch, the terminal with the user's shell, explorer, read-only preview, About and Diagnostics, and REL-06 to REL-11 updates. The Agent Browser needs no runtime such as Node.js; its Chrome is optional, obtained only under AB-04, and libraries that Chrome needs beyond the Linux baseline are not prerequisites of Made: their absence MUST only produce the failure state of AB-06. Optional external tools are not prerequisites: their absence MUST leave the core app usable and MUST produce only the unavailable or degraded states the realized specs already define. This rule covers the bundled plugin packages: `plugins/opencode-made`, `plugins/grok-made` and `plugins/claude-code-made`, including the Grok and Claude Code hooks, MUST NOT require anything beyond what the corresponding optional external tool itself provides; the Claude Code hook is a native executable that needs no interpreter or other prerequisite and keeps its executable bit. This depends on the now realized `Grok status hook` and `Shipped Grok plugin install` requirements in `specs/grok-session-follow.md` (archived change `specs/changes/archive/20261123-grok-native-hook/`), which replace the Python Grok hook with a native per-target executable and so remove the host python3 requirement; a release MUST NOT be published while a bundled plugin still needs a host runtime.

The supported OS baseline is: Windows 10 version 1809 or later and Windows 11, x64; macOS 12 or later on arm64 (Apple silicon); Intel Macs are not supported; Linux x64 with glibc 2.35 or later and a graphical desktop session. On Linux, the baseline is assumed to provide glibc, `libgcc_s.so.1`, libxkbcommon, the Wayland and X11 client libraries, EGL/GL and a Vulkan loader; Made MUST NOT depend on any other host library, and the release binaries MUST NOT require a glibc symbol version newer than 2.35. Binary inspection covers the ELF `NEEDED` entries; libraries loaded at runtime by name (libxkbcommon, Wayland, X11, EGL/GL and Vulkan) are covered by the fresh-distribution acceptance below. macOS release binaries MUST declare a minimum OS version of 12.0 or lower. Linux acceptance distributions are Ubuntu 22.04, Ubuntu 24.04 and the current Fedora release at release time. The Linux AppImage MUST launch and update without host FUSE support installed, meaning no libfuse library and no `fusermount` helper. When the AppImage extracts itself to run, the extraction target MUST be a private per-user location that other users cannot create, replace or write: a directory in the running user's home whose parent belongs to that user, named for the Made version and the image's content so that two builds of one version never share an extraction. This location is the control. As defence in depth, Made MUST NOT run from a reused extraction directory that is a symlink, is not owned by that user, or has any group or other permission bit (mode `077`) set, and MUST NOT run from an incomplete extraction, such as one cut short when extracting was interrupted; in those cases Made MUST either extract to a fresh directory owned by the user with mode `077` clear, or exit with a clear message, and an interrupted extraction MUST NOT leave Made unable to start.

#### Scenario: Fresh Windows machine

- Given a fresh Windows 10 1809 x64 machine and a fresh Windows 11 x64 machine with only the OS defaults installed (no Visual C++ Redistributable, .NET, Node.js, Python, git, OpenCode or Grok)
- When the user runs the release installer and launches Made
- Then installation and launch succeed with no missing-DLL or missing-runtime error, and the terminal, explorer and preview work

#### Scenario: Fresh macOS machine

- Given a fresh macOS 12 or later machine on arm64 with no developer tools, Homebrew, OpenCode or Grok installed
- When the user installs Made from the release for that architecture and launches it after the REL-05 first-run steps
- Then Made launches and the terminal, explorer and preview work with no prompt to install additional software

#### Scenario: Fresh Linux desktop without FUSE

- Given fresh Ubuntu 22.04, Ubuntu 24.04 and current Fedora desktop installations, each in an X11 session and in a Wayland session, with no build packages, no libfuse or `fusermount`, OpenCode or Grok installed
- When the user downloads the AppImage, marks it executable and launches it
- Then Made launches and the terminal, explorer and preview work without installing any package

#### Scenario: AppImage extraction directory is private

- Given a pre-planted entry at the location the AppImage would reuse for extraction: a directory owned by another user, a directory owned by the user with a group or other permission bit set, and a symlink to a directory
- When the user launches the AppImage in each case
- Then Made does not run from that entry; Made either extracts to a fresh directory owned by the user with mode `077` clear and runs from it, or exits with a clear message

#### Scenario: Interrupted AppImage extraction

- Given an earlier extraction at the AppImage's extraction location that was cut short, with a file truncated or most files missing
- When the user launches the AppImage
- Then Made does not run from the incomplete extraction; it extracts afresh and starts, or exits with a clear message and starts on the next launch

#### Scenario: Dependency inspection

- Given the release binaries for each target, including the installer and updater binaries
- When their dynamic library dependencies are inspected
- Then Windows binaries depend only on DLLs provided by the supported Windows baseline, macOS binaries only on system frameworks and libraries with a declared minimum OS of 12.0 or lower, and Linux binaries' ELF `NEEDED` entries only on the listed Linux baseline libraries with no glibc symbol version newer than 2.35

#### Scenario: Optional tools absent

- Given an installed build on a machine without OpenCode, Grok, OpenSSH or git
- When the user opens a folder and uses the `+` menu, Explorer source-control view and SSH server management
- Then the core app remains usable, OpenCode and Grok rows are not offered, source-control status shows its realized failure state without blocking the file tree, and SSH reports its realized unavailable state

### Requirement: Minimal Workspace Layout

Made MUST present a terminal-first workspace in one native window: workspace tabs above the content area, a selected left surface that is either the terminal, on which the browser panel of AB-07 (`specs/agent-browser.md`) can lie or stand beside it, or the full-left preview (a file view with editing, or a change diff), and a full-height explorer in the right column. Persistent header icon actions MUST be icon-only buttons with tooltips and accessible labels: Open workspace (`+`), Explorer toggle, and the optional Sessions action when shown, joined on Windows and Linux by the three caption buttons of `Windows and Linux Window Controls`, which are icon-only with tooltips and accessible names as well; Made MUST NOT show a `Servidores SSH` header action, because SSH host management lives in the Open workspace screen under SSH-01. The Open workspace action MUST live in the workspace tab strip after the last visible tab and after the overflow trigger when that shows, use an app-drawn `+` glyph, reserve its width in the tab-fitting budget, and remain reachable with the overflow trigger when tabs overflow. The app-drawn `+` MUST retain its tab-strip placement, MUST use the tooltip and accessible name `Open workspace`, and activating it MUST open the Open workspace screen directly with no menu, whether or not any integrated TUI is detected or any SSH server is saved; local and remote choices are offered by that screen (`Open Workspace Screen`). Existing confirmation semantics remain unchanged for local launches. The remaining right icon group MUST order Sessions (when shown), Explorer left-to-right, keeping Explorer rightmost among the header icon actions; on Windows and Linux the three caption buttons follow it after a 12px (8px compact) gap. The top header MUST NOT show text labels for those icon actions; the Made identity and workspace-tab labels remain text, and workspace tabs MUST retain a close affordance. The header controls MUST float directly over the window clear/native backdrop and, except the Windows and Linux caption buttons of `Windows and Linux Window Controls`, which span the whole band height, MUST share one vertical center and square hit targets, with vertically centered glyphs and the last icon’s glyph centered in its target. Workspace tabs MUST start at the window gutter/card left edge, except on macOS outside native fullscreen, where they start after the traffic-light clearance of `macOS Traffic Lights`. The header control row MUST span the window gutter to `width - gutter` with no extra horizontal padding (the Windows and Linux caption buttons excepted), so on macOS the last right-side icon’s 26/24 target, selected/hover fill, and focus ring end at the explorer/terminal card right edge with no gutter overhang; on Windows and Linux that icon ends 12px (8px compact) before Minimize and the caption buttons end the row flush to the window's top-right corner. The 14px glyph MUST remain centered inside its target with normal optical padding on both sides, so its visible edge is inset from the card border. The wordmark MUST sit to the right of the tab strip immediately before the right icon group. The tab-fitting budget MUST reserve a 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark; with few tabs the visible flexible space between the last visible control and the wordmark is larger because the boundary is reserved, not measured from the last control. The wordmark-to-first-right-icon gap MUST be exactly 24px wide / 18px compact. The whole right cluster (including the caption buttons on Windows and Linux) MUST be reserved so tabs, `+`, and overflow never overlap it, and the wordmark MUST NOT paint a tab fill, hover fill, or selection treatment. The MADE wordmark MUST be the persistent About trigger. While a workspace is active, activating the wordmark by pointer or keyboard MUST open and close the About card; when no workspace is active, activation MUST NOT open or toggle the About card. The wordmark MUST keep its two-tone MADE brand identity, MUST show a pointer cursor over its target, MUST expose the tooltip and accessibility name `About`, or `About, update ready` while the update indicator is shown, MUST provide a target of at least 24×24, MUST show a visible keyboard focus ring, and MUST activate on Enter or Space. While an installed build has a verified update ready to install (REL-07), the wordmark MUST show one discreet app-drawn accent dot as its update indicator; the indicator MUST NOT add a text label, banner, pill, tab fill, hover fill or selection treatment, MUST NOT change the wordmark target, the documented gaps or the reserved right-cluster width, and MUST be absent in every other state. The indicator appears only on the header wordmark while a workspace is active; the picker wordmark (the brand-only MADE wordmark on the folder picker shown when no workspace is active) never shows it, and a ready update is indicated again once a workspace becomes active. The top workspace strip and workspace tabs MUST both be 26/24 high while session-map metrics remain unchanged. Header icon actions, optional session tabs, explorer rows and picker rows share one interaction system: hover uses a `BG_HOVER` filled rounded rect with radius 6 and no border; selection uses a `BG_SELECTED` filled rounded rect with no border or accent bar; inactive icons use reduced opacity that returns to full on hover or selection; the member icons of a group tab are the exception: their hover paints a rounded fill clear of every tab fill and never changes the icon's color or opacity (`Workspace Tab Groups`). The wordmark trigger is the deliberate exception: it paints no hover or selection fill and conveys focus with its focus ring. Workspace tabs use the dedicated selected/hover/idle-fill treatment and the OpenCode icon and session status dots defined by the Brand and Workspace Tabs requirement. Expanded explorer folders MUST be marked by a small app-drawn disclosure triangle and a brighter label only, with no border, accent side bar or extra expansion fill. Explorer rows MUST use 24px height, a 4px horizontal inset, 6px radius, a 16px icon slot inset 4px within the painted row fill (slot starts 8px from the row's left edge) and text starting 28px from the row's left edge, with depth adding 14px; files keep a quiet app-drawn bullet. Text and disclosure/bullet markers MUST be vertically centered on one optical center in the row. Selection and focus in the tree MUST be conveyed by the inset `BG_SELECTED` fill and `TEXT_PRIMARY` label only, with no focus outline around the row or the tree container. When the tree container receives keyboard focus with no row selected, the first visible row MUST become selected with that same fill and primary text, without opening a preview or changing pointer row activation. Every scroll area (explorer tree, picker list, preview, About) and the terminal scrollback bar MUST use hover-only floating overlay bars: no track or thumb at rest, a thumb-only fade over about 120–160 ms when the area is hovered, expansion on bar hover/drag with a faint track only then, fade-out on leave, zero allocated width and no layout shift, and no always-on track. Routine integration, shell-running, watcher, version, branch, revision and performance statuses MUST NOT consume persistent banners, pills, path/status rows or empty session strips; the strip of `Git sync strip`, shown only in the git view, is an action row and not such a status row, including while it shows `Up to date`; technical details belong in the About card's on-demand diagnostics detail. Update checking, downloading and check failures are routine statuses under this rule; the only persistent update cue is the wordmark update indicator, and update detail belongs in the About Updates section. Real shell/input, file/root and explicitly requested action errors MUST remain contextual and non-blocking. The explorer MUST occupy the full right content column with no preview below it, MUST be hideable/restorable through the header Explorer toggle, and MUST have a resizable width constrained to leave a usable left pane. Explorer width MUST be adjusted only by pointer-dragging its divider; the explorer header MUST NOT contain Wider, Narrower, Reload or Hide text actions and MUST NOT offer a routine manual refresh control. The left surface and the explorer card MUST be separated by a 4px pane gap in both layouts. At rest the divider MUST NOT paint a persistent line or grip; hover or drag MAY fade in only a small filled, fully rounded 2×32 capsule centered in that gap, using muted `BORDER_CONTROL` (and `ACCENT` at restrained opacity while dragging), with no full-height line and no boxed grip, while retaining a comfortable pointer hit area, with a fade-out on leave. Hiding it MUST give the left surface the reclaimed width without killing the shell, resetting the root or losing tree/preview state; restoring MUST reconcile changes that occurred while hidden. Width and visibility need only be retained for that live workspace, not across app restart. Keyboard reachability, accessible names, visible focus, target sizing and the pointer-only divider exception are owned by the Keyboard Focus and Accessibility requirement; the wordmark trigger behavior is owned here; essential controls MUST NOT clip or introduce noisy default technical chrome.

#### Scenario: Quiet shell workspace

- Given a newly opened folder and no running OpenCode
- When the default workspace is displayed
- Then a usable terminal and full-height right explorer appear without an empty preview, empty session strip, degraded/waiting banner, technical status bar or routine status pills; the header controls float over the clear/native backdrop without a persistent band and show only icon-only Open workspace (`+`) and Explorer actions, plus on Windows and Linux the three caption buttons, with accessible labels and no `Servidores SSH` action, no Diagnostics icon, and the MADE wordmark as the About trigger; and the explorer header shows no text action buttons

#### Scenario: Icon-only header controls

- Given a live workspace at 1280×800 or 720×480
- When the user inspects or keyboard-navigates the top header
- Then Open workspace (`+`), Explorer toggle and the visible optional Sessions action, with the Windows and Linux caption buttons, are icon-only with matching tooltips and accessible labels; the MADE brand text remains as the About trigger with the matching tooltip and accessibility name `About`; no persistent action text labels are rendered; workspace tabs retain their close affordance; and every one of these actions is reachable and visibly focused by keyboard

#### Scenario: Header placement and order

- Given a live workspace at 1280×800 or 720×480, with tabs that fit and a case that overflows
- When the header lays out
- Then workspace tabs start at the window gutter/card left edge (after the traffic-light clearance on macOS outside native fullscreen), the last right-side icon’s 26/24 target, selected/hover fill, and focus ring end at the card right edge (`width - gutter`) with no gutter overhang on macOS (on Windows and Linux that icon ends 12px, 8px compact, before the caption buttons, which are flush to the window's top-right corner) and the 14px glyph centered inside the target with normal optical padding, the header row (caption buttons excepted) has no extra horizontal padding, the top strip and tabs are 26/24 high with the card top at 38/34 and the strip vertically centered in that header band with 6/5 above and below it, the tab-fitting budget reserves the documented 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark (the visible space after the last visible control may be larger), the wordmark-to-first-icon gap is exactly 24px wide / 18px compact, the whole right cluster is reserved so tabs/plus/overflow never overlap it, the app-drawn `+` Open workspace action follows the last visible tab, with the overflow trigger between them when tabs overflow, the overflow trigger and `+` both remain reachable, the right icon group orders Sessions (when available), Explorer with Explorer rightmost among the header icon actions and, on Windows and Linux, ending 12px (8px compact) before the caption buttons, and no `Servidores SSH` action and no Diagnostics icon while retaining tooltips, accessible names, minimum targets, and keyboard focus, and the MADE wordmark stays immediately before that group with a target of at least 24×24 and the `About` tooltip and accessibility name

#### Scenario: Wordmark About trigger

- Given a live workspace at 1280×800 or 720×480, then the shell with no active workspace
- When the user activates the MADE wordmark by pointer, then by keyboard focus plus Enter, then by keyboard focus plus Space, then without an active workspace
- Then each activation while a workspace is active opens and closes the About card between closed and open, and activation without an active workspace does not open or close the card

#### Scenario: Unified hover and selection states

- Given header icon actions, the MADE wordmark About trigger, optional session tabs, workspace tabs, explorer rows, and picker rows
- When each is hovered, selected, focused, or at rest
- Then header icons, session tabs, explorer rows, and picker rows paint their documented borderless radius-6 `BG_HOVER` hover and `BG_SELECTED` selection fills; the MADE wordmark paints no `BG_HOVER`, `BG_SELECTED`, `BG_TAB_HOVER`, or `BG_TAB_SELECTED` fill and conveys keyboard focus with its visible focus ring; workspace tabs use the translucent idle fill and opaque `BG_TAB_HOVER` hover fill with no stroke, and the opaque `BG_TAB_SELECTED` fill with the faint 1px inside stroke; selected icon toggles paint no border or accent bar; tree and picker selection paint no focus outline; inactive tabs/icons use the reduced-opacity treatment; and focus rings, tooltips, accessible names, and minimum targets remain intact on every control except the deliberate tree/picker row exception

#### Scenario: Explorer folder and row presentation

- Given expanded and collapsed folders, files, hover, selection, and keyboard focus in the explorer tree
- When the tree renders
- Then expanded folders use a brighter label, rows use 24px height, a 4px horizontal inset, 6px radius, a 16px icon slot inset 4px within the painted row fill (slot starts 8px from the row's left edge) and text 28px from the row's left edge with 14px per depth, explorer entry icons are owned by the realized `specs/explorer-file-icons.md` specification, which is authoritative for their resolution and rendering, and replace the former app-drawn file bullet and folder disclosure triangle in that 16px slot, entry icons and labels share one vertical optical center, selection/focus uses only the inset `BG_SELECTED` fill plus `TEXT_PRIMARY` text, keyboard focus with no selection selects the first visible row without opening a preview, and no border, focus outline, accent side bar or extra expansion fill is painted

#### Scenario: Hover-only fading scrollbars

- Given overflowing explorer, picker, preview, diagnostics and terminal scroll content
- When the area is at rest, hovered, or its bar is hovered or dragged
- Then no track or thumb is painted at rest, the floating overlay bar fades in over about 120–160 ms as a thumb when the area is hovered, expands and strengthens on bar hover/drag with a faint track only then, fades out on leave, allocates zero width, and never shifts layout

#### Scenario: Explorer hide and restore

- Given an expanded tree and a running shell, with or without an open preview
- When the user activates the header Explorer toggle to hide, files change on disk, and the user activates it again to restore
- Then the left surface reclaims/releases its width, shell and preview state survive, the restored tree reflects current files while preserving valid expansion/selection, and the toggle remains reachable and focused by keyboard

#### Scenario: Explorer resize and compact layout

- Given either a 1280×800 or 720×480 window
- When the user pointer-drags the explorer divider or navigates the rest of the layout by keyboard
- Then its full-height width changes within usable bounds, the divider is invisible at rest and fades in a small capsule on hover or drag, the active left surface reflows without terminal corruption, no Wider/Narrower/Reload/Hide text action is present, essential controls have visible focus and do not clip, and the pointer-only divider is not a keyboard stop

#### Scenario: Explorer header action removal

- Given a visible explorer header
- When the user inspects or navigates it by pointer or keyboard
- Then no Wider, Narrower, Reload or Hide text action is present, and no routine manual refresh control is offered for normal live updates

#### Scenario: Hover-only explorer divider

- Given a visible explorer at rest
- When the divider is not hovered or dragged
- Then no vertical divider line or grip is painted; when hovered or dragged, a small capsule fades in within the 4px pane gap while the pointer hit area remains usable, and a mere hover does not change the stored per-workspace width

#### Scenario: Explorer splitter fade

- Given a visible explorer splitter with its 6px pointer hit area centered on the 4px pane gap
- When the pointer hovers, starts dragging, releases, or leaves
- Then the splitter paints nothing at rest, fades in over about 140 ms to a discreet filled, fully rounded 2×32 capsule inside the pane gap, touching neither card, using muted `BORDER_CONTROL` at partial opacity on hover, uses the green `ACCENT` at a restrained opacity while dragging, fades out on leave, keeps the resize cursor and “Drag to resize explorer” tooltip, remains pointer-only (not a keyboard stop), and never paints a bright permanent line

#### Scenario: No manual refresh control

- Given a visible explorer while files change on disk
- When the user looks for refresh actions
- Then no routine manual Reload control exists and creates, deletes and renames still appear automatically through the watcher

#### Scenario: Quiet integration chrome

- Given OpenCode is absent, inactive, disconnected, degraded, or has exited normally
- When the workspace chrome is inspected
- Then no routine degraded/waiting/unsupported banner or status pill is shown, and integration detail remains available only through the About card's on-demand diagnostics detail

#### Scenario: Open workspace replaces the plus menu and SSH header action

- Given a shell-only workspace and then a workspace with Sessions available at both responsive sizes, with tab overflow, no local OpenCode installed and saved SSH servers
- When the header is inspected and `+` is activated by pointer and keyboard
- Then no `Servidores SSH` header action is present, Explorer stays rightmost among the header icon actions, `+` keeps its tab-strip placement with the tooltip and accessible name `Open workspace` and opens the Open workspace screen directly with no menu, local and SSH choices are reachable from that screen, the right cluster is reserved in the fitting budget, and no routine technical banner or empty session strip is added

#### Scenario: Update-ready indicator

- Given an installed build at 1280×800 and 720×480, first with no update ready, then while an update is checking or downloading, then with a verified update ready, with tabs that fit and a case that overflows
- When the header lays out and the user hovers and keyboard-focuses the MADE wordmark
- Then no indicator is shown until the update is ready; once ready, one discreet accent dot appears on the wordmark with no text label, banner, pill or fill, the wordmark target, gaps, reserved right-cluster width and tab fitting are unchanged, and the tooltip and accessibility name read `About, update ready`; with no active workspace the picker wordmark shows no indicator, and reopening a workspace shows it again; a non-installed build never shows the indicator

### Requirement: Claude Code privacy and observation boundary

Made MUST observe Claude Code only through the structured status-protocol emissions of `Program status protocol in the terminal`, the metadata-only records of `Claude Code session events`, and the `pid`, `cwd`, `kind` and `name` fields of the `claude agents --json` listing as `Claude Code explorer follow and precedence` uses it, and the `sessionId` field of the entry that `Claude Code agent-view session follow` selects, only to show that conversation's browser (`specs/agent-browser.md`). Made MUST read a tab's terminal window title only as the bounded tooltip title of `Claude Code tab presentation` and as the selector of `Claude Code agent-view session follow`, only while a Claude Code protocol status is live in that tab, and a change of that title then also triggers a listing run; without a live protocol status a title change triggers nothing and the title is not kept. Made MUST use the user's input to a tab only to detect whether it submits a line (Enter, Return, or pasted text containing a newline) as a listing trigger, and MUST NOT keep, log or otherwise inspect that input. A window title MUST NOT be used for status or identity, other than to select that listed entry, and MUST NOT be used as or trusted as a shell or session directory; its one effect on a directory is to select, by exact normalized name, one of the user's own background sessions listed by `claude agents --json`, whose listed directory is then validated before use. On the host and on any SSH server, Made MUST NOT read or scrape screen or scrollback contents, prompts, Claude Code transcripts or session files, including Claude Code's internal `~/.claude/sessions` and `~/.claude/jobs` directories, the IDE lockfile, status-line output, or Claude Code configuration to derive status, title, identity or directory. The one exception to the reading limits of this requirement is the session list of the Open workspace screen, which reads session files only as `Session list reading boundary` of `specs/made-ui-ux.md` permits, displays only what it names, and feeds no tab's status, title, identity or directory; a session the user confirmed to delete there is removed as `Open Workspace Session Deletion` of that spec permits. Made MUST NOT configure a Claude Code status line or HTTP hook, MUST NOT open a network listener for Claude Code, and MUST NOT send any Claude Code data off the device, except that for an SSH tab the owned-session metadata SSH-11 permits travels from the server to the client over that tab's authenticated SSH transport, and the session list SSH-12 permits over that server's, and nothing else does. Prompt text, the protocol `msg` field, notification message text, tool data and transcript content MUST NOT be stored, logged, displayed or copied by Made, except the session label that boundary permits the list to display. Session titles, session ids and directories are untrusted: they MUST be sanitized by replacing control characters and newlines with spaces and removing bidirectional and format control characters before display, logging or copy, and directories MUST be validated before use and never executed or passed to a shell.

#### Scenario: No prompt or message content anywhere

- Given Claude Code sessions in Made tabs where prompts, permission notifications and protocol `msg` fields contain unique marker strings
- When every Made-owned spool, log file, diagnostics row and copied diagnostics report is searched
- Then no marker string is found

#### Scenario: Window titles and screen are not used

- Given Claude Code is present in a tab and the status protocol and hooks are unavailable
- When Claude Code changes the window title, including its working and idle glyph prefixes, and prints status text on screen
- Then Made derives no status, title, identity or directory from them and the tooltip stays `Claude Code`

#### Scenario: Permission message never shown

- Given Claude Code sends a session-level `state=blocked` emission with `kind=permission` and a `msg` whose decoded text contains a unique marker
- When the emission is received
- Then the dot becomes attention and the marker appears in no tooltip, log, spool, diagnostics row or copied report

#### Scenario: No network or Claude Code configuration access

- Given Claude Code sessions are running in Made tabs and the Open workspace screen is closed
- When Made's listening sockets, outbound connections and file accesses are inspected
- Then Made opened no listener or connection for Claude Code and read no Claude Code transcript, session, IDE lockfile or configuration file

#### Scenario: Remote metadata is the only Claude Code data crossing SSH

- Given remote Claude Code sessions in SSH tabs whose prompts, notifications, protocol `msg` fields and tool data contain unique marker strings
- When the SSH transport traffic Made generates for those tabs and every Made-owned remote and local file are inspected
- Then only owned-session metadata and listing-derived directories cross the transport, no marker string is found, and Made opened no listener or outbound connection for Claude Code outside that tab's SSH transport

#### Scenario: Browser of an agent-view conversation

- Given two background sessions with pages open, both opened in one tab from Claude Code's agent view
- When the user switches between them
- Then the panel shows the page of the one on screen, and when no listed entry or more than one matches the title, the panel shows the session of that tab that the user last started or prompted

### Requirement: Claude Code explorer follow and precedence

The directory of a live owned Claude Code session MUST drive its tab's explorer root. That directory comes from two sources. The first is the working directory carried by the most recent owned record of that session, whatever its event, applied when the record is ingested, within about 250 ms of the record being written. The second is Claude Code's documented agent listing, `claude agents --json`, which reports a directory change made with Claude Code's `/cd` command at once, while `/cd` fires no hook and only the next hook record carries the new directory. Made MUST run the listing only on a trigger from a local tab that owns a live Claude Code session: the tab starts owning a live session, having owned none; the user submits input to that tab, meaning Enter or Return, or pasted text containing a newline; or that tab's terminal title, as seen while a Claude Code protocol status is live in that tab, changes, which includes a protocol status becoming live again after it was absent. Each trigger MUST schedule a short burst of runs at about 0.2, 0.7 and 2 seconds after it; a trigger during a burst MUST extend that burst rather than start runs in parallel. Consecutive runs MUST start at least about 0.5 seconds apart, even under sustained triggers. Made MUST NOT run the listing while no trigger is pending, so an idle live session runs none, and hook-driven follow MUST work without any listing. A run MUST execute the `claude` absolute path found by the metadata-only PATH lookup with exactly the arguments `agents --json`, directly without a shell, with standard input closed, as the leader of its own process group on Unix (nothing is done on Windows), and never start while the previous run or its output reader is still active. The run and its process group MUST be killed and the run ignored when it has not finished within about 2 seconds or when the worker is stopped at app shutdown, which waits at most about 1 second for the worker; once the run has exited successfully, on Unix the output it wrote before exiting MUST be the listing even when another process still holds its output open, with no grace, while on other targets a run whose output has not ended within about 200 ms of its exit MUST be ignored; after any exit, successful or not, what is left of the run's process group MUST be killed when its output has not ended. Made MUST NOT signal its own process group; one app-wide worker runs the listing and one run serves every local tab. A `/cd` or session switch that reaches Claude Code without a trigger, such as scripted input with no newline, is not followed until the next trigger or hook record; this residual is accepted. In a successful listing, the entry whose `pid` equals the session's owned Claude Code process id supplies the session's directory from its `cwd`; an entry whose `kind` is `background` MUST NOT match by pid. A hook record MUST move the session's directory whenever its cwd differs from the session's current directory, and Made records that time as the session's last hook-driven move; a hook-driven move does not change what Made remembers of earlier listings. A listing MUST count only if its run started after the session's last hook-driven move; an earlier run MUST be ignored and not remembered. For an owned pid, the first counted listing from a burst no older than the owning tab's latest trigger, not yet used to answer that trigger, MUST apply its directory when it differs from the session's current directory, so a burst coalesced with another tab's trigger still answers it, and an own trigger whose burst produced no counted listing can be answered, at most once, by a later burst from another tab; any other counted listing MUST apply it only when it differs from the directory the previous counted listing gave for that pid or, on the first sighting of that pid, from the session's current directory. A listing that keeps reporting the same directory therefore applies again only at the start of a new trigger burst: persistent disagreement between hook records and the listing MUST NOT alternate the explorer without a new trigger and moves it at most once per trigger from the tab that owns the session (submitted input, title change or session start), never once per hook record or per trigger from another tab, and a stale hook record ingested after a newer listing moves the explorer back at most once before the next trigger. A listing whose run started more than about 5 seconds ago MUST NOT be used, neither for pid matching nor for making a new title selection under `Claude Code agent-view session follow`. A malformed listing entry, or one without a pid or directory, MUST be skipped on its own without discarding the other entries. A directory change from the listing counts as a directory change when choosing among sessions below. Any listing failure, including `claude` missing from PATH, a non-zero exit, a timeout, output that is not a JSON array of agents, or no entry for the session's pid, MUST change nothing, leaving the hook-derived directory and any earlier applied listing directory in place. Made MUST use only the `pid`, `cwd`, `kind` and `name` fields of a listing entry, and the `sessionId` of the entry that `Claude Code agent-view session follow` selects as `Claude Code privacy and observation boundary` allows, and MUST NOT keep, log, display or copy any other field. Explorer root precedence per tab MUST be OpenCode, then Claude Code, then Grok, then the shell directory: a connected OpenCode session, or its usable connected view directory as `specs/opencode-session-follow.md` defines, keeps the root while Claude Code is live; a live owned Claude Code session directory wins over open Grok sessions and the shell directory. With more than one live owned Claude Code session in a tab, the directory of the session that most recently started, submitted a prompt or changed directory MUST win. When no live owned Claude Code session remains, the explorer MUST return to the next applicable source in that order. Reported directories are untrusted: they MUST be validated as local absolute paths, never executed or passed to a shell, and a relative, missing or unreadable directory MUST NOT move the explorer. Claude Code presence known only from the status protocol, without a live owned session, MUST NOT move or hold the explorer root.

#### Scenario: Session start moves the explorer

- Given a local shell tab whose explorer follows the shell directory
- When the user starts Claude Code there and its session starts in a different directory
- Then the explorer switches to that directory within about 250 ms of the session-start record being written

#### Scenario: Working-directory change moves the explorer

- Given the explorer follows a live owned Claude Code session
- When a later record of that session, of any event, reports a different working directory
- Then the explorer switches to the new directory

#### Scenario: Worktree session follows later records

- Given the user starts `claude -w` in a shell tab, whose session start reports the original directory and whose later records report the new worktree directory
- When the first later record arrives
- Then the explorer switches from the original directory to the worktree directory

#### Scenario: `/cd` moves the explorer without a prompt

- Given the explorer follows a live owned Claude Code session and `claude agents --json` succeeds
- When the user types `/cd` to another readable directory, presses Enter and submits no prompt
- Then within about a second after Enter the explorer switches to that directory, and the next hook record carrying the same directory leaves it there

#### Scenario: Idle live session runs no listing

- Given a local tab owns a live Claude Code session
- When the user neither submits input to that tab nor its terminal title changes
- Then Made runs no `claude agents --json`, and hook records still move the explorer

#### Scenario: Listing failure leaves hook-driven follow unchanged

- Given the explorer follows a live owned Claude Code session, and `claude agents --json` is missing from PATH, exits non-zero, outlives its timeout, prints malformed output or lists no entry for the session's pid
- When hook records of that session arrive with new directories
- Then the explorer follows the hook records exactly as without the listing, and no listing failure moves the explorer or changes presentation

#### Scenario: Listing kept while another process holds its output

- Given on Unix a live owned Claude Code session, and a `claude agents --json` run that exits successfully with a complete listing while another process still holds its output open
- When the run has exited
- Then the listing is used at once, and what is left of the run's process group is killed

#### Scenario: Listing from before a hook move does not apply

- Given a listing run that reports a new directory for the session's pid, and a hook record ingested after that run started which moved the session to a different directory
- When that run's result arrives
- Then the explorer stays on the hook record's directory

#### Scenario: `/cd` first seen after a hook move still follows

- Given a hook record moved the session's directory, and a listing run that started before that move, and was ignored, already reported the directory of a later `/cd`
- When the next listing run, started after the hook move, reports that same `/cd` directory
- Then the explorer switches to the `/cd` directory

#### Scenario: `/cd` back after a hook move still follows

- Given a counted listing reported directory `A` for the session's pid, and a later hook record moved the session to `W`
- When the user runs `/cd A` and presses Enter
- Then the explorer switches to `A`

#### Scenario: Persistent hook and listing disagreement does not alternate

- Given hook records of a live owned Claude Code session keep reporting one directory while every listing reports another for its pid
- When further hook records and listings of the same trigger burst arrive, and later the user submits input once more
- Then within the burst the explorer takes the listing's directory at most once and the next hook record takes it back, the unchanged listing does not move it again until the new trigger, and the new trigger's burst moves it to the listing's directory at most once

#### Scenario: Stale hook record steps back at most once

- Given the explorer moved to a directory from a listing
- When a stale hook record naming the previous directory is ingested, followed by further listings of the same trigger burst reporting the same directory as before
- Then the explorer moves back to the hook record's directory once and stays there until a listing reports a different directory, another hook record moves it, or the first listing of a new trigger from that tab applies

#### Scenario: OpenCode in the same tab keeps the root

- Given OpenCode is connected in a tab where a live owned Claude Code session also exists
- When Claude Code events and status emissions arrive
- Then the explorer root, label, leading icon and dots stay OpenCode's, and when OpenCode disconnects while the Claude Code session is still live the root moves to the Claude Code session directory

#### Scenario: Claude Code outranks Grok

- Given a shell tab with an open Grok session whose directory is the explorer root
- When the user starts Claude Code in that tab and its session starts in another directory
- Then the explorer switches to the Claude Code session directory and Grok events do not move it back while that session is live

#### Scenario: Claude Code exit restores the next source

- Given the explorer follows a live owned Claude Code session, once in a tab that also has an open Grok session and once in a plain shell tab
- When Claude Code exits
- Then the first tab's explorer returns to the open Grok session's directory and the second tab's explorer returns to the shell directory

#### Scenario: Invalid directory does not move the explorer

- Given the explorer follows a live owned Claude Code session
- When a record reports a relative, missing or unreadable directory
- Then the explorer stays where it was and nothing in the report is executed

#### Scenario: Protocol-only presence does not hold the root

- Given Claude Code runs with hooks unavailable and sends status emissions, in a tab with an open Grok session
- When the emissions arrive
- Then the explorer follows the Grok session as before and Claude Code does not move or hold the root

### Requirement: Session list reading boundary

To build the list of `Open Workspace Recent Sessions`, and for no other purpose than the single lookup described at the end of this requirement, Made MAY read the session stores that the integrated programs keep on the selected host for the current user, in each program's default location or in the one its documented environment variable names in the environment that Made's direct launch of that program on that host receives, so that the list, the launch buttons and a resume always use the same store. A store that only a shell startup file relocates, and that a direct launch therefore does not use, is not listed. Made MUST take from them only: the session identifier, title or label as that requirement defines it, folder, recorded branch, creation and last-activity times, and the markers that tell a subagent, archived, deleted or headless session. When a store keeps those fields in the same file as the conversation, Made MAY read bounded parts of that file to find them, and MUST discard everything else at once: no other prompt, answer, tool data, attachment or credential MUST be kept, shown, logged, copied, relayed or derived into any state. Listed data MUST be used for no status, tab title, ownership or explorer-root decision.

Reading MUST be read-only and MUST NOT start any of the programs; only a deletion the user confirmed under `Open Workspace Session Deletion` changes a store. For the list, Made MUST NOT create, change, lock against its owner or delete a file of a store, except that reading a database another process is writing MAY use that database's own shared-memory coordination file when it already exists. A store that cannot be read under that rule, or whose format is not recognized, is a failed read of that program and MUST NOT be guessed at. Links MUST NOT lead a read outside the program's own data directory.

List data MUST live in memory only, for as long as the screen is open, and MUST NOT be written to disk, diagnostics, copied reports or logs; a log line MAY name the program, a fixed failure reason, the number of sessions and the duration. It MUST NOT leave the device, except that an SSH server's list travels to the client over that server's authenticated SSH transport.

Reading MUST happen off the UI thread and only on the occasions `Open Workspace Recent Sessions` names. Each program MUST have its own time limit of 5 seconds, and work and memory MUST be bounded whatever the number and size of stored sessions; exceeding a bound MUST skip that session or fail that program, never the screen. Without the screen Made MUST do none of this work. The one exception serves the Agent Browser (`specs/agent-browser.md`) for a local OpenCode or Grok conversation that runs a browser command or is on screen: to find the conversation that started a subagent, Made MAY read the identifier, the subagent marker and the parent identifier of that one session from the local store, in Grok's also the names of its session folders, with the same limits, and MUST keep only the resulting pair in memory.

#### Scenario: Conversations never surface

- Given stores of all five programs, locally and on an SSH server, with unique markers in prompts beyond the first, answers, tool inputs and outputs, attachments and credentials files, and a titled session whose first prompt also holds a marker
- When the list is read, filtered and a session opened, and then every Made state, log, diagnostics report, relayed frame and Made-owned file is searched
- Then no marker is found

#### Scenario: Stores are left as they were

- Given stores of all five programs, among them databases with and without a write-ahead log, one being written during the read, and one in an unknown format
- When the list is read
- Then every file's content, and the set of files, are what their programs left, no program process was started, the writer was never blocked or failed because of Made, and only the unknown format is reported as failed

#### Scenario: Large stores stay bounded

- Given 5,000 stored sessions, single conversation files over 500 MB and a database over 1 GB
- When the screen opens
- Then the UI keeps painting and accepting input, each program answers or fails within 5 seconds, and at most 200 rows are held

#### Scenario: No reading without the screen

- Given a workspace running for an hour with the screen closed
- When Made's file accesses are inspected
- Then no session store was read for the list
