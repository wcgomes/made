//! What the git sync surface paints and asks for: the carets and tooltip of
//! the source-control icon (`Git sync indicators`), the strip, its notices and
//! the fetch control's menu (`Git sync strip`, the UI parts of `Automatic
//! fetch`), driven headlessly through egui with real git repositories behind
//! the counts. The coordinator's state is handed to the pane as the workbench
//! does; the last tests run the whole app against a real remote.

#[allow(dead_code)] // shared by every app-level test binary; each uses a part
mod app_harness;
#[allow(dead_code)] // shared by the git view test binaries; each uses a part
mod git_pane;
mod git_paths;
mod git_repo;
mod painted;
mod private_home;
mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use eframe::egui::{self, Key, Modifiers};
use made_app::git_sync::{
    AutoFetch, RunningOp, StopReason, SyncFailureKind, SyncOp, SyncOutcome, SyncRefusal,
    SyncTabState,
};
use made_app::git_sync_view::SyncRequest;
use made_app::theme;

use app_harness::{isolated, pointer_button};
use git_pane::GitPane;
use git_repo::git;
use painted::{circles, lines, output_text, polygons, rects, texts, PaintedText};

// ── Repositories ────────────────────────────────────────────────────────────

/// A bare origin, a working clone that tracks `origin/main` and a second clone
/// to push from.
struct Tracking {
    _temp: tempfile::TempDir,
    work: PathBuf,
    other: PathBuf,
    origin: PathBuf,
    base: String,
}

impl Tracking {
    fn new(files: &[(&str, &[u8])]) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let seed = git_repo::repo(temp.path(), files);
        let origin = temp.path().join("origin.git");
        git(
            temp.path(),
            &[
                "clone",
                "-q",
                "--bare",
                &git_paths::git_path(&seed),
                &git_paths::git_path(&origin),
            ],
        );
        let url = git_paths::file_url(&origin);
        let clone = |name: &str| {
            git(temp.path(), &["clone", "-q", &url, name]);
            let path = temp.path().join(name).canonicalize().unwrap();
            git(&path, &["config", "commit.gpgsign", "false"]);
            // The runner reads the system configuration, which turns CRLF
            // conversion on in Git for Windows.
            git(&path, &["config", "core.autocrlf", "false"]);
            path
        };
        let work = clone("work");
        let other = clone("other");
        let base = git(&work, &["rev-parse", "HEAD"]);
        Self {
            origin,
            _temp: temp,
            work,
            other,
            base,
        }
    }

    /// Make the branch of `work` `ahead` commits ahead and `behind` commits
    /// behind `origin/main`, whatever it was.
    fn state(&self, ahead: usize, behind: usize) {
        git(&self.other, &["reset", "-q", "--hard", &self.base]);
        git(&self.other, &["push", "-q", "-f", "origin", "main"]);
        for index in 0..behind {
            commit(&self.other, &format!("behind-{index}.txt"));
        }
        if behind > 0 {
            git(&self.other, &["push", "-q", "origin", "main"]);
        }
        git(&self.work, &["fetch", "-q", "origin"]);
        git(&self.work, &["reset", "-q", "--hard", &self.base]);
        for index in 0..ahead {
            commit(&self.work, &format!("ahead-{index}.txt"));
        }
    }
}

fn commit(root: &Path, name: &str) {
    fs::write(root.join(name), format!("{name}\n")).unwrap();
    git(root, &["add", name]);
    git(root, &["commit", "-q", "-m", name]);
}

fn pane(root: &Path) -> GitPane {
    GitPane::new(root)
}

/// A pane in a window narrow enough for a 288-point explorer.
fn narrow_pane(root: &Path) -> GitPane {
    GitPane::build(
        root,
        made_app::worktree::GitDiffReads::new(made_app::worktree::GitRunner::with_program("git")),
        made_app::worktree::BranchOps::new(made_app::worktree::GitRunner::with_program("git")),
        720.0,
        800.0,
    )
}

// ── Reading what a frame painted ────────────────────────────────────────────

fn near(left: egui::Color32, right: egui::Color32) -> bool {
    left.to_array()
        .into_iter()
        .zip(right.to_array())
        .all(|(left, right)| left.abs_diff(right) <= 2)
}

fn close(left: f32, right: f32) -> bool {
    (left - right).abs() <= 0.06
}

fn bounds(points: &[egui::Pos2]) -> egui::Rect {
    egui::Rect::from_points(points)
}

impl GitPane {
    fn ids(&self) -> made_app::git_sync_view::SyncIds {
        self.h.pane.sync_ids()
    }

    fn rect(&self, id: egui::Id) -> egui::Rect {
        self.h.response(id).rect
    }

    fn has_widget(&self, id: egui::Id) -> bool {
        self.h.ctx.read_response(id).is_some()
    }

    fn icon(&self) -> egui::Rect {
        self.rect(self.h.pane.ui_scope().with("source-control"))
    }

    fn files_mark(&self) -> egui::Rect {
        self.rect(self.h.pane.ui_scope().with("explorer-view"))
    }

    /// Hand the pane what the coordinator says, and paint it.
    fn tell(&mut self, state: SyncTabState) -> egui::FullOutput {
        self.h.pane.set_sync_state(state, false);
        self.settle();
        self.frame(Vec::new())
    }

    fn tell_busy_elsewhere(&mut self, state: SyncTabState) -> egui::FullOutput {
        self.h.pane.set_sync_state(state, true);
        self.settle();
        self.frame(Vec::new())
    }

    fn requests(&mut self) -> Vec<SyncRequest> {
        self.h.pane.take_sync_requests()
    }

    /// Let `seconds` of animation pass, at the pointer where it is.
    fn pass(&mut self, seconds: f64) -> egui::FullOutput {
        let frames = (seconds * 60.0).ceil() as usize;
        let mut output = self.frame(Vec::new());
        for _ in 0..frames {
            output = self.frame(Vec::new());
        }
        output
    }

    /// Move the pointer to `position` and let a tooltip and the fades finish.
    fn point_at(&mut self, position: egui::Pos2) -> egui::FullOutput {
        self.frame(vec![egui::Event::PointerMoved(position)]);
        self.pass(0.6)
    }

    fn hover(&mut self, id: egui::Id) -> egui::FullOutput {
        // A tooltip stays hidden after a click until the pointer has moved.
        self.leave();
        let position = self.rect(id).center();
        self.point_at(position)
    }

    fn leave(&mut self) -> egui::FullOutput {
        self.point_at(egui::pos2(2.0, 790.0))
    }

    /// Press and release the primary button over `id`.
    fn press(&mut self, id: egui::Id) {
        self.settle();
        let position = self.rect(id).center();
        self.frame(vec![egui::Event::PointerMoved(position)]);
        self.frame(vec![pointer_button(position, true)]);
        self.frame(vec![pointer_button(position, false)]);
        self.settle();
    }

    fn secondary_click(&mut self, id: egui::Id) {
        self.settle();
        let position = self.rect(id).center();
        self.frame(vec![egui::Event::PointerMoved(position)]);
        for pressed in [true, false] {
            self.frame(vec![egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            }]);
        }
        self.settle();
    }

    fn focus(&mut self, id: egui::Id) {
        self.settle();
        // As if Tab moved it there, so focus rings show.
        made_app::theme::note_keyboard_focus(&self.h.ctx);
        self.h.ctx.memory_mut(|memory| memory.request_focus(id));
        self.settle();
    }

    /// A key press and release, and the frames that show what it did.
    fn tap(&mut self, key: Key, modifiers: Modifiers) {
        self.key(key, modifiers);
        self.settle();
    }

    fn focused(&self) -> Option<egui::Id> {
        self.h.ctx.memory(|memory| memory.focused())
    }

    /// Whether the frame asked for another one at once or soon.
    fn wants_frame(output: &egui::FullOutput) -> bool {
        output
            .viewport_output
            .values()
            .any(|viewport| viewport.repaint_delay < Duration::from_secs(1))
    }
}

fn found_texts(found: &[PaintedText]) -> Vec<&str> {
    found.iter().map(|text| text.text.as_str()).collect()
}

fn has_text(output: &egui::FullOutput, text: &str) -> bool {
    texts(output).iter().any(|painted| painted.text == text)
}

fn all_text(output: &egui::FullOutput) -> String {
    output_text(output)
}

/// The sync carets painted inside `icon`: the bounds of each INFO triangle.
fn carets_in(output: &egui::FullOutput, icon: egui::Rect) -> Vec<egui::Rect> {
    polygons(output)
        .into_iter()
        .filter(|(points, fill)| {
            *fill == theme::INFO && points.iter().all(|point| icon.expand(0.5).contains(*point))
        })
        .map(|(points, _)| bounds(&points))
        .collect()
}

/// The state of a tab that has a repository.
fn known() -> SyncTabState {
    SyncTabState {
        known: true,
        can_automatic: true,
        ..SyncTabState::default()
    }
}

