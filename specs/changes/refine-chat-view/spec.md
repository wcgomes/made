# Change Spec: refine-chat-view

The requirements below name only the text they add or replace; what they do not name stays.

## MODIFIED Requirements

### Requirement: Conversation on screen (CV-04)

Adds: An item that is running MUST show the icon of what it does, in the accent color, pulsing slowly; with reduced motion it MUST be steady. The surface of the chat MUST be as dark as that of the terminal's primary screen, or darker.

#### Scenario: Running command
- Given an agent that runs a command
- When its line is shown
- Then its icon is the one it has when it is done, in green and pulsing, and no other mark takes its place

### Requirement: Message field (CV-05)

Adds: A reference to an image in a message that was sent MUST look as it did in the message field, and be copied in the agent's words.

#### Scenario: Reference in the history
- Given a sent message with an image and the text `[Image #1]`
- When the chat shows it, also after it was opened again
- Then the reference shows as a mark with an icon and the words `Image #1`

### Requirement: Model, effort and mode (CV-06)

Adds: The names of the levels of effort MUST be readable without a pointer where the menu has room for them.

#### Scenario: Many levels
- Given a model with seven levels of effort, one of them `Persistent`
- When the menu of the model opens
- Then all of them stand in one line with their whole names

### Requirement: Questions and plans (CV-08)

Adds: While a question waits for the answer, only its card MUST show it.

#### Scenario: Question on screen once
- Given a question that waits
- When the user looks at the chat, and then answers
- Then only the card shows the question before the answer, and only the conversation after it

### Requirement: Subagents and background work (CV-09)

Adds: Opening a subagent or a command that is open already MUST NOT open it again: one step back always leaves it. While a subagent is open, the message field MUST be its own where the agent has a function for a message to it, and MUST NOT show otherwise, nor while a command is open.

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

### Requirement: The rest of the tab in chat mode (CV-15)

Adds: The popover of the closing question MUST be small, with one line for each answer, and MUST show a focus ring only after the keyboard moved the choice.

#### Scenario: Small question
- Given a tab whose agent works
- When the user closes it with the pointer
- Then the popover is no wider than 240 points and no higher than 140, no ring is shown, and Enter keeps the agent running

### Requirement: Artifacts of the conversation (CV-17)

Replaces `While the loaded conversation has at least one artifact`: Made MUST look for artifacts in the whole conversation when it opens, without loading the earlier messages into the view, without delaying it, and within a limit of bytes; while the conversation has at least one artifact, the control MUST show. Going to the place of an artifact in messages that are not loaded MUST load them up to it. The panel offers to load earlier messages only when the look back stopped at its limit.

Adds: In terminal mode the tab MUST have the same control and panel for the conversation that the terminal shows, where Made can read that conversation without a second process that works on it: for Claude Code, for OpenCode, and for Codex on its shared server. The panel stands over the terminal, has no way to a place in the conversation, and Escape closes it without reaching the terminal. Reading MUST NOT write to the conversation. For other agents there is no control in terminal mode.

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

### Requirement: Time of a message (CV-19)

Adds: At the last answer to a message the chat MUST also show the model, the effort and the tokens generated per second, each only where the agent tells what is needed for it, and never guessed. The speed is that of the whole answer without the time of its tools.

#### Scenario: How an answer was made
- Given an answer of Claude Code with the model Opus 5.6 and medium effort
- When the user points at it
- Then after the time it took the line shows the model, the effort and the speed

#### Scenario: Effort not told
- Given an agent that tells the model of an answer and not its effort
- When the user points at the answer
- Then the model shows, and nothing stands for the effort
