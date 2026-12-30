# Change Spec: open-external-files

This delta adds outside-workspace read-only opens for local chats and rendered documents, extends the SSH companion with a gated read-only outside grant, and clarifies the Codex chat title fallback. Each `MODIFIED` requirement below replaces the realized requirement of the same name in full, scenarios included.

## ADDED Requirements

### Requirement: Read-only files outside the workspace
Made MUST let the user open an existing file named by the chat (an image, an artifact, or a file reference in an answer) or by a relative link of a rendered document when its canonical path is outside the owning tab's current root. The file MUST open in Made's existing file view as an image, SVG, font or text preview, and text MUST be read-only: editing, saving, refreshing into a write path, explorer operations and every workspace write MUST stay refused for paths outside the tab's root or its retained owning root. The read MUST still reject traversal, symlink escapes, non-regular files, invalid UTF-8 as a document and binary content as text, and MUST keep the existing preview and media size caps.

A canonical path inside one of the supported TUIs' root folders MUST open without a question. The root folders are the user's Antigravity, Claude Code, Codex, Grok Build and OpenCode data/config roots on the owned machine (`~/.gemini`, `~/.claude` or `CLAUDE_CONFIG_DIR`, `~/.codex` or `CODEX_HOME`, `~/.grok` or `GROK_HOME`, and the XDG OpenCode data/config folders), including every descendant.

For any other folder outside the root, Made MUST ask the user before reading or showing any content, naming the folder and saying that the file opens read-only for the session. Allowing that folder MUST open the file and MUST remember the allow for every file under that canonical folder for as long as Made is open, in every local tab; declining MUST remember the refusal for that canonical folder in the same scope and MUST show no content. A remembered allow or refusal MUST NOT be written to disk and MUST NOT extend to another SSH server. On SSH, the answer is remembered per server and folder for as long as Made is open.

#### Scenario: Agent image outside the workspace opens
- Given a local chat whose answer or artifact panel names an existing PNG under an outside folder that the user allows
- When the user activates the image
- Then the image opens in the file view read-only, no workspace file is written, and a second image in the same folder opens without another question

#### Scenario: Known TUI folders open directly
- Given an existing PNG under the Antigravity `~/.gemini/antigravity-cli/brain/...` folder, a Codex generated image under `~/.codex`, or a file under any other supported TUI's configured root folder
- When the user activates it in a local chat or artifact panel
- Then it opens read-only without a confirmation

#### Scenario: Unknown folder asks and remembers
- Given an existing file outside the workspace and outside the TUI roots, in a folder not yet answered for this session
- When the user activates it and chooses Cancel
- Then no content is shown and the folder is asked for again only after Made restarts; when the user activates it again after choosing Allow, it opens read-only and later files in that folder open without asking

#### Scenario: Writes outside the workspace stay blocked
- Given an outside text file opened read-only with an allowed folder
- When the user tries to save or starts an explorer file operation on it
- Then the write is refused and nothing outside the workspace is created, changed or deleted

### Requirement: Codex chat title fallback
When a Codex chat opens a new or stored thread, the conversation title MUST be the thread's non-empty `name`, else its non-empty `preview` (the first user message), and a later `thread/name/updated` notification MUST replace it. The title remains sanitized and bounded like every workspace tab label. This matches the Codex terminal tab and recent-session row title fallback.

#### Scenario: Codex thread without generated name shows its first prompt
- Given a Codex thread whose app-server reply has no `name` and has a non-empty `preview`
- When the thread opens in Made's chat mode
- Then the tab title uses the preview text instead of falling back to the catalog label `Codex`

#### Scenario: Codex name update replaces the preview
- Given a Codex chat tab showing the preview fallback
- When Codex reports `thread/name/updated` with a new non-empty thread name
- Then the tab title and tooltip show the new name

## MODIFIED Requirements

