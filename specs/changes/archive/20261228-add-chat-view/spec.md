# Change Spec: add-chat-view

Requirements named `CV-…` form the new domain `chat-view`. In them, "agent" is one of Antigravity, Claude Code, Codex, Grok Build and OpenCode; "agent tab" is a local tab that Made opened with an agent as its program; "terminal mode" shows the agent's own interface in the terminal; "chat mode" shows the conversation natively; "working" means that an answer is being produced or the agent waits for the user inside one.

## ADDED Requirements

### Requirement: Two modes, one at a time (CV-01)

Every agent tab MUST be in terminal mode or in chat mode. In chat mode the agent's own interface MUST NOT run in that tab, and in terminal mode no connection of the chat MUST run; background services that an agent shares between its own windows are the agent's and may stay. Both modes MUST show the same conversation of the same agent, with the user's own installation, sign-in, configuration, instructions, skills and permission rules; where an agent leaves out part of these without its interface, as Claude Code does with the allow rules of a project that it has not been told to trust itself, the chat MUST say so once per conversation instead of making up for it. Requirements elsewhere that say that opening an agent starts its interface describe terminal mode. Shell tabs and SSH tabs MUST have no chat mode and no switch, and an agent typed in a shell tab is unaffected.

Chat mode MUST NOT add a model, an account, a sign-in or a provider of Made's own, and MUST NOT send a conversation anywhere but to the agent.

#### Scenario: Only one interface runs
- Given an agent tab in chat mode with an idle conversation, for each of the five agents
- When the processes that belong to the tab are listed
- Then none of them is the agent's own interface, and after switching to terminal mode none of them is a connection of the chat

#### Scenario: Same conversation in both modes
- Given a conversation begun in chat mode, for each of the five agents
- When the user switches to terminal mode, sends a message there and switches back
- Then the chat shows the messages of both modes in order, and the agent answers from all of them

#### Scenario: Remote and shell tabs
- Given an SSH tab with an agent and a local shell tab where an agent was typed
- When their controls are drawn
- Then neither has a switch and both work as before

### Requirement: Choice of mode (CV-02)

The first time the user opens an agent in an agent tab, Made MUST ask, before starting anything, whether to use the chat or the terminal, with one sentence about each and a note that it can be changed in the tab at any time. Closing the question without an answer MUST open nothing and MUST ask again next time. From then on a new agent tab, including one opened for a stored session, MUST open in the mode that the user last chose, by the question or by the switch, for whichever agent. The choice MUST survive restarts. A choice that cannot be read MUST lead to the question, never to an error.

When Made knows before the launch that the chat cannot be used, which is for a session that only the agent's interface can reach (`Open Workspace Active Sessions`), the tab MUST open in terminal mode without the question and without changing the remembered choice. What Made learns only on connecting is handled by CV-12.

#### Scenario: First agent
- Given a new installation
- When the user opens Claude Code and chooses the chat
- Then the tab opens in chat mode, and the next agent tab, with any agent, opens in chat mode without a question

#### Scenario: Choice follows the switch
- Given a remembered chat choice
- When the user switches a tab to the terminal and then opens another agent
- Then the new tab opens in terminal mode, and tabs already open keep their mode

#### Scenario: Unanswered question
- Given the question on screen
- When the user presses Escape
- Then no program starts, and the next agent launch asks again

### Requirement: Switching (CV-03)

An agent tab MUST show a switch in the top right corner of its content, left of the desktop control of AD-02 and the globe of AB-07 as far as those show, and in their place otherwise, with the tooltip and accessible name `Switch to Chat User Interface` or `Switch to Terminal User Interface`. It MUST stay reachable while the browser is shown beside the terminal or chat, and MUST be keyboard reachable. A file or diff opened over the content covers it.

While the agent does not work, the switch MUST end the current mode and open the same conversation in the other. While it works, the switch MUST ask with three answers: stop the answer and switch, switch when it finishes, or stay. Before background commands, subagents or queued messages would be lost, Made MUST name what it knows would end and ask. Switching from the terminal MUST say in that question, or in the tooltip when there is none, that text not yet sent is lost, because Made cannot read it. Text in the chat's message field MUST be kept for when the tab returns to the chat.

The model, the effort and the working or permission mode in use MUST be the same after the switch when Made knows them and the agent lets Made set them. When the permission mode cannot be kept, or is not known, and the other side could ask for less than before, Made MUST say so and switch only after the user agrees. The chat always shows those in use (CV-06). A terminal in which no Enter and no paste with a line break was sent since its program started for a new conversation counts as one in which nothing was sent, and such a conversation opens the other mode on a new conversation. In every other case in which Made does not know which conversation the terminal shows, or that conversation runs in a process outside the tab, the switch MUST be disabled with the reason in its tooltip. Made MUST NOT start the same conversation in two processes, and MUST NOT open another conversation in place of one that cannot be opened.

The conversation's content MUST be on screen while the other side opens, with a short transition. When it cannot be opened, the content MUST stay, with the reason and the actions to try again and to use the other mode.

#### Scenario: Idle switch
- Given an idle conversation in chat mode
- When the user activates the switch
- Then the agent's interface opens on that conversation in the same tab, folder and explorer root, and the tab keeps its place, group and name

#### Scenario: Switch while working
- Given an agent in the middle of an answer
- When the user activates the switch and chooses to switch when it finishes
- Then the answer completes in the current mode and the other mode opens after it

#### Scenario: Background command
- Given a Claude Code conversation in chat mode with a command running in the background
- When the user activates the switch
- Then Made names the command and switches only after the user agrees, and the command does not keep running unseen

#### Scenario: Fresh terminal
- Given a tab of each agent in terminal mode in which nothing was sent
- When the user activates the switch
- Then the chat opens on a new conversation in the same folder

#### Scenario: Stricter permission mode
- Given a conversation whose permission mode asks for everything, chosen in one mode of the tab, and a configuration of the user that asks for less
- When the user switches, in each direction
- Then the other side asks for everything too, or Made said before the switch that it will not and the user agreed

#### Scenario: Unknown conversation
- Given a Codex tab in terminal mode in which a first message was sent and whose conversation Made cannot identify yet
- When the user looks at the switch
- Then it is disabled and its tooltip says why

#### Scenario: Opening fails
- Given a conversation whose agent refuses to open it in the other mode
- When the switch runs
- Then the messages stay on screen with the agent's reason, `Try again` and the way to the previous mode, and no new conversation is created

### Requirement: Conversation on screen (CV-04)

The chat MUST show the conversation in order: the user's messages with their images and files, the agent's answers as rendered Markdown with highlighted code, its thinking where the agent gives it, its tool calls, plans, and notices such as errors, limits and compaction. An answer MUST appear as the agent produces it. A conversation opened with earlier messages MUST show them, newest first in time to load, and older ones on scrolling.

A tool call MUST be one line that says in plain words what is done and to what, with its state (running, done, failed, refused), and MUST open to its input and output. A change to a file MUST open as a highlighted diff. A failed call MUST show its error without opening. Consecutive finished calls MAY be grouped. A file or folder that the chat names in a call, a request, a list or an attachment MUST have the icon it has in the explorer. A list of steps MUST show how many are done and which one is under way, also above the message field while the list itself is out of view. A kind of content that Made does not know MUST appear as a plain named line, never be dropped silently or stop the conversation.

The view MUST follow the end while it is there, MUST stay where the user scrolled otherwise, and MUST then offer a way back that says when there is something new. Text MUST be selectable and copyable, code blocks MUST have a copy control, file paths of the workspace MUST open in Made's preview, and web links MUST use the question of `URL Open Confirmation Card`.

A finished answer MUST have a control that copies all of it as the agent wrote it. The user MUST be able to search the text of the conversation with the platform's find shortcut, go through the matches, and see how many there are; when older messages are not loaded, the search MUST say so and offer to load them.

The states no messages yet, loading, connecting, and connection lost MUST be distinct. When the agent ends unexpectedly, the conversation MUST stay readable with the reason and a way to reconnect, and an unfinished answer MUST be marked as interrupted.

#### Scenario: Answer as it is produced
- Given an agent writing a long answer with a code block
- When its text arrives
- Then the answer grows on screen, finished parts do not move or flicker, and the final text equals the agent's

#### Scenario: Reading while it works
- Given the user scrolled up during an answer
- When more text arrives
- Then the visible text does not move and a control offers to go to the newest

#### Scenario: Edited file
- Given an agent that changed a file
- When the user opens that tool call
- Then the change shows as a diff with the path, and activating the path opens the file in Made

#### Scenario: Agent stops unexpectedly
- Given an answer in progress
- When the agent's process ends
- Then the text received stays, marked as interrupted, and the user can reconnect to the same conversation

#### Scenario: Unknown content
- Given a newer agent that sends a kind of item Made does not know
- When it arrives between two messages
- Then a plain line names it and both messages show normally

### Requirement: Message field (CV-05)

The chat MUST have a message field for several lines: Enter sends, Shift+Enter starts a new line, and Enter that confirms an input method's composition does not send. It MUST grow with its text up to a share of the view and then scroll. What the user wrote MUST survive a change of tab, a refused or failed sending, and a loss of connection.

From the field the user MUST be able to: refer to a file or folder of the workspace by typing `@` and choosing from a filtered list; run the agent's commands and skills by typing `/` and choosing from those the agent reports, with their descriptions; add images by pasting, by dropping them and by choosing files, up to the agent's limits, seeing and removing them before sending; and drop other files as references. Both paste chords of `Clipboard image paste` MUST attach an image of the clipboard, and paste text when there is none. Each attached image MUST also stand in the text as a reference where the cursor was, in the form that the agent's own interface uses, such as `[Image #1]`, or `[Image 1]` with OpenCode, and with that number on its thumbnail. The reference MUST behave as one character for the cursor, selection and deletion, and MUST reach the agent as that text, with the images in the order of their numbers. Removing the reference or the thumbnail MUST remove both, undoing MUST bring both back, and the numbers of the others MUST then follow the order of the thumbnails again, in the text too. Text that merely looks like a reference stays text. An attached image MUST be kept in memory only, except for an agent that takes images only as files, for which it is saved, named and removed as that requirement and `Clipboard image retention` define. Where the agent does not report a complete list, Made MAY add commands that it knows work in chat mode, and MUST NOT list one that does not. A message MUST reach the agent as text exactly as written unless the user chose a command from the list or wrote one that the list contains.

While the agent works, a message MUST be queued, shown as waiting, and be removable until it is sent; it MUST be sent when the answer ends, or at once where the agent accepts messages during an answer and the user asks for it. A control MUST stop the answer, also with Escape while no list or question is open. Stopping MUST keep what was received.

#### Scenario: Refer to pasted images
- Given a message in which the user pasted two images while writing
- When the user removes the first with its thumbnail
- Then its reference is gone from the text, the second is called 1 in the text and on its thumbnail, and the sent message has that text and one image

#### Scenario: File reference
- Given a workspace with `src/main.rs`
- When the user types `@main`, chooses it and sends, for each agent
- Then the agent receives the reference and can answer about the file

#### Scenario: Skill
- Given an agent that reports a skill
- When the user types `/`, chooses it and sends
- Then the agent runs that skill

#### Scenario: Image
- Given an image on the clipboard
- When the user pastes it, sees it above the field, and sends a question about it, for each agent
- Then the agent answers about the image

#### Scenario: Text that looks like a command
- Given a message that begins with `!` or with a `/` that no listed command matches
- When the user sends it
- Then nothing is executed because of its first character, and the agent receives the text as written

#### Scenario: Queue and stop
- Given an agent that works and a queued message
- When the user stops the answer
- Then the received part stays, the agent stops, and the queued message is kept for the user to send or remove, not sent on its own

### Requirement: Model, effort and mode (CV-06)

Beside the message field the chat MUST show the model in use and, where the agent has them, its effort and its working mode, such as planning or its permission mode, and MUST let the user change each to a value that the agent offers. A change MUST apply to this conversation from the next message at the latest. When the agent can only change it as the default for later conversations too, the control MUST say so before the change. A refused change MUST show the reason and keep the earlier value. A model MUST show the mark of who makes it, as far as the agent tells or the model's own identifier says, and a neutral mark otherwise; it MUST NOT show the agent's mark in its place. Where the agent offers models of several providers, they MUST be grouped by provider under the name the agent gives it, in the agent's order. A long list MUST have a filter that takes the typing at once, matches the names of models and providers, and keeps the groups; a short list MUST NOT show one. The size of the context and the prices MUST be shown where the agent tells them, with their unit, and MUST NOT come from anywhere else. Where the agent tells how much of the model's context is in use, the chat MUST show it beside the message field, in words on request, and MUST show nothing otherwise. A mode in which the agent runs commands without asking MUST be chosen only by the user, MUST ask for a confirmation that says what it allows, and MUST stay marked in words beside the message field while it is in use, also when the user's own configuration started the conversation in it and the agent says so.

#### Scenario: Many providers
- Given OpenCode with models of three providers, of which two offer the same model
- When the user opens the list and types a part of its name
- Then it appears once under each of the two providers, with the mark of its maker, its context and its price where OpenCode tells them

#### Scenario: Another maker's model
- Given Antigravity, which offers Gemini and Claude models
- When the user opens the list
- Then each has the mark of its maker, and none that of Antigravity

#### Scenario: Change model
- Given a conversation with one of the five agents that offers two models
- When the user chooses the other and sends a message
- Then the agent answers with the chosen model and the control shows it

#### Scenario: Mode without approvals
- Given an agent that offers a mode that skips approvals
- When the user chooses it and refuses the confirmation, and then chooses it and confirms
- Then the earlier mode stays the first time, and the second time the mode changes and stays marked

#### Scenario: Model without effort levels
- Given a model that has no effort levels
- When it is chosen
- Then no effort control shows

### Requirement: Approvals (CV-07)

When the agent asks for permission, the chat MUST show the request above the message field until it is answered or withdrawn, with the complete command, path, address or change that is asked for, scrollable but never silently shortened. What is shown MUST be what will run: control, invisible and direction-changing characters MUST appear as visible escapes, except line breaks and tabs, which MUST be laid out as such, and a request whose content is missing, cut or over a limit MUST say so and MUST offer no approval, only refusing and the terminal. Words that the agent wrote about the request MUST be marked as the agent's and stand apart from the content.

The choices MUST be to allow this once, to refuse, and those further ones that the agent sends with the request, each in words that say what it allows, for how long, and where it is stored. Choosing one that adds a rule or changes the mode is a decision of the user and permitted; Made MUST NOT answer by itself, MUST NOT preselect a choice, MUST NOT add a lasting choice that the agent did not send, and MUST NOT change the agent's permission rules or mode in any other way than by such a choice or CV-06. Refusing MUST let the agent go on where it accepts that, and the user say why where it accepts a reason; where the agent can only be stopped instead, the choice MUST say that it stops the answer.

An answer MUST go only to the request on screen, by the agent's identifier of it, once. The request MUST NOT take the keyboard by itself. Its controls MUST ignore a press and a key that began before they had been visible long enough to be seen, and Enter in the message field MUST NOT approve. A request that ends elsewhere, by a stop, another window or a time limit, MUST disappear without an answer from Made. Several requests MUST be shown one after another with their number, each saying which subagent asks when it is not the main agent.

A tab whose agent waits for an answer MUST show the attention status of `One status per tab`.

#### Scenario: Approve a command
- Given an agent, for each of the five, that asks to run a command
- When the user allows it once
- Then the command runs once, and the next request for it asks again

#### Scenario: Refuse
- Given a request on screen
- When the user refuses it
- Then the command does not run, and the agent goes on knowing that it was refused, or stops where the choice said so

#### Scenario: Long command
- Given a request for a command of 200 lines
- When it is shown
- Then every line can be read before the answer, and the view says that there is more

#### Scenario: Hidden characters
- Given a request for a command that holds a direction-changing character, a zero-width character and an escape sequence
- When it is shown
- Then each is visible as an escape in its place

#### Scenario: Incomplete request
- Given a request whose content Made could not receive completely
- When it is shown
- Then it says so and cannot be approved in the chat

#### Scenario: Request while typing
- Given the user typing in the message field
- When a request appears and the user goes on with Space and Enter
- Then nothing is approved or refused and the text goes on in the field

