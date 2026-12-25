# Proposal: Agent Browser

## Intent

Give each agent conversation in a local tab a browser that its agent and the user share, so that agents can open, test and debug pages without the user configuring Playwright or an MCP server, and the user sees and controls the same page. A prototype on macOS with Claude Code settled the interaction; this change defines the product.

## Scope

A new `agent-browser` domain: the browser of a conversation, its panel, the download of its Chrome, its use by Antigravity, Claude Code, Codex, Grok Build and OpenCode, its safety limits and its lifetime. Delivery on every desktop release target: macOS arm64, Linux x64 and Windows x64. Changes to realized requirements: Grok plugin install, Antigravity plugin install, the no-webview rule, the workspace layout, About, and the installed layout (REL-03, REL-04).

## Non-goals

- SSH and other remote tabs: they get no browser.
- Pointing at an element of the page to send it to the agent, a visible (headed) Chrome window, a menu for links, and cancelling a running download.
- Choosing files for a page and saving downloads from the panel. The agent can do both with the CLI (`upload`, `download`), and `Open in your browser` is the way out for the user.
- Persistent sign-ins, the user's own Chrome profile or extensions.
- A browser for agents started outside Made.
- Making Codex or any other agent less restricted: Made changes no sandbox, approval or permission setting.

## Approach

Made ships a pinned `agent-browser` CLI and runs one session of it per conversation. The CLI starts a headless Chrome on first use; Made draws the page it streams and sends the user's input. A native `made-browser` helper is the command agents run: it reads which conversation the command comes from, asks Made for that conversation's browser, waits for the user's download answer, and refuses what it cannot attribute. One skill text, shipped inside the plugin packages Made already installs, tells agents that the browser exists.

## Decision index

- **Engine:** `agent-browser`, pinned by version and hash and shipped with Made, instead of an own Chrome controller or Playwright. It is one native executable, needs no Node.js, and any agent that can run a command can use it.
- **Chrome:** Chrome for Testing, downloaded by `agent-browser install` after one consent, never bundled because Google's terms do not allow redistributing it as ours. Refusing it uses the installed Chrome. Made imposes no limit on the CLI's own `install` and `upgrade` commands.
- **Isolation:** one browser per conversation with a temporary profile, decided by the user: an agent's interface can switch conversations inside one tab while the earlier one keeps working, and the panel follows the conversation on screen. Made knows it exactly for OpenCode and Codex. For the others it follows what the user starts, resumes or prompts, so after going back to an earlier conversation the panel can lag until the next prompt. Costs accepted: one Chrome per conversation that uses a browser, closed after 10 minutes without use, and separate sign-ins per conversation.
- **Own session folder:** each conversation has its own folder for session files, so `close --all` reaches only its browser. The CLI's own options stay unblocked; the skill tells agents not to use those that leave its browser.
- **Chrome of other programs:** a Chrome that another program downloaded is used without asking and never updated or removed. When the user chose the installed Chrome, Made names it to the CLI explicitly, since the CLI prefers a downloaded one.
- **Cost when unused:** nothing starts until the first use; images stream only while the page can be seen; an unused browser closes after 10 minutes.
- **Skill delivery:** inside the plugins Made already installs for Antigravity, Codex and Grok Build, because none of them has a confirmed way to receive a skill for one session. It is therefore listed in their sessions outside Made, where it says that there is no browser. Claude Code loads it from its Made package through the launch environment; OpenCode's agents are pointed to it by Made's plugin. Neither changes user files. Approved by the user.
- **Claude Code's agent view:** Made also reads the session identifier of the listed entry on screen. It already reads the same field for the Open workspace screen, and without it background conversations would have no browser.
- **Nested programs:** an agent started inside another agent's command names a conversation that no tab shows, so its browser commands are refused instead of opening a page nobody sees.
- **Codex's first message:** Codex names a new conversation to its terminal only when its first reply ends, and its shared server's hooks know no tab. Made therefore finds the tab by when the user sent the message: the turn's start in Codex's database against the last Enters of every tab, with exactly one match or a refusal. It replaced a match by folder and creation time, which could choose a tab that had not sent the message. Two rare cases remain ([flow](design.md#flow)).
- **Codex on Windows:** there Codex never names its conversation to the terminal, so the match by Enter is the way that does not depend on hooks. Nobody has tried it with a real session on Windows; it is a known limit of the first release.
- **Skill name and content:** `made-browser`, because OpenCode has its own skill called `browser`. It holds only core commands for development and debugging; `--help` covers the rest.
- **Codex:** it starts as before, on its shared server. Every command names its conversation (`CODEX_SESSION_ID`), which was confirmed with two windows, so the browser is right without the tab's environment. An earlier decision to add `--no-daemon` was dropped with the user's agreement: no command ran with it in the tests. Codex asks the user before a browser command leaves its sandbox; Made does not loosen the sandbox.
- **Reaching Made without the environment:** commands of Codex's server and of OpenCode's subagents arrive without Made's variables, and can carry another agent's. Each agent's copy of the skill therefore brings the helper, which knows its agent and asks the running Made ([flow](design.md#flow)). No launch gets a browser variable. A command whose conversation no open tab shows is refused: refusing is preferred to acting on another page.
- **OpenCode's shared service:** its skill list is read when the service starts, and the service usually runs before Made does, so a skill folder given at launch did not reach the agent (found by the user). Made's plugin attaches an instruction to each conversation on screen instead, through OpenCode's own API, which a running service takes at once and which writes nothing to the user's configuration. OpenCode keeps the instruction with the conversation, also after Made is closed or removed; its text therefore speaks only of the time while the conversation is open in Made, and showing the conversation in Made again renews the path.
- **Grok reinstall:** Grok refuses to install a plugin again from the same path, so Made's updates have not reached installed copies. Made removes its own older copy first.
- **Windows helper:** the prototype's shell script becomes a native executable on all platforms.
- **Failure on Linux:** some distributions block the sandbox of a downloaded Chrome or lack its libraries. Made shows the reason and offers the installed Chrome; it never disables Chrome's sandbox and never runs a package manager.
- **Local access:** the page stream listens on loopback without a password. `agent-browser` refuses web pages from any other origin; other programs and other users of the same computer could connect. Accepted and documented, because the CLI offers no protection for it.

## Clarifications

- **Q:** On which systems does the first release include the browser?
  **A:** macOS, Linux and Windows.
- **Q:** What happens to the browser when the agent's interface switches to another conversation in the same tab?
  **A:** The browser belongs to the conversation, and the panel shows the one of the conversation on screen.
- **Q:** May the skill ship inside the plugins that Made installs in Grok, Codex and Antigravity, although it is then listed outside Made?
  **A:** Yes.
- **Q:** How should Codex's sandbox and shared server be handled?
  **A:** Codex keeps its shared server, because it names the conversation of each command, and asks for approval of browser commands.
- **Q:** May the change be archived although Grok had no credits left for a real session, and the checks of the installed packages run only when a release is built?
  **A:** Yes, with both recorded as pending in `tasks.md`.