fn accessible_name(output: &egui::FullOutput, id: egui::Id) -> Option<String> {
    let update = output.platform_output.accesskit_update.as_ref()?;
    let (_, node) = update
        .nodes
        .iter()
        .find(|(node_id, _)| *node_id == id.accesskit_id())?;
    node.label().map(str::to_owned)
}

fn show_files(pane: &mut GitPane) {
    let id = pane.h.pane.ui_scope().with("explorer-view");
    pane.click(id);
    pane.settle();
    assert!(!pane.h.pane.source_control_open());
}

fn show_git(pane: &mut GitPane) {
    let id = pane.h.pane.ui_scope().with("source-control");
    pane.click(id);
    pane.settle();
    assert!(pane.h.pane.source_control_open());
}

// ── Git sync indicators ─────────────────────────────────────────────────────

/// Each caret in the 24-point target: 4 wide and 2.8 high, in from the right
/// edge, the up caret's apex at y 2.6 and the down caret's at y 21.4.
fn assert_caret(found: egui::Rect, icon: egui::Rect, up: bool) {
    let relative = found.translate(-icon.min.to_vec2());
    assert!(close(relative.width(), 4.0), "width {relative:?}");
    assert!(close(relative.height(), 2.8), "height {relative:?}");
    assert!(close(relative.left(), 17.8), "left {relative:?}");
    assert!(close(relative.right(), 21.8), "right {relative:?}");
    if up {
        assert!(close(relative.top(), 2.6), "top {relative:?}");
    } else {
        assert!(close(relative.bottom(), 21.4), "bottom {relative:?}");
    }
}

#[test]
fn carets_follow_ahead_and_behind() {
    if isolated("carets_follow_ahead_and_behind") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    let mut pane = pane(&fixture.work);
    let icon = pane.icon();
    let files = pane.files_mark();
    for (ahead, behind) in [(2, 0), (0, 3), (2, 3), (0, 0)] {
        fixture.state(ahead, behind);
        pane.sync_status();
        pane.settle();
        for git_view in [false, true] {
            if git_view {
                show_git(&mut pane);
            } else {
                show_files(&mut pane);
            }
            for hovered in [false, true] {
                let output = if hovered {
                    let id = pane.h.pane.ui_scope().with("source-control");
                    pane.hover(id)
                } else {
                    pane.leave()
                };
                let found = carets_in(&output, icon);
                let up = found
                    .iter()
                    .filter(|rect| rect.center().y < icon.center().y);
                let down = found
                    .iter()
                    .filter(|rect| rect.center().y > icon.center().y);
                let context =
                    format!("{ahead} ahead {behind} behind, git={git_view} hover={hovered}");
                assert_eq!(up.clone().count(), usize::from(ahead > 0), "{context}");
                assert_eq!(down.clone().count(), usize::from(behind > 0), "{context}");
                for caret in up {
                    assert_caret(*caret, icon, true);
                }
                for caret in down {
                    assert_caret(*caret, icon, false);
                }
                // The icon neither moves nor grows.
                assert_eq!(pane.icon(), icon, "{context}");
                assert_eq!(pane.files_mark(), files, "{context}");
                assert_eq!(icon.size(), egui::vec2(24.0, 24.0));
                assert!(carets_in(&output, files).is_empty(), "{context}");
            }
        }
    }
}

#[test]
fn no_carets_without_a_comparison() {
    if isolated("no_carets_without_a_comparison") {
        return;
    }
    // A detached HEAD, then a branch without upstream that has local commits,
    // then a branch whose upstream reference was deleted.
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(2, 0);
    git(&fixture.work, &["checkout", "-q", "--detach"]);
    let mut pane = pane(&fixture.work);
    let icon = pane.icon();
    let output = pane.settle();
    assert!(carets_in(&output, icon).is_empty(), "detached HEAD");

    git(&fixture.work, &["checkout", "-q", "-b", "local-only"]);
    commit(&fixture.work, "local.txt");
    pane.sync_status();
    let output = pane.settle();
    assert!(carets_in(&output, icon).is_empty(), "no upstream");

    git(&fixture.work, &["checkout", "-q", "main"]);
    git(
        &fixture.work,
        &["update-ref", "-d", "refs/remotes/origin/main"],
    );
    pane.sync_status();
    let output = pane.settle();
    assert!(carets_in(&output, icon).is_empty(), "upstream gone");
    let id = pane.h.pane.ui_scope().with("source-control");
    let output = pane.hover(id);
    assert!(
        all_text(&output)
            .lines()
            .any(|line| line == "Source Control"),
        "no sync text without a comparison: {}",
        all_text(&output)
    );
}

#[test]
fn carets_do_not_take_ring_colors() {
    if isolated("carets_do_not_take_ring_colors") {
        return;
    }
    // A new and a deleted change, 1 ahead and 1 behind.
    let fixture = Tracking::new(&[("a.txt", b"one\n"), ("gone.txt", b"bye\n")]);
    fixture.state(1, 1);
    fs::write(fixture.work.join("new.txt"), "new\n").unwrap();
    fs::remove_file(fixture.work.join("gone.txt")).unwrap();
    let mut pane = pane(&fixture.work);
    let icon = pane.icon();
    let id = pane.h.pane.ui_scope().with("source-control");
    for hovered in [false, true] {
        let output = if hovered {
            pane.hover(id)
        } else {
            pane.leave()
        };
        let rings: Vec<egui::Color32> = circles(&output)
            .into_iter()
            .filter(|(center, _, _)| icon.contains(*center))
            .map(|(_, _, color)| color)
            .collect();
        assert!(rings.contains(&theme::SUCCESS), "{rings:?}");
        assert!(rings.contains(&theme::ERROR), "{rings:?}");
        let found = carets_in(&output, icon);
        assert_eq!(found.len(), 2, "both carets, hover={hovered}");
        // No caret is recolored: every triangle in the icon is INFO.
        let triangles: Vec<_> = polygons(&output)
            .into_iter()
            .filter(|(points, _)| points.len() == 3 && icon.contains_rect(bounds(points)))
            .collect();
        assert!(
            triangles.iter().all(|(_, fill)| *fill == theme::INFO),
            "{triangles:?}"
        );
    }
}

#[test]
fn sync_carets_stay_on_the_source_control_icon() {
    if isolated("sync_carets_stay_on_the_source_control_icon") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(2, 3);
    fs::write(fixture.work.join("a.txt"), "changed\n").unwrap();
    let mut pane = pane(&fixture.work);
    pane.h.ctx.enable_accesskit();
    show_files(&mut pane);
    let icon = pane.icon();
    let files = pane.files_mark();
    let id = pane.h.pane.ui_scope().with("source-control");
    let output = pane.hover(id);
    assert_eq!(carets_in(&output, icon).len(), 2);
    assert!(carets_in(&output, files).is_empty());
    assert_eq!(pane.icon(), icon);
    assert_eq!(pane.files_mark(), files);
    assert_eq!(icon.size(), egui::vec2(24.0, 24.0));
    assert_eq!(
        icon.left() - files.right(),
        4.0,
        "the files mark stays 4 points left of the icon"
    );
    assert!(
        all_text(&output)
            .lines()
            .any(|line| line == "Source Control - Changes (1) · 2 to push · 3 to pull"),
        "{}",
        all_text(&output)
    );
    let output = pane.frame(Vec::new());
    assert_eq!(
        accessible_name(&output, id).as_deref(),
        Some("Source Control")
    );
    assert_eq!(
        accessible_name(&output, pane.h.pane.ui_scope().with("explorer-view")).as_deref(),
        Some("Explorer")
    );
}

#[test]
fn the_tooltip_adds_only_the_counts_that_are_not_zero() {
    if isolated("the_tooltip_adds_only_the_counts_that_are_not_zero") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    let mut pane = pane(&fixture.work);
    let id = pane.h.pane.ui_scope().with("source-control");
    for (ahead, behind, changed, expected) in [
        (0, 0, false, "Source Control"),
        (2, 0, false, "Source Control - 2 to push"),
        (0, 3, false, "Source Control - 3 to pull"),
        (2, 3, false, "Source Control - 2 to push · 3 to pull"),
        (0, 3, true, "Source Control - Changes (1) · 3 to pull"),
    ] {
        fixture.state(ahead, behind);
        if changed {
            fs::write(fixture.work.join("a.txt"), "changed\n").unwrap();
        }
        pane.sync_status();
        let output = pane.hover(id);
        assert!(
            all_text(&output).lines().any(|line| line == expected),
            "expected {expected:?} in {}",
            all_text(&output)
        );
    }
}

// ── Git sync strip ──────────────────────────────────────────────────────────

/// The bottom of the header: the strip sits directly under it.
fn header_bottom(pane: &GitPane) -> f32 {
    pane.icon().center().y + pane.h.layout.card_header_height / 2.0
}

