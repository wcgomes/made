//! The branch list (E2): opening, switching, creating and deleting branches
//! from the head line of the git view, driven headlessly through egui with
//! real git repositories and the same `BranchOps` the workbench runs.

mod app_harness;
mod git_pane;
mod git_repo;
mod painted;
mod private_home;
mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use eframe::egui::{self, Key, Modifiers};
use made_app::branch_switcher::{
    RowKey, CREATE_LABEL, CURRENT_TOOLTIP, REMOTE_LABEL, SWITCH_BRANCH, UNAVAILABLE_MESSAGE,
};
use made_app::worktree::{
    BranchOps, BranchWrite, GitRunner, BRANCH_PENDING_AFTER, FILE_FILTERS_MESSAGE,
};

use app_harness::{isolated, pointer_button, AppHarness};
use git_pane::{positions, GitPane};
use git_repo::{git, repo, workspace};
use painted::output_text;

// ── Repositories ────────────────────────────────────────────────────────────

/// `main` (current), `feature/a` with a commit `main` lacks, and `fix-b`,
/// which is merged into `main`.
fn branches_repo(temp: &Path) -> PathBuf {
    let root = repo(temp, &[("a.txt", b"base\n"), ("b.txt", b"base\n")]);
    git(&root, &["branch", "fix-b"]);
    git(&root, &["checkout", "-q", "-b", "feature/a"]);
    fs::write(root.join("f.txt"), "feature\n").unwrap();
    git(&root, &["add", "f.txt"]);
    git(&root, &["commit", "-q", "-m", "feature"]);
    git(&root, &["checkout", "-q", "main"]);
    root
}

/// `fix-b` changes `a.txt`, `feature/a` changes `b.txt`; `main` is current.
/// Both branches are ahead of `main`.
fn overwrite_repo(temp: &Path) -> PathBuf {
    let root = repo(temp, &[("a.txt", b"base\n"), ("b.txt", b"base\n")]);
    git(&root, &["checkout", "-q", "-b", "fix-b"]);
    fs::write(root.join("a.txt"), "fixed\n").unwrap();
    git(&root, &["commit", "-q", "-am", "fix"]);
    git(&root, &["checkout", "-q", "main"]);
    git(&root, &["checkout", "-q", "-b", "feature/a"]);
    fs::write(root.join("b.txt"), "featured\n").unwrap();
    git(&root, &["commit", "-q", "-am", "feature"]);
    git(&root, &["checkout", "-q", "main"]);
    root
}

fn local_branches(root: &Path) -> Vec<String> {
    git(root, &["branch", "--format=%(refname:short)"])
        .lines()
        .map(str::to_owned)
        .collect()
}

fn current_branch(root: &Path) -> String {
    git(root, &["rev-parse", "--abbrev-ref", "HEAD"])
}

fn local(name: &str) -> RowKey {
    RowKey::Local(name.to_owned())
}

fn remote(remote: &str, name: &str) -> RowKey {
    RowKey::Remote {
        remote: remote.to_owned(),
        name: name.to_owned(),
    }
}

impl AppHarness {
    fn workbench_mut(&mut self, id: made_app::WorkspaceId) -> &mut made_app::Workbench {
        self.model.workspace_mut(id).expect("workspace")
    }
}

impl GitPane {
    /// A pane whose branch writes run with `ops`, for a git that is slow.
    fn with_ops(root: &Path, ops: BranchOps) -> Self {
        Self::build(
            root,
            made_app::worktree::GitDiffReads::new(GitRunner::with_program("git")),
            ops,
            1280.0,
            800.0,
        )
    }

    fn ids(&self) -> made_app::branch_switcher::BranchIds {
        self.h.pane.branch_ids()
    }

    fn has_widget(&self, id: egui::Id) -> bool {
        self.h.ctx.read_response(id).is_some()
    }

    fn move_pointer(&mut self, position: egui::Pos2) {
        self.frame(vec![egui::Event::PointerMoved(position)]);
    }

    /// Move the pointer over the widget `id` and let it rest there long
    /// enough for a tooltip. Returns the last frame.
    fn hover(&mut self, id: egui::Id) -> egui::FullOutput {
        self.settle();
        let position = self.h.response(id).rect.center();
        self.frame(vec![egui::Event::PointerMoved(position)]);
        let mut output = self.frame(Vec::new());
        for _ in 0..12 {
            output = self.frame(Vec::new());
        }
        output
    }

    /// Click `id` and return the accessible names of what was clicked.
    fn click_names(&mut self, id: egui::Id) -> Vec<String> {
        self.settle();
        let position = self.h.response(id).rect.center();
        let mut names = Vec::new();
        for events in [
            vec![egui::Event::PointerMoved(position)],
            vec![pointer_button(position, true)],
            vec![pointer_button(position, false)],
        ] {
            let output = self.frame(events);
            for event in output.platform_output.events {
                if let egui::output::OutputEvent::Clicked(info) = event {
                    names.extend(info.label);
                }
            }
        }
        names
    }

    /// Open the list from the keyboard: Enter on the head line.
    fn open_list(&mut self) {
        let head = self.ids().head();
        self.h.ctx.memory_mut(|memory| memory.request_focus(head));
        self.settle();
        self.key(Key::Enter, Modifiers::NONE);
        self.list_ready();
    }

    /// Open the list with a click on the head line.
    fn open_list_by_pointer(&mut self) {
        let head = self.ids().head();
        self.click(head);
        self.list_ready();
    }

    #[track_caller]
    fn list_ready(&mut self) {
        self.pump_until(|pane| pane.h.pane.branch_switcher().branches().is_some());
        self.settle();
    }

    fn list_open(&self) -> bool {
        self.h.pane.branch_switcher().is_open()
    }

    fn row(&self, key: &RowKey) -> egui::Id {
        self.ids().row(key)
    }

    #[track_caller]
    fn finish_write(&mut self) {
        self.pump_until(|pane| !pane.h.pane.branch_switcher().is_running());
        self.settle();
    }

    fn message(&self) -> Option<String> {
        self.h
            .pane
            .branch_switcher()
            .row_message()
            .map(|(_, message)| message.to_owned())
    }

    /// Switch to `name` from the open list and wait for the answer.
    fn switch_to(&mut self, key: &RowKey) {
        let id = self.row(key);
        self.click(id);
        self.finish_write();
    }

    fn create(&mut self, name: &str) {
        let id = self.row(&RowKey::Create);
        self.click(id);
        self.settle();
        self.type_text(name);
        self.key(Key::Enter, Modifiers::NONE);
        self.settle();
    }
}

/// The painted vertical position of the first text equal to `needle`.
/// The list hangs over the pane, so its text is painted after the header's and
/// the commit labels'.
fn y_of(output: &egui::FullOutput, needle: &str) -> f32 {
    positions(output)
        .into_iter()
        .rfind(|(text, _)| text == needle)
        .unwrap_or_else(|| panic!("{needle} is painted"))
        .1
        .y
}

// ── The head line ───────────────────────────────────────────────────────────

#[test]
fn the_head_line_is_a_keyboard_reachable_switch_branch_control_that_keeps_its_hover_text() {
    if isolated(
        "the_head_line_is_a_keyboard_reachable_switch_branch_control_that_keeps_its_hover_text",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    git(&root, &["checkout", "-q", "--detach"]);
    let subject = git(&root, &["log", "-1", "--format=%s"]);
    let mut pane = GitPane::new(&root);
    let head = pane.ids().head();

    // The tooltip names the control and keeps the commit subject.
    let hovered = output_text(&pane.hover(head));
    assert!(hovered.contains(SWITCH_BRANCH), "{hovered}");
    assert!(
        hovered.contains(&subject),
        "the existing hover text stays: {hovered}"
    );

    // Hovered, it has the app's hover fill and no border.
    let output = pane.hover(head);
    let rect = pane.h.response(head).rect;
    let on_head: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(shape) if shape.rect == rect => Some(shape),
            _ => None,
        })
        .collect();
    assert!(on_head
        .iter()
        .any(|shape| shape.fill == made_app::theme::BG_HOVER));
    assert!(on_head.iter().all(|shape| shape.stroke.is_empty()));

    // Its accessible name is `Switch branch`.
    let names = pane.click_names(head);
    assert!(names.iter().any(|name| name == SWITCH_BRANCH), "{names:?}");
    pane.key(Key::Escape, Modifiers::NONE);
    assert!(!pane.list_open());

    // Focus by keyboard, then Enter opens the list.
    pane.h.ctx.memory_mut(|memory| memory.request_focus(head));
    pane.settle();
    assert!(pane.h.ctx.memory(|memory| memory.has_focus(head)));
    pane.key(Key::Enter, Modifiers::NONE);
    pane.list_ready();
    assert!(pane.list_open());
}

