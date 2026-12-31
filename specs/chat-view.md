# Chat View Specification

## Purpose

The conversation of an agent tab as a chat, in place of the agent's own terminal interface and at the user's choice. Made adds a view of the agents that the user installed and no agent of its own. "Agent" is one of Antigravity, Claude Code, Codex, Grok Build and OpenCode; "agent tab" is a tab that Made opened with an agent as its program, on this computer or on a server; "terminal mode" shows the agent's own interface in the terminal; "chat mode" shows the conversation natively; "working" means that an answer is being produced or the agent waits for the user inside one.

## Requirements

### Requirement: Two modes, one at a time (CV-01)

Every agent tab MUST be in terminal mode or in chat mode. In chat mode the agent's own interface MUST NOT run in that tab, and in terminal mode no connection of the chat MUST run; background services that an agent shares between its own windows are the agent's and may stay. The one exception is an interface that still works when the user switches to the chat (CV-03): it MAY finish unseen while the chat only reads its conversation. Both modes MUST show the same conversation of the same agent, with the user's own installation, sign-in, configuration, instructions, skills and permission rules; where an agent leaves out part of these without its interface, as Claude Code does with the allow rules of a project that it has not been told to trust itself, the chat MUST say so once per conversation instead of making up for it. Requirements elsewhere that say that opening an agent starts its interface describe terminal mode. Shell tabs, local or on a server, MUST have no chat mode and no switch, and an agent typed in a shell tab is unaffected.

Chat mode MUST NOT add a model, an account, a sign-in or a provider of Made's own, and MUST NOT send a conversation anywhere but to the agent.

#### Scenario: Only one interface runs
- Given an agent tab in chat mode with an idle conversation that was idle at the last switch, for each of the five agents
- When the processes that belong to the tab are listed
- Then none of them is the agent's own interface, and after switching to terminal mode none of them is a connection of the chat

#### Scenario: Same conversation in both modes
- Given a conversation begun in chat mode, for each of the five agents
- When the user switches to terminal mode, sends a message there and switches back
- Then the chat shows the messages of both modes in order, and the agent answers from all of them

#### Scenario: Shell tabs
- Given an SSH shell tab and a local shell tab where an agent was typed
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

The switch MUST show the same conversation in the other mode at once and MUST NOT ask anything, whether or not the agent works, except whether to trust a folder that the user never trusted (CV-11). Work under way MUST go on through the switch, in the first of these ways that the agent allows:

1. An agent that works in a service of its own is not stopped, and the other mode shows the same work.
2. An interface whose conversation Made can read while it is written, which is so for Claude Code, stays at work unseen. The chat shows its progress, keeps the user's messages until it has finished, and then takes the conversation over. Until then switching back MUST show that same interface, `Stop` MUST reach it, and when it waits for the user the tab MUST show that and the chat MUST say so with a control that shows it. Background work of that interface keeps it alive until the user sends the next message; the agent is then told what ended with it.
3. Otherwise the current mode ends, and the agent is told in the other one to go on, that the change of interface interrupted it and not the user, to check what is done before it repeats a command, and which background commands and subagents ended with it. Messages of text that waited in the chat go with it. When the other mode does not open, none of this is lost: it goes to whichever mode opens next.

What a switch cannot keep, which is a permission mode that Made does not know or cannot set, other sessions in the same terminal, or messages that stay unsent in the chat, MUST be told in a notice that waits for no answer. The tooltip of the switch to the chat MUST say that text not yet sent in the terminal is lost, because Made cannot read it. Text in the chat's message field MUST be kept for when the tab returns to the chat.

The model, the effort and the working or permission mode in use MUST be the same after the switch when Made knows them and the agent lets Made set them. When the permission mode cannot be kept, or is not known, the agent uses the one that the user configured, and the notice says so. The chat always shows those in use (CV-06). A terminal in which no Enter and no paste with a line break was sent since its program started for a new conversation counts as one in which nothing was sent, and such a conversation opens the other mode on a new conversation. In every other case in which Made does not know which conversation the terminal shows, or that conversation runs in a process outside the tab, the switch MUST be disabled with the reason in its tooltip. Made MUST NOT let two processes write to the same conversation, and MUST NOT open another conversation in place of one that cannot be opened.

The conversation's content MUST be on screen while the other side opens, with a short transition. When it cannot be opened, the content MUST stay, with the reason and the actions to try again and to use the other mode.

#### Scenario: Idle switch
- Given an idle conversation in chat mode
- When the user activates the switch
- Then the agent's interface opens on that conversation in the same tab, folder and explorer root, and the tab keeps its place, group and name

#### Scenario: Switch while working
- Given each agent in the middle of an answer, in each mode
- When the user activates the switch
- Then the other mode opens without a question and the work goes on in it, without a message of the user

#### Scenario: Interface that finishes behind the chat
- Given Claude Code running a command in terminal mode
- When the user switches to the chat, writes a message, and the answer ends
- Then the command ran once, the chat showed the rest of the answer, and the message is sent after it

#### Scenario: Question behind the chat
- Given an interface that works behind the chat
- When it asks for a permission
- Then the chat says that it waits, and one click shows the interface with its question

#### Scenario: Background command
- Given a Claude Code conversation in chat mode with a command running in the background
- When the user activates the switch
- Then the command does not keep running unseen, and the agent is told in the terminal that it ended