#### Scenario: Withdrawn request
- Given a request on screen
- When the agent withdraws it as the user presses the approval
- Then nothing is approved, also not a request that takes its place

#### Scenario: Made ends
- Given a request on screen
- When Made is closed or crashes
- Then the request is not approved

### Requirement: Questions and plans (CV-08)

A question that the agent asks with its own tool MUST show as a card with the question, its options and their descriptions, single or multiple choice, and a field for an own answer where the agent allows one. Number keys MUST choose an option while the card has the keyboard. Several questions MUST be answered together or in steps as the agent groups them. Skipping MUST tell the agent that the user did not answer, where it accepts that. A plan submitted for approval MUST show as rendered Markdown with the choices that the agent offers. A question written as plain text is an ordinary message. After the answer, the conversation MUST show what was asked and chosen.

#### Scenario: Answer a question
- Given an agent that asks to choose between two options with its question tool
- When the user chooses the second
- Then the agent continues with the second option, and the conversation shows question and choice

#### Scenario: Approve a plan
- Given an agent that submits a plan for approval in its planning mode
- When the user approves it
- Then the agent leaves planning as it does in its own interface and begins the work

### Requirement: Subagents and background work (CV-09)

While there are any, the chat MUST show the subagents and background commands of the conversation in one place, each with its description, its state and how long it has run. A subagent MUST be shown by the name the agent gives it, with a mark and a color that stay the same for that name, and with its model and effort where the agent tells them; what the agent does not tell MUST be left out, never guessed. Color MUST NOT be the only difference. A subagent that the main agent waits for MUST stand in the conversation, and one known to run in the background, like a background command, above the message field. A subagent MUST open to its task, steps and result, as far as the agent reveals them, with a way back; a command MUST open to its output. Made MUST offer to stop each one where the agent lets a client do so, and otherwise MUST NOT show a stop control for it. Finished ones MUST stay readable in the conversation. A running foreground command MUST show its output as the agent delivers it.

#### Scenario: Watch and stop a background command
- Given an agent that lets a client stop background commands and has one running
- When the user opens it and stops it
- Then its output was visible, its process ends, and its state says stopped

#### Scenario: Who works
- Given an agent that started one subagent it waits for and one in the background, and that tells the model of only the first
- When both work
- Then each shows its name, mark and task, the first in the conversation with its model, the second above the message field without one, and the word subagent is not needed to tell them from a command

#### Scenario: Follow a subagent
- Given an agent that started a subagent
- When the user opens it while it works
- Then its task and steps show, and returning leads to the same place in the conversation

### Requirement: Images and pages (CV-10)

Images that the user sent or the agent produced MUST show in the conversation at a bounded size and open large in Made's image view. When the agent creates or changes an HTML file of the workspace, its tool call MUST offer to open the page in the browser of the tab (`specs/agent-browser.md`), beside the chat, and to open its source. The page MUST NOT run in Made's own window, and opening one MUST be an action of the user. A video, a sound or a PDF file that the conversation names as the user's attachment or the agent's result MUST show as a card with its name and size that opens it in the browser of the tab, under the same rules as a page; nothing of it plays by itself. An animated image MUST show its first frame and play only in the large view. Without an available browser only the source and the rendered view of `Rendered Markdown and HTML view` are offered. An image or page that is missing or cannot be read MUST say so in its place.

#### Scenario: HTML page
- Given an agent that wrote `report.html` with a script
- When the user opens the page from the conversation
- Then it runs in the tab's browser beside the chat, and nothing of it runs in Made's window

#### Scenario: Produced image
- Given an agent whose tool returned an image
- When the result arrives
- Then the image shows in the conversation and opens large on activation

### Requirement: First use of a folder (CV-11)

Before the first chat in a folder, and before anything of the agent runs there, Made MUST ask whether the user trusts it, naming the folder that the answer covers and saying that the agent can read, change and run what is in it, and that commands and servers which the project itself configures can start without a further question. The answer MUST cover the repository of the folder with its linked worktrees, counting as one only a worktree that the trusted repository itself lists, or outside a repository the folder and those below it, in both cases without other repositories inside, by resolved paths so that a link does not extend it. It MUST hold for all agents and survive restarts, except that for the user's home folder, and any folder above it, it MUST cover only that folder itself and only until Made ends. A conversation that is opened in, or moves to, a folder that is not covered MUST ask before Made sends the next message; for a session whose folder is missing the question is about the folder in which its program runs. Refusing MUST start nothing and leave the terminal mode available, where the agent's own question applies. Made MUST NOT change an agent's own list of trusted folders. When the agent itself asks through its connection, that question MUST be shown too.

#### Scenario: New folder
- Given a folder that was never used in the chat
- When the user opens an agent there in chat mode
- Then nothing of the agent runs until the user agrees, and the next chat in that folder does not ask

#### Scenario: Repository inside a trusted folder
- Given a trusted folder that is no repository, and a clone inside it
- When the user opens a chat in the clone
- Then Made asks about the clone

#### Scenario: Home folder
- Given that the user trusted the home folder in the chat
- When a chat opens in a folder below it, and when Made is restarted and a chat opens in the home folder
- Then Made asks both times

### Requirement: Availability and versions (CV-12)

Made MUST offer chat mode for an agent only with a version that provides the connection. It MUST learn the version when it connects, not during detection. With an older version the tab MUST say which version is needed and which is installed, and offer the terminal. When the agent is not signed in, the chat MUST say so and offer to continue in the terminal, where the agent's own sign-in runs. A newer version with unknown additions MUST keep working for what is known (CV-04). Made MUST start each agent's program as its maker published it, MUST leave signing in to the program's own flow with every method it offers, and MUST NOT read, keep, pass on or pay for the user's credentials or plan. It names an agent only to say that it runs it. Diagnostics MUST name, per agent, whether the chat is available and the fixed reason when it is not, without conversation content.

#### Scenario: Old version
- Given an installed agent older than the needed version
- When the user opens it with the chat as remembered choice
- Then the tab says so with both versions and offers the terminal, and nothing else fails

#### Scenario: Signed out
- Given an agent that is not signed in
- When its chat opens
- Then the chat says so and one action continues in the terminal

#### Scenario: Agent not signed in
- Given an agent that is not signed in
- When the user opens its chat and accepts the offer
- Then the agent's own interface opens in the tab and handles signing in, and Made received no credential

### Requirement: Lightness and fluidity (CV-13)

An idle chat MUST run no frames, under the terms of RE-01, and MUST NOT poll. A chat in a hidden tab or an invisible window MUST go on receiving but MUST NOT draw, animate or prepare layout. While an answer arrives, text MUST be drawn at no more than about 30 frames per second, and scrolling and transitions at the rate of the display, except that the gliding of arriving lines MAY stop at about 60 frames per second. The work for each arriving piece MUST NOT grow with the length of the answer before its unfinished part, nor with the number of messages in the conversation, and only what is near the visible part MUST be laid out. Received text MUST be complete in memory whatever is drawn.

On the reference machine, with a conversation of 2,000 messages: drawing an arriving answer SHOULD use no more CPU than 1.2 times what Made's terminal uses for the same text at the same frame limit; 95% of the frames while scrolling, and while an answer arrives, SHOULD take less than 8 ms of work and none more than 16 ms; and the conversation SHOULD add less than 40 MB of memory without images. Memory for images and for tool output MUST be bounded.

In chat mode Made MUST start no more than one lasting process of its own choice per tab for the agent, besides those that the agent starts and short commands of the agent about its MCP servers (CV-18). That process and those it started MUST have ended 5 seconds after the tab closes, also when they do not react.

#### Scenario: Idle chat
- Given a chat with 2,000 messages, visible and idle for one second
- When ten more seconds pass
- Then Made runs no frames except for a blinking cursor in the focused message field

#### Scenario: Long answer
- Given the conversation of 2,000 messages and an answer of 20 KB arriving over 10 seconds
- When it is drawn
- Then the limits above hold

#### Scenario: Hidden chat
- Given a chat that receives an answer in a hidden tab
- When it arrives
- Then no frame is run for its text, the tab's status is right, and showing the tab shows the whole answer at once

#### Scenario: Closing
- Given a chat whose agent process does not react
- When the user closes the tab
- Then the tab closes at once and the process and its children have ended within 5 seconds

### Requirement: Privacy of conversations (CV-14)

In chat mode Made MAY receive, keep in memory and show the content of the tab's conversation: messages, thinking, tool data, images, requests and answers. Where the agent does not send earlier messages when a conversation is opened, Made MAY read that conversation's file in the agent's store and the files that the agent keeps for its subagents and tool results, read-only and within its data directory. It MUST read no other conversation's content.

Conversation content, message text not yet sent, and credentials of an agent's connection MUST NOT be written to a file of Made, a log, diagnostics, a copied report or a crash message, and MUST NOT leave the computer through Made; images that the user adds follow the rules of clipboard images. Content MUST leave memory when the tab closes. To recognize them in the session list, Made MAY keep in its private data the program and identifier of conversations begun in the chat, and for a branch made there also the identifiers of its original and of the message where it begins, and nothing else of them. That data MUST be apart from the user's preferences, so that writing it never puts them at risk. Connections to an agent MUST use the child's own pipes, a private socket or loopback with the agent's own credential; Made MUST open no listener for them. Text from an agent MUST be treated as untrusted under the rules for rendered documents, except that remote images in it MUST NOT be requested until the user asks for them.

#### Scenario: No trace of content
- Given chats of all five agents whose messages, tool data, questions and approvals hold unique marker strings
- When every file, log and report of Made is searched after use, and after a forced end
- Then no marker is found, apart from images the user added in their private folder

#### Scenario: Remote image in an answer
- Given an answer with an image address on another server
- When it is shown
- Then nothing is requested from that server until the user asks for the image

### Requirement: The rest of the tab in chat mode (CV-15)

In chat mode the tab's name, mark and status, the explorer's root and following, the Git view, the browser and its panel, page feedback, the session list, groups, closing questions and restart MUST work for the conversation as they do in terminal mode, from what the connection reports. `Add to message` of AB-14 MUST put the image and text into the chat's message field without sending. Links opened by an agent process that Made started MUST reach the question of `URL Open Confirmation Card`; those of a shared service, which outlives the tab and serves other windows, open as that service opens them. The agent MUST be able to use the conversation's browser as AB-10 and AB-11 define, and MUST be told of it also where that is done today by a plugin inside the agent's own interface. Closing a tab whose agent works MUST ask as it does for a running terminal program. Every control of the chat MUST follow `Keyboard Focus and Accessibility`, and the chat MUST remain usable at 720×480 and with the browser beside it.

#### Scenario: Explorer follows
- Given a chat whose agent changes to another worktree in a way Made follows in terminal mode
- When the connection reports it
- Then the explorer and Git view follow

#### Scenario: A command's directory does not move the explorer in the chat
- Given a chat with Claude Code, whose connection names the directory of the last command at the start of each answer
- When a command changed to another directory and the session did not
- Then the explorer stays, as `Claude Code explorer follow and precedence` defines with the agents listing, whether or not the agent says anything meanwhile, and also when its process ends

#### Scenario: Browser from the chat
- Given each of the five agents in chat mode
- When the user asks it to open a local page
- Then the page opens in that conversation's browser and shows beside the chat

#### Scenario: Keyboard only
- Given a chat with a request waiting
- When the user works with the keyboard alone at 720×480
- Then the request, the message field, the switch and an opened tool call can each be reached, used and left, with visible focus

### Requirement: Taking back messages and branching (CV-16)

The chat MUST offer to take back messages, to restore what was taken back, and to branch the conversation exactly where the agent itself has that function and gives a client a way to use it. The commands MUST have the names and aliases that the agent gives them in its own interface and MUST appear in the list of `/` with the agent's others; Made MUST NOT add a command that the agent does not have, and MUST NOT give one agent the name of another's. Escape twice is the chat's own shortcut to the agent's function, the same with every agent: it MUST open the list of messages where the agent lets a client take back, under the agent's own conditions where its interface has the key too, and MUST say that this works in the terminal and offer the switch where only the agent's own interface has it. It does nothing where the agent takes nothing back at all, as Codex in a conversation that an older version began. A command that the agent has only in its own interface MUST NOT reach the model as text; the chat MUST say so and offer the switch to the terminal.

| | Take back | Files | Restore | Branch | Escape twice, idle and empty field |
|---|---|---|---|---|---|
| Claude Code | `/rewind`, `/checkpoint`, `/undo` | the user's choice: both, conversation, or files | none | `/branch` | the list of messages |
| Codex | only the key | stay | none | `/fork` | the list of messages |
| OpenCode | `/undo` | as OpenCode restores them | `/redo`, until the next message | `/fork`, whole or before a message | the list of messages |
| Grok Build | `/rewind`, `/undo` | stay | none | `/fork` | the list of messages, within 800 ms |
| Antigravity | in the terminal | | | `/fork`, `/branch` | says so and offers the terminal |

Opening the list MUST change nothing. Before messages are taken back the user MUST choose the message and confirm, and MUST have read whether files change, that a later change by hand to such a file is lost where that is so, which kinds of change the agent does not cover, and, where the agent tells them, which files. Where the agent can restore what was taken back, its command MAY act at once, as in its own interface, except when that can lose a change for good, as with OpenCode while something is already taken back: then the user MUST confirm first. After it acted, the chat MUST keep a visible way to restore for as long as the agent can. It MUST act only while the agent does not work. Escape that stopped an answer MUST NOT count as the first of the two.

The text of the message taken back MUST return to the message field without losing what the user had written there. The conversation on screen MUST be what the agent holds afterwards. A failure MUST say what was and what was not changed and MUST NOT leave the chat showing messages that the agent no longer has. A branch MUST open as a chat in a new tab and leave the original conversation as it was. Made MUST NOT keep copies of files or messages of its own for this, and MUST NOT change files itself.

#### Scenario: Take back with files
- Given a conversation with Claude Code in which the second message changed a file
- When the user presses Escape twice in the empty field, chooses the second message, chooses conversation and files, and confirms
- Then the file is as before that message, the conversation ends before it, and its text is in the message field

#### Scenario: Files stay
- Given the same with Codex or Grok Build
- When the user takes the second message back
- Then the confirmation said that files stay as they are, and they do

#### Scenario: Undo and redo
- Given a conversation with OpenCode in which the last message changed a file
- When the user runs `/undo` and then `/redo`
- Then the message and its change are gone and then back, and after another message `/redo` is not offered

#### Scenario: Nothing invented
- Given Codex, which has no command to take back messages
- When the user types `/undo`
- Then the list offers none, and Escape twice in the empty field opens the list of messages

#### Scenario: The same key everywhere
- Given a conversation with OpenCode, whose own interface has no such key
- When the user presses Escape twice in the empty field, chooses an earlier message and confirms
- Then that message and all after it are taken back with their files, and `/redo` brings them back

#### Scenario: Only in the terminal
- Given a chat with Antigravity
- When the user sends `/rewind`, or presses Escape twice in the empty field
- Then nothing is sent to the model, and the chat says that this works in the terminal and offers the switch

#### Scenario: Branch
- Given a conversation with an agent that can branch
- When the user runs its command
- Then a new tab shows the copy as a chat, and the original is unchanged

### Requirement: Artifacts of the conversation (CV-17)

While the loaded conversation has at least one artifact, the chat MUST show a control with their number at the top, beside the switch between terminal and chat; without one the control MUST NOT appear. An artifact is an image, page, video, sound or PDF file that the agent made or showed, also through a subagent as far as the agent reveals it. Images that the user sent and other changed files MUST NOT count. The same file shown several times MUST appear once, at its latest place.

The control MUST open a panel over the chat with the images as thumbnails and the others as a list, each newest first, with the names and icons of the explorer. From each the user MUST be able to open it, under the rules of CV-10, and to go to its place in the conversation. The panel MUST leave the message field and a waiting request visible and usable; where there is no room for both, it MUST take the place of the chat and close when a request arrives. Escape MUST close it before it does anything else. A file that is gone MUST stay listed and say so. An image of another server MUST NOT be loaded by opening the panel. While earlier messages are not loaded, the panel MUST say so and offer to load them.

