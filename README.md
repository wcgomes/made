<p align="center">
  <img src="crates/made-app/assets/app-icon/made-icon-512.png" alt="Made app icon" width="128" height="128">
</p>

<h1 align="center">MADE</h1>

<p align="center"><strong>Minimal Agentic Development Environment</strong></p>

<p align="center">
  Your coding agents in a rich chat or in a fast native terminal. Switch whenever you like.<br>
  Local or over SSH. macOS, Linux and Windows.
</p>

<p align="center">
  <a href="https://github.com/wcgomes/made/releases/latest"><img src="https://img.shields.io/github/v/release/wcgomes/made?label=download&color=8bd5a5" alt="Download the latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-8bd5a5" alt="MIT license"></a>
  <a href="PRIVACY.md"><img src="https://img.shields.io/badge/telemetry-none-8bd5a5" alt="No telemetry"></a>
</p>

<p align="center">
  <img src=".github/assets/readme/hero.gif" alt="In Made's chat, OpenCode works with two subagents and draws three weather pictures and a page, which opens beside the chat. A mark dragged over the pictures asks the agent to bring them to life, and it animates them. A click in the artifacts then plays one of the pictures. The same conversation appears in the terminal and goes back to the chat. Claude Code, Codex, Antigravity and Grok Build are in other tabs, some of them grouped, with the repository's changes and commit graph beside them" width="960">
</p>

Made is for people who want a UI and for people who live in the terminal. The chat shows your agent's work in a graphical interface: subagents, approvals, images and pages. The terminal is native, fast and drawn on the GPU, with the agent's own interface. Both show the same conversation, and around them you have files, git, worktrees and agent sessions. Run Claude Code, Codex, OpenCode or no agent at all.

**Made is not another agent harness.** The harness is still the agent you installed, with its own account, settings, models and tools. Made is the environment around it: it helps with your day-to-day work and lets you get the most out of the agents you already use.

## Features

<table>
  <tr>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/chat.gif" alt="A click turns a chat into the agent's own terminal interface, with the same conversation, and another click turns it back into the chat">
      <h3>Terminal or UI? Yes, you can have both</h3>
      For terminal hackers and UI lovers. One click switches, and the conversation goes with you.
    </td>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/subagents.gif" alt="A development server and three subagents run in the background. The list above the message field opens to show what each one does and for how long, and closes again. A click on the server then shows its output">
      <h3>Know what is going on</h3>
      See which subagents and commands are running, and for how long. Open one to follow it.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/agents.gif" alt="While the user reads one chat, a yellow dot appears on the tab of another. A click shows the file that its agent wants to create, and another click allows it">
      <h3>Know which agent needs you</h3>
      One dot per tab: working, idle or waiting. See what the agent wants to change, then allow it.
    </td>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/artifacts.gif" alt="A click opens the artifacts of the conversation: three pictures and a page">
      <h3>Everything it made, in one place</h3>
      Images, pages and files of the conversation, with previews. Open a page and comment on it.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/browser-sessions.gif" alt="A green dot on the globe shows that the session has a browser. A click opens the page, signed in as Ana, and then beside the chat. The other tab has its own browser, signed in as Ben">
      <h3>A browser for each session</h3>
      Watch it and use it beside your agent. Each session signs in on its own, apart from the others.
    </td>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/browser-feedback.gif" alt="Commenting on a button and on an area of a page, then adding both comments and a marked picture to the message in the chat">
      <h3>Point at what is wrong</h3>
      Click an element or drag over an area and comment. Your agent gets the picture and your words.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/desktop.gif" alt="A click on the computer icon turns Agent Desktop on. Asked in the chat, the agent ticks three tasks in a separate tasks app, over Made's window, and adds a new one">
      <h3>Let your agent use your apps</h3>
      Computer use for any of your agents, off until you turn it on. What it can do varies by system.
    </td>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/open-workspace.gif" alt="The Open workspace screen: expanding a folder shows its worktrees, and hovering a session shows its agent, folder, branch and date">
      <h3>Pick up where you left off</h3>
      Active and recent sessions of every agent in one list. Or pick a folder and launch one.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/diff.gif" alt="Switching the diff of a changed file from unified to side by side">
      <h3>Review what the agent wrote</h3>
      Open any change as a unified or side-by-side diff, and undo what you don't want.
    </td>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/file-view.gif" alt="A rendered README with an animated SVG">
      <h3>View and edit files in place</h3>
      Highlighted code, rendered Markdown and HTML, images and fonts. Edit, move and delete too.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/git.gif" alt="Clicking a commit in the graph lists the files it changed">
      <h3>Changes and history at a glance</h3>
      Changes, branches, pull and push beside the terminal. Click a commit to see its files.
    </td>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/worktrees.png" alt="The worktree list with the pending changes of each one">
      <h3>One worktree per task</h3>
      Create, open and delete worktrees with a click, and see what is pending in each.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/tabs-group.gif" alt="Dropping a terminal tab on a chat to group them, then swapping between the two">
      <h3>Group what belongs together</h3>
      Drop one tab on another and they share a single slot. Click an icon to swap.
    </td>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/tabs-reorder.gif" alt="Switching between two chats, and dragging one to a new position">
      <h3>Tabs in the order you like</h3>
      Switch with a click and drag to reorder. The explorer switches with the tab.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/terminal-explorer.gif" alt="The explorer changes folder as you cd in the terminal">
      <h3>The explorer follows your terminal</h3>
      <code>cd</code> anywhere and the files are already there. A real shell, drawn on the GPU.
    </td>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/terminal-folder.gif" alt="Choosing Set as terminal folder on a folder in the explorer runs cd in the terminal">
      <h3>And your terminal follows the explorer</h3>
      Right-click a folder, choose <b>Set as terminal folder</b>, and the shell goes there.
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/edit-save.gif" alt="Saving an edited file turns on a yellow dot next to it and its folder">
      <h3>Spot changes by their dot</h3>
      Save a file and its dot lights up, on its folder too. Yellow is changed, green is new.
    </td>
    <td width="50%" valign="top">
      <img src=".github/assets/readme/ssh.png" alt="A terminal and explorer on an SSH server, with the tab tooltip naming the server">
      <h3>Your server, over SSH</h3>
      Terminals, agents, files and git, with your OpenSSH setup. Sessions survive a lost connection.
    </td>
  </tr>