#[test]
fn the_list_opens_below_the_head_line_by_pointer_and_keyboard_and_leaves_the_surface_alone() {
    if isolated(
        "the_list_opens_below_the_head_line_by_pointer_and_keyboard_and_leaves_the_surface_alone",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    let head = pane.ids().head();

    pane.open_list();
    let output = pane.settle();
    assert!(pane.list_open());
    let (main, feature, fix, create) = (
        y_of(&output, "main"),
        y_of(&output, "feature/a"),
        y_of(&output, "fix-b"),
        y_of(&output, CREATE_LABEL),
    );
    // `main` first, then the rest by name, then the create row; the branch
    // names also appear in the header, so look below the head line.
    let head_bottom = pane.h.response(head).rect.bottom();
    assert!(
        pane.h.response(pane.row(&local("main"))).rect.top() > head_bottom,
        "the list hangs below the head line"
    );
    let _ = main;
    assert!(
        feature < fix && fix < create,
        "order: {feature} {fix} {create}"
    );
    assert!(
        !pane.h.pane.take_preview_opened(),
        "the left surface is unchanged"
    );
    assert!(pane.h.pane.preview_path().is_none());

    // The current branch is marked, not by color alone.
    let mark = pane.row(&local("main")).with("current");
    assert!(output_text(&pane.hover(mark)).contains(CURRENT_TOOLTIP));
    assert!(!pane.has_widget(pane.row(&local("fix-b")).with("current")));

    // Escape closes it; the keyboard opens it again.
    pane.key(Key::Escape, Modifiers::NONE);
    assert!(!pane.list_open());
    assert!(
        pane.h.ctx.memory(|memory| memory.has_focus(head)),
        "the head line gets the keyboard back"
    );
    pane.key(Key::Enter, Modifiers::NONE);
    pane.list_ready();
    assert!(pane.list_open());
}

#[test]
fn remote_tracking_branches_follow_the_locals_without_a_symbolic_head_or_a_fetch() {
    if isolated("remote_tracking_branches_follow_the_locals_without_a_symbolic_head_or_a_fetch") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    for (name, url) in [
        ("origin", "/nonexistent/origin.git"),
        ("upstream", "/nonexistent/up.git"),
    ] {
        git(&root, &["remote", "add", name, url]);
    }
    for reference in [
        "refs/remotes/origin/main",
        "refs/remotes/origin/feature",
        "refs/remotes/upstream/feature",
    ] {
        git(&root, &["update-ref", reference, "HEAD"]);
    }
    git(
        &root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    let mut pane = GitPane::new(&root);

    pane.open_list();
    let output = pane.settle();

    let label = y_of(&output, REMOTE_LABEL);
    let rows: Vec<f32> = ["origin/feature", "origin/main", "upstream/feature"]
        .iter()
        .map(|name| y_of(&output, name))
        .collect();
    assert!(
        label < rows[0] && rows[0] < rows[1] && rows[1] < rows[2],
        "remote rows follow their label, by name: {label} {rows:?}"
    );
    assert!(y_of(&output, "fix-b") < label, "locals come first");
    assert!(
        rows[2] < y_of(&output, CREATE_LABEL),
        "the create row is last"
    );
    assert!(
        !output_text(&output).contains("origin/HEAD"),
        "a remote's symbolic HEAD is not listed"
    );
    assert!(
        !root.join(".git/FETCH_HEAD").exists(),
        "opening the list fetches nothing"
    );
}

#[test]
fn the_create_row_stays_reachable_when_the_list_scrolls() {
    if isolated("the_create_row_stays_reachable_when_the_list_scrolls") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    for number in 0..60 {
        git(&root, &["branch", &format!("many-{number:02}")]);
    }
    let mut pane = GitPane::new(&root);
    pane.open_list();
    let create = pane.row(&RowKey::Create);
    let before = pane.h.response(create).rect;

    pane.move_pointer(egui::pos2(900.0, 200.0));
    for _ in 0..3 {
        pane.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -300.0),
            modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        }]);
    }
    pane.settle();

    let after = pane.h.response(create).rect;
    assert_eq!(before, after, "the create row does not scroll away");
    assert!(after.bottom() < 800.0, "and it is on the screen");
}

// ── Switching ───────────────────────────────────────────────────────────────

#[test]
fn activating_the_current_branch_closes_the_list_with_no_change() {
    if isolated("activating_the_current_branch_closes_the_list_with_no_change") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();

    let main = pane.row(&local("main"));
    pane.click(main);
    pane.settle();

    assert!(!pane.list_open());
    assert!(pane.writes.is_empty(), "no write ran");
    assert_eq!(current_branch(&root), "main");
}

#[test]
fn switching_updates_the_head_line_the_tree_and_closes_the_list() {
    if isolated("switching_updates_the_head_line_the_tree_and_closes_the_list") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();

    pane.switch_to(&local("feature/a"));
    pane.settle();

    assert_eq!(current_branch(&root), "feature/a");
    assert!(!pane.list_open(), "the list closes on success");
    assert!(
        output_text(&pane.settle()).contains("feature/a"),
        "the head line shows the branch"
    );
    assert!(
        root.join("f.txt").exists(),
        "the working tree is that branch"
    );
}

/// A repository that asks git for Windows line endings gets them: the files the
/// switch wrote have CRLF, which is neither a failure nor a change.
#[test]
fn switching_writes_crlf_where_the_repository_asks_for_it_and_reports_no_change() {
    if isolated("switching_writes_crlf_where_the_repository_asks_for_it_and_reports_no_change") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = overwrite_repo(temp.path());
    git(&root, &["config", "core.autocrlf", "true"]);
    let mut pane = GitPane::new(&root);
    pane.open_list();

    pane.switch_to(&local("fix-b"));

    assert_eq!(current_branch(&root), "fix-b");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "fixed\r\n");
    assert_eq!(pane.message(), None, "no failure is shown");
    assert!(!pane.list_open(), "the list closes on success");
    assert_eq!(git(&root, &["status", "--porcelain"]), "");
    // Switching away needs nothing carried along or overwritten.
    pane.open_list();
    pane.switch_to(&local("feature/a"));
    assert_eq!(current_branch(&root), "feature/a");
    assert_eq!(pane.message(), None);
}

/// A name no platform can store as a ref file is refused by git, inline.
#[test]
fn a_branch_name_too_long_for_git_is_refused_inline_and_creates_nothing() {
    if isolated("a_branch_name_too_long_for_git_is_refused_inline_and_creates_nothing") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let before = local_branches(&root);
    let mut pane = GitPane::new(&root);
    pane.open_list();

    pane.create(&"y".repeat(300));
    pane.finish_write();

    let message = pane.message().expect("git's refusal is shown");
    assert!(message.contains("yyy"), "{message}");
    assert!(pane.list_open(), "the list stays open");
    assert_eq!(current_branch(&root), "main");
    assert_eq!(local_branches(&root), before);
}

#[test]
fn a_dirty_tree_is_never_forced_and_git_says_why_inline() {
    if isolated("a_dirty_tree_is_never_forced_and_git_says_why_inline") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = overwrite_repo(temp.path());
    fs::write(root.join("a.txt"), "mine\n").unwrap();
    let mut pane = GitPane::new(&root);
    pane.open_list();

    pane.switch_to(&local("fix-b"));

    let message = pane.message().expect("git's refusal is shown");
    assert!(
        message.to_lowercase().contains("overwritten") || message.contains("local changes"),
        "{message}"
    );
    assert!(pane.list_open(), "the list stays open");
    assert_eq!(current_branch(&root), "main");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "mine\n");
    assert!(
        git(&root, &["stash", "list"]).is_empty(),
        "nothing was stashed"
    );
    assert!(
        output_text(&pane.settle()).contains("overwritten")
            || output_text(&pane.settle()).contains("local changes")
    );

    // Changes git can carry along do not stop another switch.
    pane.switch_to(&local("feature/a"));
    assert_eq!(current_branch(&root), "feature/a");
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "mine\n");
}

#[test]
fn a_branch_checked_out_in_another_worktree_is_refused_to_switch_and_to_delete() {
    if isolated("a_branch_checked_out_in_another_worktree_is_refused_to_switch_and_to_delete") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let linked = temp.path().join("linked");
    git(
        &root,
        &[
            "worktree",
            "add",
            "-q",
            linked.to_str().unwrap(),
            "feature/a",
        ],
    );
    let mut pane = GitPane::new(&root);
    pane.open_list();

    pane.switch_to(&local("feature/a"));
    let switch = pane.message().expect("a refusal");
    assert!(switch.contains("feature/a"), "{switch}");
    assert_eq!(current_branch(&root), "main");

    let row = pane.row(&local("feature/a"));
    pane.hover(row);
    let trash = pane.ids().trash(&local("feature/a"));
    pane.click(trash);
    let confirm = pane.ids().confirm(&local("feature/a"));
    pane.click(confirm);
    pane.finish_write();
    assert!(pane.message().is_some(), "the delete is refused too");
    assert!(local_branches(&root).contains(&"feature/a".to_owned()));
}

// ── Deleting ────────────────────────────────────────────────────────────────