A new artifact MUST change the number with a short highlight that does not repeat and respects reduced motion. Made MUST NOT search folders for artifacts, keep copies or a list of them on disk, or read thumbnails while the panel is closed, and an idle chat with the panel open MUST run no frames.

#### Scenario: Find an artifact again
- Given a long conversation in which the agent showed an image and made a page
- When the user opens the panel and chooses to go to the image's place
- Then the conversation shows that place, and the page can be opened beside the chat from the panel

#### Scenario: What does not count
- Given a conversation in which the user sent an image and the agent changed three source files
- When the chat is shown
- Then there is no control for artifacts

#### Scenario: File gone
- Given a page that was made and then deleted
- When the user opens the panel
- Then it is listed as not there any more, cannot be opened, and its place in the conversation can be reached

#### Scenario: Request while it is open
- Given the panel open at 720×480
- When the agent asks for permission
- Then the panel closes and the request is visible

### Requirement: MCP servers (CV-18)

Where the agent tells which MCP servers its conversation has, the chat MUST show a control beside the message field with how many of them are connected, and MUST mark it while one failed or needs a sign-in. Without a server, or without a way to ask the agent, the control MUST NOT show. It MUST open a list of the servers with the state of each as the agent tells it, with the number of tools where it tells that, and the agent's own command for this list, where it has one, MUST open the same. An agent that tells only which servers are turned on MUST have them named so, and not as connected.

Where the agent offers a function or a command to turn a server on or off, the list MUST have a switch for each server that uses it, and MUST NOT have one otherwise. Made MUST NOT write any configuration of the agent itself, MUST NOT turn a server on or off without the user's action, and MUST say in the list how long the agent keeps the change and for which conversations. A change that the agent applies only when the conversation is opened again MUST be shown as waiting for that, and reopening MUST be offered while it would stop nothing. A change that the agent refuses MUST keep the earlier state and say why. A server that failed MUST offer to be connected again where the agent has a function for it. The command, address and secrets of a server MUST NOT be shown or kept, also not as part of what the agent says about a failure.

#### Scenario: Turn a server off
- Given Claude Code, OpenCode or Grok Build with two connected servers
- When the user turns one off in the list
- Then the agent turns it off, the list and the number of connected servers show it, and the other server stays connected

#### Scenario: A server that failed
- Given a server whose program ends at once
- When the chat is shown
- Then the control is marked, and the list names the server as failed

#### Scenario: Only when it is opened again
- Given Antigravity with one server turned on
- When the user turns it off
- Then the list says that this takes effect when the conversation reopens, and offers that once the agent has finished

#### Scenario: No switch
- Given Codex with one connected server
- When the user opens the list
- Then the server is listed with its state and has no switch

### Requirement: Time of a message (CV-19)

While the user points at one of their messages or at an answer, the chat MUST show at its end the date and time at which it was sent or finished and how long ago that was, and at the last answer to a message also how long it took since that message. For a message from the stored conversation the time MUST be the one that the agent keeps; where nobody knows it, the chat MUST show nothing. Showing a time MUST NOT move or cover anything in the conversation.

#### Scenario: Look at an earlier answer
- Given a conversation of yesterday whose agent keeps the times of its messages
- When the user opens it in the chat and points at an answer
- Then its date and time, and how long ago that was, show beside the control that copies it

#### Scenario: Time unknown
- Given an agent that does not tell the times of stored messages
- When the user points at one of them
- Then no time shows

## MODIFIED Requirements

### Requirement: V1 Scope Boundary

<!-- specs/opencode-session-follow.md -->
Made MUST support Antigravity (`specs/antigravity-cli-session-follow.md`), Claude Code (`specs/claude-code-session-follow.md`), Codex (`specs/codex-cli-session-follow.md`), Grok Build (`specs/grok-session-follow.md`), and OpenCode v2. The `+` menu MUST be where Antigravity, Claude Code, Codex, Grok Build, and OpenCode are offered, each only when it is detected on PATH. Made MUST NOT integrate with any other agent TUI. Made MUST NOT require remote, SSH, or WSL-hosted Antigravity, Claude Code, Codex, Grok, or OpenCode. Made MUST NOT provide an AI or chat UI other than the chat mode of `specs/chat-view.md`, which shows conversations of these agents only, uses the user's own installation of each, and leaves its TUI available in the same tab. Made MUST NOT create, remove, merge, or orchestrate worktrees. Made MUST NOT require a separate Antigravity, Claude Code, Codex, Grok, or OpenCode server process, apart from the agent's own process or shared service that a tab in chat mode uses.

#### Scenario: Unsupported agent not offered

- Given the `+` menu
- When the user looks for agent integrations
- Then Antigravity, Claude Code, Codex, Grok Build, and OpenCode are the only agent rows the menu can offer, and ACP and other agent integrations are not presented

#### Scenario: No replacement chat UI

- Given the Made interface
- When the user looks for an AI or chat surface
- Then the only one is the chat mode of an agent tab, and the same tab offers the TUI of its Antigravity, Claude Code, Codex, Grok Build, or OpenCode conversation

#### Scenario: Worktree lifecycle remains outside Made

