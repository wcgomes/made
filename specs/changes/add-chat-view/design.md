# Design: add-chat-view

## Connections

| Agent | Connection | Conversation history | Notes |
|---|---|---|---|
| OpenCode | HTTP and server-sent events of the user's shared service, on loopback, with the password from the service's own file | `GET /api/session/{id}/message` | No process per tab. The service starts as OpenCode's own interface starts it. Events are lost while disconnected, so every reconnect reads the state again |
| Claude Code | Child process: `claude -p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --permission-prompt-tool stdio`, with `--session-id` or `--resume` | The session's own transcript file: a resume does not replay it | Permissions and `AskUserQuestion` arrive as `can_use_tool`; the answer to a question goes in `updatedInput.answers` |
| Codex | App-server protocol: the shared server's socket when it runs, else a child `codex app-server` | `thread/resume` | The shared server keeps a thread for about a minute after its interface closes, and a second process is refused meanwhile. Connecting to that server avoids the refusal |
| Grok Build | Child process: `grok agent stdio` (ACP 1) | `session/load` | Questions, plan approval, background tasks and the queue are `x.ai` extensions |
| Antigravity | Child process: `agy acp` (ACP 1) | `session/load` | Sends a question as a form only to a client that declares `elicitation.form`; otherwise it asks in text |

## Choices of a request

| Agent | Sent with the request | Refusing |
|---|---|---|
| Claude Code | No list; `permission_suggestions` with rules to add (and the settings file they go to), folders to add, and a mode to change to | `behavior: deny` with a message; the answer goes on |
| Codex | `availableDecisions`, for example accept, accept and add a rule, cancel | The chat sends `decline`, after which the answer goes on: 0.180.0 accepts it although it lists only `cancel`, which stops the answer |
| OpenCode | What `always` would save; `once` was tested | The reply takes a message |
| Grok Build | allow always, allow once, reject once, reject always | reject once |
| Antigravity | allow once, reject once | reject once |

## Evidence

2026-12-27, macOS, Claude Code 2.1.358, Codex 0.180.0, OpenCode 2.6.7, Grok 1.0.116, Antigravity 1.6.4, one disposable conversation each, deleted afterwards. Codex ran with its own process on both sides, not with the shared server.

| | There and back | Approval | Question |
|---|---|---|---|
| Claude Code | yes | yes | yes |
| Codex | yes | yes | not provoked |
| OpenCode | yes | yes | yes |
| Grok Build | yes | yes, with its default permission mode | yes, `{outcome, answers}` |
| Antigravity | yes | yes | yes, as a form |

Also seen: closing Claude Code with a background command running took over 8 seconds until it was forced; OpenCode recorded a model change when its interface opened the conversation.

## Measurements

Prototype on an Apple M4 Pro, release build, 2,000 messages, 20 KB of Markdown arriving over 10 seconds, against Made's own terminal pane in the same window; medians of four runs. Not measured: Windows, Linux, slower computers, the complete app.

| | CPU of one core | Worst frame |
|---|---|---|
| Idle | 0.01%, no frames | none |
| Terminal | 12.9% | 6.3 ms |
| Chat, unfinished end only | 14.2% | 2.9 ms |
| Chat, whole answer again | 18.8% | 18.9 ms |
| Chat, unfinished end, 30 frames per second | 10.7% | 6.1 ms |

The finished view in a release build, processor work per frame without the graphics card, same computer, 2,000 messages:

| | Median | 95% | Worst |
|---|---|---|---|
| Scrolling, 120 points a frame | 0.09 ms | 0.32 ms | 0.58 ms |
| Scrolling, a page a frame | 0.25 ms | 0.28 ms | 0.63 ms |
| An answer of 20 KB in 10 seconds | 0.07 ms | 0.16 ms | 0.75 ms |

The complete app in a release build, in a window of its own, same computer, with a scripted agent: 20 KB arriving in 10 seconds as 45 pieces per second. The display was off, so nothing held the frames back but Made's own limits; one or two runs each, which agreed within 0.5 points.