#### Scenario: Fresh terminal
- Given a tab of each agent in terminal mode in which nothing was sent
- When the user activates the switch
- Then the chat opens on a new conversation in the same folder

#### Scenario: Stricter permission mode
- Given a conversation whose permission mode asks for everything, chosen in one mode of the tab, and a configuration of the user that asks for less
- When the user switches, in each direction
- Then the other side asks for everything too, or a notice says that it does not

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

A tool call MUST be one line that says in plain words what is done and to what, with its state (running, done, failed, refused), and MUST open to its input and output. Output that is open MUST have the colors that the program gave its text and its ground, in the palette of the terminal; while it is closed, none of them show and its whole output is not read for them. A change to a file MUST open as a highlighted diff. A failed call that stands alone MUST show its error without opening. A file or folder that the chat names in a call, a request, a list or an attachment MUST have the icon it has in the explorer. A list of steps MUST be one line of the conversation that tells how many are done and opens to all of them; steps that belong to a plan with a text MUST show below it while any is left. While the last list has a step that is left, a control above the message field MUST show the step under way, or else the next one, and how many are done, whether the agent works or not, and quieter while it does not. The control MUST open the whole list over the conversation, which does not move, and the open list MUST follow the changes that the agent makes. When no step is left, the control MUST go; Made MUST NOT offer to dismiss or change a list, which is the agent's. The list of tasks that an agent keeps with its own tool MUST show as such a list and not as calls: one list for each answer, renewed in place as the agent changes it. In a conversation of the chat Made MUST turn that tool on where the agent has it turned off, unless an environment variable of the user sets it, and MUST NOT ask the agent to use it. While the agent works, one line above the message field MUST say in plain words what it does now, as far as the agent tells, and otherwise that it works; it does not repeat the step under way. A kind of content that Made does not know MUST appear as a plain named line, never be dropped silently or stop the conversation.

The view MUST follow the end while it is there, MUST stay where the user scrolled otherwise, and MUST then offer a way back that says when there is something new. Text MUST be selectable and copyable, code blocks MUST have a copy control, file paths of the workspace MUST open in Made's preview, and web links MUST use the question of `URL Open Confirmation Card`.

In an answer, inline code MUST have a color of its own, apart from that of links; headings MUST have the color of the text, except that those in a quote and of the lowest level stay muted; other text, bold text and the marks of lists MUST stay neutral. Thinking MUST stay in one quiet color, links apart.

A finished answer MUST have a control that copies all of it as the agent wrote it. The user MUST be able to search the text of the conversation with the platform's find shortcut, go through the matches, and see how many there are; when older messages are not loaded, the search MUST say so and offer to load them.

The states no messages yet, loading, connecting, and connection lost MUST be distinct. When the agent ends unexpectedly, the conversation MUST stay readable with the reason and a way to reconnect, and an unfinished answer MUST be marked as interrupted.

Two or more consecutive calls and thoughts MUST form a block under one line, for every agent alike. The line MUST count what was done by kind, each with its icon, with the lines that edits added and removed, and MUST tell how many failed, were refused or were interrupted, also where there is no room for all of it. What did not succeed MUST NOT count as read or edited. While the agent works on the block, its three newest calls MUST show below the line, one line each, and a thought only while it is what happens. When the agent writes again, asks a question, shows a plan or stops, the block MUST close to its line. The user MUST be able to open and close it at any time; an open block MUST show all its items in order, with their errors, and MUST stay open. A call that the user opened below a closed block MUST stay until the user closes it. Subagents MUST stand outside of blocks. The images and files for the browser that the calls of a closed block made MUST show below it, each file once and images small, the newest four with a control for the others; in an open block each MUST show at its call. The line of a block MUST NOT move while calls take turns below it, nor when it is opened. A call that leaves those below the line MUST go up into it and fade while the line counts it, unless a text takes its place: the number rolls, and what is counted for the first time comes in from the left. This MUST take no more than 0.2 seconds, MUST NOT play for what only comes into view, and MUST NOT happen with reduced motion.

An item that is running MUST show the icon of what it does, in the accent color, pulsing slowly; with reduced motion it MUST be steady. The surface of the chat MUST be as dark as that of the terminal's primary screen, or darker.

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

#### Scenario: List of tasks
- Given an agent that keeps a list of tasks while it answers
- When it begins one task and completes another
- Then the same list shows both changes with the number of tasks done, and no call of the list's tool shows beside it

#### Scenario: Tasks that are left
- Given an agent that stopped with one of its three tasks done
- When the user presses the control above the message field, which shows the task that comes next and how many are done
- Then all three tasks show over the conversation, which stays where it is, and the control stays until the agent has no task left in its list

#### Scenario: Agent stops unexpectedly
- Given an answer in progress
- When the agent's process ends
- Then the text received stays, marked as interrupted, and the user can reconnect to the same conversation

#### Scenario: Block of calls
- Given an agent that ran several commands, one of which failed, and wrote a page
- When it writes its next text
- Then one line counts the commands, the file and the failure, the page shows below it, and opening the line shows every call with the error and the page at its call

#### Scenario: Unknown content
- Given a newer agent that sends a kind of item Made does not know
- When it arrives between two messages
- Then a plain line names it and both messages show normally