#[test]
fn the_trash_shows_on_hover_or_focus_and_deleting_asks_inline_first() {
    if isolated("the_trash_shows_on_hover_or_focus_and_deleting_asks_inline_first") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();
    let ids = pane.ids();
    let fix = pane.row(&local("fix-b"));

    // At rest no row shows a trash; on hover the other rows still do not.
    assert!(!pane.has_widget(ids.trash(&local("fix-b"))));
    pane.hover(fix);
    assert!(
        pane.has_widget(ids.trash(&local("fix-b"))),
        "the hovered row shows it"
    );
    assert!(!pane.has_widget(ids.trash(&local("feature/a"))));
    let named = {
        let trash = ids.trash(&local("fix-b"));
        let names = pane.click_names(trash);
        assert!(
            names.iter().any(|name| name == "Delete branch fix-b"),
            "the trash is named for its branch: {names:?}"
        );
        output_text(&pane.settle())
    };
    let tip = pane.hover(ids.confirm(&local("fix-b")));
    assert!(output_text(&tip).contains("Confirm delete"));
    let tip = pane.hover(ids.cancel(&local("fix-b")));
    assert!(output_text(&tip).contains("Cancel"));
    // The row is now the question with a confirm and a cancel.
    assert!(named.contains("Delete fix-b?"), "{named}");
    assert!(
        pane.has_widget(ids.confirm(&local("fix-b")))
            && pane.has_widget(ids.cancel(&local("fix-b")))
    );
    assert!(pane.h.pane.branch_switcher().is_confirming(&local("fix-b")));

    // Cancel restores the row with no change.
    pane.click(ids.cancel(&local("fix-b")));
    assert!(!pane.h.pane.branch_switcher().is_confirming(&local("fix-b")));
    assert!(pane.writes.is_empty());
    assert!(local_branches(&root).contains(&"fix-b".to_owned()));

    // Confirm deletes the branch and removes its row.
    pane.hover(fix);
    pane.click(ids.trash(&local("fix-b")));
    pane.click(ids.confirm(&local("fix-b")));
    pane.finish_write();
    assert!(!local_branches(&root).contains(&"fix-b".to_owned()));
    pane.pump_until(|pane| !pane.has_widget(pane.ids().row(&local("fix-b"))));
    assert!(pane.list_open(), "the list stays open after a delete");
}

#[test]
fn keyboard_focus_shows_the_trash_and_escape_or_moving_away_restores_the_row() {
    if isolated("keyboard_focus_shows_the_trash_and_escape_or_moving_away_restores_the_row") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();
    let ids = pane.ids();

    // Down moves from `main` to `feature/a` and then `fix-b`.
    pane.key(Key::ArrowDown, Modifiers::NONE);
    pane.key(Key::ArrowDown, Modifiers::NONE);
    pane.settle();
    assert!(
        pane.has_widget(ids.trash(&local("fix-b"))),
        "focus shows the trash"
    );

    // Delete starts the confirmation; Escape restores the row, list stays.
    pane.key(Key::Delete, Modifiers::NONE);
    pane.settle();
    assert!(pane.h.pane.branch_switcher().is_confirming(&local("fix-b")));
    pane.key(Key::Escape, Modifiers::NONE);
    pane.settle();
    assert!(!pane.h.pane.branch_switcher().is_confirming(&local("fix-b")));
    assert!(pane.list_open(), "Escape peeled only the confirmation");

    // Moving the keyboard to another row also restores it.
    pane.key(Key::Delete, Modifiers::NONE);
    pane.settle();
    assert!(pane.h.pane.branch_switcher().is_confirming(&local("fix-b")));
    pane.key(Key::ArrowUp, Modifiers::NONE);
    pane.settle();
    assert!(!pane.h.pane.branch_switcher().is_confirming(&local("fix-b")));
    assert!(pane.writes.is_empty());
}

#[test]
fn an_unmerged_branch_stays_and_git_says_why() {
    if isolated("an_unmerged_branch_stays_and_git_says_why") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();
    let ids = pane.ids();

    let row = pane.row(&local("feature/a"));
    pane.hover(row);
    pane.click(ids.trash(&local("feature/a")));
    pane.click(ids.confirm(&local("feature/a")));
    pane.finish_write();

    let message = pane.message().expect("git's message");
    assert!(message.contains("not fully merged"), "{message}");
    assert!(local_branches(&root).contains(&"feature/a".to_owned()));
    // The row asks once more, saying what may be lost.
    let asked = output_text(&pane.settle());
    assert!(asked.contains("not fully merged"), "{asked}");
    assert!(asked.contains("Delete feature/a anyway?"), "{asked}");

    // Cancel gives up the question with its message, and keeps the branch.
    pane.click(ids.cancel(&local("feature/a")));
    assert!(pane.message().is_none());
    assert!(local_branches(&root).contains(&"feature/a".to_owned()));

    // Asked again from the start, the second check deletes it.
    pane.hover(row);
    pane.click(ids.trash(&local("feature/a")));
    pane.click(ids.confirm(&local("feature/a")));
    pane.finish_write();
    assert!(local_branches(&root).contains(&"feature/a".to_owned()));
    pane.settle();
    pane.click(ids.confirm(&local("feature/a")));
    pane.finish_write();
    assert!(!local_branches(&root).contains(&"feature/a".to_owned()));
    assert!(pane.message().is_none());
}

/// The second question comes with git's answer, when the keyboard may be
/// elsewhere: it asks only where the first one was answered.
#[test]
fn the_second_question_never_takes_the_keyboard_from_elsewhere() {
    if isolated("the_second_question_never_takes_the_keyboard_from_elsewhere") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();
    let ids = pane.ids();
    let a = local("feature/a");
    let row = pane.row(&a);

    pane.hover(row);
    pane.click(ids.trash(&a));
    pane.click(ids.confirm(&a));
    pane.frame(Vec::new());
    assert!(
        pane.h.ctx.memory(|memory| memory.has_focus(row)),
        "the keyboard waits on the row"
    );
    let other = ids.head();
    pane.h.ctx.memory_mut(|memory| memory.request_focus(other));
    pane.finish_write();
    pane.settle();
    assert!(pane.h.ctx.memory(|memory| memory.has_focus(other)));
    assert!(!pane.h.pane.branch_switcher().is_confirming(&a));
    let message = pane.message().expect("why it stays");
    assert!(message.contains("not fully merged"));
    assert!(local_branches(&root).contains(&"feature/a".to_owned()));
}