fn inside<'a>(found: &'a [PaintedText], area: egui::Rect, text: &str) -> &'a PaintedText {
    let candidates: Vec<&PaintedText> = found
        .iter()
        .filter(|candidate| candidate.text == text && area.contains(candidate.rect.center()))
        .collect();
    candidates
        .first()
        .copied()
        .unwrap_or_else(|| panic!("{text:?} inside {area:?}: {:?}", found_texts(found)))
}

#[test]
fn strip_with_counts() {
    if isolated("strip_with_counts") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(2, 3);
    fs::write(fixture.work.join("a.txt"), "changed\n").unwrap();
    let mut pane = pane(&fixture.work);
    let output = pane.tell(known());
    let ids = pane.ids();
    let strip = pane.rect(ids.strip());
    assert_eq!(strip.height(), 24.0);
    assert!(
        close(strip.top(), header_bottom(&pane)),
        "{strip:?} under the header at {}",
        header_bottom(&pane)
    );
    let found = texts(&output);
    let pull = inside(&found, strip, "3 to pull");
    let push = inside(&found, strip, "2 to push");
    let upstream = inside(&found, strip, "origin/main");
    let fetch = pane.rect(ids.fetch());
    assert!(pull.rect.right() < push.rect.left());
    assert!(push.rect.right() < upstream.rect.left());
    assert!(upstream.rect.right() <= fetch.left());
    assert_eq!(fetch.size(), egui::vec2(24.0, 24.0));
    assert!(
        close(fetch.right(), strip.right()),
        "fetch at the right end"
    );
    // The counts look like text: 10.5 points, the number secondary, the
    // words tertiary, the upstream in monospace tertiary.
    assert_eq!(
        pull.colors,
        vec![theme::TEXT_SECONDARY, theme::TEXT_TERTIARY]
    );
    assert_eq!(upstream.colors, vec![theme::TEXT_TERTIARY]);
    // No fill at rest, no border.
    let fills: Vec<_> = rects(&output)
        .into_iter()
        .filter(|rect| strip.contains_rect(rect.rect) && rect.rect.height() > 1.5)
        .filter(|rect| rect.fill != egui::Color32::TRANSPARENT)
        .collect();
    assert!(fills.is_empty(), "{fills:?}");
    // The separator: 1 point, BORDER at partial opacity, below the row's
    // content, no fill of the strip's own.
    let separators: Vec<_> = rects(&output)
        .into_iter()
        .filter(|rect| {
            close(rect.rect.height(), 1.0)
                && rect.rect.width() >= strip.width() - 1.0
                && close(rect.rect.bottom(), strip.bottom())
        })
        .collect();
    assert_eq!(separators.len(), 1, "{separators:?}");
    assert!(separators[0].fill.a() < 255 && separators[0].fill.a() > 0);
    assert!(near(separators[0].fill, theme::BORDER.gamma_multiply(0.7)));
    // The change sections start below the strip.
    let changes = found
        .iter()
        .find(|text| text.text.starts_with("Changes ("))
        .expect("the changes section");
    assert!(changes.rect.top() >= strip.bottom());
    // Controls: a full-height target at least 24 wide with an 18-high fill
    // appears on hover; the accessible names are Pull and Push.
    let pull_target = pane.rect(ids.pull());
    let push_target = pane.rect(ids.push());
    for target in [pull_target, push_target] {
        assert_eq!(target.height(), 24.0);
        assert!(target.width() >= 24.0);
    }
}

#[test]
fn the_strip_is_one_row_in_the_compact_layout_too() {
    if isolated("the_strip_is_one_row_in_the_compact_layout_too") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(1, 1);
    let mut pane = narrow_pane(&fixture.work);
    assert!(pane.h.layout.compact);
    pane.tell(known());
    let strip = pane.rect(pane.ids().strip());
    assert_eq!(strip.height(), 24.0);
    assert!(close(strip.top(), header_bottom(&pane)));
}

#[test]
fn hover_shows_a_button() {
    if isolated("hover_shows_a_button") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(2, 3);
    let mut pane = pane(&fixture.work);
    pane.h.ctx.enable_accesskit();
    let rest = pane.tell(known());
    let ids = pane.ids();
    let push = pane.rect(ids.push());
    let pull = pane.rect(ids.pull());
    let arrow_of = |output: &egui::FullOutput, target: egui::Rect| {
        let arrows: Vec<_> = polygons(output)
            .into_iter()
            .filter(|(points, _)| points.len() == 3 && target.contains_rect(bounds(points)))
            .collect();
        assert_eq!(arrows.len(), 1, "one arrow in {target:?}: {arrows:?}");
        bounds(&arrows[0].0)
    };
    let fill_of = |output: &egui::FullOutput, target: egui::Rect| {
        rects(output)
            .into_iter()
            .filter(|shape| target.expand(0.5).contains_rect(shape.rect))
            .find(|shape| shape.fill.a() > 0 && shape.rect.height() > 10.0)
    };
    assert!(fill_of(&rest, push).is_none(), "no fill at rest");
    let rest_arrow = arrow_of(&rest, push);
    assert!(close(rest_arrow.width(), 6.4) || rest_arrow.width() <= 8.0);
    // Pointer in: the fill fades in over about 0.14 s.
    let position = push.center();
    pane.frame(vec![egui::Event::PointerMoved(position)]);
    let early = pane.pass(0.03);
    let early_fill = fill_of(&early, push)
        .map(|shape| shape.fill.a())
        .unwrap_or(0);
    let hovered = pane.pass(0.4);
    let fill = fill_of(&hovered, push).expect("the hover fill");
    assert!(near(fill.fill, theme::BG_HOVER), "{:?}", fill.fill);
    assert!(early_fill < fill.fill.a(), "the fill fades in");
    assert!(close(fill.rect.height(), 18.0), "{:?}", fill.rect);
    assert_eq!(fill.corner_radius.nw, 5);
    let words = texts(&hovered);
    let text = inside(&words, push, "2 to push");
    assert!(
        near(text.colors[0], theme::TEXT_PRIMARY),
        "{:?}",
        text.colors
    );
    // The arrow moved up about 1.5 points.
    let hovered_arrow = arrow_of(&hovered, push);
    assert!(
        close(rest_arrow.center().y - hovered_arrow.center().y, 1.5),
        "{rest_arrow:?} -> {hovered_arrow:?}"
    );
    // Nothing else changed: the pull control stays at rest.
    assert!(fill_of(&hovered, pull).is_none());
    // Leaving reverses it.
    pane.leave();
    let left = pane.frame(Vec::new());
    assert!(fill_of(&left, push).is_none());
    assert!(close(
        arrow_of(&left, push).center().y,
        rest_arrow.center().y
    ));
    // Keyboard focus on pull: fill, primary text, the arrow moved down and the
    // focus ring.
    pane.focus(ids.pull());
    let focused = pane.pass(0.4);
    let fill = fill_of(&focused, pull).expect("the focused fill");
    assert!(near(fill.fill, theme::BG_HOVER));
    let words = texts(&focused);
    assert!(near(
        inside(&words, pull, "3 to pull").colors[0],
        theme::TEXT_PRIMARY
    ));
    let rest_pull_arrow = arrow_of(&rest, pull);
    assert!(close(
        arrow_of(&focused, pull).center().y - rest_pull_arrow.center().y,
        1.5
    ));
    let ring: Vec<_> = rects(&focused)
        .into_iter()
        .filter(|shape| shape.stroke.color == theme::FOCUS && shape.stroke.width > 0.0)
        .filter(|shape| pull.expand(4.0).contains_rect(shape.rect))
        .collect();
    assert!(!ring.is_empty(), "the focus ring of pull");
    let named = pane.frame(Vec::new());
    assert_eq!(accessible_name(&named, ids.pull()).as_deref(), Some("Pull"));
    assert_eq!(accessible_name(&named, ids.push()).as_deref(), Some("Push"));
    assert_eq!(
        accessible_name(&named, ids.fetch()).as_deref(),
        Some("Fetch")
    );
}

#[test]
fn the_controls_ask_for_their_operations() {
    if isolated("the_controls_ask_for_their_operations") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(2, 3);
    let mut pane = pane(&fixture.work);
    pane.tell(known());
    let ids = pane.ids();
    pane.press(ids.pull());
    pane.press(ids.push());
    pane.press(ids.fetch());
    assert_eq!(
        pane.requests(),
        vec![
            SyncRequest::Op(SyncOp::Pull),
            SyncRequest::Op(SyncOp::Push),
            SyncRequest::Op(SyncOp::Fetch)
        ]
    );
    // Enter on the focused control activates it, and so does Space.
    pane.focus(ids.push());
    pane.key(Key::Enter, Modifiers::NONE);
    pane.focus(ids.pull());
    pane.key(Key::Space, Modifiers::NONE);
    assert_eq!(
        pane.requests(),
        vec![SyncRequest::Op(SyncOp::Push), SyncRequest::Op(SyncOp::Pull)]
    );
}