#### Scenario: Running command
- Given an agent that runs a command
- When its line is shown
- Then its icon is the one it has when it is done, in green and pulsing, and no other mark takes its place

### Requirement: Message field (CV-05)

The chat MUST have a message field for several lines: Enter sends, Shift+Enter starts a new line, and Enter that confirms an input method's composition does not send. It MUST grow with its text up to a share of the view and then scroll. What the user wrote MUST survive a change of tab, a refused or failed sending, and a loss of connection.

From the field the user MUST be able to: refer to a file or folder of the workspace by typing `@` and choosing from a filtered list; run the agent's commands and skills by typing `/` and choosing from those the agent reports, with their descriptions; add images by pasting, by dropping them and by choosing files, up to the agent's limits, seeing and removing them before sending; and drop other files as references. Both paste chords of `Clipboard image paste` MUST attach an image of the clipboard, and paste text when there is none. Each attached image MUST also stand in the text as a reference where the cursor was, in the form that the agent's own interface uses, such as `[Image #1]`, or `[Image 1]` with OpenCode, and with that number on its thumbnail. The reference MUST behave as one character for the cursor, selection and deletion, and MUST reach the agent as that text, with the images in the order of their numbers. Removing the reference or the thumbnail MUST remove both, undoing MUST bring both back, and the numbers of the others MUST then follow the order of the thumbnails again, in the text too. Text that merely looks like a reference stays text. An attached image MUST be kept in memory only, except for an agent that takes images only as files, for which it is saved, named and removed as that requirement and `Clipboard image retention` define. Where the agent does not report a complete list, Made MAY add commands that it knows work in chat mode, and MUST NOT list one that does not. A message MUST reach the agent as text exactly as written unless the user chose a command from the list or wrote one that the list contains. While the text begins with a command or skill that the list contains, its `/` MUST have the accent color and its name a tone of its own, and any other text that begins with `/` MUST look like plain text.

Text between backticks, and lines between fences of three or more backticks, MUST show as code in the field and in the sent message, and MUST reach the agent as written. In lines of code Enter MUST start a new line, and the platform's command key with Enter MUST send; after the closing fence Enter sends again. No list of files or commands opens in code.

Where the agent suggests the next message, the empty field MUST show it while the agent is idle, marked as a suggestion with the key that takes it. Taking it MUST only write it into the field. Made MUST NOT send it by itself, nor write suggestions of its own, and it MUST be gone once another message is sent.

While the agent works, a message MUST be queued, shown as waiting, and be removable until it is sent; it MUST be sent when the answer ends, or at once where the agent accepts messages during an answer and the user asks for it. A control MUST stop the answer, also with Escape while no list or question is open. Stopping MUST keep what was received.

A reference to an image in a message that was sent MUST look as it did in the message field, and be copied in the agent's words.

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

#### Scenario: Code in a message
- Given a message with a word between backticks and an open fence of three backticks
- When the user presses Enter within the lines of code, closes the fence and presses Enter again
- Then the first Enter began a line, the second sent the message, both parts show as code, and the agent received every backtick

#### Scenario: Suggested message
- Given an agent that suggested the next message after its answer
- When the user presses Tab in the empty field
- Then the suggestion is in the field, can be changed, and nothing was sent

#### Scenario: Queue and stop
- Given an agent that works and a queued message
- When the user stops the answer
- Then the received part stays, the agent stops, and the queued message is kept for the user to send or remove, not sent on its own

#### Scenario: Reference in the history
- Given a sent message with an image and the text `[Image #1]`
- When the chat shows it, also after it was opened again
- Then the reference shows as a mark with an icon and the words `Image #1`

### Requirement: Model, effort and mode (CV-06)

Beside the message field the chat MUST show the model in use and, where the agent has them, its effort and its working mode, such as planning or its permission mode, and MUST let the user change each to a value that the agent offers. A change MUST apply to this conversation from the next message at the latest. When the agent can only change it as the default for later conversations too, the control MUST say so before the change. A refused change MUST show the reason and keep the earlier value. A model MUST show the mark of who makes it, as far as the agent tells or the model's own identifier says, and a neutral mark otherwise; it MUST NOT show the agent's mark in its place. Where the agent offers models of several providers, they MUST be grouped by provider under the name the agent gives it, in the agent's order. A long list MUST have a filter that takes the typing at once, matches the names of models and providers, and keeps the groups; a short list MUST NOT show one. The size of the context and the prices MUST be shown where the agent tells them, with their unit, and MUST NOT come from anywhere else. Where the agent tells how much of the model's context is in use, the chat MUST show it beside the message field, in words on request, with the parts it is made of, the use of the provider's cache in the last request and the cost of the conversation as far as the agent tells them, and MUST show nothing otherwise. These MUST NOT come from anywhere else, and a cost that the agent reckons from list prices MUST be called an estimate. A mode in which the agent runs commands without asking MUST be chosen only by the user, MUST ask for a confirmation that says what it allows, and MUST stay marked beside the message field by its name, a sign and a color of its own while it is in use, with words on request that it runs without asking, also when the user's own configuration started the conversation in it and the agent says so.

The names of the levels of effort MUST be readable without a pointer where the menu has room for them.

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

#### Scenario: Many levels
- Given a model with seven levels of effort, one of them `Persistent`
- When the menu of the model opens
- Then all of them stand in one line with their whole names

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