- Given a worktree
- When the user inspects Made's controls
- Then no create, remove, merge, or orchestration action is available in the OpenCode session surfaces (the Open workspace screen's worktree deletion and creation in `specs/made-ui-ux.md` are the only exceptions), and worktree changes appear only after OpenCode reports them

#### Scenario: Direct launch

- Given a user wants to use Antigravity, Claude Code, Codex, Grok, or OpenCode with Made
- When they run that command directly in the Made terminal
- Then follow works without Made starting a separate server or attach process, and the `+` menu does not replace that direct launch

### Requirement: Claude Code launch

<!-- specs/claude-code-session-follow.md -->
Claude Code MUST be an integrated-TUI catalog entry after Grok. Detecting it MUST be the catalog's metadata-only PATH lookup for the executable `claude`, which never spawns it, never checks its version, never loads or installs a plugin, ignores empty and relative PATH segments, and does not delay shell or explorer startup. When `claude` is detected on the selected host, the Open workspace launch bar MUST show a button labeled `Claude Code` after every other detected catalog button, whose 16px leading slot paints the Claude Code mark defined by `Claude Code tab presentation`. Choosing that button for Local MUST, in terminal mode (CV-01 of `specs/chat-view.md`), start the detected `claude` absolute path with no arguments directly as the child of a new tab whose launch folder and explorer root are the effective launch path chosen on the screen, with no shell first and no further selection surface, and the current tab MUST keep running. That launch MUST carry the session-only plugin loading of `Session-only Claude Code plugin`, MUST NOT carry OpenCode's plugin environment, and MUST NOT add any command-line argument other than those that AIA-07 permits after a switch from the chat. Made MUST NOT launch Claude Code unless the user chooses its button or opens one of its sessions under `Open Workspace Session Resume` of `specs/made-ui-ux.md`, whose launch differs from the button's only in its resume arguments and folder; the read-only `claude agents --json` listing of `Claude Code explorer follow and precedence` starts no Claude Code session and, with the connection of a tab in chat mode, which starts `claude` with the arguments of its documented streaming mode and the same plugin loading, is the only other way Made runs `claude`. Typing `claude` in a local shell tab MUST remain valid, MUST NOT be replaced by the launch bar, and MUST receive the same session-only plugin loading.

#### Scenario: Catalog lists Claude Code last

- Given OpenCode, grok and claude are all on PATH and Local is selected
- When the user activates `+`
- Then the launch bar is Terminal, OpenCode, Grok Build, Claude Code, and the `+` tooltip and accessible name are Open workspace

#### Scenario: Only Claude Code is installed

- Given claude is on PATH and neither OpenCode nor grok is, and Local is selected
- When the user activates `+`
- Then the launch bar is Terminal, then Claude Code, and the Claude Code button paints the Claude Code mark in its 16px leading slot

#### Scenario: Choosing Claude Code starts claude in the chosen folder

- Given a tab is running, claude is on PATH, and Local is selected with effective launch path `/work/api`
- When the user chooses the Claude Code button
- Then Made starts claude's absolute path with no arguments directly as the child of a new tab whose launch folder and explorer root are `/work/api`, with no shell first and no further selection surface, the current tab keeps running, and the launched Claude Code loads Made's session-only plugin and no OpenCode plugin environment

#### Scenario: Detection does not run claude

- Given claude is on PATH
- When Made starts the shell and explorer and runs PATH detection
- Then the lookup does not spawn claude, does not check its version, does not load or install a plugin, ignores empty and relative PATH segments, and startup does not wait on it

#### Scenario: Shell-typed claude stays valid

- Given a local shell tab and claude on PATH
- When the user types `claude` in that shell and does not choose the Claude Code button
- Then Made does not launch Claude Code on its own, the typed claude starts normally with Made's session-only plugin loaded, and the shell remains a valid way to start Claude Code

### Requirement: Claude Code session events

<!-- specs/claude-code-session-follow.md -->
The shipped plugin's hook MUST run asynchronously for these Claude Code events: session start, session end, prompt submission, turn stop, turn stop failure, permission request, notification, and working-directory change. The hook MUST be a native executable built for the local client target it ships with, MUST run on macOS arm64 and Linux glibc x64, and SHOULD run on Windows x64; where Claude Code on Windows cannot run the hook, Windows MUST fail open with session-status hooks reported unavailable. Running the hook MUST NOT require an interpreter, language runtime or separately installed package. The hook MUST NOT delay, block, deny or alter any prompt, tool, permission or session, MUST write nothing to standard output, and MUST exit successfully for every input and every failure. For each event it MUST append at most one record to the spool of the Made tab whose environment started that Claude Code, and MUST write nothing when it cannot identify that spool. A session start whose source is the compaction of a context starts no session and moves none, and Claude Code reports it under the session's id for the context of a subagent too, with the subagent's directory: the hook MUST write no record for it. An event inside a subagent MUST be recorded with an empty working directory, and a record with an empty working directory MUST NOT change the directory of the session. A record MUST carry only the time, the Claude Code session id, the working directory that event reports, the event kind, the notification type, the derived status, the session title when the event carries one, and the process ancestry needed by `Claude Code session ownership and liveness`; it MUST NOT carry prompt text, tool names, tool inputs or outputs, notification message text, transcript paths or contents, model output, environment values, or any other payload field. The derived status MUST be: session start is idle, except for a compaction as above; prompt submission is working; permission request is attention; a permission-prompt notification is attention; an idle-prompt notification is idle; turn stop is idle; turn stop failure is error; working-directory change keeps the session's current status; session end ends the session. A session title carried by an event, such as the first prompt submission after the user renames the session, is untrusted and MUST be sanitized by replacing control characters and newlines with spaces and removing bidirectional and format control characters and truncated to at most 120 characters before it is recorded. Each spool MUST be in Made's private per-user application directory and readable and writable only by the current user (directory mode 0700 and file mode 0600 on POSIX), MUST NOT follow a symlink, MUST stay at or below 1 MiB, and MUST NOT receive a record larger than 4 KiB. A full, missing or unwritable spool MUST NOT block or fail Claude Code, and reaching the size bound MUST NOT stop later events from being applied. Made MUST apply only records appended after the tab started, MUST ignore malformed, truncated or oversized records without moving the explorer or changing presentation, MUST delete a tab's spool when the tab closes, MUST never apply a spool owned by another Made instance or an earlier run, and MUST remove a leftover spool only when the Made instance that owns it is no longer running, leaving every concurrently running instance's spools intact.

#### Scenario: Prompt submission is recorded without the prompt

- Given Claude Code with Made's plugin is running in a local tab
- When the user submits a prompt containing a unique marker string
- Then the tab's spool gains one record with status working and the session id and directory, and the marker string appears in no spool, log, diagnostics row or copied diagnostics report

#### Scenario: Permission request and notifications

- Given a Claude Code session is working in a local tab and the status protocol is unavailable
- When Claude Code requests a permission, later raises a permission-prompt notification, and later an idle-prompt notification
- Then the session's dot becomes attention on the request without waiting for the notification, stays attention on the permission-prompt notification, and becomes idle on the idle-prompt notification

#### Scenario: Turn stop and stop failure

- Given a Claude Code session is working in a local tab and the status protocol is unavailable
- When the turn stops, and in another turn the stop fails
- Then the dot is idle after the stop and attention after the failure

#### Scenario: Hook never blocks Claude Code

- Given the tab's spool is unwritable, its size bound is reached, or the hook receives malformed input
- When Claude Code fires any registered event
- Then Claude Code continues without delay, denial or visible error, the hook writes nothing to standard output and exits successfully, and later events are applied once the spool is writable again

#### Scenario: Spool is private and bounded

- Given Made is running on a POSIX system with Claude Code sessions in two tabs
- When the spools are inspected after many events
- Then each spool is in Made's private per-user directory with directory mode 0700 and file mode 0600, no spool exceeds 1 MiB, no record exceeds 4 KiB, and no symlinked spool path was written

#### Scenario: Stale, malformed and earlier records are ignored

- Given a tab's spool contains records written before the tab started, a truncated record and a malformed record, spools remain from an earlier Made run that has exited, and a second Made instance is running with its own spools
- When Made ingests the spool and starts up
- Then none of those records moves the explorer or changes presentation, the exited run's spools are removed without being applied, and the second instance's spools are neither applied nor removed

#### Scenario: Closing the tab removes its spool

- Given a local tab with a Claude Code spool
- When the user closes the tab
- Then that tab's spool is deleted and other tabs' spools are unchanged

#### Scenario: Compacting a subagent's context moves nothing

- Given a live owned Claude Code session is working in a local tab, and one of its subagents works in a worktree of its own
- When the context of the subagent is compacted, and later the context of the session itself
- Then the spool gains no record, the explorer stays on the session's directory, and the hook-derived status stays working

#### Scenario: A subagent asks for permission in its own worktree

- Given a live owned Claude Code session in a local tab, and one of its subagents works in a worktree of its own
- When the subagent requests a permission
- Then the hook-derived status becomes attention and the explorer stays on the session's directory

### Requirement: Claude Code session ownership and liveness

<!-- specs/claude-code-session-follow.md -->
A Claude Code session MUST belong to a tab only when the Claude Code process that ran its hook is that tab's terminal process or a descendant of it within 32 parent hops, determined from live process ancestry when Made ingests the record. Records whose Claude Code process is outside the tab, has already exited at first ingestion, or cannot be resolved MUST be ignored. Each live owned Claude Code process MUST have at most one current session: a session start with a new session id from the same process, after a clear, resume or fork, MUST replace that process's previous session without leaving a second dot. A session MUST stop being live when its session end is recorded or when its Claude Code process exits, and Made MUST check owned processes for exit about once a second. Separate Claude Code processes in one tab MUST remain separate sessions.

#### Scenario: Claude Code in another tab is not claimed

- Given tab A is a plain shell and the user runs `claude` in tab B
- When tab B's Claude Code starts, receives prompts and changes directory
- Then tab A's label, dots and explorer root never change, and only tab B follows its own session

#### Scenario: Claude Code outside Made is not claimed

- Given a Claude Code process outside every Made tab's process tree whose environment was copied from a Made shell tab, including one started inside a tmux server that runs outside the tab's process tree
- When that Claude Code fires hook events into the copied tab's spool
- Then no tab claims the session, and no label, dot or explorer root changes

#### Scenario: Clear starts a new session id

- Given a live owned Claude Code session in a tab
- When the user runs `/clear` and Claude Code starts a new session id from the same process
- Then the new session replaces the previous one, the tab shows one Claude Code dot rather than two, and the explorer stays on the session directory

#### Scenario: Exit without session end

- Given a live owned Claude Code session whose process is killed before any session end is recorded
- When Made's liveness check runs
- Then within about one second the session stops being live and its dot is removed

### Requirement: Claude Code explorer follow and precedence

<!-- specs/claude-code-session-follow.md -->
The directory of a live owned Claude Code session MUST drive its tab's explorer root. That directory comes from two sources. The first is the working directory carried by the owned records of that session. It is the directory of the shell in which Claude Code runs its commands: a `cd` in a command changes it while the session stays where it is, and no record may tell of the return. The second is Claude Code's documented agent listing, `claude agents --json`, which names the directory of the session itself, not that of its commands, and reports a directory change made with Claude Code's `/cd` command at once, while `/cd` fires no hook and only the next hook record carries the new directory. Made MUST run the listing only on a trigger from a local tab that owns a live Claude Code session: the tab starts owning a live session, having owned none; the user submits input to that tab, meaning Enter or Return, or pasted text containing a newline; a hook record names a directory that the listing has to confirm, as below; or that tab's terminal title, as seen while a Claude Code protocol status is live in that tab, changes, which includes a protocol status becoming live again after it was absent. Each trigger MUST schedule a short burst of runs at about 0.2, 0.7 and 2 seconds after it; a trigger during a burst MUST extend that burst rather than start runs in parallel. Consecutive runs MUST start at least about 0.5 seconds apart, even under sustained triggers. Made MUST NOT run the listing while no trigger is pending, so an idle live session runs none, and hook-driven follow MUST work without any listing. A run MUST execute the `claude` absolute path found by the metadata-only PATH lookup with exactly the arguments `agents --json`, directly without a shell, with standard input closed, as the leader of its own process group on Unix (nothing is done on Windows), and never start while the previous run or its output reader is still active. The run and its process group MUST be killed and the run ignored when it has not finished within about 2 seconds or when the worker is stopped at app shutdown, which waits at most about 1 second for the worker; once the run has exited successfully, on Unix the output it wrote before exiting MUST be the listing even when another process still holds its output open, with no grace, while on other targets a run whose output has not ended within about 200 ms of its exit MUST be ignored; after any exit, successful or not, what is left of the run's process group MUST be killed when its output has not ended. Made MUST NOT signal its own process group; one app-wide worker runs the listing and one run serves every local tab. A `/cd` or session switch that reaches Claude Code without a trigger, such as scripted input with no newline, is not followed until the next trigger or hook record; this residual is accepted. In a successful listing, the entry whose `pid` equals the session's owned Claude Code process id supplies the session's directory from its `cwd`; an entry whose `kind` is `background` MUST NOT match by pid. The first record of a Claude Code process that names a directory MUST apply when it is ingested, within about 250 ms of being written; a new session id in the same process keeps the directory known of that process. A later record that names a directory other than the session's MUST NOT move it: it triggers a listing, and the first listing whose run started after that record MUST decide. When that listing names the session's current directory, the explorer never moves, and further records naming the refused directory MUST NOT trigger another listing until the session moves or about 30 seconds have passed, after which one record MAY ask again, since Claude Code reports no move into or out of a worktree made during a session; a directory refused before MUST NOT apply for want of an answer. A record that names the session's current directory again withdraws the question. When no such listing names the session's pid within about 3 seconds, the directory of the record MUST apply. A listing MUST count only if its run started after the record that last moved the session; an earlier run MUST be ignored. A listing that counts MUST apply whenever it differs from the session's directory, so hook records and the listing never alternate the explorer. A listing whose run started more than about 5 seconds ago MUST NOT be used, neither for pid matching nor for making a new title selection under `Claude Code agent-view session follow`. A malformed listing entry, or one without a pid or directory, MUST be skipped on its own without discarding the other entries. A directory change from the listing counts as a directory change when choosing among sessions below. Any listing failure, including `claude` missing from PATH, a non-zero exit, a timeout, output that is not a JSON array of agents, or no entry for the session's pid, MUST change nothing, leaving the session's directory in place, except that a waiting directory of a record applies after about 3 seconds. Made MUST use only the `pid`, `cwd`, `kind` and `name` fields of a listing entry, and the `sessionId` of the entry that `Claude Code agent-view session follow` selects as `Claude Code privacy and observation boundary` allows, and MUST NOT keep, log, display or copy any other field. Explorer root precedence per tab MUST be OpenCode, then Claude Code, then Grok, then the shell directory: a connected OpenCode session, or its usable connected view directory as `specs/opencode-session-follow.md` defines, keeps the root while Claude Code is live; a live owned Claude Code session directory wins over open Grok sessions and the shell directory. With more than one live owned Claude Code session in a tab, the directory of the session that most recently started, submitted a prompt or changed directory MUST win. When no live owned Claude Code session remains, the explorer MUST return to the next applicable source in that order. Reported directories are untrusted: they MUST be validated as local absolute paths, never executed or passed to a shell, and a relative, missing or unreadable directory MUST NOT move the explorer. Claude Code presence known only from the status protocol, without a live owned session, MUST NOT move or hold the explorer root.

#### Scenario: Session start moves the explorer

- Given a local shell tab whose explorer follows the shell directory
- When the user starts Claude Code there and its session starts in a different directory
- Then the explorer switches to that directory within about 250 ms of the session-start record being written

#### Scenario: A command's directory does not move the explorer

- Given the explorer follows a live owned Claude Code session and `claude agents --json` succeeds
- When Claude runs a command that changes to another directory, and a record of the session names it
- Then the explorer never leaves the session's directory, whether or not a later record tells of the return

#### Scenario: Session moves into a directory that was refused

- Given a listing refused a directory that a command had changed to
- When the session itself later moves there, more than about 30 seconds after the refusal, and a record names it
- Then the explorer switches to it within about a second

#### Scenario: New conversation in the same process

- Given the last command left the shell in another directory than the session's
- When `/clear` starts a new session id in the same process, and its first record names the shell's directory
- Then the explorer stays, unless the listing names another directory

#### Scenario: Session that moved is followed

- Given the explorer follows a live owned Claude Code session, as one started with `claude -w`, whose session start reports the original directory
- When the session is in a worktree, and a later record of any event names it
- Then the explorer switches to the worktree within about a second

#### Scenario: `/cd` moves the explorer without a prompt

- Given the explorer follows a live owned Claude Code session and `claude agents --json` succeeds
- When the user types `/cd` to another readable directory, presses Enter and submits no prompt
- Then within about a second after Enter the explorer switches to that directory, and the next hook record carrying the same directory leaves it there

#### Scenario: Idle live session runs no listing

- Given a local tab owns a live Claude Code session
- When the user neither submits input to that tab nor its terminal title changes, and no hook record names another directory
- Then Made runs no `claude agents --json`

#### Scenario: Listing failure leaves hook-driven follow unchanged

- Given the explorer follows a live owned Claude Code session, and `claude agents --json` is missing from PATH, exits non-zero, outlives its timeout, prints malformed output or lists no entry for the session's pid
- When hook records of that session arrive with new directories
- Then the explorer follows each of them about 3 seconds after its record, and no listing failure itself moves the explorer or changes presentation

#### Scenario: Listing kept while another process holds its output

- Given on Unix a live owned Claude Code session, and a `claude agents --json` run that exits successfully with a complete listing while another process still holds its output open
- When the run has exited
- Then the listing is used at once, and what is left of the run's process group is killed

#### Scenario: Listing from before a record does not decide

- Given a listing run is under way, and a record that names another directory is ingested after it started
- When that run's result arrives, and then that of a run started after the record
- Then the first does not decide and the second does

#### Scenario: Stale record after a listing

- Given the explorer moved to a directory from a listing
- When a stale record naming the previous directory is ingested
- Then the explorer stays where it is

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

### Requirement: Remote Claude Code launch and status (SSH-11)

<!-- specs/ssh-remote-workspaces.md -->
Remote Claude Code support MUST mirror the local Claude Code contract of `specs/claude-code-session-follow.md` for these flows: `Claude Code presence`, `Claude Code launch`, `Program status protocol in the terminal`, the session-only plugin and its `Claude Code session events`, `Claude Code session ownership and liveness`, `Claude Code explorer follow and precedence` including `/cd` follow through `claude agents --json`, `Claude Code agent-view session follow`, `Claude Code tab presentation` including the hook-derived session title and status fallback, `Claude Code channel fallback`, the `Claude Code diagnostics row` and `Claude Code privacy and observation boundary`. In that mirror, "local tab" means the remote tab, the tab's terminal process is the remote managed terminal process that SSH-07's supervisor owns, process ancestry, liveness and the listing are evaluated on the owning server, and every directory is a remote path of that server; the deltas below take precedence over the local wording. Remote claude detection MUST be the same bounded metadata-only remote PATH lookup as SSH-01: it MUST ignore empty and relative PATH entries, MUST NOT spawn claude, MUST NOT check a version, MUST NOT install or load a plugin, and MUST NOT delay terminal or explorer startup.

Choosing `Claude Code SSH` MUST start the detected remote claude absolute path with no arguments directly as a new tab bound to that server and its selected remote directory, with no shell first and no separate folder picker, while the current tab keeps running; that launch MUST NOT receive OpenCode's plugin environment and MUST NOT add any command-line argument; a session opened under SSH-12 starts the same way with only its resume arguments and in the folder that SSH-12 defines. An out-of-date companion that cannot start Claude Code MUST yield the existing update-required state from SSH-06, never a shell fallback. Typing `claude` in a supported remote shell MUST remain valid and MUST NOT be replaced by the menu.

The shipped Claude Code plugin package, with its native session-event hook built for the server's own target (the same Linux glibc or macOS operating system and CPU architecture as the companion staged for that server) and the executable mode SSH-06 requires, MUST be staged and verified as part of the SSH-06 companion artifact set in the private remote version directory, so that the hook runs on the server with no interpreter, language runtime or separately installed package. The staging of the Claude Code package MUST be authorized by the existing SSH-06 per-server/version companion staging consent and needs no separate Claude Code consent; a refused staging consent writes no app-owned remote file, exactly as SSH-06 defines. On the server, Made MUST add the staged plugin's directory to `CLAUDE_CODE_PLUGIN_DIRS` and bind that tab's private remote spool in the environment of every `Claude Code SSH` launch and of every supported remote shell tab, so that `claude` typed in a remote shell loads the plugin as locally typed `claude` does. The variable MUST be composed on the server from the remote user's own value with the local rules: every existing entry kept in its original order, Made's entry added once and not again when already present, and no user entry overwritten, reordered or dropped. The host's value of `CLAUDE_CODE_PLUGIN_DIRS`, the host plugin path and the host spool path MUST NOT be sent to the server. Directly launched remote OpenCode and Grok tabs MUST NOT receive the Claude Code entry or spool binding, and the Grok launch still injects no plugin configuration. When the staged package is missing or unreadable for a tab, including a tab attached to a supervisor started from artifacts that predate the package, Made MUST still start the shell and Claude Code, MUST NOT add an entry that points to it, MUST NOT restart or replace the running supervisor, and MUST record that Claude Code session-status hooks are unavailable for that tab. Made MUST NOT run `claude plugin install` or any `claude` subcommand on the server other than the `claude agents --json` listing below, and Claude Code started on the server outside a Made tab MUST be unaffected. Claude Code parity MUST NOT write anything on the server outside app-owned remote storage: Made MUST NOT create, edit, delete or read any file of the remote user's Claude Code configuration or state, including everything under `~/.claude/**` (the reads of the SSH-12 session list excepted), and SSH-10's automatic Grok install plus SSH-14's automatic Antigravity install remain the only writes outside app-owned storage.

The hook MUST append records to the tab's remote spool with exactly the fields, status derivation, title sanitization, 4 KiB record bound, 1 MiB spool bound and never-block, always-succeed behavior of `Claude Code session events`. Each remote spool MUST be in private app-owned remote storage, never in the workspace or in the remote user's Claude Code home, with directory mode 0700 and file mode 0600, created without following symlinks. The spool MUST be per-session runtime state owned by that tab's supervisor, removed by that supervisor when SSH-07 owned-session teardown ends the tab's managed terminal session and on detached-lease expiry (a Claude Code session ending does not remove it), and swept at helper start only when its owning supervisor is no longer running, leaving every live supervisor's spool intact; while the server is unreachable no removal MUST be claimed. The server side MUST apply only records appended after the tab's managed session started, MUST ignore malformed, truncated or oversized records without moving the explorer or changing presentation, and MUST NOT apply a spool owned by another tab, another Made client, or an earlier managed session.

Ownership and liveness MUST be determined on the server from live remote process ancestry: a session belongs to the tab only when the Claude Code process that ran its hook is that tab's managed terminal process or a descendant of it within 32 parent hops at ingestion; records from a process outside the tab, already exited at first ingestion or unresolvable MUST be ignored, which includes Claude Code started inside a tmux server or another process outside the tab's managed process tree that inherited the tab's environment. Owned processes MUST be checked for exit about once a second, each live owned process MUST have at most one current session, and separate processes MUST remain separate sessions. Hook data from different tabs on the same server, and from different Made clients attached to the same server user, MUST NOT cross tabs.

Only owned-session state MUST cross the SSH transport to the client: session identity, session directory, derived status, the sanitized session title, the recency needed to choose among sessions, and the listing-derived directory and agent-view selection results, scoped to the owning tab, connection epoch and root generation. Prompt text, the protocol `msg` field, notification message text, tool names, inputs and outputs, transcript paths or contents, environment values and any listing field other than `pid`, `cwd`, `kind` and `name` MUST NOT be stored, logged or relayed by the server side and MUST NOT be stored, logged, displayed or copied by the client; the session list of SSH-12 is a separate reading with its own limits and changes nothing here. The client MUST reject relayed state for another tab, a previous epoch or a stale revision, MUST NOT double-apply late or duplicated state, and corrupt, truncated or oversized relay data MUST fail bounded without breaking the terminal or filesystem.

Remote explorer follow MUST apply the local hook-record and listing semantics, including trigger bursts, the listing that confirms the directory of a record, the about 5-second listing age limit and the agent-view selection by the tab's own sanitized and normalized remote terminal title. The listing MUST run on the owning server with the remote claude absolute path found by that server's detection and exactly the arguments `agents --json`, directly without a shell, with standard input closed, as the leader of its own process group, never in parallel with its previous run, killed with its process group after about 2 seconds or when every tab it serves, or the helper, is torn down, and only on the local trigger set for the remote tab, of which the server itself observes a record that names a directory to confirm: the tab starts owning a live session, the user submits input to that tab (Enter or Return, or pasted text containing a newline), or the tab's terminal title, as seen while a Claude Code protocol status is live in that tab, changes. The client MUST detect these triggers for its remote tab, checking input only for a submitted line, and MUST send the server a bounded trigger that carries no input bytes and no title text; one listing worker per server user MUST serve every remote tab of that client on that server, so runs for those tabs never run in parallel and one run serves them all. No listing MUST run while no trigger is pending, an idle live session MUST run none, and when claude was not detected on that server no listing runs and hook-driven follow continues. Any listing failure MUST change nothing. The published listing result kept in private app-owned remote storage MUST be removed when the last supervisor of that server user that can run the listing ends, and swept at helper start when no such supervisor is running. Every reported or listed directory MUST be validated against the owning remote authority like any SSH-02 report and MUST NOT be canonicalized, opened or resolved against the host filesystem; a relative, missing or unreadable directory MUST NOT move the explorer. Under the SSH-09 controlled profile, hook-driven moves and `/cd` follow after Enter MUST appear within the SSH-09 two-second budget, unless no listing answers and the about 3-second wait applies, instead of the local about 250 ms and about one second.

Remote explorer root precedence MUST be: a connected remote OpenCode session directory or its usable sessionless view directory under SSH-06, then the agent-view selection or the live owned remote Claude Code session directory, then live owned remote Antigravity sessions under SSH-14, then open remote Grok sessions under SSH-10, then the latest validated remote shell cwd, then the remote launch directory. A Claude Code directory reported while remote OpenCode holds the root MUST be retained for when OpenCode releases it, a usable Grok directory reported while Claude Code holds the root MUST be retained for when Claude Code exits, and with more than one live owned session the most recently started, prompted or moved session wins. Claude Code presence known only from the status protocol, without a live owned session, MUST NOT move or hold the root. Remote tab presentation MUST be: while remote OpenCode is connected or its directly launched process is alive, OpenCode's label, icon and dots under SSH-06; otherwise, while Claude Code is present, the Claude Code program label, the Claude Code mark, exactly one status dot as `Claude Code tab presentation` defines it (a session the server finds running under another owned session counts with that session's lineage) or exactly one protocol dot, the local status precedence (protocol, then hook-derived, then idle), the local tooltip title rule (the tab's own remote terminal title while a protocol status is live, then the latest owned hook session title, then `Claude Code`) and accessible name, with Grok Build presentation yielding to it; otherwise SSH-10's Grok Build presentation; otherwise the remote shell label and terminal glyph. Every remote tab MUST also carry the SSH host badge, the `SSH: <server display name> (<[user@]host[:port]>)` tooltip line and the `on SSH host <server display name>` accessible-name part defined by `Brand and Workspace Tabs` in `specs/made-ui-ux.md`. The tooltip MUST otherwise be as `Workspace tab tooltip` of `specs/made-ui-ux.md` defines, the server identity MUST remain inspectable under SSH-09, and the OS window title MUST stay `Made`. Repeated switches between OpenCode, Claude Code, Grok sessions and shell directories MUST land on the correct root each time.

Disconnect MUST clear that tab's remote Claude Code protocol status, dots, title and session-driven root before the SSH-07 stale presentation applies. Remote Claude Code and its hooks keep running under SSH-07, and the server side MUST keep that tab's owned-session state while its managed session lives. After reattach, the client MUST discard previous-epoch Claude Code state, MUST apply a fresh snapshot of the tab's live owned sessions, their current directories and hook-derived status only after identity and revision checks pass, MUST wait for a fresh emission rather than replay earlier protocol status, and MUST NOT replay individual records written during the outage. Lease expiry or supervisor loss MUST end the tab's sessions without a successful-reattach claim, under SSH-07.

Revealed About diagnostics MUST show the single Claude Code row for a remote workspace with the local states, pills and sentences of `Claude Code diagnostics row`, driven by that tab's remote detection, staged-package state, presence, live owned sessions and observed protocol status rather than the host's: `Checking for Claude Code.` and `Claude Code is not on PATH.` from remote detection, `Claude Code is not running.`, `Claude Code is starting.`, `Claude Code session-status hooks are unavailable.` when the staged package is unavailable for that tab or no live owned session arrived within the grace period, `Waiting for Claude Code status; it appears after the next interaction.` with the inactive pill when the tab attached or re-attached to a Claude Code session that was already live before the attach (the attach-time owned-session snapshot already holds a live owned session) and no status emission has been observed since, ending as soon as one is observed, or when the first hook-derived status change (a non-nested session that starts or whose activity changes) after the attach is at least the grace period old without one, `Claude Code status protocol is unavailable.`, and the ready pill with `Claude Code session follow is ready.` when a live owned session exists and the status protocol is observed. The waiting state is remote-only, MUST NOT cache or replay a status on the server or the client, and MUST NOT apply to a Claude Code that started after the attach. The former remote sentence `Claude Code session-status hooks are unavailable over SSH.` is retired and MUST NOT be shown; a bounded remote-only reason, such as a tab on an older supervisor, MAY appear only in the sectioned diagnostics detail, not in the row sentence. No state mentions python3 or another interpreter, the row MUST stay hidden until diagnostics are revealed and out of routine chrome, and copied diagnostics MUST include it.

#### Scenario: Claude Code SSH row and direct launch load the staged plugin

- Given server A has claude on its remote PATH and a verified staged companion set including the Claude Code package, server B does not have claude, both supported and reachable, and A's remote user has no `CLAUDE_CODE_PLUGIN_DIRS`
- When the user opens each server's remote launch choices and chooses `Claude Code SSH` on A
- Then only A offers `Claude Code SSH`, A's detected claude starts with no arguments directly in a new tab bound to A and its selected remote directory with no shell first or separate picker while the current tab keeps running, that Claude Code loads the server-staged plugin for that session only with a spool bound to that tab, no host path or host variable value is sent, and B's choices omit Claude Code without affecting its terminal

#### Scenario: Shell-typed remote claude and existing plugin directories

- Given a supported remote shell tab on a server whose remote user's `CLAUDE_CODE_PLUGIN_DIRS` already holds two user entries
- When the user types `claude` in that remote shell
- Then Claude Code starts normally, the variable holds the two user entries in their original order plus Made's single server-staged entry, both the user's plugins and Made's plugin load, and no file of the remote user's Claude Code configuration changes

#### Scenario: Remote hook follow and hook-derived status without the protocol

- Given a remote Claude Code session with Made's staged plugin loaded and the status protocol unavailable, for example with `CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1`
- When its session starts in another remote directory, the user submits a prompt, Claude Code requests a permission, the turn stops, and the user renames the session and submits a prompt
- Then the explorer moves to the session's remote directory within the SSH-09 budget, the single dot is idle, busy, attention and idle in turn, the tooltip begins with the renamed title, and the explorer, dots and title of no other tab change

#### Scenario: Remote `/cd` follow through the server listing

- Given a remote tab following a live owned Claude Code session on a server where claude was detected
- When the user types `/cd` to another readable remote directory, presses Enter and submits no prompt
- Then the listing runs on that server, the explorer switches to that remote directory within the SSH-09 budget, the next hook record carrying the same directory leaves it there, and an idle session with no trigger runs no listing

#### Scenario: Remote agent-view session follow

- Given a remote tab with a live owned session, a live protocol status, and a server listing with exactly one background entry named `Spec task` in a remote directory
- When the user opens that session from Claude Code's agent view and the remote terminal title becomes `✳ Spec task`, and later the title changes to `✳ Claude Code`
- Then the explorer follows the background entry's remote directory while the title is unchanged and returns to the owned session's directory after the title change, and duplicate names, no live protocol status or no live owned session select nothing

#### Scenario: Remote precedence matches local precedence

- Given a remote tab with open Grok sessions under SSH-10, and a second remote tab with remote OpenCode connected
- When the user starts Claude Code in each tab and later exits it in the first
- Then the first tab shows `Claude Code`, its mark and only Claude Code dots with the root on the Claude Code session directory while it is present, then returns to `Grok Build`, the Grok mark, Grok dots and the Grok session's directory, and the second tab keeps OpenCode's label, icon, dots and root throughout and moves to the Claude Code session directory if OpenCode disconnects while that session is live

#### Scenario: Foreign, tmux and other-tab processes are not claimed

- Given two remote tabs on one server, a Claude Code started inside a tmux server launched from the first tab's shell, and a Claude Code in a separate SSH login of the same server user with a copied spool binding
- When each Claude Code fires hook events
- Then each tab applies only sessions owned by its own managed process ancestry, the tmux and foreign sessions are claimed by no tab, and no label, dot, title or explorer root crosses between the tabs

#### Scenario: Remote disconnect and reconnect

- Given a remote tab following Claude Code session B with a busy dot when the SSH transport drops, while the remote Claude Code keeps running and its hooks report a prompt and a shell-command `cd` directory change during the outage
- When the tab reconnects before lease expiry
- Then the disconnect clears the Claude Code status, dots, title and session-driven root, no stale dot or previous-epoch state is applied after reconnect, the fresh snapshot after the completing resnapshot frame restores the session's current directory and hook-derived status, protocol status waits for a fresh emission, no outage record is replayed individually, and the same PTY session is preserved

#### Scenario: Out-of-date companion and older supervisor

- Given a server whose staged companion predates the Claude Code package, and separately a tab still attached to a supervisor of an older Made version (a same-version supervisor started from older artifacts is an accepted residual, relying on every release being strictly newer than the last, which the tag-driven release enforces; see the proposal decision index)
- When the user chooses `Claude Code SSH` on the first server, and types `claude` in the older tab's shell
- Then the first shows the existing SSH-06 update-required state without starting a shell or other program and writes nothing for Claude Code before an approved update, any approved update follows the SSH-06 staging rules, and the older tab keeps running unchanged with Claude Code started without a Made plugin entry and its diagnostics row reporting session-status hooks unavailable

#### Scenario: Staging consent declined

- Given a server with claude on its remote PATH and no staged companion
- When the user refuses the SSH-06 companion staging consent, which covers the Claude Code package
- Then no app-owned remote file is written, the attempt fails clearly and stays retryable as SSH-06 defines, and no Claude Code plugin, spool or hook exists on the server

#### Scenario: Remote hooks disabled keep protocol status only

- Given remote claude 2.1.295 or later started with `--bare` in a supported remote shell tab outside tmux
- When Claude Code sends the capability probe, emits `working`, `blocked` and `done`, sets its window title, and later exits
- Then Made answers the probe through that remote terminal, the tab shows `Claude Code`, the Claude Code mark and one dot that is busy, attention and idle in turn, the tooltip starts with the sanitized remote title, the explorer stays on the remote root chosen without Claude Code, the diagnostics row reports session-status hooks unavailable, no other tab changes, and after exit the tab returns to the remote shell label and terminal glyph

#### Scenario: Claude missing or undetected on the server

- Given server A without claude, and server B where the bounded detection did not find claude but the user's interactive remote shell PATH starts a claude
- When the user opens launch choices and works in remote shells on both
- Then neither offers `Claude Code SSH`, A's diagnostics row says `Claude Code is not on PATH.`, B's shell-typed Claude Code still loads the staged plugin and follows hook records, no listing runs on B, and no terminal or explorer behavior breaks on either

#### Scenario: Remote listing failures change nothing

- Given a remote tab following a live owned session, and a server listing that exits non-zero, times out, prints malformed output or has no entry for the session's pid
- When hook records with new remote directories arrive
- Then the explorer follows each of them about 3 seconds after its record, or at once where the server has no `claude` to run, and no listing failure itself moves the explorer or changes presentation

#### Scenario: Remote directories are validated on the server

- Given a remote session whose hook records or listing report a relative path, a missing remote directory, an unreadable remote directory, and a path that exists only on the host
- When the reports are ingested
- Then none moves the explorer, nothing is opened or resolved on the host, and nothing in the report is executed

#### Scenario: Remote privacy markers never retained or relayed

- Given remote Claude Code sessions whose prompts, permission notifications, protocol `msg` fields and tool data contain unique marker strings
- When every remote spool, relay frame, server-side log, client log, diagnostics row and copied diagnostics report is searched
- Then no marker string is found, and the remote user's Claude Code configuration and state files are byte-for-byte unchanged and were not read by Made

#### Scenario: Staged hook matches each server's target

- Given one Linux glibc aarch64 server and one macOS arm64 server, both supported, with no python3 or other interpreter on PATH
- When Made stages the companion set on each and a remote Claude Code session starts there
- Then each staged Claude Code package carries the hook built for that server's operating system and architecture, verified by hash and executable mode under SSH-06, and the hook writes owned records that move the explorer and drive the dot

#### Scenario: Remote Claude Code diagnostics

- Given remote workspaces where claude is undetected, not running, started less than about 10 seconds ago with no live owned session, running with `--bare` for longer than the grace period, running with a live owned session and no session-level emission for longer than the grace period, and running with a live owned session and observed emissions
- When the user reveals About diagnostics and copies the report
- Then each row is driven by that tab's remote state with `Claude Code is not on PATH.`, `Claude Code is not running.`, `Claude Code is starting.`, `Claude Code session-status hooks are unavailable.`, `Claude Code status protocol is unavailable.` and the ready pill with `Claude Code session follow is ready.` respectively, no row mentions an interpreter, the rows stay out of routine chrome, and the copied report includes them

#### Scenario: Remote Claude Code login opens only after confirmation

- Given a `Claude Code SSH` tab, or claude typed in a remote shell, that starts a login and runs `$BROWSER` with its sign-in URL
- When the request reaches the attached client
- Then the tab shows the URL card `from <server>` with the host emphasized, the host browser opens that URL only when the user chooses Open, Copy places the URL on the host clipboard, and when the client is detached the helper fails so claude prints the URL in the terminal instead

### Requirement: Claude Code privacy and observation boundary

<!-- specs/claude-code-session-follow.md -->
This requirement holds in every mode of a tab, with one exception: a tab in chat mode MAY receive, read and show the content of its own conversation, and take from its connection that tab's status, title, identity and directory, and what the connection reports of the conversation's model, effort, mode, commands, skills, MCP servers, tasks, version and sign-in, as `specs/chat-view.md` defines, for that tab only. Apart from that exception, Made MUST observe Claude Code only through the structured status-protocol emissions of `Program status protocol in the terminal`, the metadata-only records of `Claude Code session events`, and the `pid`, `cwd`, `kind` and `name` fields of the `claude agents --json` listing as `Claude Code explorer follow and precedence` uses it, and the `sessionId` field of the entry that `Claude Code agent-view session follow` selects, only to show that conversation's browser (`specs/agent-browser.md`). Made MUST read a tab's terminal window title only as the bounded tooltip title of `Claude Code tab presentation` and as the selector of `Claude Code agent-view session follow`, only while a Claude Code protocol status is live in that tab, and a change of that title then also triggers a listing run; without a live protocol status a title change triggers nothing and the title is not kept. Made MUST use the user's input to a tab only to detect whether it submits a line (Enter, Return, or pasted text containing a newline) as a listing trigger, and for CV-03 of `specs/chat-view.md` to remember in memory, per tab, only whether a line was submitted since the program started, and MUST NOT keep, log or otherwise inspect that input. A window title MUST NOT be used for status or identity, other than to select that listed entry, and MUST NOT be used as or trusted as a shell or session directory; its one effect on a directory is to select, by exact normalized name, one of the user's own background sessions listed by `claude agents --json`, whose listed directory is then validated before use. On the host and on any SSH server, Made MUST NOT read or scrape screen or scrollback contents, prompts, Claude Code transcripts or session files, including Claude Code's internal `~/.claude/sessions` and `~/.claude/jobs` directories, the IDE lockfile, status-line output, or Claude Code configuration to derive status, title, identity or directory. The one exception to the reading limits of this requirement is the session list of the Open workspace screen, which reads session files only as `Session list reading boundary` of `specs/made-ui-ux.md` permits, displays only what it names, and feeds no tab's status, title, identity or directory; a session the user confirmed to delete there is removed as `Open Workspace Session Deletion` of that spec permits. Made MUST NOT configure a Claude Code status line or HTTP hook, MUST NOT open a network listener for Claude Code, and MUST NOT send any Claude Code data off the device, except that for an SSH tab the owned-session metadata SSH-11 permits travels from the server to the client over that tab's authenticated SSH transport, and the session list SSH-12 permits over that server's, and nothing else does. Prompt text, the protocol `msg` field, notification message text, tool data and transcript content MUST NOT be stored, logged, displayed or copied by Made, except the session label that boundary permits the list to display. Session titles, session ids and directories are untrusted: they MUST be sanitized by replacing control characters and newlines with spaces and removing bidirectional and format control characters before display, logging or copy, and directories MUST be validated before use and never executed or passed to a shell.

#### Scenario: No prompt or message content anywhere

- Given Claude Code sessions in Made tabs, in terminal or chat mode, where prompts, permission notifications and protocol `msg` fields contain unique marker strings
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
- Then Made opened no listener or connection for Claude Code and read no Claude Code session, IDE lockfile or configuration file, and no transcript but that of a conversation shown in chat mode by its own tab

#### Scenario: Remote metadata is the only Claude Code data crossing SSH

- Given remote Claude Code sessions in SSH tabs whose prompts, notifications, protocol `msg` fields and tool data contain unique marker strings
- When the SSH transport traffic Made generates for those tabs and every Made-owned remote and local file are inspected
- Then only owned-session metadata and listing-derived directories cross the transport, no marker string is found, and Made opened no listener or outbound connection for Claude Code outside that tab's SSH transport

#### Scenario: Browser of an agent-view conversation

- Given two background sessions with pages open, both opened in one tab from Claude Code's agent view
- When the user switches between them
- Then the panel shows the page of the one on screen, and when no listed entry or more than one matches the title, the panel shows the session of that tab that the user last started or prompted

### Requirement: Codex launch

<!-- specs/codex-cli-session-follow.md -->
Made MUST offer Codex when the selected host exposes the `codex` executable. In terminal mode (CV-01 of `specs/chat-view.md`) the launch action MUST open the native TUI directly in a new tab in the selected directory with normal Codex arguments, configuration, and backend selection. Closing the TUI MUST follow the existing workspace exit behavior, including the SSH-05 shell fallback.

#### Scenario: Detected and undetected hosts

- Given a local workspace in terminal mode, or a saved SSH workspace, with an available Codex executable
- When the user opens a workspace with Codex
- Then its PTY starts the executable in the selected directory and the existing tabs keep running
- And a host where Codex is absent offers no Codex launch button

### Requirement: Antigravity detection and direct launch

<!-- specs/antigravity-cli-session-follow.md -->
Made MUST detect Antigravity on the local host via the shared metadata-only `PATH` lookup for `agy` without spawning `agy`, checking a version, or installing a plugin during detection (empty and relative `PATH` entries ignored; macOS GUI launch `PATH` applies as for other integrations). When `agy` is detected, the Open workspace launch bar MUST offer a button labeled `Antigravity` painting the official colored mark from `crates/made-app/assets/antigravity.svg` (16px, via `Mark::Image`) at the first position after `Terminal` (alphabetical catalog order). In terminal mode (CV-01 of `specs/chat-view.md`) activating it MUST launch the resolved absolute `agy` path directly with no arguments as the PTY child of a new tab in the effective launch path, with no shell first and no injected OpenCode or Claude Code environment variables. Typing `agy` in a shell tab MUST remain unaffected and covered by session follow when the plugin is installed and OSC 7501 is active.

#### Scenario: Antigravity detected locally
- Given `agy` is on `PATH` and Local is selected with effective launch path `/work/api`
- When the user, with terminal mode as remembered choice, opens the Open workspace screen and activates `Antigravity`
- Then the launch bar shows `Terminal`, then `Antigravity` with its official colored 16px SVG mark, and Made launches the absolute `agy` path with no arguments in `/work/api` without starting a shell first

#### Scenario: Antigravity absent from PATH
- Given `agy` is not on `PATH` and Local is selected
- When the user opens the Open workspace screen
- Then no `Antigravity` button is shown and no plugin installation is attempted

#### Scenario: Direct launch omits other integrations' env vars
- Given `agy` is on `PATH` and the user launches `Antigravity`
- When the PTY child environment is inspected
- Then neither OpenCode's launch configuration nor `CLAUDE_CODE_PLUGIN_DIRS` / `MADE_CLAUDE_SPOOL` is present

### Requirement: Grok Build direct launch

<!-- specs/made-ui-ux.md -->
A direct launch of Grok Build, from the Open workspace screen or a tab menu, Local in terminal mode (CV-01 of `specs/chat-view.md`) or SSH, MUST start grok's absolute path with no arguments in the tab's folder, so that it opens on a conversation there as the other programs do, and MUST NOT open its dashboard. Everything else about that launch is unchanged.

#### Scenario: Grok Build opens on a conversation
- Given Grok Build detected on this computer and on a server
- When the user launches it in terminal mode in `/work/api` on each
- Then each new tab runs `grok` with no arguments in `/work/api`

### Requirement: Minimal Workspace Layout

<!-- specs/made-ui-ux.md -->
Made MUST present a terminal-first workspace in one native window: workspace tabs above the content area, a selected left surface that is either the terminal, or in its place the chat of an agent tab in chat mode (`specs/chat-view.md`), on which the browser panel of AB-07 (`specs/agent-browser.md`) can lie or stand beside it, or the full-left preview (a file view with editing, or a change diff), and a full-height explorer in the right column. Persistent header icon actions MUST be icon-only buttons with tooltips and accessible labels: Open workspace (`+`), Explorer toggle, and the optional Sessions action when shown, joined on Windows and Linux by the three caption buttons of `Windows and Linux Window Controls`, which are icon-only with tooltips and accessible names as well; Made MUST NOT show a `Servidores SSH` header action, because SSH host management lives in the Open workspace screen under SSH-01. The Open workspace action MUST live in the workspace tab strip after the last visible tab and after the overflow trigger when that shows, use an app-drawn `+` glyph, reserve its width in the tab-fitting budget, and remain reachable with the overflow trigger when tabs overflow. The app-drawn `+` MUST retain its tab-strip placement, MUST use the tooltip and accessible name `Open workspace`, and activating it MUST open the Open workspace screen directly with no menu, whether or not any integrated TUI is detected or any SSH server is saved; local and remote choices are offered by that screen (`Open Workspace Screen`). Existing confirmation semantics remain unchanged for local launches. The remaining right icon group MUST order Sessions (when shown), Explorer left-to-right, keeping Explorer rightmost among the header icon actions; on Windows and Linux the three caption buttons follow it after a 12px (8px compact) gap. The top header MUST NOT show text labels for those icon actions; the Made identity and workspace-tab labels remain text, and workspace tabs MUST retain a close affordance. The header controls MUST float directly over the window clear/native backdrop and, except the Windows and Linux caption buttons of `Windows and Linux Window Controls`, which span the whole band height, MUST share one vertical center and square hit targets, with vertically centered glyphs and the last icon’s glyph centered in its target. Workspace tabs MUST start at the window gutter/card left edge, except on macOS outside native fullscreen, where they start after the traffic-light clearance of `macOS Traffic Lights`. The header control row MUST span the window gutter to `width - gutter` with no extra horizontal padding (the Windows and Linux caption buttons excepted), so on macOS the last right-side icon’s 26/24 target, selected/hover fill, and focus ring end at the explorer/terminal card right edge with no gutter overhang; on Windows and Linux that icon ends 12px (8px compact) before Minimize and the caption buttons end the row flush to the window's top-right corner. The 14px glyph MUST remain centered inside its target with normal optical padding on both sides, so its visible edge is inset from the card border. The wordmark MUST sit to the right of the tab strip immediately before the right icon group. The tab-fitting budget MUST reserve a 24px wide / 18px compact gap from the tab strip's right boundary to the wordmark; with few tabs the visible flexible space between the last visible control and the wordmark is larger because the boundary is reserved, not measured from the last control. The wordmark-to-first-right-icon gap MUST be exactly 24px wide / 18px compact. The whole right cluster (including the caption buttons on Windows and Linux) MUST be reserved so tabs, `+`, and overflow never overlap it, and the wordmark MUST NOT paint a tab fill, hover fill, or selection treatment. The MADE wordmark MUST be the persistent About trigger. While a workspace is active, activating the wordmark by pointer or keyboard MUST open and close the About card; when no workspace is active, activation MUST NOT open or toggle the About card. The wordmark MUST keep its two-tone MADE brand identity, MUST show a pointer cursor over its target, MUST expose the tooltip and accessibility name `About`, or `About, update ready` while the update indicator is shown, MUST provide a target of at least 24×24, MUST show a visible keyboard focus ring, and MUST activate on Enter or Space. While an installed build has a verified update ready to install (REL-07), the wordmark MUST show one discreet app-drawn accent dot as its update indicator; the indicator MUST NOT add a text label, banner, pill, tab fill, hover fill or selection treatment, MUST NOT change the wordmark target, the documented gaps or the reserved right-cluster width, and MUST be absent in every other state. The indicator appears only on the header wordmark while a workspace is active; the picker wordmark (the brand-only MADE wordmark on the folder picker shown when no workspace is active) never shows it, and a ready update is indicated again once a workspace becomes active. The top workspace strip and workspace tabs MUST both be 26/24 high while session-map metrics remain unchanged. Header icon actions, optional session tabs, explorer rows and picker rows share one interaction system: hover uses a `BG_HOVER` filled rounded rect with radius 6 and no border; selection uses a `BG_SELECTED` filled rounded rect with no border or accent bar; inactive icons use reduced opacity that returns to full on hover or selection; the member icons of a group tab are the exception: their hover paints a rounded fill clear of every tab fill and never changes the icon's color or opacity (`Workspace Tab Groups`). The wordmark trigger is the deliberate exception: it paints no hover or selection fill and conveys focus with its focus ring. Workspace tabs use the dedicated selected/hover/idle-fill treatment and the OpenCode icon and session status dots defined by the Brand and Workspace Tabs requirement. Expanded explorer folders MUST be marked by a small app-drawn disclosure triangle and a brighter label only, with no border, accent side bar or extra expansion fill. Explorer rows MUST use 24px height, a 4px horizontal inset, 6px radius, a 16px icon slot inset 4px within the painted row fill (slot starts 8px from the row's left edge) and text starting 28px from the row's left edge, with depth adding 14px; files keep a quiet app-drawn bullet. Text and disclosure/bullet markers MUST be vertically centered on one optical center in the row. Selection and focus in the tree MUST be conveyed by the inset `BG_SELECTED` fill and `TEXT_PRIMARY` label only, with no focus outline around the row or the tree container. When the tree container receives keyboard focus with no row selected, the first visible row MUST become selected with that same fill and primary text, without opening a preview or changing pointer row activation. Every scroll area (explorer tree, picker list, preview, About) and the terminal scrollback bar MUST use hover-only floating overlay bars: no track or thumb at rest, a thumb-only fade over about 120–160 ms when the area is hovered, expansion on bar hover/drag with a faint track only then, fade-out on leave, zero allocated width and no layout shift, and no always-on track. Routine integration, shell-running, watcher, version, branch, revision and performance statuses MUST NOT consume persistent banners, pills, path/status rows or empty session strips; the strip of `Git sync strip`, shown only in the git view, is an action row and not such a status row, including while it shows `Up to date`; technical details belong in the About card's on-demand diagnostics detail. Update checking, downloading and check failures are routine statuses under this rule; the only persistent update cue is the wordmark update indicator, and update detail belongs in the About Updates section. Real shell/input, file/root and explicitly requested action errors MUST remain contextual and non-blocking. The explorer MUST occupy the full right content column with no preview below it, MUST be hideable/restorable through the header Explorer toggle, and MUST have a resizable width constrained to leave a usable left pane. Explorer width MUST be adjusted only by pointer-dragging its divider; the explorer header MUST NOT contain Wider, Narrower, Reload or Hide text actions and MUST NOT offer a routine manual refresh control. The left surface and the explorer card MUST be separated by a 4px pane gap in both layouts. At rest the divider MUST NOT paint a persistent line or grip; hover or drag MAY fade in only a small filled, fully rounded 2×32 capsule centered in that gap, using muted `BORDER_CONTROL` (and `ACCENT` at restrained opacity while dragging), with no full-height line and no boxed grip, while retaining a comfortable pointer hit area, with a fade-out on leave. Hiding it MUST give the left surface the reclaimed width without killing the shell, resetting the root or losing tree/preview state; restoring MUST reconcile changes that occurred while hidden. Width and visibility need only be retained for that live workspace, not across app restart. Keyboard reachability, accessible names, visible focus, target sizing and the pointer-only divider exception are owned by the Keyboard Focus and Accessibility requirement; the wordmark trigger behavior is owned here; essential controls MUST NOT clip or introduce noisy default technical chrome.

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

