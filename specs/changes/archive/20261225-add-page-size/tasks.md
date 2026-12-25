# Tasks: add-page-size

Readiness: `analyze` must pass before implementation; review runs `verify` against the persisted spec.

## Global constraints

- Core files do not name integrations; nothing about pages in logs; UI texts in English; an idle Made runs no frames.
- No new dependency, no change to the plugins, the skill or the `agent-browser` pin.

## 1. Who sets the size (executor: main)

- [x] 1.1 `Sizing` in `browser/viewport.rs`, one per browser in `Shared`, replaces `ViewportFit`: it takes the size that each `status` of the stream tells, knows the sizes Made asked for, and gives the size to ask for next. Nothing is asked before the first `status` of a connection, so that opening the panel changes nothing the agent set. Reset when the browser ends. Unit tests: follow, settle, agent, tidy-up, choice while the stream is away, new browser.
- [x] 1.2 Live test with a real Chrome: a phone that the agent emulates survives opening and resizing; a choice of the user applies; putting the size back lets the page follow again.

## 2. Panel (executor: main)

- [x] 2.1 `browser/size_view.rs`: the size in the toolbar, the menu, the custom fields and `Rotate`. Tests: keyboard reach at 720×480, menu choices, refused custom size, the agent's mark, narrow toolbar, address still usable.

Checkpoint: every scenario of AB-15 has a passing test.

## 3. Delivery (executor: main)

- [x] 3.1 Wiki: `ui/layout-and-controls.md`, `operations/update-agent-browser.md` (measured device sizes, default size).
- [x] 3.2 Look at it in a driven app with a real agent; independent review; full CI on the three systems.