While a question waits for the answer, only its card MUST show it.

#### Scenario: Answer a question
- Given an agent that asks to choose between two options with its question tool
- When the user chooses the second
- Then the agent continues with the second option, and the conversation shows question and choice

#### Scenario: Approve a plan
- Given an agent that submits a plan for approval in its planning mode
- When the user approves it
- Then the agent leaves planning as it does in its own interface and begins the work

#### Scenario: Question on screen once
- Given a question that waits
- When the user looks at the chat, and then answers
- Then only the card shows the question before the answer, and only the conversation after it

### Requirement: Subagents and background work (CV-09)

While there are any, the chat MUST show the subagents and background commands of the conversation in one place, each with its description, its state and how long it has run. A subagent MUST be shown by the name the agent gives it, with a mark and a color that stay the same for that name, and with its model and effort where the agent tells them; what the agent does not tell MUST be left out, never guessed. Color MUST NOT be the only difference. Every subagent that works MUST stand above the message field, like a background command, whether the agent that started it waits for it or goes on meanwhile; one that it waits for MUST stand in the conversation too. One known to run in the background MUST have a mark for that in the list, and that mark with the word "background" where it is open, or the mark alone where the word has no room. A subagent MUST open to its task, steps and result, as far as the agent reveals them, with a way back; a command MUST open to its output. Made MUST offer to stop each one where the agent lets a client do so, and otherwise MUST NOT show a stop control for it. Finished ones MUST stay readable in the conversation. The line above the message field MUST lead to a list of all subagents and one of all commands of the conversation, those that run first: from the pills while one of the kind runs there, and, once there was one and none of the kind runs any more, from a button with only its icon at the right end of the line. The button MUST NOT show while one of its kind runs. One that failed MUST NOT stay above the message field or wait there for the user: the list tells it. A list that is open MUST stay in its place when the last one ends. Above the message field the mark of a command that runs MUST turn slowly from its color to green and back now and then, and that of a subagent that works MUST blink its eyes now and then without changing its color; both MUST rest in between, and MUST be steady with reduced motion. A running foreground command MUST show its output as the agent delivers it.

Opening a subagent or a command that is open already MUST NOT open it again: one step back always leaves it. While a subagent is open, the message field MUST be its own where the agent has a function for a message to it, and MUST NOT show otherwise, nor while a command is open.

#### Scenario: Watch and stop a background command
- Given an agent that lets a client stop background commands and has one running
- When the user opens it and stops it
- Then its output was visible, its process ends, and its state says stopped

#### Scenario: All that worked
- Given a conversation whose subagents and background commands have all ended
- When the user looks at the line above the message field and presses the icon of the subagents at its right end
- Then a list shows all of them with their state, and each opens to its steps and result

#### Scenario: Who works
- Given an agent that started one subagent it waits for and one in the background, and that tells the model of only the first
- When both work
- Then each shows its name, mark and task, both above the message field and in their list, where only the second has the mark of the background and only the first its model, and the word subagent is not needed to tell them from a command

#### Scenario: Follow a subagent
- Given an agent that started a subagent
- When the user opens it while it works
- Then its task and steps show, and returning leads to the same place in the conversation

#### Scenario: Opened twice
- Given a subagent or a background command
- When the user presses it several times, also from different places of the chat
- Then going back once returns to where the user was before it

#### Scenario: Subagent that takes messages
- Given a subagent of an agent that lets the user write to it: one of OpenCode, or one at work that Codex says takes input
- When the user opens it
- Then the message field is that subagent's, with its name, and its border and send button have its color; what is sent goes to it at once and shows among its steps, and the draft for the main agent is as it was after going back

#### Scenario: Nobody to write to
- Given a background command, or a subagent of an agent that offers no way to write to it
- When the user opens it
- Then no message field shows, and it is there again after going back

#### Scenario: Message that was not taken
- Given a message to a subagent that has ended meanwhile
- When the agent refuses it
- Then it stays beside the field with the reason, and the user can take its text back or remove it

#### Scenario: Long task
- Given a subagent with a long task, a long command or a long result
- When the user asks for more of it
- Then all of it shows without scrolling in its box, up to a limit of the view, beyond which it scrolls; the user can go back to the short form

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

In chat mode Made MUST start no more than one lasting process of its own choice per tab for the agent, besides those that the agent starts, Codex's shared server (CV-15) and short commands of the agent about its MCP servers (CV-18). That process and those it started MUST have ended 5 seconds after the tab closes, also when they do not react, unless the agent works on in the background (CV-15); then this counts from the end of that work.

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
- Given a chat at rest whose agent process does not react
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

In chat mode the tab's name, mark and status, the explorer's root and following, the Git view, the browser and its panel, page feedback, the session list, groups, closing and restart MUST work for the conversation as they do in terminal mode, from what the connection reports. `Add to message` of AB-14 MUST put the image and text into the chat's message field without sending. Links opened by an agent process that Made started MUST reach the question of `URL Open Confirmation Card`; those of a shared service, which outlives the tab and serves other windows, open as that service opens them. The agent MUST be able to use the conversation's browser as AB-10 and AB-11 define, and MUST be told of it also where that is done today by a plugin inside the agent's own interface. Closing an agent tab is defined below. Every control of the chat MUST follow `Keyboard Focus and Accessibility`, and the chat MUST remain usable at 720×480 and with the browser beside it.

