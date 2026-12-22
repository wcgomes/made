//! The git change diff view (D2): rows, layouts, states and the routing of git
//! view rows, driven headlessly through egui with real git repositories.

mod app_harness;
mod git_pane;
mod git_repo;
mod painted;
mod private_home;
mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use eframe::egui::{self, Key, Modifiers};
use made_app::diff_view::{
    diff_layout, set_diff_layout, CellKind, DiffAction, DiffBody, DiffLayout, DiffTable,
};
use made_app::explorer_view::{ExplorerPane, PreviewAction};
use made_app::unsaved::{Choice, Intent};
use made_app::worktree::{
    DiffContent, DiffHunk, DiffLine, DiffLineKind, DiffRequest, DiffSide, DiffStatus, GitDiff,
    GitDiffRead, GitDiffReads, GitGate, GitRunner, GROUP_CHANGES, GROUP_MERGE, GROUP_STAGED,
    GROUP_UNTRACKED,
};
use made_explorer::root_switch::RootGeneration;

use app_harness::{isolated, pointer_button, AppHarness};
use git_pane::{positions, GitPane};
use git_repo::{git, repo};
use painted::output_text;

// ── Real repositories ───────────────────────────────────────────────────────

fn numbered(count: usize, changed: impl Fn(usize) -> bool) -> String {
    (1..=count)
        .map(|n| {
            if changed(n) {
                format!("changed line {n}\n")
            } else {
                format!("line {n}\n")
            }
        })
        .collect()
}

impl GitPane {
    fn with_reads(root: &Path, reads: GitDiffReads) -> Self {
        Self::build(
            root,
            reads,
            made_app::worktree::BranchOps::new(GitRunner::with_program("git")),
            1280.0,
            800.0,
        )
    }

    fn sized(root: &Path, reads: GitDiffReads, width: f32, height: f32) -> Self {
        Self::build(
            root,
            reads,
            made_app::worktree::BranchOps::new(GitRunner::with_program("git")),
            width,
            height,
        )
    }

    fn row_id(&self, title: &'static str, index: usize) -> egui::Id {
        self.h.pane.ui_scope().with((title, index))
    }

    /// Activate the row `index` of the section `title` of the git view.
    fn open_row(&mut self, title: &'static str, index: usize) {
        let id = self.row_id(title, index);
        self.click(id);
    }

    /// Click `id` and return the text it put on the clipboard, if any.
    fn click_and_copy(&mut self, id: egui::Id) -> Option<String> {
        self.settle();
        let position = self.h.response(id).rect.center();
        let mut copied = None;
        for events in [
            vec![egui::Event::PointerMoved(position)],
            vec![pointer_button(position, true)],
            vec![pointer_button(position, false)],
        ] {
            for command in self.frame(events).platform_output.commands {
                if let egui::OutputCommand::CopyText(text) = command {
                    copied = Some(text);
                }
            }
        }
        copied
    }

    /// Wait until the open diff has an answer.
    #[track_caller]
    fn diff_ready(&mut self) -> egui::FullOutput {
        self.pump_until(|pane| {
            let layout = diff_layout(&pane.h.ctx);
            pane.h.pane.diff_view().is_some_and(|diff| {
                !matches!(diff.body(), DiffBody::Loading)
                    && !diff.is_refreshing()
                    && diff.rows_ready(layout)
            })
        });
        self.settle()
    }

    /// Read the status and what it asks of the open diff, with no frame and so
    /// no word from the watcher. The watcher tells of a write a while after it,
    /// at times only after a diff of the written file was opened, and that
    /// rightly marks the diff out of date: what a status read does by itself is
    /// seen without it.
    fn status_only(&mut self) {
        self.sync_status();
        self.pump_diff();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }

    fn diff(&self) -> &made_app::diff_view::DiffView {
        self.h.pane.diff_view().expect("a diff is open")
    }

    fn action(&self, action: DiffAction) -> egui::Id {
        self.h.pane.diff_action_id(action)
    }

    /// Open `path` in the file view and wait until it is loaded.
    fn open_file(&mut self, path: &Path) {
        self.h.pane.open_preview(path.to_path_buf());
        self.pump_until(|pane| {
            pane.h.pane.preview_document().is_some() && !pane.h.pane.preview_loading()
        });
        self.settle();
    }

    fn focus_editor(&mut self) {
        let id = self.h.pane.editor_id();
        self.h.ctx.memory_mut(|memory| memory.request_focus(id));
        self.settle();
    }
}

/// A modified file, an untracked one, a deleted one and a partially staged one.
fn mixed_repo(temp: &Path) -> PathBuf {
    let root = repo(
        temp,
        &[
            ("a.txt", b"one\ntwo\nthree\n"),
            ("gone.txt", b"first\nsecond\n"),
            ("both.txt", b"alpha\nbeta\ngamma\ndelta\nepsilon\n"),
            ("old.txt", b"keep 1\nkeep 2\nkeep 3\nkeep 4\n"),
        ],
    );
    fs::write(root.join("a.txt"), "one\nTWO\nthree\n").unwrap();
    fs::write(root.join("new.txt"), "fresh 1\nfresh 2\n").unwrap();
    fs::remove_file(root.join("gone.txt")).unwrap();
    // One change staged, a different one left in the working tree.
    fs::write(
        root.join("both.txt"),
        "ALPHA\nbeta\ngamma\ndelta\nepsilon\n",
    )
    .unwrap();
    git(&root, &["add", "both.txt"]);
    fs::write(
        root.join("both.txt"),
        "ALPHA\nbeta\ngamma\ndelta\nEPSILON\n",
    )
    .unwrap();
    // A staged rename with a content change.
    git(&root, &["mv", "old.txt", "renamed.txt"]);
    fs::write(root.join("renamed.txt"), "keep 1\nkeep 2\nKEEP 3\nkeep 4\n").unwrap();
    git(&root, &["add", "renamed.txt"]);
    root
}

// ── Rows ────────────────────────────────────────────────────────────────────

fn read(root: &Path, side: DiffSide, path: &str) -> GitDiff {
    let request = DiffRequest {
        side,
        path: PathBuf::from(path),
        original: None,
    };
    match GitRunner::with_program("git").read_diff(root, &request) {
        GitDiffRead::Ready(diff) => diff,
        other => panic!("diff read failed: {other:?}"),
    }
}