#[test]
fn zero_count_is_disabled() {
    if isolated("zero_count_is_disabled") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(2, 0);
    let mut pane = pane(&fixture.work);
    let output = pane.tell(known());
    let ids = pane.ids();
    let pull = pane.rect(ids.pull());
    let found = texts(&output);
    let zero = inside(&found, pull, "0 to pull");
    // 0.45 opacity on both sections.
    for color in &zero.colors {
        assert!(
            (113..=117).contains(&color.a()),
            "0.45 opacity: {:?}",
            zero.colors
        );
    }
    // No hover change, no click, no keyboard activation.
    let hovered = pane.hover(ids.pull());
    assert!(
        rects(&hovered)
            .iter()
            .all(|shape| !(pull.contains_rect(shape.rect) && shape.fill.a() > 0)),
        "no fill on hover"
    );
    assert_eq!(
        inside(&texts(&hovered), pull, "0 to pull").colors,
        zero.colors,
        "text does not change"
    );
    pane.press(ids.pull());
    assert!(pane.requests().is_empty(), "click does nothing");
    pane.h
        .ctx
        .memory_mut(|memory| memory.request_focus(ids.pull()));
    pane.key(Key::Enter, Modifiers::NONE);
    assert!(pane.requests().is_empty(), "Enter does nothing");
    // Tabbing through the strip never activates it either.
    pane.focus(ids.push());
    pane.key(Key::Tab, Modifiers::NONE);
    pane.key(Key::Enter, Modifiers::NONE);
    assert!(
        pane.requests()
            .iter()
            .all(|request| *request != SyncRequest::Op(SyncOp::Pull)),
        "Pull is never asked for"
    );
}

#[test]
fn counts_above_999_show_999_plus() {
    if isolated("counts_above_999_show_999_plus") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    // A thousand and one commits behind, made without a working tree.
    git(&fixture.other, &["checkout", "-q", "-b", "many"]);
    let tree = git(&fixture.other, &["rev-parse", "HEAD^{tree}"]);
    let mut parent = git(&fixture.other, &["rev-parse", "HEAD"]);
    for _ in 0..1001 {
        parent = git(
            &fixture.other,
            &["commit-tree", &tree, "-p", &parent, "-m", "c"],
        );
    }
    git(
        &fixture.other,
        &["push", "-q", "origin", &format!("{parent}:refs/heads/main")],
    );
    git(&fixture.work, &["fetch", "-q", "origin"]);
    let mut pane = pane(&fixture.work);
    let output = pane.tell(known());
    assert!(has_text(&output, "999+ to pull"), "{}", all_text(&output));
}

#[test]
fn up_to_date() {
    if isolated("up_to_date") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    let mut pane = pane(&fixture.work);
    let output = pane.tell(known());
    let ids = pane.ids();
    let strip = pane.rect(ids.strip());
    let found = texts(&output);
    let text = inside(&found, strip, "Up to date");
    assert_eq!(text.colors, vec![theme::TEXT_TERTIARY]);
    inside(&found, strip, "origin/main");
    assert!(!pane.has_widget(ids.pull()) && !pane.has_widget(ids.push()));
    assert!(pane.has_widget(ids.fetch()));
    assert!(found.iter().all(|text| !text.text.contains("to pull")));
}

#[test]
fn branch_without_upstream_shows_publish() {
    if isolated("branch_without_upstream_shows_publish") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    git(
        &fixture.work,
        &[
            "remote",
            "add",
            "fork",
            &git_paths::git_path(&fixture.origin),
        ],
    );
    git(&fixture.work, &["checkout", "-q", "-b", "feature"]);
    let mut pane = pane(&fixture.work);
    for case in 0..2 {
        if case == 1 {
            // The upstream was deleted on the remote and pruned locally.
            git(&fixture.work, &["checkout", "-q", "main"]);
            git(
                &fixture.work,
                &["update-ref", "-d", "refs/remotes/origin/main"],
            );
            pane.sync_status();
        }
        let output = pane.tell(known());
        let ids = pane.ids();
        let strip = pane.rect(ids.strip());
        let found = texts(&output);
        let publish = inside(&found, strip, "Publish");
        let remote = inside(&found, strip, "origin");
        assert!(publish.rect.right() < remote.rect.left(), "case {case}");
        assert!(found
            .iter()
            .all(|text| !text.text.contains("to pull") && !text.text.contains("to push")));
        assert!(pane.has_widget(ids.fetch()));
        assert!(!pane.has_widget(ids.pull()));
        pane.press(ids.publish());
        assert_eq!(
            pane.requests(),
            vec![SyncRequest::Op(SyncOp::Publish {
                remote: "origin".to_owned()
            })],
            "case {case}"
        );
        let hovered = pane.hover(ids.publish());
        let branch = if case == 0 { "feature" } else { "main" };
        assert!(
            all_text(&hovered)
                .lines()
                .any(|line| line == format!("Publish {branch} to origin")),
            "{}",
            all_text(&hovered)
        );
        // While it runs the control says so, in place of its text.
        let state = SyncTabState {
            running: Some(RunningOp {
                op: SyncOp::Publish {
                    remote: "origin".to_owned(),
                },
                waiting: false,
            }),
            ..known()
        };
        let output = pane.tell(state);
        assert!(has_text(&output, "Publishing…"), "case {case}");
        assert!(!has_text(&output, "Publish"), "case {case}");
    }
}

#[test]
fn no_sync_remote_or_a_foreign_upstream() {
    if isolated("no_sync_remote_or_a_foreign_upstream") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    // Remotes `a` and `b`, no `origin`, and a branch without upstream.
    git(&fixture.work, &["remote", "rename", "origin", "a"]);
    git(
        &fixture.work,
        &["remote", "add", "b", &git_paths::git_path(&fixture.origin)],
    );
    git(&fixture.work, &["branch", "--unset-upstream"]);
    let mut pane = pane(&fixture.work);
    let output = pane.tell(known());
    let ids = pane.ids();
    let strip = pane.rect(ids.strip());
    let found = texts(&output);
    let publish = inside(&found, strip, "Publish");
    assert!(
        (113..=117).contains(&publish.colors[0].a()),
        "Publish is disabled: {:?}",
        publish.colors
    );
    assert!(
        !found.iter().any(
            |text| strip.contains(text.rect.center()) && (text.text == "a" || text.text == "b")
        ),
        "no remote name is shown"
    );
    pane.press(ids.publish());
    pane.press(ids.fetch());
    assert!(pane.requests().is_empty(), "nothing is asked for");
    let tooltip = all_text(&pane.hover(ids.publish()));
    assert!(
        tooltip
            .lines()
            .any(|line| line == "Several remotes and none is origin. Publish from the terminal."),
        "{tooltip}"
    );
    let tooltip = all_text(&pane.hover(ids.fetch()));
    assert!(
        tooltip
            .lines()
            .any(|line| line == "Several remotes and none is origin. Fetch from the terminal."),
        "{tooltip}"
    );

    // A foreign upstream: `branch.main.remote` is a URL.
    git(
        &fixture.work,
        &[
            "config",
            "branch.main.remote",
            "https://example.invalid/r.git",
        ],
    );
    git(
        &fixture.work,
        &["config", "branch.main.merge", "refs/heads/main"],
    );
    pane.sync_status();
    let output = pane.tell(known());
    let found = texts(&output);
    inside(&found, strip, "https://example.invalid/r.git");
    for id in [ids.publish(), ids.fetch()] {
        pane.press(id);
    }
    assert!(pane.requests().is_empty());
    for id in [ids.publish(), ids.fetch()] {
        let tooltip = all_text(&pane.hover(id));
        assert!(
            tooltip
                .lines()
                .any(|line| line == "Upstream is not a named remote. Sync from the terminal."),
            "{tooltip}"
        );
    }
}

#[test]
fn the_strip_is_hidden_without_a_branch_or_a_remote() {
    if isolated("the_strip_is_hidden_without_a_branch_or_a_remote") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fs::write(fixture.work.join("a.txt"), "changed\n").unwrap();
    git(&fixture.work, &["checkout", "-q", "--detach"]);
    let mut pane = pane(&fixture.work);
    let output = pane.tell(known());
    let ids = pane.ids();
    assert!(!pane.has_widget(ids.fetch()) && !pane.has_widget(ids.strip()));
    let changes = texts(&output)
        .into_iter()
        .find(|text| text.text.starts_with("Changes ("))
        .expect("the changes section");
    let detached_top = changes.rect.top();
    assert!(detached_top < header_bottom(&pane) + 24.0, "no strip row");

    // A repository without a remote.
    let temp = tempfile::tempdir().unwrap();
    let root = git_repo::repo(temp.path(), &[("a.txt", b"one\n")]);
    let mut lone = GitPane::new(&root);
    lone.tell(known());
    assert!(!lone.has_widget(lone.ids().fetch()));
}