### Requirement: Open Workspace Session Resume

<!-- specs/made-ui-ux.md -->
Activating a session row, with one click or with Enter, MUST open that session: a new tab on the same host whose child is the program the session came from, started directly with no shell first, resuming exactly that session by its identifier, or, on Local with the chat as remembered choice (CV-02 of `specs/chat-view.md`), a new tab in chat mode on exactly that session, with the session's own folder as launch folder and explorer root. The folder, worktree and host selections of the folder side MUST NOT affect it. No further selection surface MUST be shown, the current tab MUST keep running, and the screen MUST close when the launch starts, as for a launch button. Only one session MUST be opened by one activation, including a double click.

The rules of this requirement about the session, its folder and tabs that already have it apply to both modes; those about arguments and the program's interface apply to terminal mode. A resume launch MUST be the program's direct launch in everything but its arguments: the same resolved executable, environment contribution, plugin loading, session follow, tab presentation and exit behavior, on Local and on SSH. Its arguments MUST be only the program's documented resume option and the session identifier, with the additions that AIA-07 permits after a switch from the chat, each passed as a separate argument and never through a shell. A direct launch argument that opens another view, such as Grok Build's `dashboard`, MUST NOT be added. An identifier that is not 1 to 128 ASCII letters, digits, `-` or `_`, or that starts with `-`, MUST make the session unlisted. Launch buttons, tab-menu launches and programs typed in a shell MUST NOT be affected by this requirement.

