//! The `COMMITS` section of the git view: its split, its states, the graph
//! rows, a commit's files and the three views of one, driven headlessly
//! through egui with real git repositories.

mod app_harness;
mod git_pane;
mod git_repo;
mod painted;
mod private_home;
mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

use eframe::egui::{self, Key, Modifiers};
use made_app::app::WorkspaceId;
use made_app::commit_history_view::{DEFAULT_SHARE, MIN_PART, RETRY_AFTER};
use made_app::diagnostics::DiagnosticLog;
use made_app::diff_view::{diff_layout, CommitFileMode, DiffAction, DiffBody};
use made_app::explorer_view::ExplorerPane;
use made_app::worktree::{HistoryQuery, HistoryRead, GROUP_CHANGES};

use app_harness::{isolated, pointer_button, AppHarness};
use git_pane::{positions, GitPane};
use git_repo::{git, repo};
use painted::output_text;

/// A history with every kind of change: `first`, then `all kinds`, then a
/// merge of `side`; the working tree is clean but for `a.txt`.
fn history_repo(temp: &Path) -> PathBuf {
    let root = repo(
        temp,
        &[
            ("a.txt", b"one\n"),
            ("gone.txt", b"bye\n"),
            ("old.txt", b"1\n2\n3\n4\n5\n"),
        ],
    );
    git(&root, &["checkout", "-q", "-b", "side"]);
    fs::write(root.join("side.txt"), "side\n").unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "on side"]);
    git(&root, &["checkout", "-q", "main"]);
    fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
    fs::write(root.join("new.txt"), "new\n").unwrap();
    git(&root, &["rm", "-q", "gone.txt"]);
    git(&root, &["mv", "old.txt", "moved.txt"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "all kinds"]);
    git(
        &root,
        &["merge", "-q", "--no-ff", "-m", "merge side", "side"],
    );
    fs::write(root.join("a.txt"), "one\ntwo\nthree\n").unwrap();
    git(&root, &["commit", "-q", "-am", "later"]);
    fs::write(root.join("a.txt"), "one\ntwo\nthree\non disk\n").unwrap();
    root
}

/// Add `count` commits `n0`, `n1`, ... to `main` in one go, each with `files`
/// as `git fast-import` takes them.
fn import(root: &Path, temp: &Path, count: usize, files: &str) {
    let mut stream = String::new();
    for number in 0..count {
        let subject = format!("n{number}");
        stream.push_str(&format!(
            "commit refs/heads/main\ncommitter T <t@example.invalid> {} +0000\ndata {}\n{subject}\n",
            1_700_000_000 + number,
            subject.len()
        ));
        if number == 0 {
            stream.push_str("from refs/heads/main^0\n");
        }
        stream.push_str(files);
        stream.push('\n');
    }
    let input = temp.join("stream");
    fs::write(&input, stream).unwrap();
    let imported = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["fast-import", "--quiet", "--force"])
        .stdin(fs::File::open(&input).unwrap())
        .status()
        .unwrap();
    assert!(imported.success());
}

impl GitPane {
    fn listed(&mut self) -> egui::FullOutput {
        self.pump_until(|pane| !pane.h.pane.history().commits().is_empty());
        self.settle()
    }

    fn subjects(&self) -> Vec<String> {
        let commits = self.h.pane.history().commits();
        commits
            .iter()
            .map(|commit| commit.subject.clone())
            .collect()
    }

    /// Click the painted text `text`.
    #[track_caller]
    fn click_text(&mut self, text: &str) {
        let at = self.position(text) + egui::vec2(2.0, 4.0);
        self.frame(vec![egui::Event::PointerMoved(at)]);
        self.frame(vec![pointer_button(at, true)]);
        self.frame(vec![pointer_button(at, false)]);
        self.settle();
    }

    #[track_caller]
    fn position(&mut self, text: &str) -> egui::Pos2 {
        let output = self.settle();
        positions(&output)
            .into_iter()
            .find(|(painted, _)| painted == text)
            .unwrap_or_else(|| panic!("{text:?} is not painted:\n{}", output_text(&output)))
            .1
    }