Closing a tab whose agent works, in either mode, or whose chat has background work, MUST NOT ask: the tab MUST leave the strip at once and the agent MUST go on in the background. An agent at rest ends with its tab, also after an error. Work that a switch is taking to the other mode, and messages that wait for the agent there, count as work. Until then the session list of its host MUST show it among the active sessions, also while the agent has not named the conversation, and opening it there MUST bring the same tab back; otherwise it MUST end soon after the work has finished. The same holds for a terminal without an agent whose shell runs a command in the foreground: it MUST go on and be listed with a terminal's mark and the name of its tab. When its command has finished it MUST stay for 24 hours, so that what it shows can be read; a terminal whose shell runs nothing ends with its tab. An agent that the user started in such a terminal counts as in its own tab as soon as it tells what it does: it goes on while it works, and at rest it ends with the terminal. Where the system does not tell whether a shell runs a command, as on Windows, a terminal ends with its tab. What happens when Made quits is defined below. Unsaved edits of the tab's file view are asked about first, as everywhere.

When Made quits, also to update, its terminals on this computer end, and an agent that works there, or whose chat has background work, MUST go on without Made as follows, without a question and without holding the window for more than 5 seconds:

| | In the chat | In the terminal |
|---|---|---|
| OpenCode | in its service | in its service |
| Codex, except on Windows | in its shared server | in its shared server, where its interface uses that |
| Claude Code | Made only leaves it, and it finishes on its own; on Windows as in the terminal | in Claude Code's own background service |
| Grok Build, Antigravity | in a run of their own without an interface, which ends with the answer | as in the chat |

Made MUST have Codex start its shared server for a chat where none runs, and MUST use a process of its own where that fails; it never stops the server. What Made only leaves MUST NOT be interrupted: a running command goes on, and messages that waited for the end of the answer reach the agent first. It has nobody to ask, so a permission that it needs later is refused; the same holds for the runs of Grok Build and Antigravity, also for what they asked when Made quit. A chat of Claude Code that already waits for the user therefore goes to the background service, where the question waits. Going to the background service or to such a run interrupts a running command, so the agent MUST be told that closing Made interrupted it and to check what is done before it repeats a command; it MUST keep the conversation's identifier, the model and effort of its last answer, and the permission mode, which MUST NOT become less strict than the one in which that answer began, or than one that the user chose since where Made knows of it. Where Made does not know that mode, it MUST use the one that asks. Antigravity keeps no model with a conversation: a model or effort that the user chose in its interface MAY be lost, and what Made gave it, or else the user's default, applies. Such a run MUST NOT start or join a service that the agent shares between windows. Waiting messages of plain text go there with it; one with an image, a mention or a command may be lost. The same holds for an agent at work that the user started in a terminal, where Made knows its conversation. For a chat in a folder that the user has not trusted (CV-11) Made MUST send nothing and MUST NOT start the background service or such a run: only an answer that finishes on its own goes on there. Work that a switch has brought to the other mode goes on as well; while the switch still ends the first mode or connects the chat, it or a message written meanwhile may be lost. An agent at rest ends with Made. What goes on MUST be found among the active sessions as its agent lists it, and Made MUST NOT open a second process on it, also where the agent does not say whether another one has it. On a server the session goes on as it is (SSH-20). When Made crashes, what runs on this computer may end.

#### Scenario: Made quits during an answer in the chat
- Given a chat with Claude Code or Codex whose agent runs a command and has more to do after it, and a message that waits
- When the user quits Made
- Then the command is not started again, the agent does the rest and answers the message, and the conversation has it all when it is opened later

#### Scenario: Made quits while the agent waits for the user
- Given a chat with Claude Code that asks for a permission
- When the user quits Made and starts it again
- Then the conversation is among the active sessions with `Needs attention`, and opening it shows the question

#### Scenario: Made quits during an answer of Grok Build or Antigravity
- Given one of them at work in the mode `auto`, in the chat or in the terminal
- When the user quits Made
- Then the same conversation goes on in the mode `auto` without an interface, was told to check what is done, and its process ends with the answer

#### Scenario: Made quits with a message for a folder that is not trusted
- Given a chat with Claude Code whose agent moved to a folder that is not trusted, still works, and has a message that waits
- When the user quits Made
- Then the answer goes on and the message is not sent

#### Scenario: Made quits during an answer in the terminal
- Given Claude Code at work in a terminal in the permission mode `auto`
- When the user quits Made
- Then the same conversation goes on in Claude Code's background service in the mode `auto`, and it was told to check what is done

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

#### Scenario: Closing a tab whose agent works
- Given a tab whose agent works
- When the user closes it, and later opens its conversation from the session list
- Then no question is shown, the tab leaves the strip and the agent works on, and the same tab comes back with everything that happened meanwhile

#### Scenario: Closing a terminal that runs a command
- Given a terminal in `/work/api` whose shell runs a build, on a computer with or without agents, and one whose shell rests
- When the user closes both tabs
- Then the build goes on and is listed as `api` with `In background · Running`, opening it brings the same terminal back, it says `Idle` once the build has ended, and the other shell has ended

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