When a tab of the same host is known to have that session open, Made MUST select that tab and close the screen instead of starting the session a second time. A tab is known to have it when its live program last reported that session, or when the tab was opened for that session and its program is still running and has not reported another one. When Made cannot know, it MUST start the session and leave any conflict to the program's own message in the terminal.

The folder MUST be checked on its host before the program starts. A session whose folder no longer exists MUST open like any other, since its program finds it by its identifier: the program starts in the home folder of that host's user, the session's folder stays the explorer root, and Made MUST NOT start it in any other folder, on another host or as a new session. This MUST hold also when the folder disappeared after the list was read, as found by the check before the launch. Its row MUST be shown at full strength, with `Folder not found` after a warning glyph in place of its branch, and that second line in `WARNING` instead of `TEXT_TERTIARY`, so that it does not rely on color alone; the folder starts where it does in every other row. A session whose folder exists but is not readable MUST be shown with reduced opacity, with `Folder is not readable` in place of its branch, and MUST NOT be activatable; it stays selectable by keyboard so its reason can be read. When the folder became unreadable after the list was read, or the program is no longer found, activating the row MUST keep the screen open with the reason in the notice line and start nothing. Made MUST NOT switch branches, create folders or worktrees or otherwise prepare the folder for a resume.

The rest of this paragraph applies to a tab whose session's folder was missing when its program was started or restarted; a folder removed while the program runs is handled as in any other tab. While that folder does not exist, the explorer MUST say `This folder no longer exists` with its path and offer Retry, and MUST NOT show another folder's content in its place. That the program runs in the home folder where it was started is not a navigation and MUST NOT move the explorer, whatever the follow rules of that program say; an OpenCode session that itself belongs to the home folder is one and MUST be followed. Once the program reports another folder the explorer MUST follow it as in any tab, from then on also into the home folder. When the session's folder exists again, Retry MUST show it. On Local the program's next report of it MUST show it too; on an SSH host a report MUST do so when it differs from that program's last one, or comes with a Grok Build prompt, and an OpenCode session needs Retry. When the program ends and a shell takes its place, the shell MUST start in a folder that exists, the home folder when the tab never left the missing one, and the explorer MUST follow it there.

Made MUST NOT resume a session on its own: not at startup, not on reconnect and not when a tab's program ends. When the user chooses the existing restart action of an ended tab that was opened for a session, it MUST start that same session again in the same folder, or in the home folder as above while that one does not exist, and MUST start nothing when it is not readable. A tab of an SSH host has no such restart.

#### Scenario: Resuming each program's session

- Given Local with one listed session of each of the five programs, all in `/work/api`, while the folder side has `/work/web` selected
- When the user activates each row
- Then each opens a new tab whose child is that program's absolute path with only its resume option and that session's identifier, in `/work/api` as launch folder and explorer root, with the environment of that program's launch button, no shell first, and Grok Build without `dashboard`; and the launch buttons still start the programs with their previous arguments

#### Scenario: An open session is selected, not duplicated

- Given a tab opened from the list for session A, a tab whose Claude Code reported session B, and a tab opened for session C whose program has since reported session D
- When the user activates A, B, C and D in turn
- Then A, B and D select their existing tab and start nothing, and C starts in a new tab

#### Scenario: Missing folder

- Given a session of each of the five programs whose folder was deleted before the list was read, and one whose folder is deleted after, on Local and on an SSH host
- When the user clicks each row
- Then the rows of the first are at full strength with a warning glyph beside `Folder not found`, each click opens one tab whose program resumes that session from the home folder, the explorer says that the session's folder no longer exists, and no folder is created

#### Scenario: Navigation from a missing folder

- Given a tab opened for a session whose folder no longer exists, whose program reports the home folder it was started in
- When the program then goes to another folder, and afterwards to the home folder
- Then the explorer keeps saying that the session's folder no longer exists until the program is in the other folder, and then shows that folder and afterwards the home folder

#### Scenario: Unreadable folder

- Given a session whose folder exists and cannot be read
- When the user clicks its row
- Then the row is dimmed with `Folder is not readable`, nothing starts and the screen stays open

#### Scenario: The program of a missing folder ends

- Given a tab opened for a session whose folder no longer exists, on Local and on an SSH host
- When its program exits cleanly, and another such Local tab, whose program ended otherwise, is restarted after its folder was created again
- Then in the first a shell starts in the home folder and the explorer shows that folder, and in the second the session starts in its own folder

#### Scenario: Hostile identifiers

- Given stores holding sessions whose identifiers are `--dangerously-skip-permissions`, `a;rm -rf ~`, `../../x`, an empty string and 200 characters long
- When the list is read
- Then none of them is listed and no process is started with them

#### Scenario: A double click opens one tab

