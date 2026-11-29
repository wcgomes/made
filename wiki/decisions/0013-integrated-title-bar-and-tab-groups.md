# 0013: Integrated Title Bar and Tab Groups

**Status:** Accepted; implemented and archived (manual platform checks pending).

## Context

The OS title bar sat above the floating header and tabs could not be reordered or grouped. The change unifies the header band with the title bar and adds drag reorder and groups.

## Decision

- Tab order and groups live in the pure slot model [`tab_strip.rs`](../../crates/made-app/src/tab_strip.rs). `AppModel.workspaces` stays in creation order, so process ownership is not coupled to presentation. Groups and order are not persisted.
- The header band is the title bar on every screen. macOS keeps decorations with a transparent title bar and native traffic lights; Windows and Linux are undecorated with app-drawn caption buttons and a resize ring. Linux stays square with a 1px outline while floating.
- Windows Snap Layouts (maximize-button hover) is deferred.
- Rejected: keeping the OS title bar restyled (cannot unify with the strip); custom `WM_NCCALCSIZE` on Windows (larger unvalidated surface than winit's undecorated path); `with_decorations(false)` on macOS (loses traffic lights, native resize, fullscreen); a flat group tag on `workspaces` (fragile index math); egui `DragAndDrop` payloads (no zones or cancel).

## Consequences

- Real-mouse behavior on macOS and all real-OS behavior on Windows and Linux are not validated; only geometry and egui-driven tests run in CI.
- egui hit-testing and macOS drag gotchas shape the implementation: [CI Platform Quirks](../testing/ci-platform-quirks.md#window-chrome-and-egui-hit-testing).

## Evidence

Contract: merged into [`specs/made-ui-ux.md`](../../specs/made-ui-ux.md) and [`specs/opencode-session-follow.md`](../../specs/opencode-session-follow.md); archived change [`20261129-tab-groups-integrated-titlebar`](../../specs/changes/archive/20261129-tab-groups-integrated-titlebar/spec.md). Rationale and risks: its [`design.md`](../../specs/changes/archive/20261129-tab-groups-integrated-titlebar/design.md). Layout summary: [Layout and Controls](../ui/layout-and-controls.md#integrated-title-bar).
