# Proposal: Refine the Chat View

## Intent

Remove what disturbed the user in daily use of the chat, tell more about how an answer was made, and make the artifacts of a conversation reachable from the start and also in the terminal.

## Scope

`chat-view`: running items (CV-04), subagents and commands (CV-09), closing question (CV-15), artifacts (CV-17), line of a message (CV-19), and the chat's surface. The switch that never asks (CV-01, CV-03) was agreed and recorded directly in the realized spec in the same branch.

## Non-goals

- Artifacts in the terminal for agents whose conversation Made can only read by opening it a second time: Grok Build, Antigravity, and Codex without its shared server.
- Speed of generation where the agent does not tell the tokens of an answer.
- A list of artifacts kept on disk.

## Approach

A connection looks through the earlier messages on its own thread after it opened and hands over only those that may name a file. In terminal mode Made reads the conversation once when the terminal shows it and once after each answer ended, and keeps only its artifacts; nothing stays connected in between.

## Decision index

- **Cost of finding artifacts early:** acceptable. The stored conversation is read once in the background, newest first, only as much is kept as names a file, and nothing waits for it. The largest conversation of the user has 291 MB, so the look back is limited in bytes.
- **Icon instead of a dot:** a running item shows the icon of what it does, in green, which pulses. The dot hid what was running.
- **Same surface as the terminal:** the native tint of the chat becomes that of the terminal, 160/255 instead of 120/255. Without a native effect it was darker already and stays.
- **Speed:** output tokens divided by the time from each request to the end of its answer, without the time of tools. This includes waiting for the first word, and is the same for live and stored answers.
- **Popover:** one line for each choice, no icons in tiles, no ring until the keyboard moves the choice.