- Given a listed session
- When the user double-clicks its row
- Then exactly one tab opens

### Requirement: Session list reading boundary

<!-- specs/made-ui-ux.md -->
To build the list of `Open Workspace Recent Sessions`, and for no other purpose than the reading named at the end of this requirement, Made MAY read the session stores that the integrated programs keep on the selected host for the current user, in each program's default location or in the one its documented environment variable names in the environment that Made's direct launch of that program on that host receives, so that the list, the launch buttons and a resume always use the same store. A store that only a shell startup file relocates, and that a direct launch therefore does not use, is not listed. Made MUST take from them only: the session identifier, title or label as that requirement defines it, folder, recorded branch, creation and last-activity times, and the markers that tell a subagent, archived, deleted or headless session. When a store keeps those fields in the same file as the conversation, Made MAY read bounded parts of that file to find them, and MUST discard everything else at once: no other prompt, answer, tool data, attachment or credential MUST be kept, shown, logged, copied, relayed or derived into any state. Listed data MUST be used for no status, tab title, ownership or explorer-root decision.

Reading MUST be read-only and MUST NOT start any of the programs; only a deletion the user confirmed under `Open Workspace Session Deletion` changes a store. For the list, Made MUST NOT create, change, lock against its owner or delete a file of a store, except that reading a database another process is writing MAY use that database's own shared-memory coordination file when it already exists. A store that cannot be read under that rule, or whose format is not recognized, is a failed read of that program and MUST NOT be guessed at. Links MUST NOT lead a read outside the program's own data directory.

List data MUST live in memory only, for as long as the screen is open, and MUST NOT be written to disk, diagnostics, copied reports or logs; a log line MAY name the program, a fixed failure reason, the number of sessions and the duration. It MUST NOT leave the device, except that an SSH server's list travels to the client over that server's authenticated SSH transport.

Reading MUST happen off the UI thread and only on the occasions `Open Workspace Recent Sessions` names. Each program MUST have its own time limit of 5 seconds, and work and memory MUST be bounded whatever the number and size of stored sessions; exceeding a bound MUST skip that session or fail that program, never the screen. Without the screen Made MUST do none of this work. The chat reads the content of its own conversation under CV-14 of `specs/chat-view.md`, apart from this list. Two exceptions serve the Agent Browser. They belong to `specs/agent-browser.md`. The first is for a local OpenCode or Grok conversation that runs a browser command or is on screen: to find the conversation that started a subagent, Made MAY read the identifier, the subagent marker and the parent identifier of that one session from the local store, in Grok's also the names of its session folders, with the same limits, and MUST keep only the resulting pair in memory. The second is for a local Codex conversation that runs a browser command and that no open tab is known to show: to find the tab where its message was sent, Made MAY read, from Codex's local session database, whether the user began that conversation in Made and when its latest turn began, and whether another conversation began one at that time, with the same limits, and MUST keep nothing of it but which tab shows the conversation.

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

### Requirement: Responsive and Motion

<!-- specs/made-ui-ux.md -->
Made MUST keep the UI usable at 1280×800 and 720×480 with the documented gutters, compact spacing, explorer defaults, truncation, and labeled overflow behavior; no essential control may vanish through clipping. At 1100+ width the explorer SHOULD default to 360px. At 900–1099 width it SHOULD default to 35% of the usable content width, clamped to 288–360px. Below 900 width the compact header height, radii, and 288px explorer default apply; the 4px window gutter is the same in both layouts. Hiding or showing the explorer SHOULD animate its panel width over about 150 ms with quadratic ease-out while content is clipped rather than reflowed, MUST reverse cleanly, and MUST stop tree/splitter input once closed. Motion is limited to spinners, the terminal cursor blink (~530 ms on/off only while focused and reported as blinking), the explorer width transition, hover-triggered scrollbar fades over about 120–160 ms, the explorer splitter fade over about 140 ms, the workspace-tab close/session-dot crossfade over about 0.15 s with quadratic ease-out, the About diagnostics fade/height reveal over about 220 ms, the motions of the chat (`specs/chat-view.md`), which are opening and closing an item, following the end, and the transition between chat and terminal, each of at most about 200 ms and reversible, and standard control animation; no essential information may exist only in motion, tab widths MUST NOT animate, splitter fades MUST NOT change layout or allocated width, scrollbar fades MUST NOT allocate width or shift layout, and no scroll track or thumb may remain always visible.

#### Scenario: Responsive breakpoints preserve panes and controls

- Given a window at 1280×800, 900–1099, or 720×480
- When the UI lays out
- Then the left surface and explorer keep usable widths, compact controls use the documented heights/gutters, labels truncate with tooltips, optional controls move to labeled overflow instead of clipping, and preview/return remains usable

#### Scenario: Explorer hide-show animation

- Given the explorer is visible or hidden and the user toggles it
- When the width transition runs, is interrupted, or is reversed
- Then an intermediate width frame exists, tree content is clipped rather than reflowed, the animation settles at the stored width, and the closed state stops tree/splitter input

#### Scenario: Hover-triggered scrollbar fades preserve layout

- Given an overflowing scroll area
- When the hover-triggered scrollbar fade runs, is interrupted, or is unavailable
- Then the scrollbar stays hidden at rest, the rest/hover/selected states remain readable without motion, the bar allocates no width, and no content reflows or shifts

#### Scenario: Motion does not carry essential information

- Given spinners, the explorer transition, hover-triggered scrollbar fades, the splitter fade, the workspace-tab close/session-dot crossfade, the terminal cursor blink, and standard control animation
- When motion is unavailable or reduced
- Then no essential status, selection, action, or error is communicated only through animation

### Requirement: Control and status (AD-02)

<!-- specs/agent-desktop.md -->
A local tab whose terminal runs an agent directly MUST show the control over the terminal, beside the globe button of AB-07 and in the same style, without covering it or the scrollbar. A shell tab MUST show it while an agent's conversation is known in it. Remote tabs MUST NOT show it. It is visible where the terminal is, and in chat mode (`specs/chat-view.md`) in the same place over the chat, where it, its card and the use of the tool MUST work as over the terminal: while the card is open, the message field and the agent MUST NOT get the keys. A switch between terminal and chat before the first message begins another conversation, whose switch of the tool is off. It MUST show these states, each by its look and by its tooltip and accessible name:

| State | Look | Tooltip |
|---|---|---|
| Off | dimmed | `Agent Desktop (off)` |
| On | a steady dot | `Agent Desktop (on)` |
| In use | a pulsing dot | `Agent Desktop (in use by the agent)`, followed by the application when known |
| Needs attention: on, but AD-04 or AD-05 prevents its use | a warning mark | `Agent Desktop (needs permission)` or `Agent Desktop (not available)` |

Clicking MUST turn the switch on or off, except that turning it on without the permission, and clicking in the state needs attention, open the card of AD-04 or AD-05. In use MUST begin with a command that Made allowed and last as long after it as AB-07 defines for the browser. The application is the one that the conversation's last command named; it MUST NOT be guessed. The status covers only commands that go through Made. The dot MUST follow the rules for motion and for drawing cost that hold for the globe.

#### Scenario: Status of the right conversation
- Given two visible agent tabs in a group, both with the switch on
- When the agent of one reads TextEdit
- Then only its control pulses, and its tooltip names the application

#### Scenario: Use ends
- Given an agent whose answer ended with a desktop command
- When 8 seconds pass
- Then the control shows on

#### Scenario: Remote tab
- Given an SSH tab with an agent
- When it is shown
- Then it has no control

#### Scenario: Beside the browser
- Given an agent tab with a running browser
- When both controls show a status
- Then each shows its own, and neither covers the other

#### Scenario: In the chat
- Given a tab in chat mode whose agent works, and a system without the permission
- When the user turns the control on and answers the card with Escape
- Then the control shows off, the agent goes on, and the message field has the keyboard

### Requirement: Browser panel (AB-07)

<!-- specs/agent-browser.md -->
A tab whose terminal runs an agent directly MUST show a globe button in the top right corner of the terminal, 6 pt from both edges, with a background only on hover and the tooltip `Agent Browser`, or `Agent Browser (running)` while one runs, which a dot shows too. While the agent uses the browser, until 8 seconds after its last command, or 60 while the answer in which it gave that command is known to go on, the globe MUST turn slowly and its dot pulse, with the tooltip `Agent Browser (in use by the agent)`, and the panel's toolbar MUST show a pulsing dot with `In use by the agent`, or the dot alone, inside the address field, where the toolbar is narrow, so that the user does not get in its way unknowingly. Neither MUST stop the user from using the page. A shell tab MUST show it only while its agent's conversation has a running browser or while the download question, a download or a failure waits for the user. The button MUST open the panel over the whole terminal area. In a tab in chat mode (`specs/chat-view.md`) the chat takes the place of the terminal in all of this, in the views and their tooltips too, and the switch of CV-03 stands left of the globe. The panel belongs to the terminal surface: a file or diff opened over it covers it as it covers the terminal, and returning shows the panel again as it was. The panel MUST offer: three views, which are the terminal alone, the terminal beside the browser and the browser alone, none of which closes the browser, as the tooltip of the first says; closing the browser, by a control apart from the views that turns red on hover and says that it ends the pages and sign-ins; back, forward and reload; an address field; opening the address in the user's own browser; and the page tabs. While the user comments on a page (AB-13), the controls of that mode take the place of the page tabs, the navigation and the address. While the terminal is covered it MUST keep running, and hidden input MUST NOT reach it. Page tabs MUST show the page's title and icon as Chrome reports them, a neutral active state, and a close control that turns red on hover, and MUST let the user open, select and close pages. The panel MUST have distinct states for: nothing open, waiting for the download answer, downloading, opening, page shown, and failed.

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

### Requirement: Feedback in the message field (AB-14)

<!-- specs/agent-browser.md -->
In a tab in chat mode (`specs/chat-view.md`), `Add to message` MUST put the same image, attached, and the same text into the message field of the chat at its cursor, with everything below that does not concern a terminal's paste holding too, except that CV-05 decides whether the image is kept in memory or saved. In every other tab, `Add to message` MUST put the feedback into the terminal of that tab as a paste: first one image of the whole frozen page with the outlines and numbers, then a text. The image MUST reach the agent as an image pasted by the user does, attached and not as a path to read about, for each agent that turns a pasted image path into an attachment; all five integrated agents MUST do so in their versions tested for the release. Made MUST NOT read or change the system clipboard for it, MUST NOT press Enter or otherwise send the message, and MUST NOT paste a line break into a program that did not enable bracketed paste. What the user had typed in the message field MUST stay.

The text MUST name the address of the frozen page and list, by number, each mark with its comment. For an element with a label, which is its accessible name or its text, it MUST give that label and its kind, unless the kind is a plain box, which tells nothing. An element without a label, and an area, are listed with their number and comment alone, and a mark that has neither label nor comment refers to the image. It MUST NOT hold HTML or a selector. An address MUST be given without user name and password and cut to 2000 characters; of a `data:` address only the part before its content is given. Control, line-break and direction characters MUST be removed from everything in the text, comments included. What is taken from the page MUST be treated as untrusted: a label is cut to 80 characters and stands inside quotes that it cannot close.

After adding, the mode MUST end, the page MUST be live again, and the keyboard MUST go to the terminal; when the panel covered the terminal, it MUST move to the split so that the user sees the message. When the image cannot be saved or the terminal does not take the paste, nothing MUST be pasted, the reason MUST be shown and the marks MUST be kept. `Add to message` MUST be disabled without marks, when the program of a direct tab has ended, and in a shell tab while its agent shows no conversation. The paste MUST NOT count as an Enter of the user, for example where AB-11 looks for the tab that sent a message.

The image MUST be saved as `Clipboard image paste` of `specs/opencode-session-follow.md` requires for a pasted path: in Made's private temporary folder, readable only by the user, outside the workspace, and removed by the same rules. Addresses, labels, comments and images MUST NOT be written to logs or diagnostics. The privacy policy MUST state that this image is saved, where, and that the agent receives it when the user sends the message.

#### Scenario: Feedback in each agent
- Given each of the five agents with the text `Please fix:` already typed, and two marks with comments
- When the user activates `Add to message`
- Then the message holds the typed text, one attached image and both numbered comments, nothing was sent, and the system clipboard is unchanged

#### Scenario: Whole terminal covered
- Given the panel over the whole terminal area
- When the user adds the feedback
- Then the panel stands beside the terminal, the message is visible, and typing continues it

#### Scenario: Hostile label
- Given a button whose label holds a line break, an escape sequence, a closing quote and 500 more characters
- When the user marks it and adds the feedback
- Then the text has one line for that mark, with at most 80 characters of the label inside its quotes, and nothing was sent

#### Scenario: Image cannot be saved
- Given a temporary folder that cannot be written
- When the user adds the feedback
- Then nothing is pasted, the panel says why, and the marks are still there

#### Scenario: Agent ended
- Given two marks in a direct agent tab whose program ended
- When the user looks at the panel
- Then `Add to message` is disabled, and the marks are still there

#### Scenario: First message in another tab
- Given a new Codex conversation that sends its first message in tab B
- When the user adds feedback in tab A within the same second
- Then tab B still gets the browser of its conversation

#### Scenario: Nothing in the logs
- Given feedback added for `http://localhost:3000/secret?token=abc`
- When diagnostics are copied and the log is read
- Then neither holds the address, a label, a comment or the image's content

### Requirement: RE-01 An idle window runs no frames

<!-- specs/resource-efficiency.md -->
Once Made has been idle for one second, it MUST NOT run frames, except: (a) one frame per cursor blink phase while the window has OS focus and the focused pane reports a blinking cursor style, or the message field of a chat has the keyboard; (b) one frame at the deadline of a timer whose expiry changes what is shown. Periodic internal checks (shell root revalidation, Claude Code liveness and spool reads, git status debounce, SSH reconnect backoff, update checks, TUI detection) MUST NOT run frames unless their result changes application state. This MUST hold for local tabs, SSH tabs, tabs with OpenCode, Claude Code or Grok connected but idle, tabs in chat mode whose agent does not work, hidden tabs, and the Open workspace screen. On the reference machine, an idle Made with one local and one SSH tab SHOULD average below 0.5% CPU over 60 seconds with the window unfocused, and below 2% with the window focused and a blinking cursor.

#### Scenario: Idle local tab, window unfocused
- Given one local shell tab at a prompt and the window without OS focus
- When ten seconds pass idle after the first second
- Then Made runs no frames

#### Scenario: Idle local tab, window focused with blinking cursor
- Given one local shell tab whose terminal reports a blinking cursor style and the window with OS focus
- When ten seconds pass idle after the first second
- Then Made runs at most one frame per blink phase (at most 20 frames) and each frame lands on a phase boundary

#### Scenario: Idle SSH tab visible
- Given an attached SSH tab at a remote prompt, visible, window unfocused
- When ten seconds pass idle after the first second, with protocol heartbeats exchanged
- Then Made runs no frames

#### Scenario: Connected integrations idle
- Given a local tab with OpenCode connected and a tab with a live Claude Code session, both waiting for input, and a Grok session open in a third tab
- When ten seconds pass idle after the first second
- Then Made runs no frames, and the Claude Code liveness and spool checks keep running without frames

#### Scenario: Open workspace screen idle
- Given no workspace open and the Open workspace screen showing its lists after git state loaded
- When ten seconds pass idle
- Then Made runs no frames

#### Scenario: Timer with visible effect
- Given a notice shown with an 8-second lifetime and nothing else happening
- When the notice expires
- Then exactly one frame runs at its deadline and removes it, and no frame runs before it

### Requirement: Open Workspace Recent Sessions

<!-- specs/made-ui-ux.md -->
The Open workspace screen MUST offer, beside its folder side, a sessions side: one list that merges the recent resumable sessions of every integrated agent program detected on the selected host, newest first by the time of last activity. The list MUST belong to the selected host alone: Local lists this computer's sessions and an SSH host lists that server's, with the same rows, order, states and actions, and sessions of one host MUST NOT be shown under another. Subagent and child sessions, sessions the program marks archived or deleted, and sessions of non-interactive (headless) runs MUST NOT be listed. A conversation that the user began in Made's chat (`specs/chat-view.md`) is interactive and MUST be listed like one begun in the program's own interface, although some programs record it as a run without an interface. The list MUST hold at most the 200 most recent sessions of the host; when more exist, a quiet last line MUST say `Showing the 200 most recent sessions`. A session can be deleted as `Open Workspace Session Deletion` defines; Made MUST NOT offer to archive, rename or otherwise change one.