Made MUST look for artifacts in the whole conversation when it opens, without loading the earlier messages into the view, without delaying it, and within a limit of bytes; while the conversation has at least one artifact, the chat MUST show a control with their number at the top, beside the switch between terminal and chat; without one the control MUST NOT appear. Going to the place of an artifact in messages that are not loaded MUST load them up to it. The panel offers to load earlier messages only when the look back stopped at its limit. An artifact is an image, page, video, sound or PDF file that the agent made or showed, also through a subagent as far as the agent reveals it. Images that the user sent and other changed files MUST NOT count. The same file shown several times MUST appear once, at its latest place.

The control MUST open a panel over the chat with the images as thumbnails and the others as a list, each newest first, with the names and icons of the explorer. From each the user MUST be able to open it, under the rules of CV-10, and to go to its place in the conversation. The panel MUST leave the message field and a waiting request visible and usable; where there is no room for both, it MUST take the place of the chat and close when a request arrives. Escape MUST close it before it does anything else. A file that is gone MUST stay listed and say so. An image of another server MUST NOT be loaded by opening the panel.

A new artifact MUST change the number with a short highlight that does not repeat and respects reduced motion. Made MUST NOT search folders for artifacts, keep copies or a list of them on disk, or read thumbnails while the panel is closed, and an idle chat with the panel open MUST run no frames.

In terminal mode the tab MUST have the same control and panel for the conversation that the terminal shows, where Made can read that conversation without a second process that works on it: for Claude Code, for OpenCode, and for Codex on its shared server. The panel stands over the terminal, has no way to a place in the conversation, and Escape closes it without reaching the terminal. Reading MUST NOT write to the conversation. For other agents there is no control in terminal mode.

While an artifact is open in the file view or in the browser of the tab, whether the user opened it from the panel or from the conversation, and there is another one that can be opened, a bar below it MUST show its number and how many there are, with a button for the previous and one for the next. They follow the order of the conversation, end at the first and the last, and open each under the rules of CV-10. The left and right arrow keys MUST do the same while the keyboard is in the bar or in a file view that shows no editor; the bar takes the keyboard when a page opens, unless the user already writes in the message field when a page of a server arrives. Keys that go to the page in the browser, to an editor or to the message field MUST stay theirs. Artifacts that are made meanwhile MUST count at once. An image of another server that was not loaded, and a file that is known to be gone, MUST be passed over; a page that turns out not to open MUST say why. The bar MUST go when the browser leaves the page, while the user comments on it, and when another file is opened. Unsaved edits MUST be asked about as with any other file. The same applies in terminal mode.

#### Scenario: Find an artifact again
- Given a long conversation in which the agent showed an image and made a page
- When the user opens the panel and chooses to go to the image's place
- Then the conversation shows that place, and the page can be opened beside the chat from the panel

#### Scenario: One artifact after the other
- Given an agent that made an image, a page and another image in one answer
- When the user opens the first image and presses the right arrow key twice
- Then the page shows in the browser beside the chat, then the second image in the file view, and the bar says "3 of 3"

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

#### Scenario: Artifact at the start of a long conversation
- Given a stored conversation whose only page was made in its first answer, before what the chat loads
- When the user opens it in the chat
- Then the control shows without scrolling, and going to its place brings that answer on screen

#### Scenario: Artifacts beside the terminal
- Given Claude Code in terminal mode in a conversation that made a page and an image
- When the user opens the panel and chooses the page
- Then it opens as from the chat, and keys go to the terminal again after the panel closed

#### Scenario: New artifact in the terminal
- Given the same tab
- When the agent makes another image
- Then the number grows within a few seconds after the answer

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

At the last answer to a message the chat MUST also show the model, the effort and the tokens generated per second, each only where the agent tells what is needed for it, and never guessed. The speed is that of the whole answer without the time of its tools.

#### Scenario: Look at an earlier answer
- Given a conversation of yesterday whose agent keeps the times of its messages
- When the user opens it in the chat and points at an answer
- Then its date and time, and how long ago that was, show beside the control that copies it

#### Scenario: Time unknown
- Given an agent that does not tell the times of stored messages
- When the user points at one of them
- Then no time shows

#### Scenario: How an answer was made
- Given an answer of Claude Code with the model Opus 5.6 and medium effort
- When the user points at it
- Then after the time it took the line shows the model, the effort and the speed

#### Scenario: Effort not told
- Given an agent that tells the model of an answer and not its effort
- When the user points at the answer
- Then the model shows, and nothing stands for the effort

### Requirement: Chat on a server (CV-20)

An agent tab that Made opened on an SSH server MUST have both modes and the switch, under CV-01 to CV-19, with the agent, its version, sign-in, configuration, commands, stored conversations and files of the server's user. Where these requirements speak of the user's computer they mean the server, except for what is drawn, chosen or pasted here. SSH shell tabs MUST have neither. Made MUST NOT send a sign-in, configuration or conversation of this computer to the server, and nothing of the conversation MUST be written to a file or log of Made on either side, except images that an agent takes only as files, which follow the rules of `Clipboard image paste` on the server.

The remembered choice of mode (CV-02) MUST hold for tabs on servers too. The question about a folder (CV-11) MUST name the server, and its answer MUST hold for that server alone. A companion that cannot run the chat MUST leave the terminal working and give the reason in the tooltip of the disabled switch; a new tab then opens in terminal mode without changing the remembered choice.