fn hunks_of(diff: &GitDiff) -> Vec<made_app::worktree::DiffHunk> {
    match &diff.content {
        DiffContent::Text(hunks) => hunks.clone(),
        other => panic!("not text: {other:?}"),
    }
}

#[test]
fn unified_rows_carry_context_old_and_new_numbers_and_markers() {
    if isolated("unified_rows_carry_context_old_and_new_numbers_and_markers") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let hunks = hunks_of(&read(&root, DiffSide::WorkingTree, "a.txt"));

    let table = DiffTable::build(&hunks, DiffLayout::Unified);

    assert_eq!(table.columns.len(), 1);
    let rows: Vec<_> = table.columns[0]
        .rows
        .iter()
        .map(|cell| (cell.kind, cell.numbers, cell.text.as_str()))
        .collect();
    assert_eq!(
        rows,
        vec![
            (CellKind::Hunk, [None, None], "@@ -1,3 +1,3 @@"),
            (CellKind::Context, [Some(1), Some(1)], "one"),
            (CellKind::Removed, [Some(2), None], "two"),
            (CellKind::Added, [None, Some(2)], "TWO"),
            (CellKind::Context, [Some(3), Some(3)], "three"),
        ]
    );
    // The marker is text, not only a color.
    assert_eq!(CellKind::Added.marker(), "+");
    assert_eq!(CellKind::Removed.marker(), "-");
    assert_eq!(CellKind::Context.marker(), "");
}

#[test]
fn side_by_side_rows_are_aligned_with_filler_where_a_side_has_no_line() {
    if isolated("side_by_side_rows_are_aligned_with_filler_where_a_side_has_no_line") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = repo(
        temp.path(),
        &[("f.txt", b"keep\ndrop 1\ndrop 2\nkeep too\nend\n")],
    );
    // Two lines become one, and a line is only added.
    fs::write(root.join("f.txt"), "keep\nnew\nkeep too\nend\nextra\n").unwrap();
    let hunks = hunks_of(&read(&root, DiffSide::WorkingTree, "f.txt"));

    let table = DiffTable::build(&hunks, DiffLayout::SideBySide);

    assert_eq!(table.columns.len(), 2);
    let (left, right) = (&table.columns[0].rows, &table.columns[1].rows);
    assert_eq!(left.len(), right.len(), "the two sides stay aligned by row");
    let pair = |index: usize| (left[index].kind, right[index].kind);
    assert_eq!(pair(0), (CellKind::Hunk, CellKind::Filler));
    assert_eq!(pair(1), (CellKind::Context, CellKind::Context));
    assert_eq!(left[1].numbers[0], Some(1));
    assert_eq!(right[1].numbers[0], Some(1));
    assert_eq!(pair(2), (CellKind::Removed, CellKind::Added));
    assert_eq!(left[2].text, "drop 1");
    assert_eq!(right[2].text, "new");
    assert_eq!(
        pair(3),
        (CellKind::Removed, CellKind::Filler),
        "the removal with nothing opposite has blank filler"
    );
    assert_eq!(left[3].numbers[0], Some(3));
    assert_eq!(right[3].numbers[0], None);
    let last = left.len() - 1;
    assert_eq!(
        pair(last),
        (CellKind::Filler, CellKind::Added),
        "an added line with nothing opposite has blank filler on the left"
    );
    assert_eq!(right[last].text, "extra");
}

// ── Unified by default ──────────────────────────────────────────────────────

#[test]
fn a_changed_row_opens_a_unified_diff_with_markers_numbers_and_the_header() {
    if isolated("a_changed_row_opens_a_unified_diff_with_markers_numbers_and_the_header") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);

    pane.open_row(GROUP_CHANGES, 0);
    let output = pane.diff_ready();
    let text = output_text(&output);

    assert_eq!(
        diff_layout(&pane.h.ctx),
        DiffLayout::Unified,
        "unified by default"
    );
    // The header: file name, the compared side, the toggle, Open file, Copy
    // path and Close, and none of the file view's age counter or Terminal.
    assert!(text.contains("a.txt"), "the file name:\n{text}");
    assert!(text.contains("Working tree"), "the compared side");
    for action in [
        DiffAction::Unified,
        DiffAction::SideBySide,
        DiffAction::OpenFile,
        DiffAction::CopyPath,
        DiffAction::Close,
    ] {
        let label = action.label();
        let rect = pane.h.response(pane.action(action)).rect;
        assert_eq!(rect.size(), egui::vec2(24.0, 24.0), "{label} is an icon");
        assert!(!text.contains(label), "{label} is not painted:\n{text}");
    }
    assert!(!text.contains("Terminal"), "no Terminal action");
    assert!(!text.contains(" ago"), "no age counter");
    // The change: a hunk, its context and both sides of the edit.
    for needle in ["@@ -1,3 +1,3 @@", "one", "two", "TWO", "three"] {
        assert!(text.contains(needle), "{needle} is shown:\n{text}");
    }
    // The markers are painted next to their lines, whatever the colors.
    let painted = positions(&output);
    let row_of = |needle: &str| {
        painted
            .iter()
            .find(|(text, _)| text == needle)
            .unwrap_or_else(|| panic!("{needle} is painted"))
            .1
            .y
    };
    let near = |marker: &str, line: &str| {
        let line_y = row_of(line);
        painted
            .iter()
            .any(|(text, pos)| text == marker && (pos.y - line_y).abs() < 9.0)
    };
    assert!(near("+", "TWO"), "an added line has a + marker");
    assert!(near("-", "two"), "a removed line has a - marker");
    // Old and new numbers of the context line `three` (3 and 3) and of the
    // changed line (old 2, new 2).
    let numbers_near = |line: &str| {
        let line_y = row_of(line);
        painted
            .iter()
            .filter(|(text, pos)| {
                text.chars().all(|c| c.is_ascii_digit())
                    && !text.is_empty()
                    && (pos.y - line_y).abs() < 9.0
                    && pos.x < 400.0
            })
            .count()
    };
    assert_eq!(
        numbers_near("three"),
        2,
        "a context line has old and new numbers"
    );
    assert_eq!(numbers_near("two"), 1, "a removed line has its old number");
    assert_eq!(numbers_near("TWO"), 1, "an added line has its new number");
    // The explorer still shows the git view.
    assert!(text.contains("REPOS"), "the explorer stays on the git view");
    assert!(text.contains("Changes ("), "{text}");
}

