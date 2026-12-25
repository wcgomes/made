# Tasks: add-page-feedback

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints

- OS-specific code only in `made-platform`; core files do not name integrations; no unit test uses the real home (`isolated`).
- Nothing about pages in logs or diagnostics: no address, label, comment or image.
- No new dependency, no change to the plugins, the skill or the `agent-browser` pin.
- Page scripts run through the CLI's `eval`, as Copy does, off the UI thread.
- UI texts in English. Judge fluidity only with release builds.

## Interfaces

- 1.1 produces, in `browser/feedback.rs`: `Element { rect, kind, label, selector }`, `Elements::parse(reply) -> Option<Elements>`, `Elements::at(point) -> Option<&Element>` in the page's own points, and `Task::Elements(request)`, whose answer waits in `Shared` under the request's number.
- 1.2 produces `Feedback` (frozen image, page size, address, elements, marks, open comment) with `mark`, `remove`, `text(bracketed) -> String` and `picture() -> ClipboardImage`; used by 2.1 and 2.2.
- 1.3 produces `TerminalPane::paste_image_and_text(path, text, log) -> bool`, one write for both pastes that is not noted as an Enter (`input_submitted`), and `TerminalPane::takes_paste_lines() -> bool`.

## 1. Data

- [x] 1.1 The page's elements at the moment the mode starts: one script that asks which element is on top at the points of a grid of at most 6000 points, also in open shadow roots and frames of the same origin, takes the nearest small control instead of what is inside it, and returns each found element once with its visible part, kind, label and selector. It never reads the value of a field. An answer after 1 s, or to an earlier request, is not used; marks clicked while it is awaited get their element when it arrives. Tests with recorded answers, a broken and an oversized one, and an `#[ignore]` test with a real Chrome: button, link in a shadow root, frame, overlay, icon. (path: `crates/made-app/src/browser/{feedback,tasks,mod}.rs`) (executor: main)
- [x] 1.2 Marks, numbering, the text and the marked picture, drawn on the frozen pixels with a casing that shows on light and dark. Tests: numbering after a removal, hostile labels and addresses, with and without bracketed paste, pixels of a mark at density 1 and 2 and at the image's edge. (path: `crates/made-app/src/browser/feedback.rs`) (executor: main)
- [x] 1.3 Try first with the five agents that image and text in one write arrive in order, also from a folder with a space in its path; if one does not, take the text first or stop and decide. Pasting image and text in one write; the image is saved by `save_clipboard_image_png` off the UI thread. Tests with a recording transport: bytes with and without bracketed paste, no Enter and no `input_submitted_at`, a terminal that takes no input gets neither (both are one entry of the queue). (path: `crates/made-app/src/terminal_view.rs`) (executor: main)

## 2. Panel

- [x] 2.1 The mode: toolbar button with its own glyph, frozen image, hover outline, click, drag, badges, comment field, removal, question before discarding, keyboard and accessible names, one feedback per tab and browser, kept while another conversation is shown; no viewport change, streaming goes on as for a page on screen. Tests per scenario of AB-13 with `Pretend`, and pictures at 720×480 and 1280×800, split and full. (path: `crates/made-app/src/browser/{feedback_view,view,mod}.rs`, `crates/made-app/src/theme.rs`) (executor: main)
- [x] 2.2 `Add to message`: background save, paste, split when the terminal was covered, keyboard to the terminal, failures shown with the marks kept, disabled after the program ended. Tests per scenario of AB-14. (path: `crates/made-app/src/browser/feedback_view.rs`) (executor: main)

## Checkpoint
- [x] AB-13 and AB-14 scenarios have a passing test; existing browser, UI and idle tests pass.

## 3. Real agents and delivery

- [x] 3.1 In driven tabs, without sending: typed text, then the feedback made in the panel, in each of the five agents. (executor: main)
- [x] 3.2 `PRIVACY.md`, `README.md` where it describes the browser, `wiki/architecture.md`, `wiki/security.md` (page text in a message), and in `wiki/integration/adding-an-integration.md` that an agent must attach a pasted image path. (executor: main)
- [ ] 3.3 Full suite, clippy, formatting; independent review with the lenses security, verification and experience; CI on the three systems. State what was seen only in CI. (executor: main)