#[test]
fn a_remote_branch_is_deleted_on_its_remote_after_the_same_question() {
    if isolated("a_remote_branch_is_deleted_on_its_remote_after_the_same_question") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let bare = temp.path().join("origin.git");
    git(&root, &["init", "-q", "--bare", bare.to_str().unwrap()]);
    git(&root, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(
        &root,
        &["push", "-q", "origin", "main", "fix-b", "feature/a"],
    );
    // Deleted on the server since the last fetch.
    git(&bare, &["update-ref", "-d", "refs/heads/feature/a"]);
    let mut pane = GitPane::new(&root);
    pane.open_list();
    let ids = pane.ids();

    let fix = remote("origin", "fix-b");
    let row = pane.row(&fix);
    pane.hover(row);
    pane.click(ids.trash(&fix));
    assert!(output_text(&pane.settle()).contains("Delete origin/fix-b?"));
    pane.click(ids.cancel(&fix));
    assert!(pane.writes.is_empty());

    for (key, name) in [(fix, "fix-b"), (remote("origin", "feature/a"), "feature/a")] {
        let row = pane.row(&key);
        pane.hover(row);
        pane.click(ids.trash(&key));
        pane.click(ids.confirm(&key));
        pane.finish_write();
        assert!(pane.message().is_none(), "{name}: {:?}", pane.message());
        for (repository, reference) in [
            (&bare, format!("refs/heads/{name}")),
            (&root, format!("refs/remotes/origin/{name}")),
        ] {
            assert_eq!(git(repository, &["for-each-ref", &reference]), "");
        }
        pane.pump_until(|pane| !pane.has_widget(pane.ids().row(&key)));
        // Only the one on the remote.
        assert!(local_branches(&root).contains(&name.to_owned()));
    }
    assert_ne!(git(&bare, &["for-each-ref", "refs/heads/main"]), "");
}

#[test]
fn an_older_helper_is_not_asked_to_force_a_deletion() {
    let mut switcher = made_app::branch_switcher::BranchSwitcher::new();
    switcher.set_branch_delete(false);
    switcher.open();
    let write = BranchWrite::Delete { name: "x".into() };
    switcher.start_write(write.clone());
    switcher.apply_reply(made_app::worktree::BranchReply::Write {
        generation: made_explorer::RootGeneration::new(1),
        epoch: 0,
        write,
        outcome: made_app::worktree::BranchOutcome::Refused {
            message: "error: the branch 'x' is not fully merged".into(),
        },
    });
    assert!(!switcher.is_confirming(&local("x")));
    let (_, message) = switcher.row_message().expect("git's message");
    assert!(message.contains("not fully merged"));
}

#[test]
fn the_current_branch_has_no_trash_and_delete_starts_nothing() {
    if isolated("the_current_branch_has_no_trash_and_delete_starts_nothing") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();
    let ids = pane.ids();
    let main = pane.row(&local("main"));

    pane.hover(main);
    assert!(!pane.has_widget(ids.trash(&local("main"))), "not on hover");
    pane.h.ctx.memory_mut(|memory| memory.request_focus(main));
    pane.settle();
    assert!(!pane.has_widget(ids.trash(&local("main"))), "not on focus");
    pane.key(Key::Delete, Modifiers::NONE);
    pane.settle();
    assert!(!pane.h.pane.branch_switcher().is_confirming(&local("main")));
    assert!(pane.writes.is_empty());
}

// ── Creating ────────────────────────────────────────────────────────────────

#[test]
fn creating_a_branch_makes_it_at_the_current_commit_keeping_uncommitted_changes() {
    if isolated("creating_a_branch_makes_it_at_the_current_commit_keeping_uncommitted_changes") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    fs::write(root.join("a.txt"), "uncommitted\n").unwrap();
    let mut pane = GitPane::new(&root);
    pane.open_list();

    pane.create("topic");
    pane.finish_write();

    assert_eq!(current_branch(&root), "topic");
    assert_eq!(
        git(&root, &["rev-parse", "topic"]),
        git(&root, &["rev-parse", "main"]),
        "created at the current commit"
    );
    assert_eq!(
        fs::read_to_string(root.join("a.txt")).unwrap(),
        "uncommitted\n"
    );
    assert!(!pane.list_open());
    assert!(output_text(&pane.settle()).contains("topic"));
}

#[test]
fn creating_on_a_detached_head_attaches_the_new_branch() {
    if isolated("creating_on_a_detached_head_attaches_the_new_branch") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    git(&root, &["checkout", "-q", "--detach"]);
    let commit = git(&root, &["rev-parse", "HEAD"]);
    let mut pane = GitPane::new(&root);
    pane.open_list();

    pane.create("topic-2");
    pane.finish_write();

    assert_eq!(current_branch(&root), "topic-2");
    assert_eq!(git(&root, &["rev-parse", "topic-2"]), commit);
}

#[test]
fn invalid_names_are_refused_inline_before_anything_is_written() {
    if isolated("invalid_names_are_refused_inline_before_anything_is_written") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let before = local_branches(&root);
    let mut pane = GitPane::new(&root);
    pane.open_list();

    for name in ["", "bad..name", "-x", "main"] {
        let id = pane.row(&RowKey::Create);
        if !pane.h.pane.branch_switcher().is_creating() {
            pane.click(id);
            pane.settle();
        }
        // Clear the field and type the name.
        pane.key(Key::A, Modifiers::COMMAND);
        if !name.is_empty() {
            pane.type_text(name);
        } else {
            pane.key(Key::Backspace, Modifiers::NONE);
        }
        pane.key(Key::Enter, Modifiers::NONE);
        pane.pump_until(|pane| {
            !pane.h.pane.branch_switcher().is_running() && pane.message().is_some()
        });
        let message = pane.message().unwrap_or_default();
        assert!(!message.is_empty(), "{name:?} is refused with a reason");
        assert!(
            pane.h.pane.branch_switcher().is_creating(),
            "the field stays"
        );
    }
    assert_eq!(local_branches(&root), before, "nothing was written");
    assert_eq!(current_branch(&root), "main");
    // Escape cancels the field.
    pane.key(Key::Escape, Modifiers::NONE);
    assert!(!pane.h.pane.branch_switcher().is_creating());
    assert!(pane.list_open());
}

// ── Remote-tracking choices ─────────────────────────────────────────────────

fn tracking_repo(temp: &Path) -> PathBuf {
    let root = overwrite_repo(temp);
    git(
        &root,
        &["remote", "add", "origin", "/nonexistent/origin.git"],
    );
    git(&root, &["remote", "add", "upstream", "/nonexistent/up.git"]);
    git(&root, &["update-ref", "refs/remotes/origin/main", "main"]);
    git(
        &root,
        &["update-ref", "refs/remotes/origin/feature", "feature/a"],
    );
    git(
        &root,
        &["update-ref", "refs/remotes/upstream/fix-b", "fix-b"],
    );
    git(&root, &["branch", "--set-upstream-to=origin/main", "main"]);
    git(&root, &["branch", "-D", "feature/a"]);
    root
}

#[test]
fn choosing_a_remote_tracking_branch_creates_switches_or_refuses_by_what_tracks_it() {
    if isolated("choosing_a_remote_tracking_branch_creates_switches_or_refuses_by_what_tracks_it") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = tracking_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();

    // No local `feature`: it is created at the remote branch, tracking it.
    pane.switch_to(&remote("origin", "feature"));
    assert_eq!(current_branch(&root), "feature");
    assert_eq!(
        git(&root, &["rev-parse", "--abbrev-ref", "feature@{upstream}"]),
        "origin/feature"
    );

    // A local `main` tracks `origin/main`: switch to it without moving it.
    let main_commit = git(&root, &["rev-parse", "main"]);
    pane.open_list();
    pane.switch_to(&remote("origin", "main"));
    assert_eq!(current_branch(&root), "main");
    assert_eq!(git(&root, &["rev-parse", "main"]), main_commit);

    // A local `fix-b` that tracks nothing is not touched.
    pane.open_list();
    pane.switch_to(&remote("upstream", "fix-b"));
    assert_eq!(
        pane.message().as_deref(),
        Some("A local branch named fix-b already exists and does not track upstream/fix-b."),
    );
    assert_eq!(current_branch(&root), "main");
    assert!(pane.list_open());
}

#[test]
fn a_refused_remote_tracking_switch_leaves_no_new_branch() {
    if isolated("a_refused_remote_tracking_switch_leaves_no_new_branch") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = tracking_repo(temp.path());
    // `origin/feature` changes `b.txt`; the working tree changes it too.
    fs::write(root.join("b.txt"), "mine\n").unwrap();
    let mut pane = GitPane::new(&root);
    pane.open_list();

    pane.switch_to(&remote("origin", "feature"));

    assert!(pane.message().is_some(), "git's refusal is shown");
    assert!(pane.list_open());
    assert!(
        !local_branches(&root).contains(&"feature".to_owned()),
        "no local feature branch remains"
    );
    assert_eq!(current_branch(&root), "main");
    assert_eq!(fs::read_to_string(root.join("b.txt")).unwrap(), "mine\n");
}

// ── Busy, still running and a closed list ───────────────────────────────────

#[cfg(unix)]
fn gated_switch_git(temp: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = temp.join("gated-switch-git");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\ncase \"$*\" in *' switch '*) n=0; while [ -d '{0}' ] && [ ! -e '{0}/gate-open' ] && [ $n -lt 3000 ]; do sleep 0.1; n=$((n+1)); done; [ -d '{0}' ] || exit 1 ;; esac\nexec git \"$@\"\n",
            temp.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

/// What [`gated_switch_git`] waits for, five minutes at most. It opens at the
/// end of its test, however that ends: declared after what it holds up.
#[cfg(unix)]
struct Gate(PathBuf);

#[cfg(unix)]
impl Gate {
    fn of(temp: &Path) -> Self {
        Self(temp.join("gate-open"))
    }

    fn open(&self) {
        fs::write(&self.0, "").unwrap();
    }
}

#[cfg(unix)]
impl Drop for Gate {
    fn drop(&mut self) {
        let _ = fs::write(&self.0, "");
    }
}

#[cfg(unix)]
#[test]
fn a_running_switch_blocks_a_second_write_shows_still_running_and_finishes_after_the_list_closes() {
    if isolated("a_running_switch_blocks_a_second_write_shows_still_running_and_finishes_after_the_list_closes") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let slow = gated_switch_git(temp.path());
    let ops =
        BranchOps::new(GitRunner::with_program(&slow)).with_soft_deadline(Duration::from_secs(2));
    let mut pane = GitPane::with_ops(&root, ops);
    let held = Gate::of(temp.path());
    pane.open_list();

    let feature = pane.row(&local("feature/a"));
    pane.click(feature);
    assert!(
        pane.h.pane.branch_switcher().is_running(),
        "the row is busy"
    );
    assert!(output_text(&pane.settle()).contains("Working…"));

    // Another activation starts nothing.
    let fix = pane.row(&local("fix-b"));
    pane.click(fix);
    assert_eq!(pane.writes.len(), 1, "no second write starts");

    // After the soft deadline the row says it is still running.
    pane.pump_until(|pane| pane.h.pane.branch_switcher().is_pending());
    assert!(output_text(&pane.settle()).contains("Still running…"));

    // Escape closes the list; the operation goes on and still lands.
    pane.key(Key::Escape, Modifiers::NONE);
    assert!(!pane.list_open());
    assert!(pane.h.pane.branch_switcher().is_running(), "not cancelled");
    held.open();
    pane.finish_write();
    assert_eq!(current_branch(&root), "feature/a");
    pane.pump_until(|pane| output_text(&pane.settle()).contains("feature/a"));
    assert!(
        pane.h.pane.branch_switcher().notice().is_none(),
        "a success needs no notice"
    );
    assert!(!root.join(".git/index.lock").exists());
}

#[cfg(unix)]
#[test]
fn a_refusal_that_arrives_after_the_list_closed_is_one_dismissible_notice() {
    if isolated("a_refusal_that_arrives_after_the_list_closed_is_one_dismissible_notice") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = overwrite_repo(temp.path());
    fs::write(root.join("a.txt"), "mine\n").unwrap();
    let slow = gated_switch_git(temp.path());
    let ops = BranchOps::new(GitRunner::with_program(&slow))
        .with_soft_deadline(Duration::from_millis(200));
    let mut pane = GitPane::with_ops(&root, ops);
    let held = Gate::of(temp.path());
    pane.open_list();
    let fix = pane.row(&local("fix-b"));
    pane.click(fix);
    pane.key(Key::Escape, Modifiers::NONE);
    assert!(!pane.list_open());

    held.open();
    pane.finish_write();
    let notice = pane
        .h
        .pane
        .branch_switcher()
        .notice()
        .expect("the refusal is a notice")
        .to_owned();
    assert!(!notice.is_empty());
    assert!(output_text(&pane.settle()).contains("Dismiss"));
    assert_eq!(current_branch(&root), "main");

    // The next open does not repeat it under a row.
    pane.open_list();
    assert!(pane.message().is_none(), "not repeated in the list");
    assert!(pane.h.pane.branch_switcher().notice().is_some());

    // Dismissing removes it.
    let dismiss = pane.ids().notice_dismiss();
    pane.click(dismiss);
    pane.settle();
    assert!(pane.h.pane.branch_switcher().notice().is_none());
}

#[cfg(unix)]
#[test]
fn a_busy_workbench_refuses_a_second_write_with_a_message() {
    use made_app::branch_switcher::BUSY_MESSAGE;
    if isolated("a_busy_workbench_refuses_a_second_write_with_a_message") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let slow = gated_switch_git(temp.path());
    let ops = BranchOps::new(GitRunner::with_program(&slow));
    let mut pane = GitPane::with_ops(&root, ops);
    let _held = Gate::of(temp.path());
    // A write that another list (of a replaced root) started still runs.
    let gate = pane.gate();
    pane.ops
        .write(
            gate,
            root.clone(),
            BranchWrite::Switch {
                name: "feature/a".into(),
            },
        )
        .unwrap();
    pane.open_list();

    let fix = pane.row(&local("fix-b"));
    pane.click(fix);
    pane.settle();

    assert_eq!(pane.message().as_deref(), Some(BUSY_MESSAGE));
    assert!(!pane.h.pane.branch_switcher().is_running());
}

#[test]
fn the_default_still_running_time_is_three_seconds() {
    assert_eq!(BRANCH_PENDING_AFTER, Duration::from_secs(3));
}

// ── Unavailable lists, unborn repositories and hostile names ────────────────

#[test]
fn a_failed_list_read_says_branches_unavailable_and_keeps_the_git_view() {
    if isolated("a_failed_list_read_says_branches_unavailable_and_keeps_the_git_view") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let ops = BranchOps::new(GitRunner::with_program("git")).without_worker();
    let mut pane = GitPane::with_ops(&root, ops);

    let head = pane.ids().head();
    pane.click(head);
    pane.pump_until(|pane| pane.h.pane.branch_switcher().is_unavailable());
    let text = pane.text();

    assert!(text.contains(UNAVAILABLE_MESSAGE), "{text}");
    assert!(text.contains("REPOS"), "the git view stays");
    pane.key(Key::Escape, Modifiers::NONE);
    assert!(pane.h.pane.source_control_open());
}

#[test]
fn an_unborn_branch_is_listed_as_current() {
    if isolated("an_unborn_branch_is_listed_as_current") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = workspace(temp.path(), "fresh", &[("a.txt", b"x\n")]);
    git(&root, &["init", "-q", "-b", "trunk"]);
    let mut pane = GitPane::new(&root);

    pane.open_list();
    let text = pane.text();

    assert!(text.contains("trunk"), "{text}");
    assert!(pane.has_widget(pane.row(&local("trunk")).with("current")));
    assert!(pane.has_widget(pane.row(&RowKey::Create)));

    // Git either does what is asked of it or says why not, inline.
    pane.create("topic");
    pane.finish_write();
    let renamed = git(&root, &["symbolic-ref", "--short", "HEAD"]) == "topic";
    assert!(
        renamed || pane.message().is_some(),
        "the unborn branch was renamed by git, or git's refusal is shown"
    );
}

#[test]
fn hostile_names_are_shown_sanitized_and_truncated_and_acted_on_exactly() {
    if isolated("hostile_names_are_shown_sanitized_and_truncated_and_acted_on_exactly") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    // As long as a loose ref can be on every platform: Windows limits the whole
    // path of its lock and log files.
    let long = format!("long-{}", "x".repeat(105));
    let names = [
        "meta;touch$IFS;HACKED",
        "uni-é-日本",
        "bidi\u{202e}evil",
        long.as_str(),
    ];
    for name in names {
        git(&root, &["branch", name]);
    }
    let mut pane = GitPane::new(&root);
    pane.open_list();
    let output = pane.settle();
    let text = output_text(&output);

    assert!(text.contains("meta;touch$IFS;HACKED"));
    assert!(
        !text.contains('\u{202e}'),
        "bidirectional formatting is stripped"
    );
    assert!(!text.contains(&long), "the long name is truncated");
    assert!(text.contains("long-xxx"), "but its start is shown");
    // The full name is in the tooltip.
    let long_row = pane.row(&local(&long));
    let hovered = output_text(&pane.hover(long_row));
    assert!(
        hovered.contains(&"x".repeat(100)),
        "the tooltip has the name"
    );

    // Switching to and deleting the metacharacter branch runs nothing.
    pane.switch_to(&local("meta;touch$IFS;HACKED"));
    assert_eq!(current_branch(&root), "meta;touch$IFS;HACKED");
    assert!(!root.join("HACKED").exists(), "nothing was executed");
    pane.open_list();
    let uni = pane.row(&local("uni-é-日本"));
    pane.hover(uni);
    pane.click(pane.ids().trash(&local("uni-é-日本")));
    pane.click(pane.ids().confirm(&local("uni-é-日本")));
    pane.finish_write();
    let after = local_branches(&root);
    assert!(!after.contains(&"uni-é-日本".to_owned()));
    assert!(after.contains(&long), "only that branch was deleted");
    assert!(!root.join("HACKED").exists());
}

// ── Close triggers ──────────────────────────────────────────────────────────

#[test]
fn the_list_closes_on_a_click_outside_leaving_the_git_view_and_losing_the_worktree() {
    if isolated("the_list_closes_on_a_click_outside_leaving_the_git_view_and_losing_the_worktree") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);

    // A click outside.
    pane.open_list();
    pane.frame(vec![egui::Event::PointerMoved(egui::pos2(100.0, 400.0))]);
    pane.frame(vec![pointer_button(egui::pos2(100.0, 400.0), true)]);
    pane.frame(vec![pointer_button(egui::pos2(100.0, 400.0), false)]);
    assert!(!pane.list_open(), "a click outside closes it");

    // Leaving the git view.
    pane.open_list();
    let files = pane.h.pane.ui_scope().with("explorer-view");
    pane.click(files);
    assert!(!pane.list_open(), "leaving the git view closes it");
    pane.show_git_view();

    // The root stops being a git worktree.
    pane.open_list();
    pane.h
        .pane
        .apply_git_chrome(made_app::explorer_view::ExplorerGitChrome::default());
    assert!(!pane.list_open(), "a root that is no worktree closes it");
}

// ── Nothing else is offered ─────────────────────────────────────────────────

#[test]
fn the_list_offers_only_switch_create_and_delete() {
    if isolated("the_list_offers_only_switch_create_and_delete") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();
    let row = pane.row(&local("fix-b"));
    pane.hover(row);
    let output = pane.settle();

    for (label, _) in positions(&output) {
        // The title of the commit list, which only reads.
        if label == "COMMITS" {
            continue;
        }
        let label = label.to_lowercase();
        for banned in [
            "fetch", "pull", "push", "force", "stash", "reset", "merge", "rebase", "commit",
            "rename", "worktree", "discard", "revert",
        ] {
            assert!(!label.starts_with(banned), "{label}");
        }
    }
    // The header keeps its banned controls absent.
    let text = output_text(&output);
    for banned in ["Wider", "Narrower", "Reload", "Hide"] {
        assert!(!text.contains(banned), "{banned}");
    }
}

#[test]
fn a_filter_refusal_uses_the_file_filters_message() {
    if isolated("a_filter_refusal_uses_the_file_filters_message") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    git(
        &root,
        &["config", "filter.sneaky.smudge", "touch SMUDGED; cat"],
    );
    fs::write(root.join(".gitattributes"), "*.txt filter=sneaky\n").unwrap();
    let mut pane = GitPane::new(&root);
    pane.open_list();

    pane.switch_to(&local("fix-b"));

    assert_eq!(pane.message().as_deref(), Some(FILE_FILTERS_MESSAGE));
    assert!(!root.join("SMUDGED").exists());
    assert_eq!(current_branch(&root), "main");
    // Create and delete still work.
    pane.create("topic");
    pane.finish_write();
    assert_eq!(current_branch(&root), "topic");
}

// ── The whole workbench ─────────────────────────────────────────────────────

#[test]
fn the_workbench_runs_the_branch_list_end_to_end_and_closes_it_with_the_workspace() {
    if isolated("the_workbench_runs_the_branch_list_end_to_end_and_closes_it_with_the_workspace") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = app.open_workspace(&root);
    app.wait_ready(id);
    app.pump_until(|app| app.workbench(id).worktree().is_some_and(|m| m.is_worktree));
    let scope = app.explorer(id).ui_scope();
    app.click(scope.with("source-control"));
    app.pump_until(|app| {
        app.workbench(id)
            .explorer()
            .is_some_and(made_app::ExplorerPane::source_control_open)
    });
    let ids = app.explorer(id).branch_ids();
    app.pump_until(|app| app.ctx.read_response(ids.head()).is_some());

    app.click(ids.head());
    let feature = ids.row(&local("feature/a"));
    app.pump_until(|app| app.ctx.read_response(feature).is_some());
    app.click(feature);
    app.pump_until(|app| {
        !app.explorer(id).branch_switcher().is_running()
            && app
                .workbench(id)
                .worktree()
                .is_some_and(|m| m.branch.as_deref() == Some("feature/a"))
    });
    assert_eq!(current_branch(&root), "feature/a");
    assert!(
        !app.explorer(id).branch_switcher().is_open(),
        "the list closed after the switch"
    );
    let text = output_text(&app.settle());
    assert!(text.contains("feature/a"), "the head line updated: {text}");

    // Selecting another workspace closes an open list.
    app.click(ids.head());
    app.pump_until(|app| app.explorer(id).branch_switcher().is_open());
    app.workbench_mut(id).set_visible(false);
    assert!(!app.explorer(id).branch_switcher().is_open());
}

// ── Quitting ────────────────────────────────────────────────────────────────

/// A git whose `switch` starts a long sleep and records its pid, then waits.
#[cfg(unix)]
fn hanging_switch_git(temp: &Path, pid_file: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = temp.join("hanging-switch-git");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\ncase \"$*\" in *' switch '*) sleep 60 &\necho $! > '{}'\nwait ;; esac\nexec git \"$@\"\n",
            pid_file.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

#[cfg(unix)]
fn alive(pid: &str) -> bool {
    let state = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", pid])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default();
    !(state.is_empty() || state.starts_with('Z'))
}

/// A workspace whose git hangs in a branch switch started from the list.
#[cfg(unix)]
fn app_with_a_hanging_switch(temp: &Path) -> (AppHarness, made_app::WorkspaceId, String, PathBuf) {
    let root = branches_repo(temp);
    let pid_file = temp.join("sleep.pid");
    let slow = hanging_switch_git(temp, &pid_file);
    std::env::set_var(made_app::GIT_PROGRAM_ENV, &slow);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = app.open_workspace(&root);
    app.wait_ready(id);
    app.pump_until(|app| app.workbench(id).worktree().is_some_and(|m| m.is_worktree));
    let scope = app.explorer(id).ui_scope();
    app.click(scope.with("source-control"));
    let ids = app.explorer(id).branch_ids();
    app.pump_until(|app| app.ctx.read_response(ids.head()).is_some());
    app.click(ids.head());
    let feature = ids.row(&local("feature/a"));
    app.pump_until(|app| app.ctx.read_response(feature).is_some());
    app.click(feature);
    app.pump_until(|_| {
        pid_file.exists() && fs::read_to_string(&pid_file).is_ok_and(|pid| !pid.trim().is_empty())
    });
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_owned();
    (app, id, pid, root)
}

#[cfg(unix)]
#[test]
fn quitting_stops_a_running_branch_write_and_its_children() {
    if isolated("quitting_stops_a_running_branch_write_and_its_children") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut app, _id, pid, _root) = app_with_a_hanging_switch(temp.path());
    assert!(alive(&pid), "the write is running");

    app.model.shutdown();

    assert!(!alive(&pid), "quitting stopped git and its child");
}

#[cfg(unix)]
#[test]
fn closing_a_workspace_lets_its_branch_write_finish() {
    if isolated("closing_a_workspace_lets_its_branch_write_finish") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut app, id, pid, _root) = app_with_a_hanging_switch(temp.path());
    assert!(alive(&pid));

    assert!(app.model.close_workspace(id));
    std::thread::sleep(Duration::from_millis(500));

    assert!(
        alive(&pid),
        "only quitting stops a write; closing a tab does not"
    );
    let _ = std::process::Command::new("kill").arg(&pid).status();
}