| | Frames per second | CPU of one core | Work of the interface in a frame, 95% / worst |
|---|---|---|---|
| Terminal, the same text as plain output | 41 | 5.6% | 0.6 / 1.5 ms |
| Terminal, a full-screen interface (`tui_workload.py stream 45`) | 33 | 5.4% | 0.7 / 1.1 ms |
| Chat, 2,000 messages | 61 | 12.3% | 1.5 / 3.3 ms |
| Chat, 20 messages | 61 | 12.0% | 1.5 / 3.3 ms |
| Chat, 2,000 messages, lines gliding at 30 frames per second | 34 | 9.0% | 1.7 / 3.1 ms |

The goal of 1.2 times the terminal's processor use is not met: it is 2.2 times, and 1.6 times when lines glide at 30 frames per second. A profile shows no single waste: most of a frame is drawing the window through the graphics card, about a fifth is the chat. The frames of the gliding are the difference that can be chosen. The user chose to keep 60 frames per second for its smoothness, and accepts the cost (2026-12-28). Before this measurement the gliding asked for each next frame at once and ran without limit when the display did not hold it back. The conversation of 2,000 messages added 10 MB. At rest no frame ran, or one in 10 seconds.

Then the frames that show nothing new were looked for (2026-12-28, display off, processor instructions, which vary less than time):

| | Before | After |
|---|---|---|
| The agent only thinks | 19 frames per second, 0.040 G/s | 13, 0.026 G/s |
| An answer of 300 bytes per second, about the pace of an agent | 46, 0.118 G/s | 48, 0.116 G/s |
| An answer of 2 KB per second | 61, 0.274 G/s | 63, 0.265 G/s |

- The pulsing dot asks for a frame when it has changed by a step, and not every 50 ms. No step is greater than the greatest was.
- The release is optimized across crates: a frame is about 5% cheaper and the program 13% smaller. A release build takes 1.3 to 1.8 times as long.

With the display on, before these two changes and in one run each, the chat used 17.9% of a core and the terminal 11.6% for the same text: 1.5 times.

Looked at and left as it is: a frame in which nothing moves costs about 2 million instructions with the display off, about three quarters of them outside Made's interface, in eframe, wgpu and the system. Keeping the finished lines of a growing paragraph would save at most about 5% of an answer, against a risk for selection, links and line breaks; a paragraph is laid out once for each piece that arrives, and only the cells of a growing table more often, because its columns change. The end of a glide has no two frames alike. What would still save is fewer frames for the gliding, which the user can see.

Not measured: Windows and Linux, and with a real agent working.

`RenderedView` cannot be used as it is: it waits 150 ms after the last change, which a steady answer never grants, parses the whole document on each change, and owns its scroll area. Its parser, highlighter, row layout and painting can be separated and shared.

## Switching

1. Refuse or wait while the agent works (CV-03). List what would be lost: background commands and subagents, and text in the message field of the terminal, which Made cannot read.
2. End the current side: the interface as closing its tab does; a connection by its own closing request, then the process tree after a short limit.
3. Open the other side with the conversation's identifier. The stored history shows at once while it opens.
4. When opening fails, keep the conversation shown, give the reason, and offer both modes. Never start a new conversation in its place.

A tab whose conversation has no identifier yet, because nothing was sent, opens the other mode on a new conversation.

## Security considerations

The chat can approve commands, so what it shows and what it answers must be the same request: every answer names the agent's request identifier, a request that ends elsewhere disappears, and the controls ignore a press that began before they were visible. Agent text is untrusted: it is drawn with the safe subset of the rendered view, never as live HTML in Made's window. A page an agent wrote runs only in the tab's browser, which has no access to Made. The password of OpenCode's service and the messages of all connections stay out of logs.

## Facts found in task 0.1

