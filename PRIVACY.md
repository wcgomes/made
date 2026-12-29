# Privacy Policy

**Last updated:** 2026-12-28

Made (Minimal Agentic Development Environment) is a free, MIT-licensed, local-first desktop application. It is designed to keep your code, terminals, and sessions on your machine.

## Data Collection and Telemetry

- **No telemetry:** Made does not collect analytics, usage metrics, crash reports, or tracking data.
- **No accounts or identifiers:** Made requires no account and generates no installation or advertising identifier.
- **No automatic data transfer:** Made never uploads your workspace files, terminal contents, session titles, clipboard contents, or diagnostics logs.

## Your Coding Agents

Made is not an agent, an agent harness or a model provider. The agents are the command-line programs that you installed, such as Antigravity, Claude Code, Codex, Grok Build and OpenCode. Made runs them as they are, in a terminal or behind its chat, and none of them is required or preferred. Each keeps its own account, sign-in, settings and connection to its provider, and is governed by its own privacy policy.

## Network Activity

Made only makes outbound network requests in the following cases:

1. **Release update checks (installed builds only, opt-out):**
   - At launch and once every 24 hours, installed builds request `https://github.com/wcgomes/made/releases/latest/download/releases.<channel>.json` to check for a newer release.
   - Only standard HTTP headers are sent (`host`, `user-agent: Made/<version> (<os>; <arch>)`, `accept`, and `accept-encoding`), with no query strings, cookies, or user/device identifiers.
   - Connections use HTTPS only with a strict redirect host allowlist (`github.com`, `release-assets.githubusercontent.com`, and `objects.githubusercontent.com`).
   - You can turn this off in **About › Check for updates automatically**. Builds run from source (`cargo run`) or development artifacts never check for updates.
2. **User-initiated SSH and git operations:**
   - SSH remote workspaces connect only to hosts you configure, using your installed OpenSSH.
   - Git fetch, pull, push, and publish run only when you start them. Per-repository automatic fetch (every 5 minutes) is off by default and runs only in repositories where you explicitly enable it.
3. **Previewed documents and web links:**
   - When you open a Markdown or HTML file in the rendered preview, any remote `http`/`https` images referenced by that document are requested directly from their hosting servers.
   - External web links open in your browser only after you explicitly confirm them.