Files, images and artifacts that the chat names MUST be those of the server, read only under the guards of SSH-03, and MUST open in Made's remote preview. An existing file outside the current remote root MUST follow `Read-only files outside the workspace` using the server's own TUI root folders, the per-server folder memory and the gated read-only companion grant; a path that the guards refuse or a companion without the read-only outside capability MUST stay named and say that it cannot be shown. A page that the agent made opens as the tab's browser on that server allows.

While the connection is lost, the conversation MUST stay readable, sending and answering MUST be unavailable, what the user writes MUST be kept, and the agent MUST go on with its answer. After the reconnect the chat MUST show everything that happened meanwhile, each item once and in order; what is more than the server keeps for it (32 MB) MUST be told, and shown once the agent is at rest. A request that still waits MUST be answerable. An answer to a request, a message or a stop MUST reach the agent at most once. When the session on the server is gone, the chat MUST say so and offer to open the stored conversation again.

A switch in an SSH tab MUST keep the tab's connection, and MUST follow CV-03. Closing it while the agent works MUST keep the tab connected in the background until the work has finished; closing it at rest MUST end the agent on the server as SSH-07 requires. When Made quits or is lost, an agent that works goes on there, and Made can open it again, as SSH-20 defines.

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

#### Scenario: Permission asked while disconnected
- Given a connection that broke before the agent asked for permission
- When it returns
- Then the request is shown and one answer reaches the agent

#### Scenario: Trust per server
- Given a folder that is trusted on this computer
- When a chat opens in the same path on a server for the first time
- Then Made asks, naming the server, and nothing of the agent runs before the answer

#### Scenario: Older companion
- Given a server whose companion has no chat, and a user who does not agree to update it
- When an agent tab opens there
- Then it opens in the terminal, and the switch is disabled and says why

#### Scenario: Closing
- Given an SSH chat at rest whose agent process does not react
- When the user closes it while connected
- Then that process and its children have ended on the server within 5 seconds, and other tabs of the server go on

### Requirement: Name of a chat without a title

A chat whose agent gave the conversation no title MUST be named by the beginning of the user's first message once all before it is known, for every agent, new or stored, until the agent tells a title. Where an agent names conversations only in its own interface but offers a function for it, as Claude Code does, Made MUST ask for a name once, from the first message that is no command, and let the agent keep it; a title that the conversation has, or that the user gives meanwhile, MUST NOT be replaced, and a conversation of which earlier messages are not loaded yet MUST NOT be named. A new conversation that begins in the same chat MUST NOT keep the name of the one before.

#### Scenario: First message of a new chat
- Given a new chat with any agent
- When the user sends the first message and the agent tells no title
- Then the tab shows the beginning of that message instead of the agent's name

#### Scenario: Claude Code makes the name
- Given a Claude Code chat without a title
- When the user sends a message
- Then the tab takes the short name that Claude Code makes from it, and the conversation has that name in Claude Code too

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

### Requirement: Provider quota and billing in the composer (CV-21)

The Made chat composer MUST show provider usage for the session's effective billing configuration when applicable data is available. This applies to Codex, Claude Code, Antigravity, Grok Build, and OpenCode, locally and over SSH. Usage MUST be attributed to the provider, account or workspace/project, and model or quota group that apply to the current session. OpenCode MUST follow the effective provider of the current model. The quota of an OpenCode account MUST NOT depend on who started OpenCode's shared service. A credential being configured or a balance being available is insufficient evidence that it funds the session.

The indicator MUST sit immediately to the right of the context ring, or in the same position relative to the action buttons when the ring is absent. It MUST be icon-only at rest. For windows with a reported remaining percentage, render up to three equal-height vertical tracks, as many as there are such windows, with the same stroke thickness and visual height as the context ring. Fill upward in proportion to the remaining quota, in a warning color when 20% or less remains and in an error color when 5% or less does, as in the popover. Show the windows in ascending order of duration, the shortest on the left. When there are more than three, the 5-hour and weekly windows come before the others, which follow from the shortest. If durations are unavailable, use provider order for windows of unknown duration, after windows with known durations. The popover MUST list every known applicable window, including any additional or exhausted windows, in the same ascending order, and with its whole name.

When the provider confirms that an exhausted quota window switched this session to paid credits, the popover MUST identify that window. If it has a visible track, its empty track MUST have a blue outline. A visible track for a confirmed exhausted window without a confirmed switch MUST be empty and neutral. When API billing is confirmed as the session's sole billing source, show a blue dollar-sign glyph in place of the tracks, including for metered API billing without a known prepaid balance. If paid usage is confirmed for a subscription session but the triggering window is unknown, state the billing source in the popover and leave any tracks in their ordinary quota colors. If the session has no displayable quota windows but has an applicable balance or confirmed paid usage, use a dollar sign. Use blue only when paid usage is confirmed, and a neutral stroke otherwise.