- **Codex, shared server (0.180.0, 2026-12-27):** when the server runs, a conversation it has loaded can be used only through it. A process of its own gets `already has an active writer`, also right after the chat left. Chat, interface (`resume <id> --remote unix://`) and chat again through the server worked at once and kept the content. When no server ran, a process of its own worked on both sides. The connection therefore looks for the server at every opening and uses its own process only when there is none.
- **Codex, list:** `thread/start` accepts `threadSource: "user"`, which Made's list already reads as a conversation of the user.
- **Codex, questions:** they do not arrive as a request. They are an `agentMessage` with `delivery: "async"` and `questions: [{title, options}]`, sent while the answer goes on, and are answered with ordinary text through `turn/steer` on the active turn. Tested in planning mode, where the agent uses them, and in the default mode when asked to. `item/tool/requestUserInput` stays supported for the form the protocol still describes.
- **Claude Code, stored history:** the transcript has `entrypoint: "sdk-cli"`, which Made's list leaves out, the permission mode of each user message, and `subagents/agent-<id>.jsonl` with its `.meta.json` in a folder named after the session.
- **Claude Code, end:** with a background command running, closing its input took more than 8 seconds, so its process group is ended after a short wait.
- **Grok Build and Antigravity, stored history:** Grok's `summary.json` had no `session_kind` for `agent stdio`, so Made's list does not leave it out. Antigravity's store and Made's reader of it have no such mark.
- **OpenCode, environment:** its commands run in the shared service and carry the environment in which that service was started, foreign variables of another agent included. Only `OPENCODE_SESSION_ID` names the conversation, and the process ancestry ends at the service.
- **Sessions:** all disposable sessions were deleted by identifier.

| | Claude Code | Codex | OpenCode | Grok Build | Antigravity |
|---|---|---|---|---|---|
| Image as data | yes | yes | yes | yes | yes |
| Conversation variable in a command, equal to the identifier | `CLAUDE_CODE_SESSION_ID` | `CODEX_THREAD_ID`, `CODEX_SESSION_ID` | `OPENCODE_SESSION_ID` | `GROK_SESSION_ID` (value not compared) | `ANTIGRAVITY_CONVERSATION_ID` |
| Subagent | `task_*` and messages with `parent_tool_use_id` | `subAgentActivity`, own thread | `subagent` tool, own session | `subagent_spawned`, `subagent_progress`, own session | ordinary tool call only |
| Background command | `task_started`, `background_tasks_changed` | command item without its end | not observed as such; `/api/shell` lists shells | `task_backgrounded`, `background_tasks` | not observed; the probe ended at the approval |
| Stop, and going on after it | `interrupt`, 7 s run stopped at once | `turn/interrupt` | `POST …/interrupt` | `session/cancel` | `session/cancel` |
| Commands and skills | initialize: 77 commands | `skills/list` in the schema, not called | `/api/command`, `/api/skill` | 51 commands | 20 commands |

Not settled, and decided where it is built: how the permission mode of a terminal is learned for OpenCode, Grok Build and Antigravity (CV-03 says so and asks when it is not known), plan approval of each agent, and background work of Antigravity.

## Facts found in task 5.2

- **Antigravity 1.6.4** offers no plan approval through its connection: it writes a plan file and asks in its answer. Subagents and background commands appear as one long tool call, and the answer lasts until they end. Its history lacks sent images and the replies to questions.
- **Grok Build 1.0.116** does not report the permission mode in use, so a switch asks as CV-03 says for an unknown mode. It runs with `--no-leader`, since otherwise the work runs in a process shared with other windows, which closing the tab could not end.
- **Both** take no message during an answer here; it waits in the queue.
- **Open:** with the real Grok Build, refusing, an image, reopening after a live session, changing the permission mode, stopping a task and ending background work on close were not run, because the free quota of the account ran out. `cargo test -p made-chat --test acp_real -- --ignored --test-threads=1 grok` runs them (7.2).

## Facts found in task 5.1

