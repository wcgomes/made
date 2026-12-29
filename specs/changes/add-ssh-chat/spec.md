# Change Spec: add-ssh-chat

The requirements below name only the text they add or replace; what they do not name stays.

## ADDED Requirements

### Requirement: Chat on a server (CV-20)

An agent tab that Made opened on an SSH server MUST have both modes and the switch, under CV-01 to CV-19, with the agent, its version, sign-in, configuration, commands, stored conversations and files of the server's user. Where these requirements speak of the user's computer they mean the server, except for what is drawn, chosen or pasted here. SSH shell tabs MUST have neither. Made MUST NOT send a sign-in, configuration or conversation of this computer to the server, and nothing of the conversation MUST be written to a file or log of Made on either side, except images that an agent takes only as files, which follow the rules of `Clipboard image paste` on the server.

The remembered choice of mode (CV-02) MUST hold for tabs on servers too. The question about a folder (CV-11) MUST name the server, and its answer MUST hold for that server alone. A companion that cannot run the chat MUST leave the terminal working and give the reason in the tooltip of the disabled switch; a new tab then opens in terminal mode without changing the remembered choice.

Files, images and artifacts that the chat names MUST be those of the server, read only under the guards of SSH-03, and MUST open in Made's remote preview. One that these guards refuse MUST stay named and say that it cannot be shown. A page that the agent made opens as the tab's browser on that server allows.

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
- Given an SSH chat whose agent process does not react
- When the user stops and closes it while connected
- Then that process and its children have ended on the server within 5 seconds, and other tabs of the server go on

## MODIFIED Requirements

### Requirement: Two modes, one at a time (CV-01)

Replaces `Shell tabs and SSH tabs MUST have no chat mode and no switch`: Shell tabs, local or on a server, MUST have no chat mode and no switch. The scenario `Remote and shell tabs` becomes: Given an SSH shell tab and a local shell tab where an agent was typed, when their controls are drawn, then neither has a switch.

In the purpose, an agent tab is a tab that Made opened with an agent as its program, on this computer or on a server.

### Requirement: Remote security and private state (SSH-08)

Adds: In chat mode (CV-20) the companion also runs the agent's own program with the arguments of its chat interface, connects to the agent's own service on the server's loopback or private socket with that service's credential, and reads the stored conversation that the tab shows. Made asks it to only for the conversation and folder of the tab and after the user trusted the folder. In terminal mode it only reads that conversation, for the artifacts of CV-17, and starts nothing for it. It writes nothing of the agent's files itself.

### Requirement: Remote isolation and disconnection (SSH-07)

Adds: The lease and the end of a tab's session cover the chat's agent process and what it started, as they do the terminal's.