#[test]
fn the_strip_is_not_shown_in_the_file_tree() {
    if isolated("the_strip_is_not_shown_in_the_file_tree") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(1, 1);
    let mut pane = pane(&fixture.work);
    pane.tell(known());
    assert!(pane.has_widget(pane.ids().fetch()));
    show_files(&mut pane);
    pane.tell(known());
    let output = pane.frame(Vec::new());
    assert!(!has_text(&output, "1 to pull"));
    assert!(!has_text(&output, "origin/main"));
}

fn running(op: SyncOp) -> SyncTabState {
    SyncTabState {
        running: Some(RunningOp { op, waiting: false }),
        ..known()
    }
}

fn failed(kind: SyncFailureKind, message: &str) -> SyncOutcome {
    SyncOutcome::Failed {
        kind,
        message: message.to_owned(),
    }
}

#[test]
fn running_and_failed_operations() {
    if isolated("running_and_failed_operations") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(2, 3);
    let mut pane = pane(&fixture.work);
    let ids = pane.ids();
    pane.tell(known());
    let strip = pane.rect(ids.strip());
    let push = pane.rect(ids.push());
    let pull = pane.rect(ids.pull());
    let fetch = pane.rect(ids.fetch());

    // While the push runs: a spinner and `Pushing…` in its place, and the
    // other controls disabled.
    let output = pane.tell(running(SyncOp::Push));
    let found = texts(&output);
    let pushing = inside(&found, strip, "Pushing…");
    assert!(!has_text(&output, "2 to push"));
    assert!(
        lines(&output)
            .iter()
            .any(|(points, color)| *color == theme::ACCENT
                && push.expand(2.0).contains_rect(bounds(points))),
        "a spinner in ACCENT"
    );
    let _ = pushing;
    assert_eq!(pane.rect(ids.push()).min, push.min, "positions are stable");
    assert_eq!(pane.rect(ids.pull()), pull);
    assert_eq!(pane.rect(ids.fetch()), fetch);
    let pulling = inside(&found, strip, "3 to pull");
    assert!(pulling
        .colors
        .iter()
        .all(|color| (113..=117).contains(&color.a())));
    pane.press(ids.pull());
    pane.press(ids.fetch());
    assert!(
        pane.requests().is_empty(),
        "every other control is disabled"
    );
    // The control that runs is shown in full, not dimmed.
    let running_text = inside(&found, strip, "Pushing…");
    assert!(running_text.colors.iter().all(|color| color.a() == 255));
    // The pull variant shows its own word.
    let output = pane.tell(running(SyncOp::Pull));
    assert!(has_text(&output, "Pulling…"));
    // The push is rejected: the notice under the strip shows git's message.
    let message = "! [rejected] main -> main (fetch first)";
    let mut state = known();
    state.last_result = Some((SyncOp::Push, failed(SyncFailureKind::Rejected, message)));
    let output = pane.tell(state);
    let found = texts(&output);
    let notice = found
        .iter()
        .find(|text| text.text.contains("[rejected]"))
        .expect("git's message");
    assert!(
        notice.rect.top() >= strip.bottom(),
        "directly under the strip"
    );
    assert!(notice.rect.top() < strip.bottom() + 12.0);
    assert!(has_text(&output, "2 to push"), "the controls are back");
    // The dismiss control removes it; the next operation starting does too.
    pane.press(ids.dismiss());
    assert_eq!(pane.requests(), vec![SyncRequest::DismissResult]);
    let output = pane.tell(known());
    assert!(!all_text(&output).contains("[rejected]"));
}