- **Codex 0.180.0** sends no request to approve a plan. As its own interface does, Made asks when an answer in planning mode ends, and approving leaves that mode and sends "Implement the plan.".
- It stores a new conversation even when nothing was sent, so the session list leaves out one without a first message (4.4).
- A command that needed approval starts with `processId: null`; its process is only in `thread/backgroundTerminals/list`.
- **Open:** the connection through the shared server ran only against a scripted server; the protocol steps themselves were tried with the real one in 0.1 (7.2).

## What the agents tell about subagents (task 3.3)

| | Name | Model | Effort | Background |
|---|---|---|---|---|
| Claude Code | `subagent_type` of `task_started` and of its messages; `agentType` of the result and of `.meta.json` | `message.model` of its answers; `resolvedModel` or `modelsUsed` of the result; `.meta.json` | Running: only `effort` of the `Agent` call. Stored: `effort` of each answer in its file | `is_backgrounded` of `task_started` and `task_updated`; `async_launched` of the result |
| Codex | Last part of `agentPath`; otherwise `agentNickname` or `agentRole` of its thread | `subAgentActivity`, the spawning call, its thread | the same places | By the protocol: the call that starts one ends at once, and waiting is another call |
| OpenCode | `agent` of its session, its steps and the call | `model` of its session and its steps | `variant` of that model | By the protocol: "Subagents always run in the background"; a call that ended with its result says `completed` |
| Grok Build | `subagent_type` of `subagent_spawned` | `model` of the same | not told | `run_in_background` of the call, or its note `subagentBackground` |
| Antigravity | `TypeName` and `Role` of the `invoke_subagent` call | `Model` of the call, such as "Gemini Helium (Low)" | in the name of the model | "Subagents run asynchronously in the background" (its documentation) |

- **Claude Code:** `CLAUDE_CODE_EFFORT_LEVEL` takes precedence over the effort of a call without the program saying so. A call that gives no effort shows none while it runs.
- **Codex:** where an item lacks a fact, as in older records, Made reads the thread once with `thread/read`.
- **Antigravity** has no task in the chat, so its facts are not shown: in 0.1 the call was over while the agent still waited for the subagent, and no message tells how or when the subagent ends.

## Session list (task 4.4)

- Only Claude Code's store cannot tell a conversation of the chat from a run without an interface, so Made keeps the identifiers of its conversations alone, the latest 1,000, in its preferences file.
- A Codex thread whose first message and preview are empty is left out of the recent sessions, and of the active ones while it is idle, whoever opened it.
- The chat joins a running session where attaching is resuming by the session's own identifier: OpenCode's service and Codex's shared server. Such a tab can also switch from the terminal to the chat.

## Facts found in task 6.1

- **Pages of the agent** open as a `file` address that only the action in the conversation can make: the page is an HTML file inside the folder of the conversation after links are resolved. The address field still takes only `http` and `https`, what agents can open is unchanged, and there is no listener. With Chrome 159 the page's script ran, and it could read neither the file beside it with `fetch` nor its text in a frame.
- **OpenCode, browser instruction:** the plugin that gives it runs only in OpenCode's own interface, so the chat's connection gives the same words under the same name through `PUT /api/experimental/session/{id}/instructions/entries/{key}`, after the session is made and before its first message. The address was read from the program (its generated client), and only the scripted service was asked. **Open:** once with the real one (7.2).
- **Images:** a conversation keeps at most 128 MiB of encoded images; the oldest then say that they cannot be shown. Images loaded from other servers are kept up to 64 MiB for each chat, and can be asked for again.
- **Choosing files:** Made has no dependency with the system's file chooser. The `+` button and `@` choose from the files of the workspace, and an image chosen there is attached.

## Taking back messages and branching (CV-16)