</table>

### Works with your agents

Antigravity, Claude Code, Codex, Grok Build and OpenCode v2 are integrated: status, titles, sessions and folder follow. All five work in the chat and in the terminal, on your computer and over SSH. Any other terminal agent runs normally in a tab.

To follow them, Made adds a small status plugin to Antigravity, Codex and Grok Build when it finds them. Codex asks you to approve it once.

### Also nice to have

- **Paste images** straight into an agent with Cmd/Ctrl+V.
- **Native and light.** Rust and `egui`, no webview, close to zero CPU when idle.
- **Updates in place.** New versions download in the background and install when you choose to restart.

### Safe with your code

- **Private.** No telemetry and no account. See the [privacy policy](PRIVACY.md).
- **You are in control.** Made never starts an agent, saves a file or commits on its own. Automatic fetch is opt-in, per repository.
- **Repositories can't run code behind your back.** Opening one never runs commands it defines, and Made's git actions never run its hooks.
- **Destructive actions ask first.** Discarded edits can't be recovered, and deleting over SSH skips the trash.
- **Your credentials stay yours.** SSH passwords and keys are never stored or logged.

## Install

Download the file for your system from the [latest release](https://github.com/wcgomes/made/releases/latest). No administrator rights and no other software needed.

| System | File |
|---|---|
| **macOS** 12 or later, Apple silicon | `made-<version>-macos-arm64.pkg`, or the portable `.zip` |
| **Windows** 10 (1809 or later) and 11, x64 | `made-<version>-windows-x64-setup.exe` |
| **Linux** x64, glibc 2.35 or later | `made-<version>-linux-x64.AppImage` |

Releases are not signed yet, so macOS and Windows warn the first time you open Made, and sometimes after an update.

<details>
<summary><strong>How to open it on each system</strong></summary>

<br>

Allow Made only; never turn a protection off for the whole computer.

- **macOS:** open the `.pkg` and choose **Install for me only**, or move the app from the `.zip` to the Applications folder in your home folder. On macOS 15 or later, choose **Done** in the warning, then **System Settings › Privacy & Security › Open Anyway** and enter your login password. On macOS 12 to 14, Control-click Made and choose **Open** twice. The `.pkg` may need the same steps.
- **Windows:** at "Windows protected your PC", choose **More info**, then **Run anyway**.
- **Linux:** mark the AppImage as executable (**Properties › Permissions**, or `chmod +x`) and double-click it. FUSE is not needed.

</details>

<details>
<summary><strong>How updates work</strong></summary>

<br>

Made checks GitHub Releases at launch and once a day, then downloads and verifies a new version in the background. A dot on the MADE wordmark tells you it is ready: open **About** and choose **Restart to update**. Restarting closes every open workspace. You can turn automatic checks off in **About**.

After an update, macOS may ask again for permissions you had granted. Each release lists the SHA-256 of its files in `SHA256SUMS`; it shows that a download is intact, not who published it.

</details>

## Status

Made is young (0.x) and changes often. Tests run on macOS, Linux and Windows for every change, but hands-on testing outside macOS is still limited. [Reports](https://github.com/wcgomes/made/issues) are very welcome.

It is not an IDE: there is no language server, and you commit, merge and rebase in the terminal or with your agent.

## Build from source

With [Rust](https://rustup.rs) installed:

```bash
cargo run -p made-app
```

Linux needs a few system packages first. See [BUILDING.md](BUILDING.md) for those, launch options and tests. To understand how Made works, start with the [wiki](wiki/index.md) and the [specs](specs/).

## Credits

Made is built on the work of others. Thank you to:

- **Browser:** [agent-browser](https://github.com/vercel-labs/agent-browser) by Vercel Labs.
- **Desktop control:** [agent-desktop](https://github.com/vercel-labs/agent-desktop) by Vercel Labs.
- **File icons:** [Material Icon Theme](https://github.com/material-extensions/vscode-material-icon-theme) by Material Extensions.
- **Marks of model makers:** drawn by [OpenCode](https://github.com/anomalyco/opencode).
- **Fonts:** [Inter](https://github.com/rsms/inter), [Iosevka](https://github.com/be5invis/Iosevka) and [DejaVu](https://github.com/dejavu-fonts/dejavu-fonts).
- **Code in the file view:** [syntect](https://github.com/trishume/syntect) highlights it, with grammars collected by [bat](https://github.com/sharkdp/bat).
- **Interface, terminal and updates:** [egui](https://github.com/emilk/egui), [Alacritty](https://github.com/alacritty/alacritty)'s terminal library and [Velopack](https://github.com/velopack/velopack).

Their licenses are in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md). The names and logos of the agents, and of the makers and providers of models, belong to their owners, and Made is not affiliated with them.

## License

[MIT](LICENSE)