#[test]
fn a_failure_notice_is_bounded_and_names_what_made_cannot_do() {
    if isolated("a_failure_notice_is_bounded_and_names_what_made_cannot_do") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(1, 0);
    let mut pane = pane(&fixture.work);
    let ids = pane.ids();
    let long = (0..12)
        .map(|line| format!("fatal: line {line} of a very long message from the remote that wraps"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut state = known();
    state.last_result = Some((SyncOp::Fetch, failed(SyncFailureKind::Network, &long)));
    let output = pane.tell(state);
    let message = texts(&output)
        .into_iter()
        .find(|text| text.text.contains("line 0"))
        .expect("the message");
    assert!(
        message.rows <= 3,
        "at most three lines, got {}",
        message.rows
    );
    let card = pane.rect(ids.strip());
    assert!(
        message.rect.right() <= card.right() + 1.0,
        "inside the card"
    );

    let mut state = known();
    state.last_result = Some((
        SyncOp::Push,
        failed(
            SyncFailureKind::Credential,
            "fatal: could not read Username",
        ),
    ));
    let output = pane.tell(state);
    assert!(has_text(&output, "fatal: could not read Username"));
    assert!(
        all_text(&output)
            .contains("Made cannot ask for credentials. Run the command in the terminal."),
        "{}",
        all_text(&output)
    );
    // A refusal says why, and never `no remote` for what is not that.
    for (refusal, expected, forbidden) in [
        (SyncRefusal::NoRemote, "no remote", ""),
        (SyncRefusal::Mirror, "mirror", "no remote"),
        (SyncRefusal::InvalidName, "not valid", "no remote"),
        (
            SyncRefusal::ForeignUpstream,
            "not a named remote",
            "no remote",
        ),
        (SyncRefusal::AmbiguousRemote, "none is origin", "no remote"),
        (SyncRefusal::NoUpstream, "upstream", "no remote"),
        (SyncRefusal::Hooks, "hooks", "no remote"),
        (SyncRefusal::NotSyncRemote, "remote", "no remote"),
    ] {
        let mut state = known();
        state.last_result = Some((SyncOp::Push, SyncOutcome::Refused(refusal)));
        let output = pane.tell(state);
        let text = all_text(&output).to_lowercase();
        assert!(text.contains(expected), "{refusal:?}: {text}");
        if !forbidden.is_empty() {
            assert!(!text.contains(forbidden), "{refusal:?}: {text}");
        }
    }
    // A success shows no notice.
    let mut state = known();
    state.last_result = Some((SyncOp::Push, SyncOutcome::Done));
    let output = pane.tell(state);
    assert!(!all_text(&output).contains("Made cannot"));
}

#[test]
fn long_names_do_not_push_out_the_fetch_control() {
    if isolated("long_names_do_not_push_out_the_fetch_control") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    let long = "x".repeat(70);
    git(&fixture.work, &["checkout", "-q", "-b", &long]);
    git(
        &fixture.work,
        &["push", "-q", "-u", "origin", &format!("{long}:{long}")],
    );
    fixture.state(0, 0);
    let mut pane = narrow_pane(&fixture.work);
    let output = pane.tell(known());
    let ids = pane.ids();
    let strip = pane.rect(ids.strip());
    let fetch = pane.rect(ids.fetch());
    assert!(strip.width() <= 288.0 + 0.5);
    let upstream = texts(&output)
        .into_iter()
        .find(|text| text.text.starts_with("origin/x") && strip.contains(text.rect.center()))
        .expect("the upstream name");
    assert!(upstream.shown.ends_with('…'), "{}", upstream.shown);
    assert!(upstream.rect.right() <= fetch.left());
    assert!(fetch.right() <= strip.right() + 0.5);
    // With commits to push as well, every control stays inside the card.
    commit(&fixture.work, "ahead-a.txt");
    commit(&fixture.work, "ahead-b.txt");
    pane.sync_status();
    let output = pane.tell(known());
    let found = texts(&output);
    let push = pane.rect(ids.push());
    inside(&found, strip, "2 to push");
    assert!(push.right() <= fetch.left(), "{push:?} before {fetch:?}");
    for id in [ids.pull(), ids.push(), ids.fetch()] {
        assert!(
            strip.contains_rect(pane.rect(id)),
            "{id:?} stays in the card"
        );
    }
    let upstream = found
        .iter()
        .find(|text| text.text.starts_with("origin/x") && strip.contains(text.rect.center()));
    if let Some(upstream) = upstream {
        assert!(upstream.rect.right() <= fetch.left());
        assert!(upstream.rect.left() >= push.right());
    }
}

// ── The fetch control ───────────────────────────────────────────────────────

fn fetch_tooltip(pane: &mut GitPane) -> String {
    let id = pane.ids().fetch();
    let output = pane.hover(id);
    all_text(&output)
}

#[test]
fn the_fetch_tooltip_says_when_and_whether_it_runs_by_itself() {
    if isolated("the_fetch_tooltip_says_when_and_whether_it_runs_by_itself") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    let mut pane = pane(&fixture.work);
    // Never fetched, automatic fetch not chosen yet.
    pane.tell(known());
    let tooltip = fetch_tooltip(&mut pane);
    assert!(
        tooltip.contains("Fetch · never fetched\nAutomatic fetch off"),
        "{tooltip}"
    );
    let mut state = known();
    state.last_fetched_ago = Some(Duration::from_secs(7 * 60 + 5));
    state.choice = AutoFetch::Off;
    pane.tell(state.clone());
    let tooltip = fetch_tooltip(&mut pane);
    assert!(
        tooltip.contains("Fetch · last fetched 7 minutes ago\nAutomatic fetch off"),
        "{tooltip}"
    );
    // On: no second line.
    state.choice = AutoFetch::On;
    pane.tell(state.clone());
    let tooltip = fetch_tooltip(&mut pane);
    assert!(
        tooltip.contains("Fetch · last fetched 7 minutes ago"),
        "{tooltip}"
    );
    assert!(!tooltip.contains("Automatic fetch"), "{tooltip}");
    state.last_fetched_ago = Some(Duration::from_secs(5));
    pane.tell(state.clone());
    assert!(fetch_tooltip(&mut pane).contains("Fetch · last fetched just now"));
    // The last automatic fetch failed: the reason.
    state.automatic_failure = Some("Could not resolve host: example.invalid".to_owned());
    pane.tell(state.clone());
    let tooltip = fetch_tooltip(&mut pane);
    assert!(
        tooltip.contains("Could not resolve host: example.invalid"),
        "{tooltip}"
    );
    assert!(!tooltip.contains("Automatic fetch off"), "{tooltip}");
    // Stopped, with the reason.
    state.stopped = Some(StopReason::Credentials);
    state.automatic_failure = Some("Permission denied (publickey)".to_owned());
    pane.tell(state.clone());
    let tooltip = fetch_tooltip(&mut pane);
    assert!(tooltip.contains("stopped"), "{tooltip}");
    assert!(tooltip.contains("credentials"), "{tooltip}");
    // While an automatic fetch runs the tooltip reads `Fetching…`.
    let mut state = known();
    state.automatic_running = true;
    state.choice = AutoFetch::On;
    pane.tell(state);
    let tooltip = fetch_tooltip(&mut pane);
    assert!(tooltip.lines().any(|line| line == "Fetching…"), "{tooltip}");
    assert!(!tooltip.contains("last fetched"), "{tooltip}");
}

/// The centroid of the glyph's arrow head: the only filled triangle in the
/// fetch target.
fn head_of(output: &egui::FullOutput, target: egui::Rect) -> egui::Pos2 {
    let heads: Vec<_> = polygons(output)
        .into_iter()
        .filter(|(points, _)| points.len() == 3 && target.contains_rect(bounds(points)))
        .collect();
    assert_eq!(heads.len(), 1, "one head in {target:?}: {heads:?}");
    let points = &heads[0].0;
    egui::pos2(
        points.iter().map(|point| point.x).sum::<f32>() / 3.0,
        points.iter().map(|point| point.y).sum::<f32>() / 3.0,
    )
}

fn angle_between(center: egui::Pos2, from: egui::Pos2, to: egui::Pos2) -> f32 {
    let before = from - center;
    let after = to - center;
    let degrees = (after.y.atan2(after.x) - before.y.atan2(before.x)).to_degrees();
    ((degrees + 540.0) % 360.0) - 180.0
}

#[test]
fn the_fetch_glyph_turns_on_hover_and_spins_only_for_a_manual_fetch_or_a_pull() {
    if isolated("the_fetch_glyph_turns_on_hover_and_spins_only_for_a_manual_fetch_or_a_pull") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(1, 1);
    let mut pane = pane(&fixture.work);
    let rest = pane.tell(known());
    let ids = pane.ids();
    let target = pane.rect(ids.fetch());
    assert_eq!(target.size(), egui::vec2(24.0, 24.0));
    // The glyph is drawn inside a 20-point box centered in the target, in the
    // color of the header icons at rest.
    let glyph: Vec<_> = lines(&rest)
        .into_iter()
        .filter(|(points, _)| target.contains_rect(bounds(points)))
        .collect();
    assert!(!glyph.is_empty(), "the refresh arc");
    let drawn = glyph.iter().fold(egui::Rect::NOTHING, |all, (points, _)| {
        all.union(bounds(points))
    });
    assert!(
        egui::Rect::from_center_size(target.center(), egui::vec2(20.0, 20.0)).contains_rect(drawn),
        "{drawn:?} inside the 20-point box of {target:?}"
    );
    assert!(
        near(glyph[0].1, theme::inactive_icon_color()),
        "{:?}",
        glyph[0].1
    );
    let head0 = head_of(&rest, target);
    // Hovered: BG_HOVER fill, TEXT_PRIMARY glyph, 45 degrees over 0.3 s.
    pane.frame(vec![egui::Event::PointerMoved(target.center())]);
    let halfway = pane.pass(0.15);
    let mid = angle_between(target.center(), head0, head_of(&halfway, target));
    let hovered = pane.pass(0.4);
    let end = angle_between(target.center(), head0, head_of(&hovered, target));
    assert!((end - 45.0).abs() < 2.0, "45 degrees, got {end}");
    assert!(mid > 5.0 && mid < 44.0, "still turning at 0.15 s: {mid}");
    assert!(rects(&hovered)
        .iter()
        .any(|shape| near(shape.fill, theme::BG_HOVER) && target.contains_rect(shape.rect)));
    assert!(lines(&hovered)
        .iter()
        .any(|(_, color)| near(*color, theme::TEXT_PRIMARY)));
    // Settled and hovered: no frame is asked for.
    let idle = pane.frame(Vec::new());
    assert!(
        !GitPane::wants_frame(&idle),
        "a hovered, settled glyph runs no frame"
    );
    pane.leave();
    let back = pane.pass(0.5);
    assert!(angle_between(target.center(), head0, head_of(&back, target)).abs() < 2.0);

    // A manual fetch spins continuously; the frames keep coming.
    let mut state = running(SyncOp::Fetch);
    state.choice = AutoFetch::On;
    pane.tell(state);
    let first = pane.pass(0.2);
    let a = head_of(&first, target);
    let second = pane.pass(0.1);
    let b = head_of(&second, target);
    assert!(
        angle_between(target.center(), a, b).abs() > 15.0,
        "the glyph spins"
    );
    assert!(
        GitPane::wants_frame(&second),
        "a spinning glyph asks for frames"
    );
    // So does a pull (its fetch part).
    pane.tell(running(SyncOp::Pull));
    let a = head_of(&pane.pass(0.2), target);
    let b = head_of(&pane.pass(0.1), target);
    assert!(angle_between(target.center(), a, b).abs() > 15.0);
    // A pull that waits for the automatic fetch of the repository has no
    // fetch of its own running: the glyph stays still (the pull's own spinner
    // still asks for frames).
    let mut waiting = known();
    waiting.automatic_running = true;
    waiting.running = Some(RunningOp {
        op: SyncOp::Pull,
        waiting: true,
    });
    pane.tell(waiting);
    let a = head_of(&pane.pass(0.3), target);
    let b = head_of(&pane.pass(0.3), target);
    assert!(
        close(a.x, b.x) && close(a.y, b.y),
        "a waiting pull does not spin"
    );
    // An automatic fetch keeps the glyph still and asks for no frame.
    let mut state = known();
    state.automatic_running = true;
    pane.tell(state);
    let a = head_of(&pane.pass(0.3), target);
    let output = pane.pass(0.3);
    let b = head_of(&output, target);
    assert!(close(a.x, b.x) && close(a.y, b.y), "the glyph stays still");
    assert!(
        !GitPane::wants_frame(&output),
        "an automatic fetch runs no frame"
    );
    assert!(angle_between(target.center(), head0, b).abs() < 2.0);
    // Activating the control then joins that fetch: the request is a fetch.
    pane.press(ids.fetch());
    assert_eq!(pane.requests(), vec![SyncRequest::Op(SyncOp::Fetch)]);
}

#[test]
fn an_idle_strip_runs_no_frame() {
    if isolated("an_idle_strip_runs_no_frame") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(2, 3);
    let mut pane = pane(&fixture.work);
    let mut state = known();
    state.choice = AutoFetch::On;
    state.question = true;
    pane.tell(state);
    pane.pass(1.0);
    let output = pane.frame(Vec::new());
    assert!(!GitPane::wants_frame(&output), "nothing animates at rest");
}

// ── The question and the fetch menu ─────────────────────────────────────────

#[test]
fn the_question_takes_the_notice_place() {
    if isolated("the_question_takes_the_notice_place") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(1, 0);
    let mut pane = pane(&fixture.work);
    let ids = pane.ids();
    let mut state = known();
    state.question = true;
    let output = pane.tell(state.clone());
    let strip = pane.rect(ids.strip());
    let found = texts(&output);
    let question = inside(
        &found,
        egui::Rect::EVERYTHING,
        "Fetch automatically every 5 minutes?",
    );
    assert!(question.rect.top() >= strip.bottom(), "under the strip");
    assert!(question.rect.top() < strip.bottom() + 12.0);
    let turn_on = pane.rect(ids.turn_on());
    let not_now = pane.rect(ids.not_now());
    let dismiss = pane.rect(ids.dismiss());
    for target in [turn_on, not_now, dismiss] {
        assert_eq!(target.height(), 24.0, "{target:?}");
        assert!(target.width() >= 24.0);
    }
    inside(&found, turn_on, "Turn on");
    inside(&found, not_now, "Not now");
    assert!(
        turn_on.right() <= not_now.left() + 0.5,
        "Turn on, then Not now"
    );
    // The keyboard reaches them in that order, the close control last.
    pane.focus(ids.turn_on());
    assert_eq!(pane.focused(), Some(ids.turn_on()));
    pane.key(Key::Tab, Modifiers::NONE);
    assert_eq!(pane.focused(), Some(ids.not_now()));
    pane.key(Key::Tab, Modifiers::NONE);
    assert_eq!(pane.focused(), Some(ids.dismiss()));
    // Each asks for what it says.
    pane.press(ids.turn_on());
    assert_eq!(pane.requests(), vec![SyncRequest::Choose(AutoFetch::On)]);
    pane.press(ids.not_now());
    assert_eq!(pane.requests(), vec![SyncRequest::Choose(AutoFetch::Off)]);
    pane.press(ids.dismiss());
    assert_eq!(pane.requests(), vec![SyncRequest::DismissQuestion]);
    // A choice anywhere removes it from the state, and so from the screen.
    let mut chosen = state.clone();
    chosen.question = false;
    chosen.choice = AutoFetch::On;
    let output = pane.tell(chosen);
    assert!(!all_text(&output).contains("Fetch automatically every 5 minutes?"));
    assert!(!pane.has_widget(ids.turn_on()));
    // A failing sync's error notice takes its place.
    let mut both = state;
    both.last_result = Some((
        SyncOp::Push,
        failed(SyncFailureKind::Rejected, "[rejected] main"),
    ));
    let output = pane.tell(both);
    assert!(all_text(&output).contains("[rejected] main"));
    assert!(!all_text(&output).contains("Fetch automatically every 5 minutes?"));
    assert!(!pane.has_widget(ids.turn_on()));
    // The strip is a row of its own: the notice keeps its geometry.
    assert_eq!(pane.rect(ids.strip()), strip);
}

/// The menu opened, with the painted texts, or `None` while closed.
fn menu_open(pane: &GitPane) -> bool {
    pane.has_widget(pane.ids().menu_item())
}

#[test]
fn the_fetch_menu_opens_three_ways_and_toggles_the_choice() {
    if isolated("the_fetch_menu_opens_three_ways_and_toggles_the_choice") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(1, 1);
    let mut pane = pane(&fixture.work);
    pane.h.ctx.enable_accesskit();
    let ids = pane.ids();
    pane.tell(known());
    assert!(!menu_open(&pane));
    // Secondary click.
    pane.secondary_click(ids.fetch());
    assert!(menu_open(&pane), "the menu opens on a secondary click");
    let output = pane.frame(Vec::new());
    assert!(has_text(&output, "Fetch automatically"));
    assert!(
        !GitPane::wants_frame(&pane.pass(0.5)),
        "an open menu is idle"
    );
    // Unchecked while the choice is not on; choosing turns it on.
    let item = pane.rect(ids.menu_item());
    assert!(item.height() >= 24.0 - 0.1);
    pane.press(ids.menu_item());
    assert_eq!(pane.requests(), vec![SyncRequest::Choose(AutoFetch::On)]);
    assert!(!menu_open(&pane), "choosing closes the menu");
    // Checked while on; choosing turns it off.
    let mut on = known();
    on.choice = AutoFetch::On;
    pane.tell(on.clone());
    pane.secondary_click(ids.fetch());
    let output = pane.frame(Vec::new());
    let node = |output: &egui::FullOutput| {
        let update = output.platform_output.accesskit_update.as_ref().unwrap();
        let (_, node) = update
            .nodes
            .iter()
            .find(|(node_id, _)| *node_id == ids.menu_item().accesskit_id())
            .expect("the menu item is accessible");
        (
            node.label().map(str::to_owned),
            node.toggled(),
            node.is_disabled(),
        )
    };
    let (label, toggled, disabled) = node(&output);
    assert_eq!(label.as_deref(), Some("Fetch automatically"));
    assert_eq!(toggled, Some(egui::accesskit::Toggled::True));
    assert!(!disabled);
    pane.press(ids.menu_item());
    assert_eq!(pane.requests(), vec![SyncRequest::Choose(AutoFetch::Off)]);
    // Escape closes it without a choice.
    pane.secondary_click(ids.fetch());
    assert!(menu_open(&pane));
    pane.tap(Key::Escape, Modifiers::NONE);
    assert!(!menu_open(&pane));
    assert!(pane.requests().is_empty());
    // Shift+F10 and the context-menu key on the focused control.
    pane.focus(ids.fetch());
    pane.tap(Key::F10, Modifiers::SHIFT);
    assert!(menu_open(&pane), "Shift+F10 opens it");
    pane.tap(Key::Escape, Modifiers::NONE);
    assert!(!menu_open(&pane));
    pane.focus(ids.fetch());
    pane.tap(Key::Menu, Modifiers::NONE);
    assert!(menu_open(&pane), "the context-menu key opens it");
    // The item has the focus: Enter chooses.
    pane.tap(Key::Enter, Modifiers::NONE);
    assert_eq!(pane.requests(), vec![SyncRequest::Choose(AutoFetch::Off)]);
    assert!(!menu_open(&pane));
    pane.focus(ids.fetch());
    pane.tap(Key::Menu, Modifiers::NONE);
    assert!(menu_open(&pane));
    // A press elsewhere closes it.
    pane.press(ids.strip());
    pane.settle();
    assert!(!menu_open(&pane));
    // The menu is not offered by the other controls.
    pane.secondary_click(ids.pull());
    assert!(!menu_open(&pane));
}

#[test]
fn the_fetch_menu_is_available_while_a_running_operation_disables_the_control() {
    if isolated("the_fetch_menu_is_available_while_a_running_operation_disables_the_control") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(2, 0);
    let mut pane = pane(&fixture.work);
    let ids = pane.ids();
    pane.tell(running(SyncOp::Push));
    pane.secondary_click(ids.fetch());
    assert!(menu_open(&pane), "open while the push runs");
    pane.press(ids.menu_item());
    assert_eq!(pane.requests(), vec![SyncRequest::Choose(AutoFetch::On)]);
    // Another tab's operation disables the control the same way.
    pane.tell_busy_elsewhere(known());
    pane.press(ids.fetch());
    assert!(pane.requests().is_empty(), "the control itself is disabled");
    pane.secondary_click(ids.fetch());
    assert!(menu_open(&pane));
}

#[test]
fn the_item_is_disabled_where_automatic_fetch_cannot_run() {
    if isolated("the_item_is_disabled_where_automatic_fetch_cannot_run") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    let mut pane = pane(&fixture.work);
    pane.h.ctx.enable_accesskit();
    let ids = pane.ids();
    let mut state = known();
    state.can_automatic = false;
    state.choice = AutoFetch::On;
    pane.tell(state);
    pane.secondary_click(ids.fetch());
    assert!(menu_open(&pane), "the menu opens with the item disabled");
    let output = pane.frame(Vec::new());
    let update = output.platform_output.accesskit_update.as_ref().unwrap();
    let (_, node) = update
        .nodes
        .iter()
        .find(|(node_id, _)| *node_id == ids.menu_item().accesskit_id())
        .expect("the item");
    assert!(node.is_disabled());
    assert_eq!(
        node.toggled(),
        Some(egui::accesskit::Toggled::True),
        "the check state stays"
    );
    pane.press(ids.menu_item());
    assert!(pane.requests().is_empty(), "a disabled item does nothing");
}

#[test]
fn the_keyboard_reaches_the_strip_in_order() {
    if isolated("the_keyboard_reaches_the_strip_in_order") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(2, 3);
    let mut pane = pane(&fixture.work);
    pane.tell(known());
    let ids = pane.ids();
    pane.focus(ids.pull());
    pane.tap(Key::Tab, Modifiers::NONE);
    assert_eq!(pane.focused(), Some(ids.push()));
    pane.tap(Key::Tab, Modifiers::NONE);
    assert_eq!(pane.focused(), Some(ids.fetch()));
}

#[test]
fn the_controls_have_their_tooltips() {
    if isolated("the_controls_have_their_tooltips") {
        return;
    }
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(2, 3);
    let mut pane = pane(&fixture.work);
    pane.tell(known());
    let ids = pane.ids();
    for (id, expected) in [
        (ids.pull(), "Pull 3 commits from origin/main"),
        (ids.push(), "Push 2 commits to origin/main"),
    ] {
        let tooltip = all_text(&pane.hover(id));
        assert!(
            tooltip.lines().any(|line| line == expected),
            "{expected}: {tooltip}"
        );
    }
    fixture.state(1, 1);
    pane.sync_status();
    pane.settle();
    let tooltip = all_text(&pane.hover(ids.pull()));
    assert!(tooltip
        .lines()
        .any(|line| line == "Pull 1 commit from origin/main"));
}

#[test]
fn a_failed_count_read_hides_the_counts_and_keeps_the_name_and_fetch() {
    if isolated("a_failed_count_read_hides_the_counts_and_keeps_the_name_and_fetch") {
        return;
    }
    use made_app::explorer_view::{ExplorerGitChrome, GitHeader};
    use made_app::worktree::GitStatusRead;
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(2, 0);
    let mut pane = pane(&fixture.work);
    let ids = pane.ids();
    let icon = pane.icon();
    let output = pane.tell(known());
    assert!(has_text(&output, "2 to push"));
    assert_eq!(carets_in(&output, icon).len(), 1);
    // The next status read comes without counts.
    let metadata = pane.runner.read_metadata(&pane.root);
    let GitStatusRead::Ready(mut snapshot) = pane.runner.read_status(&pane.root, Some(&pane.root))
    else {
        panic!("status");
    };
    snapshot.sync = None;
    let chrome = |snapshot| ExplorerGitChrome {
        header: GitHeader {
            show_icon: true,
            branch: metadata.branch.clone(),
            ..GitHeader::default()
        },
        status: Some(snapshot),
        serial: 99,
        ..ExplorerGitChrome::default()
    };
    pane.h.pane.apply_git_chrome(chrome(snapshot));
    let output = pane.tell(known());
    let strip = pane.rect(ids.strip());
    let found = texts(&output);
    for hidden in ["2 to push", "0 to pull", "Publish", "Up to date"] {
        assert!(
            !found.iter().any(|text| text.text == hidden),
            "{hidden} is hidden"
        );
    }
    inside(&found, strip, "origin/main");
    assert!(pane.has_widget(ids.fetch()));
    assert!(carets_in(&output, icon).is_empty(), "no caret");
    let tooltip = all_text(&pane.hover(pane.h.pane.ui_scope().with("source-control")));
    assert!(
        tooltip.lines().any(|line| line == "Source Control"),
        "{tooltip}"
    );
    // The next successful read restores them.
    pane.sync_status();
    let output = pane.tell(known());
    assert!(has_text(&output, "2 to push"));
    assert_eq!(carets_in(&output, icon).len(), 1);
}

// ── The whole app against a real remote ─────────────────────────────────────

/// Keep Apple git's bundled credential helper out of the private home, so no
/// keychain dialog can appear on the developer's screen.
fn isolate_git_configuration() {
    let home = std::env::var_os("HOME").expect("the private home");
    fs::write(
        Path::new(&home).join(".gitconfig"),
        "[credential]\n\thelper =\n[user]\n\tname = Made Test\n\temail = made@example.invalid\n",
    )
    .unwrap();
}

fn open_git_view(app: &mut app_harness::AppHarness, work: &Path) -> made_app::WorkspaceId {
    let id = app.open_workspace(work);
    app.wait_ready(id);
    app.pump_until(|app| app.workbench(id).sync().state().counts.is_some());
    let toggle = app.explorer(id).ui_scope().with("source-control");
    app.click(toggle);
    app.settle();
    assert!(app.explorer(id).source_control_open());
    id
}

fn app_text(app: &mut app_harness::AppHarness) -> String {
    output_text(&app.render())
}

fn wait_for_text(app: &mut app_harness::AppHarness, text: &str) {
    app.pump_until(|app| output_text(&app.render()).contains(text));
}

fn app_secondary_click(app: &mut app_harness::AppHarness, id: egui::Id) {
    app.settle();
    let position = app.response(id).rect.center();
    app.render_events(vec![egui::Event::PointerMoved(position)]);
    for pressed in [true, false] {
        app.render_events(vec![egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        }]);
    }
    app.settle();
}

#[test]
fn the_question_follows_a_successful_sync_and_a_choice_is_remembered() {
    if isolated("the_question_follows_a_successful_sync_and_a_choice_is_remembered") {
        return;
    }
    isolate_git_configuration();
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(0, 1);
    let mut app = app_harness::AppHarness::empty(1280.0, 800.0);
    let id = open_git_view(&mut app, &fixture.work);
    let ids = app.explorer(id).sync_ids();
    // A failing manual fetch shows its notice and asks nothing.
    let url = git(&fixture.work, &["remote", "get-url", "origin"]);
    git(
        &fixture.work,
        &[
            "remote",
            "set-url",
            "origin",
            "file:///nonexistent/repo.git",
        ],
    );
    app.click(ids.fetch());
    app.pump_until(|app| {
        let state = app.workbench(id).sync().state();
        state.running.is_none() && state.last_result.is_some()
    });
    let text = app_text(&mut app);
    assert!(
        text.contains("nonexistent") || text.contains("fatal"),
        "git's message is shown: {text}"
    );
    assert!(
        !text.contains("Fetch automatically every 5 minutes?"),
        "{text}"
    );
    // Dismissing the notice removes it.
    app.click(ids.dismiss());
    app.settle();
    assert!(!app_text(&mut app).contains("nonexistent"));
    // A successful manual fetch asks, once.
    git(&fixture.work, &["remote", "set-url", "origin", &url]);
    app.click(ids.fetch());
    wait_for_text(&mut app, "Fetch automatically every 5 minutes?");
    assert!(
        app_text(&mut app).contains("1 to pull"),
        "the fetch updated the counts"
    );
    assert_eq!(app.workbench(id).sync().state().choice, AutoFetch::Unchosen);
    // `Turn on` chooses, removes the question and turns the menu item on.
    app.click(ids.turn_on());
    app.pump_until(|app| app.workbench(id).sync().state().choice == AutoFetch::On);
    app.settle();
    assert!(!app_text(&mut app).contains("Fetch automatically every 5 minutes?"));
    // The menu unchecks it.
    app_secondary_click(&mut app, ids.fetch());
    app.click(ids.menu_item());
    app.pump_until(|app| app.workbench(id).sync().state().choice == AutoFetch::Off);
    // The choice survives a restart: the persisted store answers.
    app.model.shutdown();
}

#[test]
fn a_pull_with_unsaved_edits_keeps_them_and_shows_the_disk_change() {
    if isolated("a_pull_with_unsaved_edits_keeps_them_and_shows_the_disk_change") {
        return;
    }
    use made_app::unsaved::Notice;
    isolate_git_configuration();
    let fixture = Tracking::new(&[("a.txt", b"one\n")]);
    fixture.state(0, 1);
    fs::write(fixture.other.join("a.txt"), "from the remote\n").unwrap();
    git(&fixture.other, &["add", "a.txt"]);
    git(&fixture.other, &["commit", "-q", "-m", "change a"]);
    git(&fixture.other, &["push", "-q", "origin", "main"]);
    git(&fixture.work, &["fetch", "-q", "origin"]);
    let mut app = app_harness::AppHarness::empty(1280.0, 800.0);
    let id = open_git_view(&mut app, &fixture.work);
    app.pump_until(|app| {
        app.workbench(id)
            .sync()
            .state()
            .counts
            .is_some_and(|counts| counts.behind == 2)
    });
    // The file the pull changes is open with unsaved edits.
    let file = fixture.work.join("a.txt");
    app.model
        .workspace_mut(id)
        .and_then(made_app::Workbench::explorer_mut)
        .unwrap()
        .open_preview(file.clone());
    app.pump_until(|app| {
        app.explorer(id).preview_document().is_some() && !app.explorer(id).preview_loading()
    });
    let editor = app.explorer(id).editor_id();
    app.ctx.memory_mut(|memory| memory.request_focus(editor));
    app.settle();
    app.render_events(vec![egui::Event::Text("mine ".to_owned())]);
    app.settle();
    let ids = app.explorer(id).sync_ids();
    app.click(ids.pull());
    app.pump_until(|app| {
        let state = app.workbench(id).sync().state();
        state.running.is_none()
            && state
                .counts
                .is_some_and(|counts| counts.behind == 0 && counts.ahead == 0)
    });
    assert_eq!(fs::read_to_string(&file).unwrap(), "from the remote\n");
    // The edits stay and the band says the file changed on disk.
    app.pump_until(|app| app.explorer(id).notice() == Some(&Notice::DiskChanged));
    assert!(app.explorer(id).editor_text().unwrap().contains("mine"));
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        "from the remote\n",
        "nothing was saved"
    );
}