// ── What git says while it succeeds ─────────────────────────────────────────

#[test]
fn a_warning_from_a_delete_is_a_dismissible_notice_because_its_row_is_gone() {
    use made_app::branch_switcher::BranchSwitcher;
    use made_app::worktree::{BranchList, BranchListRead, BranchOutcome, BranchReply, LocalBranch};
    use made_explorer::root_switch::RootGeneration;

    let mut switcher = BranchSwitcher::new();
    switcher.open();
    switcher.apply_reply(BranchReply::List {
        generation: RootGeneration::INITIAL,
        epoch: 0,
        read: BranchListRead::Ready(BranchList {
            current: Some("main".to_owned()),
            locals: vec![
                LocalBranch {
                    name: "main".to_owned(),
                    upstream: None,
                },
                LocalBranch {
                    name: "fix-b".to_owned(),
                    upstream: None,
                },
            ],
            remotes: Vec::new(),
        }),
    });

    switcher.apply_reply(BranchReply::Write {
        generation: RootGeneration::INITIAL,
        epoch: 0,
        write: BranchWrite::Delete {
            name: "fix-b".to_owned(),
        },
        outcome: BranchOutcome::DoneWithWarning {
            message: "warning: deleted but not its config".to_owned(),
        },
    });

    assert!(switcher.is_open(), "the list stays open after a delete");
    assert!(switcher.row_message().is_none(), "the row is gone");
    assert_eq!(
        switcher.notice(),
        Some("warning: deleted but not its config")
    );
    switcher.dismiss_notice();
    assert!(switcher.notice().is_none());
}