### Requirement: Security and Local-Only Integration
For local workspaces, Made MUST accept integration connections only over the loopback interface, on a randomly assigned port, authenticated by a per-workspace-instance secret. Credentials and routing MUST isolate workspace tabs: a valid client for one tab MUST NOT mutate, focus, replace the connection of, or disclose state from another tab. Made MUST reject unauthenticated or unauthorized clients before disclosing state. Made MUST NOT persistently modify user shell or OpenCode configuration files. Made MUST load integration code from an app-owned location. Made MUST restrict workspace-content reads to the owning tab's current root, paths the user explicitly selects and paths opened read-only under `Read-only files outside the workspace`, and MUST reject path traversal outside those roots; the local images a rendered document references under `Images in rendered documents` MUST be read only inside that document's owning root or another folder opened read-only under `Read-only files outside the workspace`. Workspace-content writes are only the explicit saves of `File View and Editing`, the explorer operations of `Explorer File Operations` and the confirmed discards of `Git view discard actions`, including their untracked-file deletions; Made MUST restrict them to the owning tab's current root, except the save of a document kept open across an automatic root change under `Unsaved Edits Protection`, which MUST stay confined to the root that owned that document, MUST reject traversal and symlink escapes for them, and MUST perform them only on an explicit user action in that tab. No integration client, terminal output, agent or session report, or remote server message MAY cause a workspace write. Git writes are limited to `Source control writes limited to branches`. The fetch of `Automatic fetch` is the one git write that runs without a user action, and only for a repository on which the user turned automatic fetch on; it MUST write only what `Git sync operations` allows a fetch to write (objects, remote-tracking references, new tags and git's own fetch bookkeeping), never a local branch, the index or a workspace file. Explicit folder selection, the default home workspace, and validated local cwd, session, or view-directory reports authorize root changes only for their owning local tab; they MUST NOT authorize arbitrary file reads or any write in other tabs. Read-only user configuration composition and app-owned resources remain separate from workspace-content reads. The integration bridge MUST NOT be reachable from non-loopback interfaces. SSH workspaces extend this local-only scope exclusively through the selected authenticated SSH authority as defined by SSH-02 and SSH-08; they MUST NOT require a publicly reachable bridge, accept remote reports as host paths or weaken local authentication/containment. Remote integration provisioning requires the consent and app-owned scope of SSH-06, with the trusted-helper and compromised-server limits of SSH-08.

#### Scenario: Unauthorized bridge client rejected

- Given the integration bridge is running
- When a client connects without the per-instance secret
- Then Made rejects the connection, discloses no session state, and records the rejection

#### Scenario: Non-loopback bind

- Given the integration bridge is listening for a local or SSH workspace
- When listening sockets on both machines are inspected
- Then integration endpoints are bound only to loopback and never a wildcard or external interface

#### Scenario: User config unchanged

- Given the user has an OpenCode configuration file on the selected machine
- When the user runs OpenCode in Made and the session ends
- Then the file's content is byte-for-byte unchanged and no Made-managed content was persisted into it

#### Scenario: Path traversal blocked

- Given a path outside the active root on the selected local authority or a trusted remote server/helper
- When a file request attempts traversal or a symlink escape without an explicit read grant
- Then the owning filesystem guard rejects the request and shows no content from outside the root; client-generated remote operations and response validation also enforce SSH-08, without claiming filesystem attestation for a compromised server/helper

#### Scenario: Plugin from app-owned path

- Given Made loads its integration code on the selected authority under an authorized provisioning workflow
- When the loaded location is inspected
- Then it resolves inside the app-owned installation or resource area and not inside the user's configuration directory

#### Scenario: Writes happen only on explicit user action

- Given a document with unsaved edits in one tab, a second tab, a connected integration client, and a terminal program printing control sequences
- When the client sends messages, the terminal output and session reports arrive, and the user switches tabs without saving
- Then no workspace file is written, created, renamed, moved or deleted, and no git write runs other than an automatic fetch, on a repository where the user turned automatic fetch on, that writes only what `Git sync operations` allows a fetch to write, until the user saves, starts an explorer operation, confirms a discard or starts a sync operation in the owning tab