    /// Expand the commit `subject` and wait for its files.
    #[track_caller]
    fn expand(&mut self, subject: &str) {
        self.click_text(subject);
        self.pump_until(|pane| !pane.text().contains("Reading files…"));
        self.settle();
    }

    #[track_caller]
    fn choose(&mut self, mode: CommitFileMode) -> String {
        let id = self.h.pane.commit_mode_id(mode);
        self.click(id);
        self.shown()
    }

    /// The text painted once the open file is read and its rows are built.
    #[track_caller]
    fn shown(&mut self) -> String {
        self.pump_until(|pane| {
            let layout = diff_layout(&pane.h.ctx);
            pane.h.pane.diff_view().is_some_and(|diff| {
                !matches!(diff.body(), DiffBody::Loading)
                    && !diff.is_refreshing()
                    && diff.rows_ready(layout)
            })
        });
        self.text()
    }

    fn offers(&self, id: egui::Id) -> bool {
        self.h.ctx.read_response(id).is_some()
    }

    fn title_top(&self) -> f32 {
        self.h
            .response(self.h.pane.history_ids().title())
            .rect
            .top()
    }

    fn drag_divider(&mut self, to: f32) {
        let id = self.h.pane.history_ids().divider();
        let from = self.h.response(id).rect.center();
        let end = egui::pos2(from.x, to);
        self.frame(vec![egui::Event::PointerMoved(from)]);
        self.frame(vec![pointer_button(from, true)]);
        self.frame(vec![egui::Event::PointerMoved(from.lerp(end, 0.5))]);
        self.frame(vec![egui::Event::PointerMoved(end)]);
        self.frame(vec![pointer_button(end, false)]);
        self.settle();
    }

    fn walks(&self) -> usize {
        self.history_asked
            .iter()
            .filter(|query| matches!(query, HistoryQuery::Log { .. }))
            .count()
    }
}

// ── The split ───────────────────────────────────────────────────────────────

#[test]
fn the_section_starts_at_a_third_is_dragged_within_bounds_and_collapses() {
    if isolated("the_section_starts_at_a_third_is_dragged_within_bounds_and_collapses") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut pane = GitPane::new(&history_repo(temp.path()));
    pane.listed();
    let height = pane.h.height;
    let section = height - pane.title_top();
    assert!(
        (section / height - DEFAULT_SHARE).abs() < 0.03,
        "{section} of {height}"
    );
    let row = pane.h.pane.ui_scope().with((GROUP_CHANGES, 0usize));
    assert!(pane.h.response(row).rect.bottom() < pane.title_top());
    assert!(pane.position("later").y > pane.title_top());

    pane.drag_divider(height * 0.4);
    let dragged = pane.title_top();
    assert!((dragged - height * 0.4).abs() < 8.0, "{dragged}");
    pane.drag_divider(height + 50.0);
    assert!(height - pane.title_top() >= MIN_PART);
    pane.drag_divider(0.0);
    let divider = pane.h.pane.history_ids().divider();
    assert!(
        pane.h.response(divider).rect.top() >= MIN_PART,
        "the changes keep their part"
    );
    pane.drag_divider(height * 0.4);
    let dragged = pane.title_top();

    // Collapsed by keyboard, restored by pointer, at the same size.
    let title = pane.h.pane.history_ids().title();
    pane.h.ctx.memory_mut(|memory| memory.request_focus(title));
    pane.settle();
    pane.key(Key::Enter, Modifiers::NONE);
    assert!(!pane.text().contains("later"));
    assert!(height - pane.title_top() < 40.0, "only the title is left");
    pane.click(title);
    assert!(pane.text().contains("later"));
    assert_eq!(pane.title_top(), dragged);

    // The share is kept, not the pixels.
    pane.h.height = height / 2.0;
    pane.settle();
    let share = |top: f32, height: f32| (height - top) / height;
    let kept = share(pane.title_top(), height / 2.0);
    assert!((kept - share(dragged, height)).abs() < 0.05, "{kept}");
}