Read on 2026-12-28 in the documentation, the sources and the installed programs, and then run through the chat's connections with real conversations of three messages in Git projects of their own (Claude Code 2.1.358, Codex 0.180.0, OpenCode 2.6.7, Antigravity 1.6.4). In each the agent itself no longer named what the removed messages said, a conversation opened again showed the same, and a branch opened beside its original and left it as it was. **Grok Build was not run:** its free limit was reached at the second message; its tests are written (`tests/acp_real.rs`).

- **Claude Code:** files by the control request `rewind_files` with `dry_run` for the preview, which needs `CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING` at the start and when resuming; the program then keeps its own backups, as its interface does by default. It works right after opening, before any message, and in a branch for messages from before it. Only the trial names the files; the answer to the real request has `canRewind` and `skippedLinks`. The conversation by starting again with `--resume` and `--resume-session-at`, which the SDK documents, also together with `--fork-session --session-id`. An entry that it does not take ends the start with a `result` "No message found with message.uuid of: …" and no `startup_failure_reason`; Made then starts the conversation as before. The program also has a request `rewind_conversation`, which is internal and therefore not used. "Summarize from here" stays in the terminal. `/fork` there starts background work and stays in the terminal; `/branch` is `--fork-session`.
  - **After a compaction** the program takes no entry from before it, so those messages offer their files only, and `/compact` itself is not in the list. The files can go back while the same process runs; after opening again it says "No file checkpoint found for this message."
  - Not covered, as seen: files that a shell command or a subagent made. A later change by hand is overwritten without a word. Links were only read about.
  - The size of the context changed between 1,000,000 and 400,000 within one conversation (`autocompactSource: "experiment"`): the program counts up to where it compacts. The chat shows what it says.
- **Escape twice** is the chat's own shortcut and the same with every agent, which the user decided: the commands stay each agent's own. With OpenCode it opens the list, from which `revert/stage` takes any message, as `Revert` in the menu of a message does in its interface, while `/undo` acts at once on the last one. OpenCode does not say beforehand which files go back, so the question says that. With Antigravity it shows what `/rewind` shows.
- **Codex:** `thread/revert` with `beforeTurnId`, for paginated threads only, and `thread/fork`. Its documentation says that Escape twice forks; the program 0.180.0 reverts the same thread. The first message can be taken back too, and the empty conversation goes on. What was taken back stays so without another message. A branch was free for another process after 40 ms. All of it was run in a process of its own and in the shared server. There the context in use is not told when a conversation opens, only with the next answer.
- **OpenCode:** `revert/stage`, `DELETE revert` and `fork`. The next message makes the revert final. Files are found by comparing its own snapshots, so changes by shell commands go back too, and those of a subagent did when the agent waited for it. Not covered, as seen: files that Git ignores, new files over 2 MiB, files outside the folder of the conversation, also inside the project, and everything without Git. It names files from the top of the Git project (`GET /api/location`, `project.directory`).
  - **A change by hand** before the first `/undo` is overwritten and comes back with `/redo`. One made while something is already taken back is lost for good at the next `/undo` or `/redo`: the program keeps the files only as they were before the first (`loses_changes_meanwhile`).
- **Grok Build:** `x.ai/rewind/points` and `x.ai/rewind/execute` with `mode: conversation_only`, as its own interface sends; the default of the request would change files, and `force: false` only tries. `x.ai/session/fork`. All three are internal to Grok, and only read in the source of 1.0.45 and by name in the program 1.0.116.
- **Antigravity:** `session/fork` only. No way to rewind over ACP was found. The copy opens in another process right after `session/close`, 12 ms after the request.
- **Escape while an agent works** stops the answer in the chat for all five (CV-05), also where the agent's own interface wants a second press or another key.

## Permission mode of Claude Code's interface

Its interface writes a changed permission mode into the transcript only when it ends, also when a signal ends it (2.1.358, tested in the interface with Shift+Tab, SIGHUP and SIGTERM). Reading it before the switch would give the earlier mode, which can ask for less. Made therefore notes the length of the file, ends the terminal, and takes the mode written after that length; when there is none, the chat begins in the mode that asks before everything. No question is needed.