4. **The Agent Browser:**
   - The first time you or your agent need it, Made asks before downloading Chrome for Testing from Google (`googlechromelabs.github.io` and `storage.googleapis.com`). If you accept, Made looks there for a newer version about once a week, while you use the browser. If you refuse, it uses the Chrome installed on your computer and downloads nothing.
   - In an SSH tab the browser runs on your server. The first time it is needed there, Made asks before copying the program that drives it (`agent-browser`) to that server. If the server has no Chrome or Chromium, Made asks in the same question before the server itself downloads Chrome for Testing from the same Google addresses, and the server then looks there for a newer version about once a week, while you use the browser. To avoid it, install Chrome or Chromium on the server. The page travels only through your SSH connection.
   - The browser then connects to the pages that you or your agent open, and is governed by [Google's terms](https://www.google.com/chrome/terms/).
   - When you comment on a page and choose `Add to message`, Made saves one image of the visible page with your marks in its private temporary folder, as it does with an image you paste, and removes it by the same rules: after 7 days, or earlier when there are more than 64. In an agent tab shown as a chat, the image stays in memory instead and no file is saved. The image and your comments go into your agent's message field; the agent's provider receives them only when you send the message.

## Agent Desktop

Agent Desktop lets the agent of a conversation read and operate the applications on your computer, through the program `agent-desktop` that comes with Made. It is off in every conversation until you turn it on there, and off again after you close its tab or quit Made.

- **What the agent sees:** while it is on, the agent can read windows, their texts, notifications, the clipboard and, with the system's permission for it, images of the screen. It can also change the clipboard. It receives what it reads, and may send it to its model's provider under that provider's terms.
- **What Made does with it:** Made sends nothing of it over the network, and writes no application name, window title, text or command to its logs or diagnostics. It keeps the name of the application that was last used in memory, to show it on the icon.
- **What is stored:** `agent-desktop` keeps references to the elements it read, which can include their names, and images that the agent took from the clipboard, in a private folder of Made. They are removed when the conversation's last tab closes, and all of them when Made quits. No trace is recorded.
- **The system's permission:** on macOS you give the Accessibility permission, called Device Control and Data Access from macOS 27 on, to Made. It is wide: besides operating applications, it can expose what they show and what you type. Every program that runs in Made's terminals can then control applications, also while Agent Desktop is off. Made asks for nothing before you turn it on, and you can withdraw the permission at any time in the system's settings.
- **What the switch is not:** it decides whether Made's own tool works. It does not limit other programs, or an agent's own computer use.

## Local Storage and Secrets

- Made stores its settings, update state, and diagnostics logs in per-user private directories (restricted to your user account on Unix with `0700`/`0600` permissions).
- SSH passwords entered during a session are held in process memory only and are never written to disk, logs, command-line arguments, or environment variables.
- Clipboard text, clipboard image bytes, authentication tokens, and opened URLs are excluded or redacted from diagnostics logs.
- To list your recent sessions, the Open workspace screen reads the session stores that the integrated agents keep for your user, and only those of the agents found on the selected host.
  - It takes each session's identifier, title, folder, branch, times, and archived or subagent markers. For a session without a title it takes the short label the agent itself would show, which can be the start of your first prompt. Everything else in those stores is discarded as it is read.
  - To show which sessions are active, Made asks those agents while that screen is visible, each in the way it offers: it runs the agent's own session listing, asks the agent's local server only when that already runs, or reads the list that the agent keeps. It starts no service, reads no credential, and takes only each session's identifier, title, folder, process, status and times.
  - Made deletes a session only when you confirm it on its row. An active one is stopped first. It then runs that agent's own delete command, or, for Claude Code, which has none, removes that session's conversation file and data folder. This cannot be undone.
  - Stores are read when the screen opens, when you change host or press Refresh, after a deletion, and when an active session starts or ends. While the screen is visible, the store where Antigravity keeps its conversation summaries is also read about every five seconds, for their status. Reading never changes them. The list stays in memory while the screen is open and is not written to disk or logs.
  - Two lookups happen without that screen. One: so that a subagent uses the browser and the Agent Desktop switch of the conversation that started it, Made reads that one session's identifier, subagent marker and parent from that agent's local store. It keeps the pair in memory only.
  - A second one is for Codex, which names a new conversation to its terminal only after the first reply: when such a conversation uses the browser or Agent Desktop, Made reads from Codex's local session database whether you began it in Made and when its latest turn began, checks that no other Codex conversation began one at that time, and compares that with the time of the last Enter in each tab. It keeps in memory only those times and which tab shows the conversation.
  - For an SSH host, Made's helper reads the stores on that server and the list travels only over that SSH connection.
- When you show an agent tab as a chat, Made receives that conversation from the agent and keeps it in memory until you close the tab.
  - Made asks Claude Code to suggest your next message, as its own interface does. Claude Code makes the suggestion with its provider, unless you turned suggestions off in its settings.
  - Made starts the agent's own program and talks to it through that program's pipes, or to the agent's service on your computer. It opens no port for this, and does not read, keep or pass on your sign-in with the agent's provider. To talk to the agent's service it uses the password that this service keeps for programs on your computer.
  - Claude Code does not send earlier messages when a conversation is opened again, so Made reads that conversation's file, and the files Claude Code keeps for its subagents and tool results. It reads no other conversation's messages and changes none of these files.
  - Your messages go to the agent, and the agent sends them to its provider, as in its own interface. Made sends them nowhere else.
  - Messages, tool output, questions, answers and text you have not sent are not written to Made's files, logs or diagnostics.
  - So that the session list can show Claude Code conversations that you began in the chat, Made keeps their identifiers, at most the latest 1,000, in its private settings. For a copy of a conversation that you made there, it also keeps the identifiers of the original and of the message where the copy begins, for at most the latest 200 copies. It keeps nothing else of them.
  - The chat shows the name and state of each of the agent's MCP servers, how many tools it has and, in plain words, why it failed, and keeps this in memory only. When you turn one on or off, Made asks the agent to do it, and the agent saves it as it does in its own interface.
  - An image from the web in an answer is requested only when you ask to see it.

## More Information and Contact

For technical details on Made's security and privacy model, see [`wiki/security.md`](wiki/security.md).

Questions or privacy concerns can be reported via GitHub Issues:
https://github.com/wcgomes/made/issues