#[test]
fn a_repository_without_commits_and_a_failing_read_say_so_and_recover() {
    if isolated("a_repository_without_commits_and_a_failing_read_say_so_and_recover") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = git_repo::workspace(temp.path(), "empty", &[("a.txt", b"a\n")]);
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.name", "Made Test"]);
    git(&root, &["config", "user.email", "made@example.invalid"]);
    let mut pane = GitPane::new(&root);
    pane.pump_until(|pane| pane.text().contains("No commits yet"));
    assert!(pane.text().contains("a.txt"), "the changes stay usable");

    // An answer that failed, first with nothing to keep, then with a list.
    let now = Instant::now();
    let history = pane.h.pane.history_mut();
    history.reset();
    history.note_shown();
    let query = history.take_request(now).expect("the first read");
    assert!(pane.text().contains("Reading commits…"));
    let failed = || HistoryRead::unavailable("git is on fire");
    let history = pane.h.pane.history_mut();
    history.apply(&query, failed(), now);
    history.note_shown();
    assert!(history.take_request(now).is_none(), "a failed read rests");
    let text = pane.text();
    assert!(text.contains("Commit history unavailable\n") && text.contains("git is on fire"));

    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "base"]);
    let list = pane.runner_list(&root);
    let later = now + RETRY_AFTER;
    let history = pane.h.pane.history_mut();
    history.note_shown();
    let query = history.take_request(later).expect("tried again");
    history.apply(&query, list.clone(), later);
    history.note_status(u64::MAX);
    history.note_shown();
    let query = history.take_request(later).expect("a new status");
    history.apply(&query, failed(), later);
    let text = pane.text();
    assert!(
        text.contains("showing the last list") && text.contains("base"),
        "{text}"
    );
    let history = pane.h.pane.history_mut();
    history.note_shown();
    let query = history.take_request(later + RETRY_AFTER).expect("again");
    assert!(
        matches!(query, HistoryQuery::Log { known: None, .. }),
        "after a failure the history is walked"
    );
    history.apply(&query, list, later + RETRY_AFTER);
    assert!(!pane.text().contains("unavailable"));
}

impl GitPane {
    fn runner_list(&self, root: &Path) -> HistoryRead {
        let query = HistoryQuery::Log {
            limit: 200,
            known: None,
        };
        made_remote::git::GitRunner::new().read_history(root, &query)
    }
}

// ── The list ────────────────────────────────────────────────────────────────