// ── Row states (A2) ─────────────────────────────────────────────────────────

/// Every rectangle painted in `output` with the clip it was painted under.
fn painted_rects(output: &egui::FullOutput) -> Vec<(egui::Rect, egui::epaint::RectShape)> {
    fn visit(
        shape: &egui::Shape,
        clip: egui::Rect,
        found: &mut Vec<(egui::Rect, egui::epaint::RectShape)>,
    ) {
        match shape {
            egui::Shape::Rect(rect) => found.push((clip, rect.clone())),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, clip, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, clipped.clip_rect, &mut found);
    }
    found
}

/// The color the text `needle` is painted in.
fn text_color_of(output: &egui::FullOutput, needle: &str, row: egui::Rect) -> egui::Color32 {
    fn visit(shape: &egui::Shape, needle: &str, row: egui::Rect) -> Option<egui::Color32> {
        match shape {
            egui::Shape::Text(text) if text.galley.job.text == needle && row.contains(text.pos) => {
                text.galley
                    .job
                    .sections
                    .first()
                    .map(|section| section.format.color)
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| visit(shape, needle, row)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|clipped| visit(&clipped.shape, needle, row))
        .unwrap_or_else(|| panic!("{needle} is painted"))
}

/// Strokes that outline a whole row: wide and about one row tall. The popup's
/// own border is taller and an icon button's ring narrower.
fn row_strokes(output: &egui::FullOutput) -> Vec<egui::Rect> {
    painted_rects(output)
        .into_iter()
        .filter(|(_, shape)| shape.stroke.width > 0.0 && !shape.stroke.color.is_additive())
        .filter(|(_, shape)| shape.stroke.color.a() > 0)
        .map(|(_, shape)| shape.rect)
        .filter(|rect| rect.width() > 100.0 && rect.height() < 40.0)
        .collect()
}

/// Row fills of `color` that lie on the row `row`.
fn fills_on(output: &egui::FullOutput, row: egui::Rect, color: egui::Color32) -> Vec<egui::Rect> {
    painted_rects(output)
        .into_iter()
        .filter(|(_, shape)| shape.fill == color)
        .map(|(_, shape)| shape.rect)
        .filter(|rect| rect.center().y == row.center().y && rect.width() > 100.0)
        .collect()
}

#[test]
fn no_row_paints_a_stroke_in_any_state() {
    if isolated("no_row_paints_a_stroke_in_any_state") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();
    pane.move_pointer(egui::pos2(5.0, 790.0));
    let ids = pane.ids();

    // Rest, with the current branch showing.
    assert!(row_strokes(&pane.settle()).is_empty(), "rest");

    // Hover.
    let fix = pane.row(&local("fix-b"));
    assert!(row_strokes(&pane.hover(fix)).is_empty(), "hover");

    // Focus: Down twice from the current row.
    pane.move_pointer(egui::pos2(5.0, 790.0));
    pane.key(Key::ArrowDown, Modifiers::NONE);
    pane.key(Key::ArrowDown, Modifiers::NONE);
    assert!(row_strokes(&pane.settle()).is_empty(), "focus");

    // Confirming.
    pane.key(Key::Delete, Modifiers::NONE);
    assert!(pane.h.pane.branch_switcher().is_confirming(&local("fix-b")));
    assert!(pane.has_widget(ids.confirm(&local("fix-b"))));
    assert!(row_strokes(&pane.settle()).is_empty(), "confirming");
}

#[test]
fn the_current_row_shows_only_its_check_and_primary_text_with_no_fill() {
    if isolated("the_current_row_shows_only_its_check_and_primary_text_with_no_fill") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list_by_pointer();
    pane.move_pointer(egui::pos2(5.0, 790.0));
    let output = pane.settle();
    let main = pane.h.response(pane.row(&local("main"))).rect;

    assert!(row_strokes(&output).is_empty());
    for color in [made_app::theme::BG_HOVER, made_app::theme::BG_SELECTED] {
        assert!(fills_on(&output, main, color).is_empty(), "no fill at rest");
    }
    assert_eq!(
        text_color_of(&output, "main", main),
        made_app::theme::TEXT_PRIMARY
    );
}

#[test]
fn keyboard_focus_is_the_inset_selected_fill_with_primary_text_and_no_ring() {
    if isolated("keyboard_focus_is_the_inset_selected_fill_with_primary_text_and_no_ring") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();
    pane.move_pointer(egui::pos2(5.0, 790.0));

    pane.key(Key::ArrowDown, Modifiers::NONE);
    let output = pane.settle();
    let row = pane.h.response(pane.row(&local("feature/a"))).rect;
    let fills = fills_on(&output, row, made_app::theme::BG_SELECTED);
    assert_eq!(fills.len(), 1, "one selected fill on the focused row");
    assert!(
        fills[0].left() > row.left() && fills[0].right() < row.right(),
        "the fill is inset: {:?} in {row:?}",
        fills[0]
    );
    assert_eq!(
        text_color_of(&output, "feature/a", row),
        made_app::theme::TEXT_PRIMARY
    );
    assert!(row_strokes(&output).is_empty());
}

#[test]
fn focus_wins_over_hover_and_a_hovered_unfocused_row_shows_the_hover_fill() {
    if isolated("focus_wins_over_hover_and_a_hovered_unfocused_row_shows_the_hover_fill") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();
    pane.key(Key::ArrowDown, Modifiers::NONE);
    let focused = pane.row(&local("feature/a"));
    let other = pane.row(&local("fix-b"));

    // The pointer rests on the focused row: still the focus fill.
    let output = pane.hover(focused);
    let row = pane.h.response(focused).rect;
    assert_eq!(
        fills_on(&output, row, made_app::theme::BG_SELECTED).len(),
        1
    );
    assert!(fills_on(&output, row, made_app::theme::BG_HOVER).is_empty());

    // The pointer rests on another row: it shows the hover fill alone.
    let output = pane.hover(other);
    let hovered = pane.h.response(other).rect;
    assert_eq!(
        fills_on(&output, hovered, made_app::theme::BG_HOVER).len(),
        1
    );
    assert!(fills_on(&output, hovered, made_app::theme::BG_SELECTED).is_empty());
    assert_eq!(
        fills_on(&output, row, made_app::theme::BG_SELECTED).len(),
        1
    );
}

#[test]
fn row_fills_stay_inside_the_clip_for_the_first_and_last_rows_while_scrolled() {
    if isolated("row_fills_stay_inside_the_clip_for_the_first_and_last_rows_while_scrolled") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    for number in 0..60 {
        git(&root, &["branch", &format!("many-{number:02}")]);
    }
    let mut pane = GitPane::new(&root);
    pane.open_list();
    pane.move_pointer(egui::pos2(5.0, 790.0));

    let inside = |output: &egui::FullOutput| {
        let fills: Vec<_> = painted_rects(output)
            .into_iter()
            .filter(|(_, shape)| {
                [made_app::theme::BG_SELECTED, made_app::theme::BG_HOVER].contains(&shape.fill)
                    && shape.rect.width() > 100.0
                    && shape.rect.height() < 40.0
            })
            .collect();
        assert!(!fills.is_empty(), "a row fill is painted");
        for (clip, shape) in fills {
            assert!(
                clip.expand(0.5).contains_rect(shape.rect),
                "fill {:?} lies inside the clip {clip:?}",
                shape.rect
            );
        }
    };

    // The first row, focused.
    pane.key(Key::ArrowUp, Modifiers::NONE);
    inside(&pane.settle());
    // Down through the whole list scrolls the focused row into view.
    for _ in 0..62 {
        pane.key(Key::ArrowDown, Modifiers::NONE);
        inside(&pane.settle());
    }
}

#[test]
fn icon_buttons_in_a_row_are_told_by_their_glyph_color_with_no_ring_and_no_fill() {
    if isolated("icon_buttons_in_a_row_are_told_by_their_glyph_color_with_no_ring_and_no_fill") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();
    pane.move_pointer(egui::pos2(5.0, 790.0));
    let ids = pane.ids();

    // The colors of the glyph in `button`, once nothing moves any more.
    let glyph_is = |pane: &mut GitPane, button: egui::Id, tone: egui::Color32| {
        for _ in 0..60 {
            pane.frame(Vec::new());
        }
        let output = pane.settle();
        let button = pane.h.response(button).rect;
        let boxes = painted_rects(&output)
            .into_iter()
            .filter(|(_, shape)| button.expand(4.0).contains_rect(shape.rect))
            .filter(|(_, shape)| shape.fill.a() > 0 || shape.stroke.width > 0.0)
            .count();
        assert_eq!(boxes, 0, "no ring and no fill");
        fn visit(shape: &egui::Shape, button: egui::Rect, colors: &mut Vec<egui::Color32>) {
            match shape {
                egui::Shape::Path(path)
                    if button.contains_rect(egui::Rect::from_points(&path.points)) =>
                {
                    if let egui::epaint::ColorMode::Solid(color) = path.stroke.color {
                        colors.push(color);
                    }
                }
                egui::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| visit(shape, button, colors));
                }
                _ => {}
            }
        }
        let mut colors = Vec::new();
        for clipped in &output.shapes {
            visit(&clipped.shape, button, &mut colors);
        }
        assert!(
            !colors.is_empty() && colors.iter().all(|color| *color == tone),
            "{colors:?} is not {tone:?}"
        );
    };

    // Down twice to fix-b, then Tab to its trash button.
    pane.key(Key::ArrowDown, Modifiers::NONE);
    pane.key(Key::ArrowDown, Modifiers::NONE);
    pane.settle();
    pane.key(Key::Tab, Modifiers::NONE);
    pane.settle();
    let focused = pane.h.ctx.memory(|memory| memory.focused());
    assert_eq!(
        focused,
        Some(ids.trash(&local("fix-b"))),
        "Tab reaches the trash"
    );
    glyph_is(
        &mut pane,
        ids.trash(&local("fix-b")),
        made_app::theme::ERROR,
    );

    // Activate it: check and x take its place, the row keeps its fill.
    pane.key(Key::Enter, Modifiers::NONE);
    let output = pane.settle();
    assert!(pane.h.pane.branch_switcher().is_confirming(&local("fix-b")));
    let row = pane.h.response(pane.row(&local("fix-b"))).rect;
    assert_eq!(fills_on(&output, row, made_app::theme::BG_HOVER).len(), 1);
    // The focus it is given by itself does not color it; the pointer does,
    // once it acts.
    glyph_is(
        &mut pane,
        ids.confirm(&local("fix-b")),
        made_app::theme::inactive_icon_color(),
    );
    let check = pane.h.response(ids.confirm(&local("fix-b"))).rect;
    pane.move_pointer(check.center());
    glyph_is(
        &mut pane,
        ids.confirm(&local("fix-b")),
        made_app::theme::ACCENT,
    );
    pane.move_pointer(egui::pos2(5.0, 790.0));

    // Tab between check and x.
    pane.key(Key::Tab, Modifiers::NONE);
    glyph_is(
        &mut pane,
        ids.cancel(&local("fix-b")),
        made_app::theme::ERROR,
    );
}

