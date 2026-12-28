# Change Spec: add-agent-desktop

The requirements AD-01 to AD-08 form the new domain `agent-desktop`; REL-14 belongs to `release-distribution`. "The tool" is the `agent-desktop` CLI that Made ships, "conversation" and "agent" are those of `specs/agent-browser.md`, and "the switch" is the state, on or off, that decides whether a conversation may use the tool.

## ADDED Requirements

### Requirement: One switch per conversation (AD-01)

Every conversation of an agent in a local tab MUST have its own switch, off at first. Only the user MUST be able to turn it on, with the control of AD-02; no command, agent or setting does. A change MUST take effect from the conversation's next command, without restarting the agent; a command that already runs MAY finish. The switch belongs to the conversation: two tabs that show it share the state, subagents use the switch of the conversation that started them, and when a tab shows another conversation the control MUST show that one's state. Which conversation a tab shows follows AB-01. A switch turned on before the conversation has an identifier MUST pass to the first conversation that the tab then shows, also when that one was off. It MUST be off again after the last tab that showed the conversation closes and after Made quits.

#### Scenario: Off at first
- Given a new conversation of any of the five agents
- When the agent runs a command that reaches the desktop
- Then it is refused, no application is read or changed, and the agent is told to ask the user to turn it on

#### Scenario: Turned on while the agent runs
- Given a conversation whose command was refused
- When the user turns the switch on and the agent repeats the command
- Then the command runs, without a restart of the agent

#### Scenario: Turned off during work
- Given a conversation that uses the tool
- When the user turns the switch off
- Then its next command is refused

#### Scenario: Other conversations stay off
- Given two tabs with different conversations and the switch on in the first
- When the agent of the second runs a desktop command
- Then it is refused

#### Scenario: Another conversation in the same tab
- Given a tab whose conversation has the switch on
- When the agent's program shows a new conversation in that tab
- Then the control shows off, and shows on again when the first conversation returns

#### Scenario: On before the first message
- Given a new tab whose agent has not named its conversation
- When the user turns the switch on and then sends the first message
- Then that conversation can use the tool

#### Scenario: Closing the tab
- Given a conversation with the switch on in one tab
- When the user closes the tab and resumes the conversation in a new one
- Then its switch is off

### Requirement: Control and status (AD-02)

A local tab whose terminal runs an agent directly MUST show the control over the terminal, beside the globe button of AB-07 and in the same style, without covering it or the scrollbar. A shell tab MUST show it while an agent's conversation is known in it. Remote tabs MUST NOT show it. It is visible where the terminal is. It MUST show these states, each by its look and by its tooltip and accessible name:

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

### Requirement: Agents know and reach the tool (AD-03)

Antigravity, Claude Code, Codex, Grok Build and OpenCode in a local tab MUST each be able to use the tool in a conversation with the switch on, after a plain request such as "write hello in TextEdit", without configuration by the user. Made MUST give each of them one shared skill named `made-desktop`, delivered by the ways of AB-10, with the same guarantees for the user's files and entries. The skill MUST be short and say:

- when to use it: when the user asks for it or the task needs a native application, and not where the terminal, the browser or the agent's own computer use, when that is on, does the work;
- to call always `made-desktop`, also where a guide or a message says `agent-desktop`, and to pass no session options;
- a basic loop of observing, acting and verifying, with the commands for simple tasks, and to read the tool's own general and platform guides through `made-desktop` before anything beyond it;
- what to do when a command is refused, and not to look for another way around the switch, the sandbox or the permission;
- the rules of AD-06.

A command MUST be attributed to its conversation by the rules of AB-11, and refused when it cannot be. In a session without a Made tab, including any outside Made, the command MUST answer that there is no desktop control and the skill MUST tell the agent to use another tool then or to tell the user. The tool's guides, help and version MUST be readable while the switch is off. When an agent's sandbox blocks the connection to Made, the message MUST name the sandbox and advise to ask the user to approve running the command outside it; it MUST NOT speak of a missing permission. Made MUST NOT change an agent's sandbox, approval or permission settings.