#[test]
fn commits_show_their_references_and_a_merge_its_lines() {
    if isolated("commits_show_their_references_and_a_merge_its_lines") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = history_repo(temp.path());
    git(&root, &["tag", "v1", "HEAD~1"]);
    git(&root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(&root, &["update-ref", "refs/remotes/origin/away", "HEAD~1"]);
    let mut pane = GitPane::new(&root);
    let text = output_text(&pane.listed());
    assert_eq!(pane.subjects()[..2], ["later", "merge side"]);
    assert_eq!(pane.subjects().len(), 5);
    // The remote branch of the current one is its short name beside it.
    for label in ["main", "origin", "side", "v1", "origin/away"] {
        assert!(text.lines().any(|line| line == label), "{label}:\n{text}");
    }
    assert!(!text.contains("origin/main"));

    // A commit made in the terminal shows once the status is read, and an
    // unchanged repository is not walked again.
    let walks = pane.walks();
    pane.sync_status();
    pane.pump_until(|pane| pane.walks() > walks);
    assert!(matches!(
        pane.history_asked.last(),
        Some(HistoryQuery::Log { known: Some(_), .. })
    ));
    git(
        &root,
        &["commit", "-q", "--allow-empty", "-m", "from outside"],
    );
    pane.sync_status();
    pane.pump_until(|pane| pane.subjects()[0] == "from outside");
}

#[test]
fn a_detached_head_is_labelled_and_details_name_everything() {
    if isolated("a_detached_head_is_labelled_and_details_name_everything") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = history_repo(temp.path());
    git(&root, &["checkout", "-q", "-f", "--detach", "HEAD~1"]);
    let mut pane = GitPane::new(&root);
    pane.listed();
    let text = pane.text();
    assert!(text.lines().any(|line| line == "HEAD"), "{text}");
    let at = pane.position("merge side") + egui::vec2(2.0, 4.0);
    pane.frame(vec![egui::Event::PointerMoved(at)]);
    let mut text = String::new();
    for _ in 0..12 {
        text = pane.text();
    }
    let id = git(&root, &["rev-parse", "HEAD"]);
    for part in [id.as_str(), "Made Test", "HEAD (detached)"] {
        assert!(text.contains(part), "{part}:\n{text}");
    }
}

#[test]
fn a_long_history_is_read_in_pages_and_keeps_its_place() {
    if isolated("a_long_history_is_read_in_pages_and_keeps_its_place") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = repo(temp.path(), &[("a.txt", b"one\n")]);
    import(&root, temp.path(), 450, "");
    let mut pane = GitPane::new(&root);
    pane.listed();
    assert_eq!(pane.subjects().len(), 200);
    pane.expand("n449");

    let list = pane.h.pane.history_ids().list();
    pane.h.ctx.memory_mut(|memory| memory.request_focus(list));
    pane.settle();
    pane.key(Key::End, Modifiers::NONE);
    pane.pump_until(|pane| pane.subjects().len() == 400);
    pane.settle();
    let first = pane.position("n250");
    assert!(first.y > pane.title_top(), "the list kept its place");

    // A new commit on top moves nothing in view, and nothing collapses.
    git(&root, &["commit", "-q", "--allow-empty", "-m", "newest"]);
    pane.sync_status();
    pane.pump_until(|pane| pane.subjects()[0] == "newest");
    assert_eq!(pane.position("n250"), first);
    let expanded = pane.h.pane.history().commits()[1].id;
    assert!(pane.h.pane.history().is_expanded(&expanded));

    pane.h.ctx.memory_mut(|memory| memory.request_focus(list));
    pane.settle();
    pane.key(Key::End, Modifiers::NONE);
    pane.pump_until(|pane| pane.subjects().len() == 452);
    pane.key(Key::Home, Modifiers::NONE);
    let text = pane.text();
    assert!(text.contains("newest") && text.contains("n449"), "{text}");
}

#[test]
fn references_that_do_not_fit_are_counted() {
    if isolated("references_that_do_not_fit_are_counted") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = repo(temp.path(), &[("a.txt", b"one\n")]);
    for name in ["alpha", "bravo", "charlie", "delta", "echo"] {
        git(&root, &["branch", &format!("feature/{name}")]);
    }
    let mut pane = GitPane::new(&root);
    // An explorer 288 points wide: two fifths of the window.
    pane.h.width = 720.0;
    let text = output_text(&pane.listed());
    assert!(text.lines().any(|line| line == "main"), "{text}");
    assert!(text.lines().any(|line| line == "base"), "{text}");
    let hidden = text
        .lines()
        .find_map(|line| line.strip_prefix('+')?.parse::<usize>().ok())
        .unwrap_or_else(|| panic!("no counter:\n{text}"));
    let shown = text
        .lines()
        .filter(|line| line.contains("feature/"))
        .count();
    assert_eq!(shown + hidden, 5, "{text}");
}

#[test]
fn a_push_moves_the_remote_label_to_the_newest_commit() {
    if isolated("a_push_moves_the_remote_label_to_the_newest_commit") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = repo(temp.path(), &[("a.txt", b"one\n")]);
    let origin = temp.path().join("origin.git");
    git(&root, &["init", "-q", "--bare", origin.to_str().unwrap()]);
    git(
        &root,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&root, &["push", "-q", "-u", "origin", "main"]);
    git(&root, &["commit", "-q", "--allow-empty", "-m", "ahead"]);
    let mut pane = GitPane::new(&root);
    pane.listed();
    let (ahead, base) = (pane.position("ahead").y, pane.position("base").y);
    assert!((pane.position("origin/main").y - base).abs() < 6.0);
    assert!(ahead < base);
    git(&root, &["push", "-q"]);
    pane.sync_status();
    pane.pump_until(|pane| !pane.text().contains("origin/main"));
    assert!((pane.position("origin").y - ahead).abs() < 6.0);
}

#[test]
fn a_history_past_the_limit_ends_with_a_line_that_says_so() {
    if isolated("a_history_past_the_limit_ends_with_a_line_that_says_so") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = repo(temp.path(), &[("a.txt", b"one\n")]);
    import(&root, temp.path(), 5_050, "");
    let mut pane = GitPane::new(&root);
    pane.listed();
    let list = pane.h.pane.history_ids().list();
    pane.h.ctx.memory_mut(|memory| memory.request_focus(list));
    pane.settle();
    let mut listed = 200;
    while listed < 5_000 {
        pane.key(Key::End, Modifiers::NONE);
        pane.pump_until(|pane| pane.subjects().len() > listed);
        assert_eq!(pane.subjects().len(), listed + 200);
        listed += 200;
    }
    pane.key(Key::End, Modifiers::NONE);
    for _ in 0..20 {
        pane.settle();
    }
    assert_eq!(pane.subjects().len(), 5_000, "it ends there");
    assert!(pane.text().contains("Older commits are not shown"));
}

#[test]
fn a_commit_of_too_many_files_says_that_more_are_not_listed() {
    if isolated("a_commit_of_too_many_files_says_that_more_are_not_listed") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = repo(temp.path(), &[("a.txt", b"one\n")]);
    let files: String = (0..5_001)
        .map(|file| format!("M 100644 inline f{file:05}\ndata 0\n\n"))
        .collect();
    import(&root, temp.path(), 1, &files);
    let mut pane = GitPane::new(&root);
    pane.listed();
    pane.expand("n0");
    pane.key(Key::ArrowDown, Modifiers::NONE);
    pane.key(Key::End, Modifiers::NONE);
    let text = pane.text();
    assert!(
        text.contains("Only the first 5000 files are shown"),
        "{text}"
    );
}

// ── Files ───────────────────────────────────────────────────────────────────

#[test]
fn a_commit_expands_into_its_files_and_collapses() {
    if isolated("a_commit_expands_into_its_files_and_collapses") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut pane = GitPane::new(&history_repo(temp.path()));
    pane.listed();
    pane.drag_divider(100.0);
    pane.expand("all kinds");
    let text = pane.text();
    for file in ["a.txt", "gone.txt", "moved.txt", "new.txt"] {
        assert!(text.lines().any(|line| line == file), "{file}:\n{text}");
    }
    pane.expand("merge side");
    assert!(pane.text().contains("side.txt"), "against the first parent");
    pane.click_text("all kinds");
    let text = pane.text();
    assert!(!text.contains("moved.txt") && text.contains("side.txt"));
    pane.expand("base");
    assert!(pane.text().contains("old.txt"), "all files of the first");
}

#[test]
fn a_subfolder_shows_its_files_and_counts_the_rest() {
    if isolated("a_subfolder_shows_its_files_and_counts_the_rest") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = repo(
        temp.path(),
        &[("in/a", b"1"), ("b", b"1"), ("c", b"1"), ("d", b"1")],
    );
    let mut pane = GitPane::new(&root.join("in"));
    pane.listed();
    pane.expand("base");
    let text = pane.text();
    assert!(text.contains("3 files outside this folder"), "{text}");
    assert!(text.lines().any(|line| line == "a"));
}

/// Type a command into the workspace's shell.
fn shell(app: &mut AppHarness, id: WorkspaceId, command: &str) {
    let mut log = DiagnosticLog::new();
    let terminal = app
        .model
        .workspace_mut(id)
        .and_then(|workbench| workbench.terminal_mut())
        .expect("terminal");
    for ch in command.chars().chain(['\r']) {
        terminal.send_key(
            made_terminal::Key::Char(ch),
            made_terminal::Modifiers::default(),
            &mut log,
        );
    }
}

#[test]
fn a_root_change_leaves_nothing_of_the_earlier_root_but_the_size() {
    if isolated("a_root_change_leaves_nothing_of_the_earlier_root_but_the_size") {
        return;
    }
    if !Path::new("/bin/bash").exists() {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(temp.path()).unwrap();
    let root = history_repo(&base);
    let other = git_repo::workspace(&base, "other", &[("b.txt", b"b\n")]);
    git(&other, &["init", "-q", "-b", "main"]);
    git(&other, &["config", "user.name", "Made Test"]);
    git(&other, &["config", "user.email", "made@example.invalid"]);
    git(&other, &["add", "."]);
    git(&other, &["commit", "-q", "-m", "elsewhere"]);
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = app.open_workspace(&root);
    app.wait_ready(id);
    let show = |app: &mut AppHarness| {
        app.pump_until(|app| app.workbench(id).worktree().is_some_and(|m| m.is_worktree));
        app.settle();
        if !app.explorer(id).source_control_open() {
            let scope = app.explorer(id).ui_scope();
            app.click(scope.with("source-control"));
        }
    };
    show(&mut app);
    app.pump_until(|app| app.explorer(id).history().commits().len() == 5);
    app.settle();
    // Dragged and collapsed is how the section must come back.
    let title = app.explorer(id).history_ids().title();
    let divider = app.explorer(id).history_ids().divider();
    let from = app.response(divider).rect.center();
    app.render_events(vec![egui::Event::PointerMoved(from)]);
    app.render_events(vec![pointer_button(from, true)]);
    let to = from - egui::vec2(0.0, 120.0);
    app.render_events(vec![egui::Event::PointerMoved(from.lerp(to, 0.5))]);
    app.render_events(vec![egui::Event::PointerMoved(to)]);
    app.render_events(vec![pointer_button(to, false)]);
    app.settle();
    let dragged = app.response(title).rect.top();
    assert!(dragged < from.y - 60.0);
    app.click(title);
    assert!(!app.explorer(id).history().is_open());
    shell(&mut app, id, &format!("cd '{}'", other.display()));
    app.pump_until(|app| app.workbench(id).explorer_root() == Some(other.as_path()));
    assert!(app.explorer(id).history().commits().is_empty());
    assert!(!app.explorer(id).history().is_open(), "it stays collapsed");
    show(&mut app);
    let title = app.explorer(id).history_ids().title();
    app.click(title);
    app.pump_until(|app| app.explorer(id).history().commits().len() == 1);
    app.settle();
    let title = app.explorer(id).history_ids().title();
    assert!((app.response(title).rect.top() - dragged).abs() < 2.0);
    let text = output_text(&app.render());
    assert!(!text.contains("all kinds"), "{text}");
}

#[test]
fn the_keyboard_reaches_a_commit_and_opens_its_file() {
    if isolated("the_keyboard_reaches_a_commit_and_opens_its_file") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let mut pane = GitPane::new(&history_repo(temp.path()));
    pane.listed();
    let list = pane.h.pane.history_ids().list();
    pane.h.ctx.memory_mut(|memory| memory.request_focus(list));
    pane.settle();
    let filled = |pane: &mut GitPane, row: usize| {
        let row = pane.h.response(pane.h.pane.history_ids().row(row)).rect;
        let output = pane.settle();
        painted::rects(&output).iter().any(|painted| {
            painted.fill == made_app::theme::BG_SELECTED && painted.rect.center() == row.center()
        })
    };
    assert!(filled(&mut pane, 0), "the focus shows at once");
    pane.key(Key::ArrowDown, Modifiers::NONE);
    assert!(filled(&mut pane, 1));
    assert!(
        pane.text().contains("Made Test ·"),
        "the commit reached shows its details"
    );
    pane.key(Key::ArrowRight, Modifiers::NONE);
    pane.pump_until(|pane| pane.text().contains("side.txt"));
    pane.key(Key::ArrowDown, Modifiers::NONE);
    pane.key(Key::Enter, Modifiers::NONE);
    let text = pane.shown();
    assert!(text.contains("+1 -0"), "{text}");
    let target = pane.h.pane.diff_view().unwrap().target();
    assert!(target.path.ends_with("side.txt"));
    assert!(
        !pane.h.ctx.memory(|memory| memory.has_focus(list)),
        "the file has the keyboard"
    );
}

// ── The three views ─────────────────────────────────────────────────────────

#[test]
fn one_file_shows_its_change_its_content_and_the_distance_to_disk() {
    if isolated("one_file_shows_its_change_its_content_and_the_distance_to_disk") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = history_repo(temp.path());
    let id = |revision: &str| git(&root, &["rev-parse", "--short=8", revision]);
    let (commit, parent) = (id("HEAD~2"), id("HEAD~3"));
    let mut pane = GitPane::new(&root);
    pane.listed();
    pane.drag_divider(100.0);
    pane.expand("all kinds");
    // The changes list `a.txt` too: the file of the commit is the lower one.
    let output = pane.settle();
    let at = positions(&output)
        .into_iter()
        .filter(|(text, _)| text == "a.txt")
        .map(|(_, at)| at + egui::vec2(2.0, 4.0))
        .max_by(|a, b| a.y.total_cmp(&b.y))
        .unwrap();
    for event in [
        egui::Event::PointerMoved(at),
        pointer_button(at, true),
        pointer_button(at, false),
    ] {
        pane.frame(vec![event]);
    }
    let text = pane.shown();
    let has = |text: &str, line: &str| text.lines().any(|painted| painted == line);
    assert!(has(&text, "DIFF") && has(&text, "two") && !has(&text, "three"));
    assert!(text.contains(&format!("{parent} → {commit}")), "{text}");
    assert!(text.contains("+1 -0"));

    // A header without room for the sides names them on the line below.
    let width = std::mem::replace(&mut pane.h.width, 720.0);
    let text = pane.text();
    assert!(text.contains(&format!("{parent} → {commit}")), "{text}");
    pane.h.width = width;

    let text = pane.choose(CommitFileMode::AtCommit);
    assert!(has(&text, "PREVIEW") && !has(&text, "DIFF"), "{text}");
    assert!(text.contains(&format!("{commit} · read-only")), "{text}");
    assert!(text.contains("two") && !text.contains("three") && !has(&text, "+"));
    let toggle = pane.h.pane.diff_action_id(DiffAction::SideBySide);
    assert!(!pane.offers(toggle), "a whole file has no diff layout");
    let open_file = pane.h.pane.diff_action_id(DiffAction::OpenFile);
    assert!(pane.offers(open_file));

    let text = pane.choose(CommitFileMode::VsCurrent);
    assert!(pane.offers(toggle));
    assert!(text.contains(&format!("{commit} → Working tree")), "{text}");
    assert!(has(&text, "three") && has(&text, "on disk") && text.contains("+2 -0"));

    // The file changes: the comparison with it follows, and committed content
    // is not even read again.
    fs::write(root.join("a.txt"), "one\ntwo\nthree\nedited elsewhere\n").unwrap();
    pane.pump_until(|pane| {
        pane.sync_status();
        pane.text().contains("edited elsewhere")
    });
    for (mode, content) in [
        (CommitFileMode::Changes, "changes"),
        (CommitFileMode::AtCommit, "content"),
    ] {
        pane.choose(mode);
        let asked = pane.diff_asked;
        fs::write(root.join("a.txt"), format!("one\ntwo\n{content}\n")).unwrap();
        git(&root, &["add", "a.txt"]);
        for _ in 0..40 {
            pane.sync_status();
            pane.settle();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(pane.diff_asked, asked, "{mode:?} is not read again");
    }
    // Whether the status lists the file does not matter.
    git(&root, &["commit", "-q", "-am", "all of it"]);
    fs::write(root.join("a.txt"), "one\ntwo\n").unwrap();
    git(&root, &["commit", "-q", "-am", "back"]);
    pane.sync_status();
    let text = pane.choose(CommitFileMode::Changes);
    assert!(has(&text, "two"));
    fs::remove_file(root.join("a.txt")).unwrap();
    pane.sync_status();
    let text = pane.choose(CommitFileMode::VsCurrent);
    assert!(text.contains("+0 -2"), "removed on disk: {text}");
    assert!(!pane.offers(open_file), "there is no file to open");
}

#[test]
fn a_deleted_file_offers_its_change_only_and_a_binary_or_empty_one_says_so() {
    if isolated("a_deleted_file_offers_its_change_only_and_a_binary_or_empty_one_says_so") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = history_repo(temp.path());
    fs::write(root.join("raw.bin"), [0u8, 1, 2, 0]).unwrap();
    fs::write(root.join("nothing.txt"), "").unwrap();
    git(&root, &["add", "raw.bin", "nothing.txt"]);
    git(&root, &["commit", "-q", "-m", "odd files"]);
    let mut pane = GitPane::new(&root);
    pane.listed();
    pane.drag_divider(100.0);
    pane.expand("all kinds");
    pane.click_text("gone.txt");
    let text = pane.shown();
    assert!(text.contains("bye") && text.contains("+0 -1"), "{text}");
    assert!(pane.offers(pane.h.pane.commit_mode_id(CommitFileMode::Changes)));
    for mode in [CommitFileMode::AtCommit, CommitFileMode::VsCurrent] {
        assert!(!pane.offers(pane.h.pane.commit_mode_id(mode)));
    }
    assert!(!pane.offers(pane.h.pane.diff_action_id(DiffAction::OpenFile)));

    pane.expand("odd files");
    pane.click_text("raw.bin");
    pane.shown();
    let text = pane.choose(CommitFileMode::AtCommit);
    assert!(text.contains("Binary file\n"), "{text}");
    pane.click_text("nothing.txt");
    let text = pane.shown();
    assert!(text.contains("Empty file added"), "starts at the change");
    let text = pane.choose(CommitFileMode::AtCommit);
    assert!(text.contains("Empty file\n"), "{text}");
}

#[test]
fn a_document_with_unsaved_edits_is_not_replaced_unasked() {
    if isolated("a_document_with_unsaved_edits_is_not_replaced_unasked") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = history_repo(temp.path());
    let mut pane = GitPane::new(&root);
    pane.listed();
    pane.drag_divider(100.0);
    pane.expand("all kinds");
    pane.h.pane.open_preview(root.join("a.txt"));
    pane.pump_until(|pane| {
        pane.h.pane.preview_document().is_some() && !pane.h.pane.preview_loading()
    });
    let editor = pane.h.pane.editor_id();
    pane.settle();
    pane.h.ctx.memory_mut(|memory| memory.request_focus(editor));
    pane.settle();
    pane.type_text("typed");
    pane.settle();
    assert!(pane.h.pane.has_unsaved_edits());
    pane.click_text("new.txt");
    assert!(pane.h.pane.diff_view().is_none());
    assert!(pane.h.pane.prompt_intent().is_some());
}

// ── The whole workbench ─────────────────────────────────────────────────────

#[test]
fn the_workbench_reads_the_history_only_while_it_shows() {
    if isolated("the_workbench_reads_the_history_only_while_it_shows") {
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let root = history_repo(temp.path());
    let mut app = AppHarness::empty(1280.0, 800.0);
    let id = app.open_workspace(&root);
    app.wait_ready(id);
    app.pump_until(|app| app.workbench(id).worktree().is_some_and(|m| m.is_worktree));
    for _ in 0..20 {
        app.render();
    }
    assert!(
        app.explorer(id).history().commits().is_empty(),
        "the file tree asks for no history"
    );
    let scope = app.explorer(id).ui_scope();
    app.click(scope.with("source-control"));
    app.pump_until(|app| {
        app.workbench(id)
            .explorer()
            .is_some_and(ExplorerPane::source_control_open)
    });
    app.pump_until(|app| app.explorer(id).history().commits().len() == 5);
    app.pump_until(|app| output_text(&app.render()).contains("merge side"));
}