// ── Side by side ────────────────────────────────────────────────────────────

#[test]
fn the_toggle_selects_side_by_side_for_every_diff_until_the_application_restarts() {
    if isolated("the_toggle_selects_side_by_side_for_every_diff_until_the_application_restarts") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();

    let toggle = pane.action(DiffAction::SideBySide);
    pane.click(toggle);
    let output = pane.diff_ready();

    assert_eq!(diff_layout(&pane.h.ctx), DiffLayout::SideBySide);
    // The previous version on the left and the new one on the right, in
    // aligned columns.
    let painted = positions(&output);
    let find = |needle: &str| painted.iter().find(|(text, _)| text == needle).unwrap().1;
    assert!(
        find("two").x < find("TWO").x,
        "the previous version is left of the new one"
    );
    assert!(
        (find("two").y - find("TWO").y).abs() < 9.0,
        "in the same row"
    );

    // Another changed file also opens side by side.
    pane.open_row(GROUP_CHANGES, 1);
    pane.diff_ready();
    assert_eq!(diff_layout(&pane.h.ctx), DiffLayout::SideBySide);
    assert!(pane.diff().target().path.ends_with("both.txt"));

    // A restart is a new egui context: the diff opens unified again.
    let mut restarted = GitPane::new(&root);
    restarted.open_row(GROUP_CHANGES, 0);
    restarted.diff_ready();
    assert_eq!(diff_layout(&restarted.h.ctx), DiffLayout::Unified);
}

#[test]
fn side_by_side_columns_scroll_vertically_together() {
    if isolated("side_by_side_columns_scroll_vertically_together") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = repo(
        temp.path(),
        &[("long.txt", numbered(400, |_| false).as_bytes())],
    );
    fs::write(root.join("long.txt"), numbered(400, |n| n % 25 == 0)).unwrap();
    let mut pane = GitPane::new(&root);
    set_diff_layout(&pane.h.ctx, DiffLayout::SideBySide);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();

    // The pointer is over the left column when the wheel turns.
    let left_column = egui::pos2(300.0, 400.0);
    pane.frame(vec![egui::Event::PointerMoved(left_column)]);
    for _ in 0..4 {
        pane.frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -400.0),
            modifiers: Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
        }]);
    }
    let output = pane.settle();

    let split = 1280.0 * 0.6;
    let numbers = |left: bool| -> Vec<u32> {
        positions(&output)
            .into_iter()
            .filter(|(text, pos)| {
                !text.is_empty()
                    && text.chars().all(|c| c.is_ascii_digit())
                    && pos.y > 100.0
                    && if left {
                        pos.x < split / 2.0
                    } else {
                        pos.x > split / 2.0 && pos.x < split
                    }
            })
            .filter_map(|(text, _)| text.parse().ok())
            .collect()
    };
    let (left, right) = (numbers(true), numbers(false));
    assert!(!left.is_empty() && !right.is_empty());
    assert!(
        left.iter().min().unwrap() > &10,
        "the diff scrolled down: {left:?}"
    );
    assert_eq!(
        left.iter().min(),
        right.iter().min(),
        "both columns show the same rows"
    );
    assert_eq!(left.iter().max(), right.iter().max());
}

// ── Sections ────────────────────────────────────────────────────────────────

#[test]
fn a_partially_staged_file_shows_only_the_change_of_each_section() {
    if isolated("a_partially_staged_file_shows_only_the_change_of_each_section") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);

    let lines = |pane: &GitPane| -> Vec<String> {
        pane.diff()
            .hunks()
            .expect("text hunks")
            .iter()
            .flat_map(|hunk| hunk.lines.iter().map(|line| line.text.clone()))
            .collect()
    };

    pane.open_row(GROUP_STAGED, 0);
    pane.diff_ready();
    // Staged rows are `both.txt` and the rename; the first sorts to both.txt.
    assert!(pane.diff().target().path.ends_with("both.txt"));
    let staged = pane.text();
    assert!(staged.contains("Staged"), "{staged}");
    let staged_lines = lines(&pane);
    assert!(
        staged_lines.contains(&"ALPHA".to_owned()),
        "the staged change shows"
    );
    assert!(
        !staged_lines.iter().any(|line| line == "EPSILON"),
        "the unstaged change is not part of the staged diff"
    );

    pane.open_row(GROUP_CHANGES, 1);
    pane.diff_ready();
    assert!(pane.diff().target().path.ends_with("both.txt"));
    let unstaged = pane.text();
    assert!(unstaged.contains("Working tree"), "{unstaged}");
    let unstaged_lines = lines(&pane);
    assert!(
        unstaged_lines.contains(&"EPSILON".to_owned()),
        "the unstaged change shows"
    );
    assert!(
        !unstaged_lines.iter().any(|line| line == "ALPHA"),
        "the staged change is not part of the working-tree diff"
    );
}

#[test]
fn untracked_deleted_and_renamed_files_show_their_whole_change() {
    if isolated("untracked_deleted_and_renamed_files_show_their_whole_change") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);

    // Untracked: every line added, no line removed.
    pane.open_row(GROUP_UNTRACKED, 0);
    pane.diff_ready();
    let untracked = pane.text();
    assert!(untracked.contains("fresh 1") && untracked.contains("fresh 2"));
    assert!(pane.diff().target().path.ends_with("new.txt"));
    let rows = pane.h.pane.diff_view().unwrap().hunks().unwrap().to_vec();
    let table = DiffTable::build(&rows, DiffLayout::Unified);
    assert!(table.columns[0]
        .rows
        .iter()
        .all(|cell| matches!(cell.kind, CellKind::Added | CellKind::Hunk)));
    let has = |pane: &GitPane, action| pane.h.ctx.read_response(pane.action(action)).is_some();
    assert!(has(&pane, DiffAction::OpenFile));

    // Deleted: every line removed and no Open file.
    pane.open_row(GROUP_CHANGES, 2);
    pane.diff_ready();
    let deleted = pane.text();
    assert!(pane.diff().target().path.ends_with("gone.txt"));
    assert!(deleted.contains("first") && deleted.contains("second"));
    assert!(
        !has(&pane, DiffAction::OpenFile),
        "no Open file for a deleted file"
    );
    assert!(has(&pane, DiffAction::CopyPath) && has(&pane, DiffAction::Close));
    let rows = pane.h.pane.diff_view().unwrap().hunks().unwrap().to_vec();
    let table = DiffTable::build(&rows, DiffLayout::Unified);
    assert!(table.columns[0]
        .rows
        .iter()
        .all(|cell| matches!(cell.kind, CellKind::Removed | CellKind::Hunk)));

    // A staged rename: both paths and the content difference between them.
    pane.open_row(GROUP_STAGED, 1);
    pane.diff_ready();
    let renamed = pane.text();
    assert!(pane.diff().target().path.ends_with("renamed.txt"));
    assert!(
        renamed.contains("old.txt") && renamed.contains("renamed.txt"),
        "both paths are shown:\n{renamed}"
    );
    assert!(renamed.contains("KEEP 3") && renamed.contains("keep 3"));
    assert!(matches!(
        pane.diff().body(),
        DiffBody::Ready(GitDiff {
            status: DiffStatus::Renamed { .. },
            ..
        })
    ));
}