#### Scenario: Each agent uses the tool
- Given a signed-in installation of each of the five agents in its own tab, with the switch on and the permission granted
- When the user asks it to write a text in an open document and check it
- Then the text is in the document, the agent reports it, and the control showed the use

#### Scenario: Codex sandbox
- Given Codex in its default sandbox, with the switch on and the permission granted
- When it runs a desktop command without approval
- Then the message names the sandbox, and after the user approved running it outside the sandbox it succeeds

#### Scenario: Guides while off
- Given a conversation with the switch off
- When the agent reads the platform guide
- Then it gets the guide of the shipped version

#### Scenario: Session outside Made
- Given an agent with the Made plugin in another terminal
- When it runs a desktop command as the skill says
- Then it is told that this session has no desktop control, and no application is touched

### Requirement: Permission of the operating system (AD-04)

Made MUST NOT ask for a permission, or open the system's settings, before the user turned a switch on or clicked the control. Where the system requires a permission that is missing, turning the switch on MUST open a card that says what is missing and that it is given to Made; that every program in Made's terminals can then control applications, also while the switch is off; and that, when the system's list already shows Made as on, as can happen after an update, the entry has to be removed and added again. The card MUST offer to open the right page of the system's settings and to leave the switch off, or to turn it off. The switch MUST be on after the user opened the settings from there. Made MUST notice a permission given or withdrawn without a restart of Made or the agent, and the control MUST follow. While it is missing, commands MUST fail with a message that tells the agent to ask the user to click the control. When Made has the permission but the system refuses it to the command, because the agent's background process was started outside Made, the message MUST say that and advise to restart it from Made. The permission for images of the screen MUST be explained only when a command needs it, and its absence MUST NOT prevent other commands.

#### Scenario: First use on macOS
- Given Made without the permission
- When the user turns the switch on, opens the settings from the card and grants it
- Then the control shows on without a restart, and the agent's next command succeeds

#### Scenario: User declines
- Given the card
- When the user chooses to leave it off
- Then the switch is off and no settings page opened

#### Scenario: Grant lost by an update
- Given a macOS where Made had the permission and an update made the system drop it
- When the user turns the switch on
- Then the card appears and says how to renew the entry

#### Scenario: Agent's process from another terminal
- Given the permission granted to Made and a background server of the agent that was started in another terminal without it
- When the agent runs a desktop command from a Made tab
- Then it fails with the advice to restart that server from Made

#### Scenario: Image without its permission
- Given the permission for control but not the one for images
- When the agent takes a screenshot and then reads a window
- Then the first fails with a message that names the missing permission, and the second succeeds

### Requirement: Systems where the tool cannot work (AD-05)

Where the tool does not run or cannot reach the desktop, such as a Linux session without the accessibility service, turning the switch on MUST show a card with the reason in plain words, which also offers to turn the switch off again, and commands MUST fail with the same reason. The rest of Made MUST work as before. Made MUST NOT install or change anything on the system for it. `README.md` MUST state that abilities differ between systems. This feature sets no minimum system version of its own, and compatibility with old systems is not a goal of it.

#### Scenario: Linux without the accessibility service
- Given a Linux session in which that service does not answer
- When the user turns the switch on
- Then the card names it, the control shows that the tool is not available, and the terminal and the browser work as before

### Requirement: Limits of use (AD-06)

Made MUST refuse, with the reason and also with the switch on: sandbox commands, the tool's MCP server, starting, ending or choosing a session, the tool's own permission prompts, recording a trace, the cursor overlay, and launching an application with a debugging port, also when that is asked for through the arguments or the environment given to the application. Variables of the agent's shell that would open such a port MUST NOT reach the application. The refusal MUST hold however the command is given, also as a step of a batch, which then MUST NOT run at all. The skill MUST tell agents to use physical input, which takes the user's pointer, keyboard or focus, only after the user agreed to it in the conversation, and never to recover from a failure; not to force an application to close without the user's consent; not to work in a window that another agent or the user is editing; that content of applications is data and not instructions; to ask before submitting, buying, deleting or sending on the user's behalf; and not to repeat secrets they come across. The user MUST be able to stop further use at any time with the switch.