#[test]
fn a_pointer_opened_list_focuses_no_row_until_a_key_starts_at_the_current_row() {
    if isolated("a_pointer_opened_list_focuses_no_row_until_a_key_starts_at_the_current_row") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list_by_pointer();
    pane.move_pointer(egui::pos2(5.0, 790.0));
    let main = pane.row(&local("main"));
    let focused = pane.h.ctx.memory(|memory| memory.focused());
    assert_ne!(focused, Some(main), "no row has focus");

    pane.key(Key::ArrowDown, Modifiers::NONE);
    pane.settle();
    assert_eq!(
        pane.h.ctx.memory(|memory| memory.focused()),
        Some(main),
        "the first arrow key lands on the current row"
    );
    pane.key(Key::ArrowDown, Modifiers::NONE);
    pane.settle();
    assert_eq!(
        pane.h.ctx.memory(|memory| memory.focused()),
        Some(pane.row(&local("feature/a")))
    );
}

#[test]
fn a_keyboard_opened_list_focuses_the_current_row_with_the_selected_fill() {
    if isolated("a_keyboard_opened_list_focuses_the_current_row_with_the_selected_fill") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();
    pane.move_pointer(egui::pos2(5.0, 790.0));
    let main = pane.row(&local("main"));
    let output = pane.settle();
    assert_eq!(pane.h.ctx.memory(|memory| memory.focused()), Some(main));
    let row = pane.h.response(main).rect;
    assert_eq!(
        fills_on(&output, row, made_app::theme::BG_SELECTED).len(),
        1
    );
    assert!(row_strokes(&output).is_empty());
}

// ── The write gate shared with discards (C3.5) ──────────────────────────────