// ── States ──────────────────────────────────────────────────────────────────

#[test]
fn a_binary_change_says_so_and_shows_no_bytes() {
    if isolated("a_binary_change_says_so_and_shows_no_bytes") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = repo(
        temp.path(),
        &[("blob.bin", b"\0\x01\x02 before \xff\xfe\0")],
    );
    fs::write(root.join("blob.bin"), b"\0\x01\x02 SECRETBYTES \xff\xfd\0").unwrap();
    let mut pane = GitPane::new(&root);

    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();
    let text = pane.text();

    assert!(text.contains("Binary file changed"), "{text}");
    assert!(!text.contains("SECRETBYTES"), "raw bytes are never shown");
    assert!(!text.contains('\0'));
}

#[test]
fn a_diff_over_two_mebibytes_says_how_large_it_is() {
    if isolated("a_diff_over_two_mebibytes_says_how_large_it_is") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = repo(temp.path(), &[("big.txt", b"start\n")]);
    fs::write(root.join("big.txt"), "x".repeat(3 * 1024 * 1024) + "\n").unwrap();
    let mut pane = GitPane::new(&root);

    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();
    let text = pane.text();

    assert!(matches!(pane.diff().body(), DiffBody::TooLarge));
    assert!(text.contains("Diff too large"), "{text}");
    assert!(text.contains("2.0 MB"), "{text}");
}