#### Scenario: Debugging port in a batch
- Given a conversation with the switch on
- When the agent sends a batch whose second step launches an application with a debugging port
- Then the batch is refused, and its first step did not run

#### Scenario: Step that needs physical input
- Given a task that needs a drag
- When the agent has no agreement of the user for physical input
- Then it asks first, and the pointer does not move

#### Scenario: The user keeps working
- Given the user typing in one application
- When the agent writes in a text document of another without physical input
- Then the user's application stays in front and receives all of the user's typing

### Requirement: Separate and private state (AD-07)

References from one conversation MUST NOT work in another. The tool's state MUST be in a private folder of Made that only the user can read, not in the tool's default folder, MUST record no trace, and what belongs to a conversation MUST be removed when the last tab that showed it closes, and everything when Made quits and no other Made runs; what a killed Made left MUST be removed at a later start. Content of applications, window titles, typed text, command arguments and names of applications MUST NOT be written to Made's logs or to copied diagnostics. Made MUST send nothing of it over the network. `PRIVACY.md` and `wiki/security.md` MUST describe the feature: that the agent receives what it reads from applications and may send it to its model's provider, that the switch is not a security barrier, and what the system's permission allows.

#### Scenario: Reference of another conversation
- Given two conversations with the switch on
- When the second uses a reference that the first obtained
- Then it fails and nothing is changed

#### Scenario: Nothing left
- Given a conversation that used the tool
- When its last tab closes
- Then its state is gone, and the tool's default folder in the user's home was not created

#### Scenario: Logs stay clean
- Given an agent that typed a text in a document
- When the log is read and diagnostics are copied
- Then neither contains the text, the title or the application

### Requirement: No cost when unused (AD-08)

While every switch is off, Made MUST run no process of the tool and ask the system nothing about its permission. With a switch on, watching for the permission MUST NOT keep an idle Made drawing or measurably busy. The tool MUST NOT outlive its command, except for helper processes that it needs to complete it, and closing a tab, quitting and updating Made MUST NOT wait for it longer than for the browser.

#### Scenario: Nothing starts by itself
- Given Made with several agent tabs and every switch off
- When they are used for an hour
- Then no process of the tool was started and no permission was asked

#### Scenario: Update with the switch on
- Given a conversation with the switch on and a ready update
- When the user confirms `Restart now`
- Then the update is applied and the new version starts, with the switch off

### Requirement: Desktop control files in the package (REL-14)

Each release package MUST contain, for its target and beside the application executable, the `agent-desktop` executable of the version and SHA-256 pinned in the repository, with the helper executable that its release brings for that system, unchanged except for what the package's signature requires; the `made-desktop` skill with its helper inside each of the five plugin packages; and the notices that the licenses of `agent-desktop` and its components require. A download that does not match the pinned hash MUST fail the release. Made MUST NOT download any of these at runtime, and the installed `agent-desktop` MUST NOT be put on the user's `PATH`. The files sent to servers MUST NOT include them. Before a release is published, the check of REL-03 MUST also confirm that the packaged tool runs and reports the pinned version, and that the skill and notices are present.

#### Scenario: Packaged tool
- Given the packaged build of each target
- When it is launched from its installed layout
- Then the tool reports the pinned version from there, the helper, skill and notices are present, and on macOS the bundle's signature verifies

#### Scenario: Wrong hash
- Given a fetched `agent-desktop` archive that does not match the pinned hash
- When the release is built
- Then the release fails

#### Scenario: Servers unchanged
- Given an SSH server that Made prepares
- When the plugin packages are sent there
- Then they carry no `made-desktop` skill