#### Scenario: Write path traversal blocked

- Given a path outside the active root, a symlink inside the root pointing outside it, and a name containing `..` or a path separator
- When a save, create, rename, move, delete or discard would reach outside the root through any of them
- Then the owning filesystem guard refuses it, nothing outside the root is written or removed (other than a retained document's save in its owning root), and the tab stays usable

#### Scenario: Rendered documents read only inside their root

- Given a rendered Markdown document whose images and links point inside the root, outside it, through a symlink inside the root to a file outside it, and to a folder the user allowed read-only
- When the document renders and the user activates the links
- Then targets inside the owning root or an explicitly allowed read-only folder are read or opened as allowed, other outside targets are refused or asked under `Read-only files outside the workspace`, nothing is written, and no workspace file changes

### Requirement: Chat on a server (CV-20)
An agent tab that Made opened on an SSH server MUST have both modes and the switch, under CV-01 to CV-19, with the agent, its version, sign-in, configuration, commands, stored conversations and files of the server's user. Where these requirements speak of the user's computer they mean the server, except for what is drawn, chosen or pasted here. SSH shell tabs MUST have neither. Made MUST NOT send a sign-in, configuration or conversation of this computer to the server, and nothing of the conversation MUST be written to a file or log of Made on either side, except images that an agent takes only as files, which follow the rules of `Clipboard image paste` on the server.

The remembered choice of mode (CV-02) MUST hold for tabs on servers too. The question about a folder (CV-11) MUST name the server, and its answer MUST hold for that server alone. A companion that cannot run the chat MUST leave the terminal working and give the reason in the tooltip of the disabled switch; a new tab then opens in terminal mode without changing the remembered choice.

Files, images and artifacts that the chat names MUST be those of the server, read only under the guards of SSH-03, and MUST open in Made's remote preview. An existing file outside the current remote root MUST follow `Read-only files outside the workspace` using the server's own TUI root folders, the per-server folder memory and the gated read-only companion grant; a path that the guards refuse or a companion without the read-only outside capability MUST stay named and say that it cannot be shown. A page that the agent made opens as the tab's browser on that server allows.

While the connection is lost, the conversation MUST stay readable, sending and answering MUST be unavailable, what the user writes MUST be kept, and the agent MUST go on with its answer. After the reconnect the chat MUST show everything that happened meanwhile, each item once and in order; what is more than the server keeps for it (32 MB) MUST be told, and shown once the agent is at rest. A request that still waits MUST be answerable. An answer to a request, a message or a stop MUST reach the agent at most once. When the session on the server is gone, the chat MUST say so and offer to open the stored conversation again.

A switch in an SSH tab MUST keep the tab's connection, and MUST follow CV-03. Closing with `Keep running in background` MUST keep the tab connected until the work has finished; `Stop and close` and quitting Made MUST end the agent on the server as SSH-07 requires. Quitting without a connection leaves it to the lease of SSH-07.

#### Scenario: Conversation on a server
- Given a server with a signed-in agent
- When the user opens it there in chat mode, sends a message, allows a command and opens the changed file
- Then the command ran on the server, and the file is the one of the server

#### Scenario: Switch on a server
- Given an answer in progress in an SSH tab, in each mode
- When the user activates the switch
- Then the other mode shows the same conversation without a question and without a new sign-in to the server, and the work goes on as in a local tab

#### Scenario: Connection lost during an answer
- Given a long answer in an SSH chat
- When the connection breaks and returns within the time of SSH-07
- Then the whole answer is there, no text is missing or doubled, and the agent was not interrupted

#### Scenario: Outside file in a server chat
- Given an SSH chat names an existing PNG in an allowed or known TUI server folder, and another in an unremembered outside folder
- When the user activates each and allows the second folder
- Then the first opens read-only in the remote file view, the second asks and opens read-only after Allow, a later file in that folder opens without asking on that server, and no server file is written