/// A git whose restore of the working tree starts a long sleep and records its
/// pid, then waits for it: killing the sleep lets the restore go on.
#[cfg(unix)]
fn hanging_restore_git(temp: &Path, pid_file: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = temp.join("hanging-restore-git");
    fs::write(
        &path,
        format!(
            "#!/bin/sh\ncase \"$*\" in *' restore --worktree'*) sleep 60 &\necho $! > '{}'\nwait ;; esac\nexec git \"$@\"\n",
            pid_file.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    path
}

/// Scenario `One write at a time`: while a discard runs, no branch action acts,
/// and they act again when it finishes.
#[cfg(unix)]
#[test]
fn the_branch_list_is_disabled_while_a_discard_runs_and_acts_again_after() {
    if isolated("the_branch_list_is_disabled_while_a_discard_runs_and_acts_again_after") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    fs::write(root.join("a.txt"), "edited\n").unwrap();
    let pid_file = temp.path().join("restore.pid");
    std::env::set_var(
        made_app::GIT_PROGRAM_ENV,
        hanging_restore_git(temp.path(), &pid_file),
    );
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = app.open_workspace(&root);
    app.wait_ready(id);
    app.pump_until(|app| app.workbench(id).worktree().is_some_and(|m| m.is_worktree));
    let scope = app.explorer(id).ui_scope();
    app.click(scope.with("source-control"));
    app.pump_until(|app| !app.explorer(id).discard_rows().is_empty());

    // Start a discard through the same state the Undo button drives.
    let row = app
        .explorer(id)
        .discard_rows()
        .iter()
        .find(|row| row.relative == Path::new("a.txt"))
        .unwrap()
        .clone();
    assert!(app
        .workbench_mut(id)
        .explorer_mut()
        .unwrap()
        .discards_mut()
        .ask(&row));
    app.pump_until(|app| {
        app.explorer(id)
            .discards()
            .inline()
            .is_some_and(|inline| inline.can_confirm)
    });
    assert!(app
        .workbench_mut(id)
        .explorer_mut()
        .unwrap()
        .discards_mut()
        .confirm());
    app.pump_until(|_| {
        pid_file.exists() && fs::read_to_string(&pid_file).is_ok_and(|pid| !pid.trim().is_empty())
    });
    assert!(app.explorer(id).discards().is_busy());

    // The list opens, but nothing in it acts.
    let ids = app.explorer(id).branch_ids();
    app.click(ids.head());
    let feature = ids.row(&local("feature/a"));
    app.pump_until(|app| app.ctx.read_response(feature).is_some());
    app.settle();
    assert!(app.explorer(id).branch_switcher().is_shared_busy());
    app.click(feature);
    app.settle();
    assert!(
        !app.explorer(id).branch_switcher().is_running(),
        "no switch starts"
    );
    assert_eq!(current_branch(&root), "main");
    // No trash button on a row while a write runs, and nothing is created.
    let fix_row = ids.row(&local("fix-b"));
    let rect = app.response(fix_row).rect;
    app.render_events(vec![egui::Event::PointerMoved(rect.center())]);
    app.settle();
    assert!(app.ctx.read_response(ids.trash(&local("fix-b"))).is_none());
    app.click(ids.row(&RowKey::Create));
    app.settle();
    assert!(
        !app.explorer(id).branch_switcher().is_creating(),
        "no create field opens"
    );
    assert!(local_branches(&root).contains(&"fix-b".to_owned()));

    // The discard finishes; the list acts again.
    let pid = fs::read_to_string(&pid_file).unwrap().trim().to_owned();
    let _ = std::process::Command::new("kill").arg(&pid).status();
    app.pump_until(|app| !app.explorer(id).discards().is_busy());
    app.pump_until(|app| !app.explorer(id).branch_switcher().is_shared_busy());
    assert_eq!(fs::read_to_string(root.join("a.txt")).unwrap(), "base\n");
    app.click(feature);
    app.pump_until(|app| {
        !app.explorer(id).branch_switcher().is_running()
            && app
                .workbench(id)
                .worktree()
                .is_some_and(|m| m.branch.as_deref() == Some("feature/a"))
    });
    assert_eq!(current_branch(&root), "feature/a");
}

// ── A click or a key meant for something else ───────────────────────────────

fn enter(pressed: bool, repeat: bool) -> egui::Event {
    egui::Event::Key {
        key: Key::Enter,
        physical_key: None,
        pressed,
        repeat,
        modifiers: Modifiers::NONE,
    }
}

impl GitPane {
    fn click_at(&mut self, position: egui::Pos2) {
        self.frame(vec![egui::Event::PointerMoved(position)]);
        self.frame(vec![pointer_button(position, true)]);
        self.frame(vec![pointer_button(position, false)]);
    }

    fn pass_time(&mut self) {
        for _ in 0..40 {
            self.frame(Vec::new());
        }
    }
}

/// The check that takes the place of the trash acts only once it has been seen
/// for a while, by a new press: not by the rest of a double click, a held key
/// or a second Enter.
#[test]
fn a_double_click_a_held_key_or_an_early_enter_never_deletes_a_branch() {
    if isolated("a_double_click_a_held_key_or_an_early_enter_never_deletes_a_branch") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();
    let ids = pane.ids();
    let fix = pane.row(&local("fix-b"));
    let nothing = |pane: &GitPane, what: &str| {
        assert!(pane.writes.is_empty(), "{what}: {:?}", pane.writes);
    };

    // A double click on the trash, and clicks around it.
    pane.hover(fix);
    let trash = pane.h.response(ids.trash(&local("fix-b"))).rect.center();
    for _ in 0..3 {
        pane.click_at(trash);
    }
    nothing(&pane, "a triple click on the trash");
    for offset in [-46.0, -36.0, -26.0, -20.0, 0.0] {
        if pane.h.pane.branch_switcher().is_confirming(&local("fix-b")) {
            pane.key(Key::Escape, Modifiers::NONE);
        }
        pane.hover(fix);
        pane.click_at(trash);
        pane.click_at(trash + egui::vec2(offset, 0.0));
        nothing(&pane, "an early click beside the trash");
    }
    // A press that began before the check acts, held until after.
    if pane.h.pane.branch_switcher().is_confirming(&local("fix-b")) {
        pane.key(Key::Escape, Modifiers::NONE);
    }
    pane.hover(fix);
    pane.click_at(trash);
    let check = trash - egui::vec2(26.0, 0.0);
    pane.frame(vec![egui::Event::PointerMoved(check)]);
    let place = pane.h.response(ids.confirm(&local("fix-b"))).rect;
    assert!(place.contains(check));
    pane.frame(vec![pointer_button(check, true)]);
    pane.pass_time();
    pane.frame(vec![pointer_button(check, false)]);
    nothing(&pane, "a press from before");
    assert_eq!(
        pane.h.response(ids.confirm(&local("fix-b"))).rect,
        place,
        "its place"
    );
    // Cancel and Escape act at once.
    pane.key(Key::Escape, Modifiers::NONE);
    assert!(!pane.h.pane.branch_switcher().is_confirming(&local("fix-b")));
    pane.hover(fix);
    pane.click_at(trash);
    pane.click_at(trash);
    assert!(!pane.h.pane.branch_switcher().is_confirming(&local("fix-b")));

    // The key that activates the trash, held down.
    pane.h
        .ctx
        .memory_mut(|memory| memory.request_focus(ids.trash(&local("fix-b"))));
    pane.hover(fix);
    pane.h
        .ctx
        .memory_mut(|memory| memory.request_focus(ids.trash(&local("fix-b"))));
    pane.settle();
    pane.frame(vec![enter(true, false)]);
    assert!(pane.h.pane.branch_switcher().is_confirming(&local("fix-b")));
    for _ in 0..40 {
        pane.frame(vec![enter(true, true)]);
    }
    nothing(&pane, "a held Enter");
    pane.frame(vec![enter(false, false)]);
    assert!(pane.h.pane.branch_switcher().is_confirming(&local("fix-b")));
    pane.key(Key::Escape, Modifiers::NONE);
    pane.settle();

    // A second Enter right after the first.
    pane.h
        .ctx
        .memory_mut(|memory| memory.request_focus(ids.trash(&local("fix-b"))));
    pane.hover(fix);
    pane.h
        .ctx
        .memory_mut(|memory| memory.request_focus(ids.trash(&local("fix-b"))));
    pane.settle();
    for _ in 0..2 {
        pane.frame(vec![enter(true, false)]);
        pane.frame(vec![enter(false, false)]);
    }
    nothing(&pane, "Enter twice");
    assert!(pane.h.pane.branch_switcher().is_confirming(&local("fix-b")));

    // Once it has been seen, a new Enter on the focused check deletes.
    pane.pass_time();
    assert!(pane
        .h
        .ctx
        .memory(|memory| memory.has_focus(ids.confirm(&local("fix-b")))));
    pane.frame(vec![enter(true, false)]);
    pane.finish_write();
    assert!(!local_branches(&root).contains(&"fix-b".to_owned()));
}

/// A branch write that a closed tab left running is stopped at quit.
#[cfg(unix)]
#[test]
fn quitting_stops_a_branch_write_whose_tab_was_closed() {
    if isolated("quitting_stops_a_branch_write_whose_tab_was_closed") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let (mut app, id, pid, _root) = app_with_a_hanging_switch(temp.path());
    assert!(app.model.close_workspace(id));
    std::thread::sleep(Duration::from_millis(300));
    assert!(alive(&pid), "closing a tab lets the write finish");
    app.model.shutdown();
    // The process can end a moment after the quit returns.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while alive(&pid) && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let stopped = !alive(&pid);
    let _ = std::process::Command::new("kill").arg(&pid).status();
    assert!(stopped, "quitting stops it");
}

/// Hovering, focusing and pressing the check do not restart its delay.
#[test]
fn the_delay_of_the_branch_check_is_not_restarted_by_hover_focus_or_a_press() {
    if isolated("the_delay_of_the_branch_check_is_not_restarted_by_hover_focus_or_a_press") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = branches_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_list();
    let ids = pane.ids();
    pane.hover(pane.row(&local("fix-b")));
    let trash = pane.h.response(ids.trash(&local("fix-b"))).rect.center();
    pane.click_at(trash);
    let check = trash - egui::vec2(26.0, 0.0);
    for _ in 0..4 {
        pane.click_at(check);
        pane.move_pointer(check - egui::vec2(60.0, 0.0));
        pane.h
            .ctx
            .memory_mut(|memory| memory.request_focus(ids.confirm(&local("fix-b"))));
        pane.frame(Vec::new());
    }
    assert!(pane.writes.is_empty(), "{:?}", pane.writes);
    for _ in 0..13 {
        pane.frame(Vec::new());
    }
    pane.click_at(check);
    pane.finish_write();
    assert!(!local_branches(&root).contains(&"fix-b".to_owned()));
}