The sessions side MUST NOT be shown while the detection of programs on the selected host has finished and found none: the folder side then takes the whole area in both layouts, with no dividing line and no switch, and no session store is read. Until that detection finishes, and for an SSH host that is not connected, the side stays, so the screen changes at most once, when the answer is known.

In the wide layout (900px and wider) the area below the host bar and the notice line MUST be divided into two equal halves by one `BORDER_HEADER` line: the folder side (toolbar, folder tree, worktree area and launch bar) at the left and the sessions side at the right, each filling the height of that area. In the compact layout the two sides MUST share the area, one shown at a time, chosen by a two-segment switch labeled `Folder` and `Recent sessions`, 24px high and centered in the card's brand row so that it takes no height from the sides, with `Folder` selected when the screen opens; when the row is too narrow the `Open workspace` title MUST give way to the switch; switching MUST NOT lose the folder, worktree, address, filter or list position of either side. The chosen segment MUST be kept while the screen stays open, including across host changes and resizes between layouts.

The sessions side MUST have a header the height of the folder toolbar with the title `Recent sessions`, a filter field with the placeholder `Filter sessions`, and an icon-only `Refresh sessions` action. Each session MUST be one row, 44px high (40px compact), with the inset, radius-6 `BG_HOVER` hover and `BG_SELECTED` selected fills of the folder rows and no border, separator, badge or pill, holding: the 16px mark of the program it came from in a leading slot, centered on the row; the session title on the first line at 13px in `TEXT_SECONDARY` (`TEXT_PRIMARY` when hovered or selected), end-ellipsized; the age right-aligned on the first line in `TEXT_TERTIARY`; and on the second line, at 10.5px in `TEXT_TERTIARY`, the session's folder in monospace, middle-ellipsized, with the home folder of that host shortened to `~`, followed by the branch when one is recorded. The folder MUST shorten before the branch, a branch MUST take at most 40% of the line, and the title, age, folder and branch MUST NOT overlap. The age MUST read `now` under one minute, then `<n>m`, `<n>h` under 24 hours, `<n>d` under 7 days, and otherwise the local month and day, with the year when it is not the current one. The row's tooltip and accessible name MUST give the program name, full title, full folder path, branch and the full local date and time, so neither the program nor any shortened text relies on the image or on color. The branch is the one the program recorded for the session; Made MUST NOT read git for it, and MUST show no placeholder when none is recorded. Ages MUST be computed when a frame is painted and MUST NOT schedule frames of their own.

The title MUST be the name the user gave the session, else the title the program generated, else the short label the program itself would show for it, which can be the start of the first prompt, with that label cut to at most 120 characters, else `Untitled session`. Any title longer than 1,000 characters MUST be cut there, and that is the full title of this requirement. Titles, folders and branches MUST be treated as untrusted text and sanitized as session titles are elsewhere in Made before they are shown.

The filter MUST match, without regard to case, every typed word against the title, folder, branch and program name of the loaded sessions, and MUST update as the user types. Escape in a filter with text MUST clear the text, and in an empty filter MUST leave the field; both keep the screen open.

The states of the list MUST be: `Loading sessions…` while a first read runs; the rows; `No recent sessions` when every read succeeded and found none; `Looking for agents…` while the detection of programs on that host has not finished; `No sessions match “<filter>”`; and, for an SSH host that is not connected, `Connect to this host to see its sessions`, or `Connecting…` while it is connecting; `Sessions need Made's helper on this host` when it is connected but the helper is absent because its staging consent is pending or was refused or its staging failed; and `Update Made's helper on this host to see its sessions` when the helper lacks the session list. The last two MUST leave the consent, failure and update actions where SSH-06 and `Open Workspace Screen` put them. When the sessions of one or more programs cannot be read, the sessions of the others MUST be shown and one quiet line at the bottom of the side MUST name the programs that failed, for example `Could not read sessions from Codex`, with a warning glyph and the reason in its tooltip; when all of them fail that line stands in place of the list. A failed session read MUST be reported only there and MUST NOT use the notice line, block browsing or launching, or be shown as an empty list.

The list MUST be read when the screen opens, when another host is selected, when an SSH host becomes connected or its helper becomes available, when the detection of programs on the host finishes, and when the user activates Refresh. Rows MUST appear together, once every program has answered or its read has reached its time limit, so that rows never move under the pointer; a refresh MUST keep the present rows, selection and scroll position by session until the new ones replace them. Results for a previous host, connection or screen MUST be discarded.

Keyboard: Tab MUST reach the sessions side after the launch bar and before Close, in the order filter, Refresh, list, and then the trash of the selected row that `Open Workspace Session Deletion` shows while the list has the keyboard; in the compact layout the segment switch comes before the host bar and only the shown side is in the Tab order. While the folder side is hidden, no key MUST act on it: tree keys do nothing there and Cmd/Ctrl+Enter launches nothing. The switch MUST be operated with Left/Right and Enter or Space. In the list Up/Down, Home/End and Page Up/Page Down MUST move the selection and keep it in view, and Enter MUST open the selected session; Down in the filter MUST move to the first row. The list follows the deliberate exception of folder rows: selection by fill and text color, with no outline. It MUST scroll with the floating overlay scrollbar of the screen.

#### Scenario: Conversation begun in the chat
- Given one conversation of each of the five agents begun in Made's chat, and one headless run outside Made of each agent whose store marks such runs
- When the list is read, also after a restart of Made
- Then the five conversations are listed and the headless runs are not

#### Scenario: One merged list, newest first

- Given Local with all five programs detected and sessions of each at known times, among them a subagent session, an archived session and a headless run
- When the user opens the screen at 1280×800
- Then the area below the host bar shows the folder side and the sessions side as equal halves, one list holds the sessions of all five programs newest first, each with its program's mark, title, age and, on a quieter second line, folder and recorded branch, and the subagent, archived and headless sessions are absent

#### Scenario: Row text degrades cleanly

- Given sessions with a 300-character title, a 200-character folder, a 100-character branch, no branch, no title, and a title with control and bidirectional characters, at 900×600, 1280×800 and 720×480
- When the rows are laid out
- Then titles end-ellipsize, folders middle-ellipsize before the branch shortens, nothing overlaps or clips, the row without a branch shows no placeholder, the untitled one shows the program's own label or `Untitled session`, the unsafe characters are removed, and each tooltip and accessible name gives the program, full title, folder, branch and date

#### Scenario: Ages read naturally

- Given sessions last active 20 seconds, 5 minutes, 23 hours, 3 days, 40 days and 14 months ago
- When the list is painted, and the window then stays idle for five minutes
- Then the ages read `now`, `5m`, `23h`, `3d`, a month and day, and a month, day and year, and the idle window runs no frame because of them

#### Scenario: Filter

- Given a loaded list with sessions of several programs, folders and branches
- When the user types `made codex`, then a text nothing matches, then presses Escape twice
- Then only sessions matching both words remain, then `No sessions match` names the text, then the filter is empty with all rows back, then the field is left, and the screen is still open

#### Scenario: Loading, empty and partial failure

- Given in turn a host whose detection is running, one whose first read is running, one with programs and no sessions, one where Codex's store has an unknown format, and one where every store fails
- When the sessions side is shown
- Then it shows `Looking for agents…`, `Loading sessions…`, `No recent sessions`, the other programs' rows with `Could not read sessions from Codex` at the bottom, and the failure line alone, while the folder side stays usable and the notice line stays empty in every case

#### Scenario: No agent on the host

- Given Local with no program detected and server A with claude detected, at 1280×800 and 720×480, with `Recent sessions` chosen on A in the compact layout
- When the user opens the screen, selects A, and selects Local again
- Then on Local the folder side fills the area below the host bar with no dividing line, switch, filter or session list, Tab goes from the launch bar to Close, and Cmd/Ctrl+Enter launches Terminal; and on A both layouts are as for any host, with the chosen segment kept

#### Scenario: Rows do not move under the pointer

- Given a program that answers at once and another that never answers
- When the screen opens, and later the user refreshes with a row selected
- Then the rows appear once, when the slow program's time limit passes, with that program named as failed; and the refresh keeps the rows, selection and scroll position until the new list replaces them

#### Scenario: Compact layout switches sides

- Given the screen at 720×480 with a selected folder, a worktree list and a filter typed in the sessions side
- When the user switches between `Folder` and `Recent sessions` by pointer and by keyboard, selects another host, and widens the window to 1280
- Then one side is shown at a time with the requirements of `Open Workspace Screen` for the folder side intact, neither side loses its state by switching, the switch takes no height from either side, Cmd/Ctrl+Enter launches nothing while `Recent sessions` is shown, the chosen segment survives the host change, and the wide layout shows both sides

#### Scenario: Keyboard only

- Given the screen at 1280×800 with sessions loaded
- When the user presses Tab from the host bar to the end, moves in the list with Down, End and Home, and presses Enter
- Then focus passes address bar, folder tree, worktree list, launch bar, filter, Refresh, session list, the selected row's trash and Close in that order, the selection stays in view, and Enter opens the selected session

### Requirement: Open Workspace Active Sessions

<!-- specs/made-ui-ux.md -->
When the sessions of the selected host can be listed and at least one is active, the list of the sessions side MUST start with a section `Active sessions`, followed by a section `Recent sessions`, each under a quiet heading that scrolls with its rows; the title in the side's header, beside the filter and Refresh, is then `Sessions`. With none active, the side MUST look as it does without this requirement. A session is active while a program runs it: open in a Made tab of that host, or reported by one of the sources of `Active session sources`. Subagent and child sessions MUST NOT be listed; a run without a screen that a source reports MUST be. A session MUST appear once: an active one is not among the recent ones, and it returns there when it ends, for which the stored list is read again.

A row MUST be a row of `Open Workspace Recent Sessions` (mark, title, folder, branch, fills, sizes, truncation, tooltip), except that its right end shows the session's status in place of the age: a dot with the colors and the pulse of a tab's status dot, and the word `Needs attention`, `Running` or `Idle`. A session known to be open whose status is not known MUST show the idle dot and the word `Open`. The status MUST be in the row's tooltip and accessible name. While the trash shows, it takes the place of the word and the dot stays. Text that the source does not give comes from the stored list; without a title there the row says `Untitled session`, and a session with no known folder is not listed.

Rows MUST be ordered by status (needs attention, running, idle, open) and then latest first, by last activity or else start. While the pointer is over the list, or a row asks for confirmation, no row MUST move, appear or go because of what the sources report; a changed status MUST still show at once, a session that ended meanwhile says `Ended` and then acts as a recent one, and the rest follows when the pointer leaves. The first answer after the screen opens, the host changes or the user activates Refresh, and the removal of a deleted session, apply at once. The scroll position and the selection MUST stay with their session. At most 100 active sessions are shown; further ones stay among the recent ones.

Activating a row MUST: select its tab when a Made tab of that host has the session, whether or not its folder can be used; otherwise open a new tab attached to the running session, when its program can attach to it without starting a second process on the conversation. When neither is possible the row MUST NOT open anything, MUST NOT resume the session, and its tooltip MUST say `Running outside Made; open it where it runs`. The new tab MUST be in chat mode when that is the remembered choice (CV-02 of `specs/chat-view.md`) and the chat's connection can join the running session, as with OpenCode's service and Codex's shared server, and otherwise in terminal mode. Attaching MUST NOT interrupt the session, and closing that tab MUST leave it running where the program keeps it running.

Both sections MUST be one list with one scroll area, one selection that the keys move across the headings, and one Tab stop. The filter MUST apply to both; a section with no matching row has no heading, and `No sessions match` shows only when neither has one. While the recent list is being read or is empty, its text stands under its heading and active rows show above it; the failure line keeps its place at the bottom of the side.

#### Scenario: Attaching with the chat as choice
- Given the chat as remembered choice, an OpenCode session running in its service and a Claude Code session running in its background host
- When each row is activated
- Then the first opens in chat mode and the second in terminal mode, both without a second process on the conversation

#### Scenario: What runs is shown first
- Given a host with a session needing the user, one running, one idle and older ones, some in Made tabs and some in a program's background service
- When the Open workspace screen opens
- Then `Active sessions` lists the three in that order with their dot and word, `Recent sessions` lists the others, and no session is in both

#### Scenario: Nothing active
- Given a host where no session is active
- When the screen opens, and when the last active session ends while it is open
- Then there is no `Active sessions` heading and the side is the recent list alone

#### Scenario: Opening an active session
- Given one session open in a tab, one in a background service its program can attach to, and one in another terminal
- When each row is activated
- Then the first selects its tab, the second opens a tab attached to it while it goes on running, and the third opens nothing and says where it runs

#### Scenario: Rows stay under the pointer
- Given the pointer over a row of either section
- When the status of another active row becomes needs attention, one more session becomes active and another ends
- Then the dot and word change at once, the ended one says `Ended`, and rows move, appear and go only after the pointer leaves the list

### Requirement: Declared launch policy (AIA-07)

<!-- specs/agent-integration-architecture.md -->
Each integration MUST declare its direct-launch arguments and its launch-environment contribution: the variables it sets, the local targets that receive them (the shell target, its own direct target, or neither), the arguments that resume one of its sessions by identifier, the reader of its session list, and the variables removed from targets that do not bind them. It also declares its chat connection (`specs/chat-view.md`), or none, and the documented options with which its program resumes a session in a given model, effort and permission mode. A resume launch replaces the direct-launch arguments with the resume arguments and changes nothing else, except that it is never retried in a fallback directory. The launch that follows a switch from the chat to the terminal (CV-03) is a resume launch that MAY add those declared options, with values that the program itself reported, each passed as a separate argument. The process of a chat connection receives the environment of the integration's direct launch, the `BROWSER` contribution below included, and only the arguments that its integration declares for the connection. The core MUST compose a tab's launch environment only from these declarations, for the first spawn and the fallback-directory retry alike. The result MUST equal today's for every target: a shell tab receives OpenCode's composed configuration and Made's Claude Code plugin entry and spool binding; a direct OpenCode tab receives the composed configuration and no Made Claude Code entry; a direct Grok tab runs `grok` with neither; a direct Claude Code tab receives the Claude Code entry and spool binding and no OpenCode configuration; a direct Antigravity tab declares empty `launch_args()` and `EnvPolicy::NONE` (no launch env variables injected or stripped); `MADE_CLAUDE_SPOOL` is removed from every local target that does not bind a spool; remote targets receive no host integration environment and start no host process. Local shell and direct Codex launches MUST receive a private Codex spool binding when available. Other local targets MUST strip inherited Codex spool bindings. Remote Codex and shell tabs obtain bindings from the companion.

Beside the integration declarations the core MUST add one launch contribution of its own, the `BROWSER` contribution, to every local shell, direct TUI and chat connection launch, including the fallback retry; it is not an integration's and is applied after every integration contribution, so it wins. When the packaged `made-open` helper sits beside the application executable and the pane's private URL endpoint exists, it MUST set `BROWSER` to the helper's absolute path, `MADE_URL_SOCKET` to the pane's endpoint and `MADE_URL_TOKEN` to a fresh token for that launch, and MUST preserve a pre-existing user `BROWSER` as `MADE_ORIGINAL_BROWSER` unless that value is itself a Made helper; otherwise it MUST leave a user's `BROWSER` unchanged, remove `MADE_URL_SOCKET` and `MADE_URL_TOKEN`, and replace an inherited `BROWSER` that is itself a Made helper (a Made started from a Made pane) with `MADE_ORIGINAL_BROWSER`, or remove it when there is none, since it could only fail. Remote targets MUST NOT receive it: their `BROWSER` is set on the server by SSH-08 of `specs/ssh-remote-workspaces.md`.

#### Scenario: Launch environment matrix
- Given the shell, direct OpenCode, direct Grok, direct Claude Code and remote targets, with and without a shipped Claude Code plugin and a spool
- When each target's launch is prepared, including the fallback retry
- Then program, arguments, variables set and variables removed equal the values recorded before the change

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