The indicator MUST have an accessible name, which a tooltip shows on keyboard focus, and a details popover. The popover, and that of the context ring, MUST open without a click when the pointer rests on its control, in place of a tooltip, MUST stay while the pointer is on the control or in the popover, and MUST close shortly after it leaves; the popover of the one control gives way to that of the other. A popover that only hover opened MUST NOT take a key from the chat: Escape stops the answer as without it. A click or keyboard activation MUST keep the popover open without the pointer, until another one, Escape or a click elsewhere closes it. The usage popover MUST show the effective provider and plan when known, remaining percentages and renewal times for known quota windows, and the applicable credit or billing source. For a known balance, show the amount and provider-reported unit. Distinguish credits for extra plan usage, API credits, and metered billing. Distinguish credits merely available from billing currently in use, and explain whether automatic fallback is enabled when the provider reports it. An unknown balance MUST be distinguishable from a confirmed zero balance. A verified applicable balance may be shown even when the active billing source is unknown.

At 360 logical px of chat-view width, the composer MUST keep the quota and context controls beside each other in the same action row as Stop and Send when both are present. At that width, the toolbar with attachment, model, and effort controls MUST fit on one row with those actions and indicators. Use shortened selector labels as needed, with their full labels available on demand. All controls MUST remain reachable without overlap or horizontal clipping. The popover MUST fit within the visible chat area at that width. The usage control MUST remain independently operable by pointer and keyboard.

Collection MUST use the session's execution environment and the agent's existing authentication context with a supported source. Collection MUST run without blocking interaction or sending inference requests to estimate quota or balance. When used over SSH, only display metadata MUST cross the usage reporting path. Credentials and raw provider responses MUST stay out of usage events, logs, and saved conversation data. If the effective account, provider, or model scope changes, discard any usage that no longer applies and ignore late responses for the prior scope. On temporary failure or disconnect, a previously verified reading for the same scope MAY remain visible with an explicit stale status in the popover. A passed reset time MUST NOT be treated as restored quota without a fresh reading. If there is no applicable window with a verified remaining percentage, no verified balance, and no confirmed paid billing mode, omit the indicator. A reset time on its own is shown only in a popover opened from another available usage field.

#### Scenario: Included usage and additional windows
- Given an applicable 5-hour, weekly, and monthly quota for a session
- When the composer shows a verified reading
- Then it shows 5 hours, the weekly and the monthly window from left to right, with fill proportional to remaining quota, and the popover includes every reported reset time and how long it is until then

#### Scenario: One window
- Given a session with only a monthly quota
- When the reading is shown
- Then it draws one vertical track and the popover identifies the monthly window

#### Scenario: Paid fallback confirmed
- Given an exhausted 5-hour window, a weekly window with quota remaining, and extra usage credits available
- When the provider confirms the session began consuming those credits because the 5-hour limit was reached
- Then only the exhausted 5-hour track gets a blue outline and the popover identifies the credit type and current use
- And before confirmation the 5-hour track stays neutral even though credits are available
- And when paid usage is confirmed without a triggering window, the tracks retain their ordinary quota colors and the popover identifies the credits in use

#### Scenario: Hidden trigger and partial window
- Given 5-hour, daily and weekly tracks are visible and the provider confirms an exhausted monthly window triggered extra credits
- When the user opens details
- Then the popover identifies the monthly window as the trigger, and no visible track gets a blue outline
- And if the weekly reading subsequently contains only its reset time, the monthly track takes its slot and the weekly reset stays in the popover

#### Scenario: API billing only
- Given a session billed solely through the API
- When its billing state is shown
- Then it shows the blue dollar sign and the popover shows the reported balance and unit, or the metered billing mode if confirmed
- And a missing balance is distinct from a reported zero

#### Scenario: Balance without windows
- Given an applicable credit balance with no displayable quota windows and an unknown active billing source
- When the composer shows the balance indicator
- Then the glyph is a neutral dollar sign and the popover reports the balance without implying that credits are in use

#### Scenario: Compact composer
- Given a 360 logical px chat view with a context reading, provider usage, long selector labels, and a running agent
- When the user types a message so Stop and Send both appear
- Then the attachment, model, effort, indicators, and both action buttons share one row and all controls remain reachable
- And the quota glyph has no text at rest, immediately follows the context ring, and uses the ring’s height and stroke thickness
- And pointer hover, click and keyboard activation each open the popover within the visible chat area, keyboard focus shows the tooltip, and a popover that only hover opened closes after the pointer leaves

#### Scenario: Billing scope changes
- Given a displayed reading for one account or model provider
- When the session changes account, workspace/project, or provider, or switches model within the same account and provider to a distinct quota group, and an earlier request finishes late
- Then the old reading disappears and the late result cannot restore it, whether the new scope has a reading or has no data

#### Scenario: Missing source and expired reading
- Given one session with no supported usage data and another session with a previous reading whose reset passed while refresh failed
- When those sessions are shown
- Then the first has no indicator, and if the previous reading is displayed for the second it is marked stale without showing restored quota

#### Scenario: Nonblocking collection and sanitized output
- Given an integration whose usage response is delayed and includes test markers for credentials and raw response fields
- When the composer refreshes and the user continues using it
- Then editing and actions stay responsive, collection makes no inference requests, and neither marker appears in usage events, logs, saved conversation data, or the SSH usage payload

#### Scenario: Remote isolation and coverage
- Given each supported integration on a verified local setup and on SSH with a different effective account or model configuration
- When the composer displays usage
- Then the available quota or billing mode reflects its own execution environment, supported usage fields and their absence are handled according to this requirement, and the SSH usage payload contains only normalized display metadata
