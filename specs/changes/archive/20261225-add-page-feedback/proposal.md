# Proposal: Page Feedback

## Intent

Let the user show the agent what is wrong on a page by pointing at it. Describing a place on a page in words is slow and ambiguous; a marked picture with a comment per mark is neither.

## Scope

The panel of the Agent Browser gets a feedback mode: the page freezes, the user marks elements or areas with a comment each, and Made puts one marked image and a short text in the agent's message field, without sending it. It works with Antigravity, Claude Code, Codex, Grok Build and OpenCode on every desktop release target. New requirements AB-13 and AB-14 in `agent-browser`.

## Non-goals

- Freehand drawing, arrows and editing the picture.
- Marking what is outside the visible part of the page, or several pages in one message.
- The HTML, styles or console of the page: the agent can read them itself with the browser's commands.
- Remote tabs, which have no browser.
- Any change to the agents' plugins or to the skill.

## Approach

Made already holds the image that the panel shows. It draws the marks on that image, saves it as it saves a pasted clipboard image, and pastes its path and then the text into the terminal. All five agents turn a pasted image path into an attached image.

## Decision index

- **Image first:** one image of the whole visible page with numbered marks, not one cut per mark, so that the agent sees the context. Proposed by the user (image) and agreed (whole page).
- **Attached like a pasted image, without the clipboard:** the user asked for the image to arrive as when an image is pasted, not as a written path. Pasting the path gives that result: with 1 image each on macOS, Claude Code 2.1.358, Codex 0.180.0 and Grok Build 1.0.116 showed `[Image #1]`, OpenCode 2.6.7 `[Image 1]` and Antigravity 1.6.3 `1 media attached`. Replacing the clipboard and sending Ctrl+V was rejected, because it would destroy what the user had copied. An agent that stops doing this would show the path, which it can still open.
- **Quotes around a path with a space:** measured with image and text in one write after typed text: all five attach a path without a space and one in double quotes, in the right order; Codex and Antigravity do not attach a path with a bare space. A backslash works too, but not on Windows, where user names with a space are common.
- **Comment at each mark:** a comment field opens with every mark and may stay empty, so both habits work: commenting at once, or marking all first. Agreed with the user.
- **Name of the element:** the text carries the kind and label of a marked element. A selector was tried and removed: on real pages it is often a generated id that tells neither the user nor the agent anything, and the number in the image is enough. Decided by the user.
- **Never sent by Made:** the user reviews and completes the message, then presses Enter.
- **Frozen in the panel only:** the page itself goes on, so that the agent is not disturbed. The names of the elements are read when the mode starts, and an answer for another address or size is dropped. A page that scrolls in the few milliseconds between can still give a name of its neighbour; the picture shows the right place.
- **Page text is untrusted:** a page can choose its button's label. Made cuts and cleans it, and it reaches the agent only in a message the user can read first.
- **Marks belong to a tab:** the message goes into that tab's terminal, so another tab that shows the same conversation has its own.
- **Tested by hand on macOS only:** Linux and Windows run the same code and the automatic tests; whether each agent attaches a pasted path there is not measured. On macOS, comments made on a real page in the panel arrived in all five, as one attached image and the text after what was typed, unsent.