#[cfg(unix)]
#[test]
fn a_change_of_the_file_mode_alone_states_the_old_and_new_mode() {
    if isolated("a_change_of_the_file_mode_alone_states_the_old_and_new_mode") {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = repo(temp.path(), &[("run.sh", b"echo hi\n")]);
    fs::set_permissions(root.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    let mut pane = GitPane::new(&root);

    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();
    let text = pane.text();

    assert!(text.contains("File mode changed"), "{text}");
    assert!(text.contains("100644") && text.contains("100755"), "{text}");
}

#[test]
fn a_submodule_change_shows_the_previous_and_new_commit_ids() {
    if isolated("a_submodule_change_shows_the_previous_and_new_commit_ids") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();
    let request = pane.diff().target().request.clone();

    pane.h.pane.apply_diff_reply(
        &request,
        GitDiffRead::Ready(GitDiff {
            status: DiffStatus::Modified,
            old_mode: Some("160000".to_owned()),
            new_mode: Some("160000".to_owned()),
            content: DiffContent::Submodule {
                old: Some("1111111111111111111111111111111111111111".to_owned()),
                new: Some("2222222222222222222222222222222222222222".to_owned()),
            },
        }),
    );
    let text = pane.text();

    assert!(text.contains("Submodule changed"), "{text}");
    assert!(text.contains("1111111111111111111111111111111111111111"));
    assert!(text.contains("2222222222222222222222222222222222222222"));
}

#[test]
fn a_failed_diff_read_shows_diff_unavailable_and_blocks_nothing() {
    if isolated("a_failed_diff_read_shows_diff_unavailable_and_blocks_nothing") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::with_reads(
        &root,
        GitDiffReads::new(GitRunner::with_program("git")).without_worker(),
    );

    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();
    let text = pane.text();

    assert!(text.contains("Diff unavailable"), "{text}");
    // The git view and the file tree stay usable: another row still opens.
    assert!(text.contains("both.txt"), "the git view still lists files");
    pane.open_row(GROUP_CHANGES, 1);
    assert!(pane.diff().target().path.ends_with("both.txt"));
    let files = pane.h.pane.ui_scope().with("explorer-view");
    pane.click(files);
    assert!(
        !pane.h.pane.source_control_open(),
        "the file tree is usable"
    );
}

#[test]
fn a_diff_follows_the_change_and_ends_at_no_changes() {
    if isolated("a_diff_follows_the_change_and_ends_at_no_changes") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();
    assert!(pane.text().contains("TWO"));

    // The file is written again: the status still lists it the same way, but
    // the diff reads again and shows the new content.
    fs::write(root.join("a.txt"), "one\nTWO\nthree\nfour\n").unwrap();
    pane.pump_until(|pane| {
        pane.sync_status();
        pane.diff().hunks().is_some_and(|hunks| {
            hunks
                .iter()
                .flat_map(|hunk| hunk.lines.iter())
                .any(|line| line.text == "four")
        })
    });
    assert!(pane.text().contains("four"));

    // The change is reverted in the terminal: nothing is left to show.
    git(&root, &["checkout", "--", "a.txt"]);
    pane.sync_status();
    pane.settle();
    let reverted = pane.text();
    assert!(reverted.contains("No changes"), "{reverted}");
}

#[test]
fn a_status_read_re_reads_the_open_diff_silently_and_keeps_identical_rows() {
    if isolated("a_status_read_re_reads_the_open_diff_silently_and_keeps_identical_rows") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();
    assert!(pane.diff().rows_ready(DiffLayout::Unified));

    // Another file changes and the status is read again and again.
    fs::write(root.join("both.txt"), "ALPHA\nbeta\ngamma\ndelta\nOTHER\n").unwrap();
    for _ in 0..60 {
        pane.status_only();
        assert!(
            !pane.diff().is_refreshing(),
            "a status read marked the diff of a.txt out of date"
        );
        assert!(
            pane.diff().rows_ready(DiffLayout::Unified),
            "identical answers keep the rows that were built"
        );
    }
}

/// `f.txt` of 40 lines with the lines 2 and 38 edited, so its diff has two
/// hunks.
fn two_hunk_repo(temp: &Path) -> PathBuf {
    let plain: String = (1..=40).map(|n| format!("line {n}\n")).collect();
    let root = repo(temp, &[("f.txt", plain.as_bytes())]);
    let edited: String = (1..=40)
        .map(|n| match n {
            2 => "EDIT-A\n".to_owned(),
            38 => "EDIT-B\n".to_owned(),
            n => format!("line {n}\n"),
        })
        .collect();
    fs::write(root.join("f.txt"), edited).unwrap();
    root
}

fn diff_lines(pane: &GitPane) -> Vec<String> {
    pane.diff()
        .hunks()
        .map(|hunks| {
            hunks
                .iter()
                .flat_map(|hunk| hunk.lines.iter().map(|line| line.text.clone()))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn staging_one_hunk_outside_made_updates_the_open_changes_diff() {
    if isolated("staging_one_hunk_outside_made_updates_the_open_changes_diff") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = two_hunk_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();
    assert!(diff_lines(&pane).contains(&"EDIT-A".to_owned()));
    assert!(diff_lines(&pane).contains(&"EDIT-B".to_owned()));

    // What `git add -p` does for the first hunk: only the index is written, and
    // the file stays "modified" in the same section.
    let patch = git(&root, &["diff", "--", "f.txt"]);
    let after_first = patch.find("@@").unwrap() + 2;
    let second = after_first + patch[after_first..].find("\n@@").unwrap();
    let first_hunk = format!("{}\n", &patch[..second]);
    let patch_file = temp.path().join("first-hunk.patch");
    fs::write(&patch_file, first_hunk).unwrap();
    git(&root, &["apply", "--cached", patch_file.to_str().unwrap()]);

    let deadline = std::time::Instant::now() + git_pane::patience();
    loop {
        pane.status_only();
        assert!(
            !pane.diff().is_refreshing(),
            "the update is silent: no out-of-date banner"
        );
        let lines = diff_lines(&pane);
        if lines.contains(&"EDIT-B".to_owned()) && !lines.contains(&"EDIT-A".to_owned()) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{lines:?}");
    }
    pane.diff_ready();
    assert!(pane.text().contains("EDIT-B"));
}

#[test]
fn staging_more_outside_made_updates_the_open_staged_diff() {
    if isolated("staging_more_outside_made_updates_the_open_staged_diff") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_STAGED, 0);
    pane.diff_ready();
    assert!(pane.diff().target().path.ends_with("both.txt"));
    assert!(diff_lines(&pane).contains(&"ALPHA".to_owned()));
    assert!(!diff_lines(&pane).contains(&"BETA2".to_owned()));

    // The file is edited and staged again later; it is still "staged modified".
    fs::write(
        root.join("both.txt"),
        "ALPHA\nBETA2\ngamma\ndelta\nepsilon\n",
    )
    .unwrap();
    git(&root, &["add", "both.txt"]);

    pane.pump_until(|pane| {
        pane.sync_status();
        diff_lines(pane).contains(&"BETA2".to_owned())
    });
}

#[test]
fn a_change_that_moves_to_another_section_is_read_again_or_gone() {
    if isolated("a_change_that_moves_to_another_section_is_read_again_or_gone") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();

    // Staging moves a.txt out of "Changes": the open diff has nothing left.
    git(&root, &["add", "a.txt"]);
    pane.sync_status();
    pane.settle();

    assert!(pane.text().contains("No changes"));
}

#[test]
fn a_late_answer_does_not_bring_back_a_change_that_is_gone() {
    if isolated("a_late_answer_does_not_bring_back_a_change_that_is_gone") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();
    let request = pane.diff().target().request.clone();
    let stale = pane.diff().body().clone();

    git(&root, &["checkout", "--", "a.txt"]);
    pane.sync_status();
    pane.settle();
    assert!(matches!(
        pane.diff().body(),
        DiffBody::Ready(GitDiff {
            content: DiffContent::NoChanges,
            ..
        })
    ));
    // The read that was running when the status changed answers late.
    let DiffBody::Ready(old) = stale else {
        panic!("a diff was read")
    };
    pane.h
        .pane
        .apply_diff_reply(&request, GitDiffRead::Ready(old));

    assert!(pane.text().contains("No changes"));
}

fn text_diff(lines: Vec<(DiffLineKind, &str)>) -> GitDiff {
    let count = u32::try_from(lines.len()).unwrap();
    let mut old = 0;
    let mut new = 0;
    let lines = lines
        .into_iter()
        .map(|(kind, text)| {
            let (old_number, new_number) = match kind {
                DiffLineKind::Context => {
                    old += 1;
                    new += 1;
                    (Some(old), Some(new))
                }
                DiffLineKind::Removed => {
                    old += 1;
                    (Some(old), None)
                }
                DiffLineKind::Added => {
                    new += 1;
                    (None, Some(new))
                }
            };
            DiffLine {
                kind,
                old_number,
                new_number,
                text: text.to_owned(),
                no_newline: false,
            }
        })
        .collect();
    GitDiff {
        status: DiffStatus::Modified,
        old_mode: None,
        new_mode: None,
        content: DiffContent::Text(vec![DiffHunk {
            old_start: 1,
            old_lines: count,
            new_start: 1,
            new_lines: count,
            section: "\u{202e}section\u{1b}[0m".to_owned(),
            lines,
        }]),
    }
}

#[test]
fn hostile_diff_content_is_shown_sanitized_and_bounded() {
    if isolated("hostile_diff_content_is_shown_sanitized_and_bounded") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();
    let request = pane.diff().target().request.clone();
    let long = "x".repeat(5000);
    let diff = text_diff(vec![
        (DiffLineKind::Context, "\u{1b}]0;owned\u{7}title"),
        (DiffLineKind::Removed, "carriage\rreturn\u{0}nul"),
        (
            DiffLineKind::Added,
            "bidi \u{202e}override\u{2066}isolate\u{200b}zero",
        ),
        (DiffLineKind::Added, "tab\there"),
        (DiffLineKind::Added, &long),
    ]);

    // The rows hold no control or formatting character and no line is longer
    // than the bound.
    let DiffContent::Text(hunks) = &diff.content else {
        unreachable!()
    };
    for layout in [DiffLayout::Unified, DiffLayout::SideBySide] {
        for cell in DiffTable::build(hunks, layout)
            .columns
            .iter()
            .flat_map(|column| column.rows.iter())
        {
            assert!(
                !cell
                    .text
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{202e}' | '\u{2066}' | '\u{200b}')),
                "{:?}",
                cell.text
            );
            assert!(cell.text.chars().count() <= 4096, "{}", cell.text.len());
        }
    }
    // And so is what reaches the screen.
    pane.h
        .pane
        .apply_diff_reply(&request, GitDiffRead::Ready(diff));
    pane.diff_ready();
    let text = pane.text();
    for banned in [
        '\u{1b}', '\u{7}', '\r', '\u{0}', '\u{202e}', '\u{2066}', '\u{200b}',
    ] {
        assert!(!text.contains(banned), "{banned:?} reached the screen");
    }
    assert!(text.contains("title") && text.contains("carriage"));
    assert!(!text.contains(&"x".repeat(4097)), "the long line is cut");
}

#[test]
fn a_large_diff_builds_its_rows_off_the_ui_thread_and_keeps_them_across_toggles_and_rereads() {
    if isolated(
        "a_large_diff_builds_its_rows_off_the_ui_thread_and_keeps_them_across_toggles_and_rereads",
    ) {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();
    let request = pane.diff().target().request.clone();
    let lines: Vec<(DiffLineKind, &str)> = (0..60_000)
        .map(|n| {
            if n % 2 == 0 {
                (DiffLineKind::Removed, "old line of the large change")
            } else {
                (DiffLineKind::Added, "new line of the large change")
            }
        })
        .collect();
    let large = text_diff(lines);

    pane.h
        .pane
        .apply_diff_reply(&request, GitDiffRead::Ready(large.clone()));
    let first = pane.frame(Vec::new());
    assert!(
        output_text(&first).contains("Preparing the diff"),
        "the rows are still being built"
    );
    assert!(!pane.diff().rows_ready(DiffLayout::Unified));
    pane.diff_ready();
    assert!(pane.diff().rows_ready(DiffLayout::Unified));

    // The other layout is built once, and both stay.
    set_diff_layout(&pane.h.ctx, DiffLayout::SideBySide);
    pane.diff_ready();
    set_diff_layout(&pane.h.ctx, DiffLayout::Unified);
    pane.settle();
    assert!(pane.diff().rows_ready(DiffLayout::Unified));
    assert!(pane.diff().rows_ready(DiffLayout::SideBySide));

    // A read that finds the same diff keeps the rows.
    pane.h
        .pane
        .apply_diff_reply(&request, GitDiffRead::Ready(large));
    assert!(pane.diff().rows_ready(DiffLayout::Unified));
    assert!(pane.diff().rows_ready(DiffLayout::SideBySide));
}

fn many_hunks(count: usize) -> Vec<DiffHunk> {
    (0..count)
        .map(|n| {
            let start = u32::try_from(n * 10 + 1).unwrap();
            DiffHunk {
                old_start: start,
                old_lines: 1,
                new_start: start,
                new_lines: 1,
                section: String::new(),
                lines: vec![
                    DiffLine {
                        kind: DiffLineKind::Removed,
                        old_number: Some(start),
                        new_number: None,
                        text: format!("old {n}"),
                        no_newline: false,
                    },
                    DiffLine {
                        kind: DiffLineKind::Added,
                        old_number: None,
                        new_number: Some(start),
                        text: format!("new {n}"),
                        no_newline: false,
                    },
                ],
            }
        })
        .collect()
}

#[test]
fn a_build_that_is_no_longer_wanted_stops_early() {
    let hunks = many_hunks(1000);
    for layout in [DiffLayout::Unified, DiffLayout::SideBySide] {
        let asked = std::cell::Cell::new(0_usize);
        let built = DiffTable::build_unless(&hunks, layout, &|| {
            asked.set(asked.get() + 1);
            asked.get() >= 3
        });
        assert!(built.is_none(), "{layout:?} was cancelled");
        assert_eq!(asked.get(), 3, "{layout:?} stopped at the third question");
        assert!(
            DiffTable::build_unless(&hunks, layout, &|| false).is_some(),
            "{layout:?} builds when nobody cancels"
        );
    }
}

#[test]
fn a_replaced_diff_discards_the_build_of_the_one_it_replaced() {
    if isolated("a_replaced_diff_discards_the_build_of_the_one_it_replaced") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();
    let request = pane.diff().target().request.clone();
    let big = text_diff(
        (0..60_000)
            .map(|n| {
                if n % 2 == 0 {
                    (DiffLineKind::Removed, "stale-old")
                } else {
                    (DiffLineKind::Added, "stale-new")
                }
            })
            .collect(),
    );
    pane.h
        .pane
        .apply_diff_reply(&request, GitDiffRead::Ready(big));
    pane.frame(Vec::new());
    assert!(
        !pane.diff().rows_ready(DiffLayout::Unified),
        "the build runs"
    );

    // The change is read again before the build is done.
    pane.h.pane.apply_diff_reply(
        &request,
        GitDiffRead::Ready(text_diff(vec![(DiffLineKind::Added, "fresh-line")])),
    );
    pane.diff_ready();
    let text = pane.text();

    assert!(text.contains("fresh-line"), "{text}");
    assert!(
        !text.contains("stale-"),
        "the old rows were never installed"
    );
}

#[test]
fn a_diff_hashes_to_the_same_fingerprint_exactly_when_it_shows_the_same() {
    use made_app::diff_view::diff_fingerprint;
    let same = |lines: Vec<(DiffLineKind, &str)>| GitDiffRead::Ready(text_diff(lines));
    let one = same(vec![
        (DiffLineKind::Added, "a"),
        (DiffLineKind::Removed, "b"),
    ]);
    let again = same(vec![
        (DiffLineKind::Added, "a"),
        (DiffLineKind::Removed, "b"),
    ]);
    let other = same(vec![
        (DiffLineKind::Added, "a"),
        (DiffLineKind::Removed, "c"),
    ]);

    assert_eq!(diff_fingerprint(&one), diff_fingerprint(&again));
    assert_ne!(diff_fingerprint(&one), diff_fingerprint(&other));
    assert_ne!(
        diff_fingerprint(&one),
        diff_fingerprint(&GitDiffRead::TooLarge)
    );
}

#[test]
fn an_answer_for_another_diff_is_never_shown() {
    if isolated("an_answer_for_another_diff_is_never_shown") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();
    let stale = DiffRequest {
        side: DiffSide::WorkingTree,
        path: PathBuf::from("other.txt"),
        original: None,
    };

    pane.h.pane.apply_diff_reply(
        &stale,
        GitDiffRead::Unavailable {
            reason: "late".to_owned(),
        },
    );

    assert!(matches!(pane.diff().body(), DiffBody::Ready(_)));
}

// ── Actions and routing ─────────────────────────────────────────────────────

#[test]
fn open_file_opens_the_editable_file_view_and_the_explorer_stays_on_the_git_view() {
    if isolated("open_file_opens_the_editable_file_view_and_the_explorer_stays_on_the_git_view") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();

    let open = pane.action(DiffAction::OpenFile);
    pane.click(open);
    pane.pump_until(|pane| pane.h.pane.preview_document().is_some());
    let text = pane.text();

    assert!(
        pane.h.pane.diff_view().is_none(),
        "the diff gave way to the file"
    );
    assert!(text.contains("TWO"), "the working-tree file is shown");
    assert!(pane.h.pane.editor_text().is_some(), "in the editor");
    assert!(pane.h.pane.source_control_open(), "the git view stays");
}

#[test]
fn close_returns_to_the_terminal_and_a_copy_puts_the_path_on_the_clipboard() {
    if isolated("close_returns_to_the_terminal_and_a_copy_puts_the_path_on_the_clipboard") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();

    let copy = pane.action(DiffAction::CopyPath);
    let copied = pane.click_and_copy(copy);
    assert_eq!(
        copied.as_deref(),
        Some(root.join("a.txt").to_str().unwrap())
    );

    let close = pane.action(DiffAction::Close);
    pane.click(close);
    assert!(pane.h.pane.diff_view().is_none());
    assert!(pane.h.pane.preview_path().is_none());
}

#[test]
fn the_diff_offers_no_stage_unstage_discard_or_revert_by_pointer_or_keyboard() {
    if isolated("the_diff_offers_no_stage_unstage_discard_or_revert_by_pointer_or_keyboard") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    for layout in [DiffLayout::Unified, DiffLayout::SideBySide] {
        pane.open_row(GROUP_CHANGES, 0);
        set_diff_layout(&pane.h.ctx, layout);
        pane.diff_ready();
        let output = pane.settle();
        for (label, _) in positions(&output) {
            let label = label.to_lowercase();
            let first = label.split_whitespace().next().unwrap_or("");
            assert!(
                !["stage", "unstage", "discard", "revert", "commit", "stash"].contains(&first),
                "{layout:?} offers an action: {label}"
            );
        }
        // The only actions are the toggle, Open file, Copy path and Close.
        for action in [
            DiffAction::Unified,
            DiffAction::SideBySide,
            DiffAction::OpenFile,
            DiffAction::CopyPath,
            DiffAction::Close,
        ] {
            assert!(
                pane.h.ctx.read_response(pane.action(action)).is_some(),
                "{action:?}"
            );
        }
        // Keys that would stage in other tools do nothing here.
        pane.key(Key::S, Modifiers::NONE);
        pane.key(Key::Delete, Modifiers::NONE);
        let status = git(&root, &["status", "--porcelain"]);
        assert!(
            status.contains("M a.txt"),
            "git state is untouched: {status}"
        );
        assert!(status.contains("?? new.txt"), "{status}");
    }
}

#[test]
fn the_header_icons_name_their_action_and_the_toggle_is_a_radio_pair() {
    use egui::accesskit::{Role, Toggled};
    if isolated("the_header_icons_name_their_action_and_the_toggle_is_a_radio_pair") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();
    pane.h.ctx.enable_accesskit();
    pane.settle();
    let update = pane.settle().platform_output.accesskit_update.unwrap();
    for (action, role, toggled) in [
        (DiffAction::Unified, Role::RadioButton, Some(Toggled::True)),
        (
            DiffAction::SideBySide,
            Role::RadioButton,
            Some(Toggled::False),
        ),
        (DiffAction::OpenFile, Role::Button, None),
        (DiffAction::CopyPath, Role::Button, None),
        (DiffAction::Close, Role::Button, None),
    ] {
        let id = pane.action(action).accesskit_id();
        let (_, node) = update.nodes.iter().find(|(node, _)| *node == id).unwrap();
        assert_eq!(node.label(), Some(action.label()));
        assert_eq!((node.role(), node.toggled()), (role, toggled), "{action:?}");
    }
}

#[test]
fn the_compact_header_keeps_every_action_reachable() {
    if isolated("the_compact_header_keeps_every_action_reachable") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::sized(
        &root,
        GitDiffReads::new(GitRunner::with_program("git")),
        720.0,
        480.0,
    );
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();

    let surface_right = (720.0_f32 * 0.6).floor();
    for action in [
        DiffAction::Unified,
        DiffAction::SideBySide,
        DiffAction::OpenFile,
        DiffAction::CopyPath,
        DiffAction::Close,
    ] {
        let rect = pane.h.response(pane.action(action)).rect;
        assert!(
            rect.left() >= 0.0 && rect.right() <= surface_right && rect.top() >= 0.0,
            "{action:?} fits the compact header: {rect:?}"
        );
    }
    let text = pane.text();
    assert!(text.contains("TWO"), "the diff still shows:\n{text}");
}

#[test]
fn a_directory_row_opens_no_diff_and_no_file_view() {
    if isolated("a_directory_row_opens_no_diff_and_no_file_view") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = repo(temp.path(), &[("a.txt", b"a\n")]);
    // A nested repository is listed by git as one directory.
    let nested = root.join("nested");
    fs::create_dir(&nested).unwrap();
    git(&nested, &["init", "-q", "-b", "main"]);
    fs::write(nested.join("inner.txt"), "x\n").unwrap();
    git(&nested, &["add", "."]);
    git(&nested, &["commit", "-q", "-m", "inner"]);
    let mut pane = GitPane::new(&root);
    assert!(
        pane.text().contains("nested"),
        "git lists the nested repository as a row"
    );
    assert!(!pane.h.pane.take_preview_opened());

    pane.open_row(GROUP_UNTRACKED, 0);
    pane.settle();

    assert!(pane.h.pane.diff_view().is_none(), "no diff");
    assert!(pane.h.pane.preview_path().is_none(), "no file view");
    assert!(
        !pane.h.pane.take_preview_opened(),
        "the left surface is unchanged"
    );
}

#[test]
fn a_merge_changes_row_opens_the_working_tree_file_with_its_markers_for_resolution() {
    if isolated("a_merge_changes_row_opens_the_working_tree_file_with_its_markers_for_resolution") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = repo(temp.path(), &[("c.txt", b"base\n")]);
    git(&root, &["checkout", "-q", "-b", "other"]);
    fs::write(root.join("c.txt"), "other\n").unwrap();
    git(&root, &["commit", "-q", "-am", "other"]);
    git(&root, &["checkout", "-q", "main"]);
    fs::write(root.join("c.txt"), "main\n").unwrap();
    git(&root, &["commit", "-q", "-am", "main"]);
    let merge = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["merge", "other"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(!merge.status.success(), "the merge stops on the conflict");
    let mut pane = GitPane::new(&root);

    pane.open_row(GROUP_MERGE, 0);
    pane.pump_until(|pane| pane.h.pane.editor_text().is_some());

    assert!(
        pane.h.pane.diff_view().is_none(),
        "a conflicted row opens no diff"
    );
    let opened = pane.h.pane.editor_text().unwrap().to_owned();
    assert!(
        opened.contains("<<<<<<<") && opened.contains(">>>>>>>"),
        "{opened}"
    );
    assert!(pane.h.pane.source_control_open());

    // Resolve by editing the text and saving.
    pane.focus_editor();
    pane.key(Key::A, Modifiers::COMMAND);
    pane.type_text("resolved\n");
    pane.key(Key::S, Modifiers::COMMAND);
    pane.pump_until(|pane| !pane.h.pane.save_in_flight());
    assert_eq!(
        fs::read_to_string(root.join("c.txt")).unwrap(),
        "resolved\n"
    );
    assert!(
        !git(&root, &["ls-files", "-u"]).is_empty(),
        "saving did not mark the conflict resolved"
    );
    assert!(
        git(&root, &["status", "--porcelain"]).starts_with("UU c.txt"),
        "saving did not stage the file"
    );
}

#[test]
fn a_git_view_row_asks_before_replacing_a_document_with_unsaved_edits() {
    if isolated("a_git_view_row_asks_before_replacing_a_document_with_unsaved_edits") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_file(&root.join("new.txt"));
    pane.focus_editor();
    pane.type_text("mine");
    pane.settle();

    pane.open_row(GROUP_CHANGES, 0);

    assert!(
        matches!(pane.h.pane.prompt_intent(), Some(Intent::OpenDiff(target)) if target.path.ends_with("a.txt")),
        "the git view asks first"
    );
    assert!(pane.h.pane.diff_view().is_none());
    pane.h.pane.answer_prompt(Choice::Cancel);
    assert!(pane.h.pane.has_unsaved_edits(), "Cancel keeps the edits");
    assert!(pane.h.pane.diff_view().is_none());

    pane.open_row(GROUP_CHANGES, 0);
    pane.h.pane.answer_prompt(Choice::DontSave);
    pane.diff_ready();
    assert!(
        pane.diff().target().path.ends_with("a.txt"),
        "Don't Save opens the diff"
    );
    assert!(!pane.h.pane.has_unsaved_edits());
}

#[test]
fn a_root_change_keeps_no_diff() {
    if isolated("a_root_change_keeps_no_diff") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.open_row(GROUP_CHANGES, 0);
    pane.diff_ready();

    // A diff is not a document: nothing of it is kept across a root change,
    // so the workspace returns to the terminal.
    assert!(!pane.h.pane.keeps_file_view_across_root_change());
    assert!(pane.h.pane.detach_retained().is_none());
    let replaced = ExplorerPane::new(&root, RootGeneration::new(1));
    assert!(replaced.diff_view().is_none());
    assert!(replaced.preview_path().is_none());
}

#[test]
fn a_diff_answer_from_before_a_root_change_is_dropped() {
    if isolated("a_diff_answer_from_before_a_root_change_is_dropped") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut reads = GitDiffReads::new(GitRunner::with_program("git"));
    let old = GitGate {
        generation: RootGeneration::INITIAL,
        epoch: 0,
    };
    let new = GitGate {
        generation: RootGeneration::new(1),
        epoch: 0,
    };
    reads.request(
        old,
        root.clone(),
        DiffRequest {
            side: DiffSide::WorkingTree,
            path: PathBuf::from("a.txt"),
            original: None,
        },
    );
    std::thread::sleep(std::time::Duration::from_millis(500));

    assert!(
        reads.poll(new).is_empty(),
        "the old root's answer is rejected"
    );
}

// ── The whole workbench ─────────────────────────────────────────────────────

#[test]
fn the_workbench_reads_the_diff_of_a_git_view_row_and_close_returns_to_the_terminal() {
    if isolated("the_workbench_reads_the_diff_of_a_git_view_row_and_close_returns_to_the_terminal")
    {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = mixed_repo(temp.path());
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = app.open_workspace(&root);
    app.wait_ready(id);
    app.pump_until(|app| app.workbench(id).worktree().is_some_and(|m| m.is_worktree));
    let scope = app.explorer(id).ui_scope();
    app.click(scope.with("source-control"));
    app.pump_until(|app| {
        app.workbench(id)
            .explorer()
            .is_some_and(ExplorerPane::source_control_open)
    });
    let row = app.explorer(id).ui_scope().with((GROUP_CHANGES, 0usize));
    app.pump_until(|app| app.ctx.read_response(row).is_some());

    app.click(row);
    app.pump_until(|app| {
        app.explorer(id)
            .diff_view()
            .is_some_and(|diff| matches!(diff.body(), DiffBody::Ready(_)))
    });
    assert_eq!(
        app.workbench(id).left_surface(),
        made_app::LeftSurface::Preview,
        "the diff replaces the terminal"
    );
    // The rows are prepared off the UI thread once the diff is read.
    app.pump_until(|app| output_text(&app.render()).contains("TWO"));
    let text = output_text(&app.settle());
    assert!(
        text.contains("TWO") && text.contains("Working tree"),
        "{text}"
    );

    app.click(app.explorer(id).preview_action_id(PreviewAction::Close));
    assert_eq!(
        app.workbench(id).left_surface(),
        made_app::LeftSurface::Terminal
    );
    assert!(app.explorer(id).diff_view().is_none());
}
