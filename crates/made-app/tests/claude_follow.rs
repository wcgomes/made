//! Claude Code follow tests: spool ingestion, ownership by live process
//! ancestry, liveness, presence, dots and the tooltip title chain. Every test
//! uses fixture spools and an injected process tree, never a real `claude`.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use made_app::integrations::claude_code::follow::{
    parse_record, ready_claude_plugin_dir, resolve_anchor, ClaudeActivity, ClaudeTab, HookStatus,
    Record, SpoolReader, SpoolWatcher, MAX_HOPS,
};
use made_terminal::{ProtocolEvent, ProtocolState};

const ROOT: u32 = 100;
const CLAUDE: u32 = 200;
const HOOK_SHELL: u32 = 300;

/// A mutable fake process tree: `pid -> parent`. A pid that is absent has exited.
#[derive(Clone, Default)]
struct Tree(HashMap<u32, u32>);

impl Tree {
    fn new(edges: &[(u32, u32)]) -> Self {
        Self(edges.iter().copied().collect())
    }

    fn parent(&self) -> impl FnMut(u32) -> Option<u32> + '_ {
        |pid| self.0.get(&pid).copied()
    }

    fn kill(&mut self, pid: u32) {
        self.0.remove(&pid);
    }
}

/// Shell tab: root shell 100 runs claude 200; the hook shell 300 has already exited.
fn shell_tree() -> Tree {
    Tree::new(&[(ROOT, 50), (CLAUDE, ROOT), (50, 1)])
}

fn record(session: &str, cwd: &str, event: &str, status: Option<HookStatus>) -> Record {
    Record {
        session_id: session.to_owned(),
        cwd: cwd.to_owned(),
        event: event.to_owned(),
        status,
        title: String::new(),
        pids: vec![HOOK_SHELL, CLAUDE, ROOT, 50],
    }
}

fn record_via(pid: u32, mut record: Record) -> Record {
    record.pids = vec![HOOK_SHELL, pid, ROOT];
    record
}

fn line(session: &str, cwd: &str, event: &str, status: &str) -> String {
    format!(
        "{{\"at\":\"2026-01-01T00:00:00Z\",\"sessionId\":\"{session}\",\"cwd\":\"{cwd}\",\"event\":\"{event}\",\"notification\":\"\",\"status\":\"{status}\",\"title\":\"\",\"pids\":[{HOOK_SHELL},{CLAUDE},{ROOT}]}}\n"
    )
}

fn append(path: &Path, text: &str) {
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

fn spool(temp: &tempfile::TempDir) -> PathBuf {
    temp.path().join("tab.jsonl")
}

// ---- spool reading -------------------------------------------------------

#[test]
fn only_records_appended_after_tab_start_apply() {
    let temp = tempfile::tempdir().unwrap();
    let path = spool(&temp);
    append(&path, &line("old", "/old", "SessionStart", "idle"));
    let mut reader = SpoolReader::new(&path);
    assert!(
        reader.poll().is_empty(),
        "a record already on disk when the tab started must not apply"
    );
    append(&path, &line("new", "/new", "SessionStart", "idle"));
    let records = reader.poll();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].session_id, "new");
    assert_eq!(records[0].cwd, "/new");
    assert_eq!(records[0].status, Some(HookStatus::Idle));
    assert_eq!(records[0].pids, vec![HOOK_SHELL, CLAUDE, ROOT]);
    assert!(reader.poll().is_empty(), "a record applies once");
}

#[test]
fn a_spool_created_after_the_reader_starts_is_read_from_the_start() {
    let temp = tempfile::tempdir().unwrap();
    let path = spool(&temp);
    let mut reader = SpoolReader::new(&path);
    assert!(reader.poll().is_empty());
    append(&path, &line("s", "/w", "SessionStart", "idle"));
    assert_eq!(reader.poll().len(), 1);
}

#[test]
fn malformed_truncated_and_oversized_records_are_ignored() {
    let temp = tempfile::tempdir().unwrap();
    let path = spool(&temp);
    fs::write(&path, "").unwrap();
    let mut reader = SpoolReader::new(&path);

    append(&path, "not json at all\n");
    append(&path, "{\"sessionId\":\"s\",\"cwd\":\n");
    append(
        &path,
        "{\"sessionId\":7,\"cwd\":\"/w\",\"event\":\"Stop\",\"status\":\"idle\",\"pids\":[]}\n",
    );
    append(
        &path,
        "{\"sessionId\":\"s\",\"cwd\":\"/w\",\"event\":\"Stop\",\"status\":\"bogus\",\"pids\":[]}\n",
    );
    let oversized = format!(
        "{{\"sessionId\":\"big\",\"cwd\":\"/{}\",\"event\":\"Stop\",\"status\":\"idle\",\"pids\":[]}}\n",
        "d".repeat(5000)
    );
    append(&path, &oversized);
    assert!(reader.poll().is_empty());

    // A record split across two polls is not a record until its newline arrives.
    let whole = line("late", "/late", "SessionStart", "idle");
    let (first, second) = whole.split_at(whole.len() / 2);
    append(&path, first);
    assert!(
        reader.poll().is_empty(),
        "a truncated record is not applied"
    );
    append(&path, second);
    let records = reader.poll();
    assert_eq!(records.len(), 1, "the completed record applies");
    assert_eq!(records[0].session_id, "late");

    append(&path, &line("after", "/after", "Stop", "idle"));
    assert_eq!(
        reader.poll()[0].session_id,
        "after",
        "bad lines never block later records"
    );
}

#[test]
fn record_parsing_keeps_only_metadata() {
    let parsed = parse_record(
        "{\"at\":\"t\",\"sessionId\":\"s\",\"cwd\":\"/w\",\"event\":\"UserPromptSubmit\",\"notification\":\"\",\"status\":\"working\",\"title\":\"a\\u202eb\\nc\",\"pids\":[3,2,1],\"prompt\":\"SECRET-MARKER\"}",
    )
    .expect("a well-formed record");
    assert_eq!(parsed.status, Some(HookStatus::Working));
    assert_eq!(parsed.title, "ab c", "titles are sanitized on ingestion");
    assert_eq!(parsed.pids, vec![3, 2, 1]);
    assert!(
        !format!("{parsed:?}").contains("SECRET-MARKER"),
        "unknown payload fields never reach Made's state"
    );
    let empty = parse_record(
        "{\"sessionId\":\"s\",\"cwd\":\"/w\",\"event\":\"CwdChanged\",\"status\":\"\",\"pids\":[]}",
    )
    .unwrap();
    assert_eq!(empty.status, None, "an empty status keeps the current one");
    assert!(parse_record("{\"sessionId\":\"\",\"cwd\":\"/w\",\"pids\":[]}").is_none());
    let many: Vec<String> = (1..=40).map(|pid| pid.to_string()).collect();
    assert!(
        parse_record(&format!(
            "{{\"sessionId\":\"s\",\"cwd\":\"/w\",\"event\":\"Stop\",\"status\":\"idle\",\"pids\":[{}]}}",
            many.join(",")
        ))
        .is_none(),
        "an ancestor chain beyond 32 hops is malformed"
    );
}

#[test]
fn polling_reads_new_records_off_the_calling_thread_within_the_interval() {
    let temp = tempfile::tempdir().unwrap();
    let path = spool(&temp);
    fs::write(&path, "").unwrap();
    let watcher = SpoolWatcher::spawn(path.clone(), Duration::from_millis(50), || {});
    let written = Instant::now();
    append(&path, &line("s", "/w", "SessionStart", "idle"));
    let mut seen = Vec::new();
    while seen.is_empty() && written.elapsed() < Duration::from_secs(3) {
        seen = watcher.drain();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(seen.len(), 1, "the watcher delivers the record");
    assert!(
        written.elapsed() < Duration::from_millis(500),
        "delivered within the polling interval, took {:?}",
        written.elapsed()
    );
}

#[test]
fn a_tab_without_a_live_session_reads_its_spool_no_faster_than_once_a_second() {
    // RE-08: the spool thread runs at the fast interval only while Claude
    // Code is live in the tab or the user just submitted input.
    let temp = tempfile::tempdir().unwrap();
    let path = spool(&temp);
    fs::write(&path, "").unwrap();
    let watcher = SpoolWatcher::spawn(path.clone(), Duration::from_millis(20), || {});
    watcher.watch(Vec::new(), false, false);
    // The thread finishes the fast park it started with and goes quiet.
    std::thread::sleep(Duration::from_millis(150));
    append(&path, &line("s", "/w", "SessionStart", "idle"));
    std::thread::sleep(Duration::from_millis(400));
    assert!(watcher.drain().is_empty(), "read before the quiet interval");
    // A tab that turns live is read at once.
    let live = Instant::now();
    watcher.watch(Vec::new(), false, true);
    let mut seen = Vec::new();
    while seen.is_empty() && live.elapsed() < Duration::from_secs(3) {
        seen = watcher.drain();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(seen.len(), 1);
    assert!(
        live.elapsed() < Duration::from_millis(300),
        "{:?}",
        live.elapsed()
    );
    // Input that may have started a session speeds the reading up too.
    watcher.watch(Vec::new(), false, false);
    std::thread::sleep(Duration::from_millis(150));
    watcher.expect_session();
    append(&path, &line("s", "/w", "UserPromptSubmit", "working"));
    let expecting = Instant::now();
    let mut seen = Vec::new();
    while seen.is_empty() && expecting.elapsed() < Duration::from_secs(3) {
        seen = watcher.drain();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(seen.len(), 1);
    assert!(expecting.elapsed() < Duration::from_millis(300));
}

// ---- ownership ------------------------------------------------------------

/// The hook shell (300) is transient: it is in the chain but already gone.
#[test]
fn anchor_is_the_nearest_live_pid_below_the_root() {
    let tree = shell_tree();
    let mut parent = tree.parent();
    // hook shell (exited) -> claude -> root: the anchor is claude.
    assert_eq!(
        resolve_anchor(ROOT, false, &[HOOK_SHELL, CLAUDE, ROOT, 50], &mut parent),
        Some(CLAUDE)
    );
    // No hook shell: claude is the hook's parent and a direct child of the root.
    assert_eq!(
        resolve_anchor(ROOT, false, &[CLAUDE, ROOT, 50], &mut parent),
        Some(CLAUDE)
    );
    // A wrapper between claude and the root: still claude.
    let nested = Tree::new(&[(ROOT, 50), (150, ROOT), (CLAUDE, 150)]);
    assert_eq!(
        resolve_anchor(
            ROOT,
            false,
            &[HOOK_SHELL, CLAUDE, 150, ROOT],
            &mut nested.parent()
        ),
        Some(CLAUDE)
    );
}

#[test]
fn a_nested_shell_does_not_move_the_anchor_to_the_inner_shell() {
    // root shell -> bash -> claude, and the hook ran without a hook shell.
    let tree = Tree::new(&[(ROOT, 50), (150, ROOT), (CLAUDE, 150)]);
    assert_eq!(
        resolve_anchor(ROOT, false, &[CLAUDE, 150, ROOT, 50], &mut tree.parent()),
        Some(CLAUDE),
        "the process that ran the hook, not the shell above it"
    );
}

#[test]
fn exec_claude_anchors_on_the_root_itself() {
    // `exec claude` replaced the shell: claude is the tab's root process.
    let tree = Tree::new(&[(ROOT, 50), (50, 1)]);
    let mut parent = tree.parent();
    assert_eq!(
        resolve_anchor(ROOT, false, &[HOOK_SHELL, ROOT, 50], &mut parent),
        Some(ROOT)
    );
    assert_eq!(
        resolve_anchor(ROOT, false, &[ROOT, 50], &mut parent),
        Some(ROOT)
    );
}

#[test]
fn a_dead_claude_under_a_live_shell_does_not_anchor_on_the_shell() {
    // claude exited before its last record was read; the shell it ran from is
    // alive but is not claude.
    let tree = Tree::new(&[(ROOT, 50), (50, 1)]);
    assert_eq!(
        resolve_anchor(
            ROOT,
            false,
            &[HOOK_SHELL, CLAUDE, ROOT, 50],
            &mut tree.parent()
        ),
        None
    );
}

const SUB: u32 = 500;
const TOOL_SHELL: u32 = 400;

#[test]
fn a_directly_launched_tab_anchors_on_the_terminal_child() {
    let tree = Tree::new(&[(ROOT, 50), (50, 1)]);
    let mut parent = tree.parent();
    assert_eq!(
        resolve_anchor(ROOT, true, &[HOOK_SHELL, ROOT, 50], &mut parent),
        Some(ROOT)
    );
    assert_eq!(
        resolve_anchor(ROOT, true, &[ROOT, 50], &mut parent),
        Some(ROOT),
        "without a hook shell the terminal child is the parent"
    );
}

#[test]
fn a_descendant_claude_in_a_direct_tab_anchors_on_itself() {
    // `claude -p` run by the main claude's Bash tool.
    let tree = Tree::new(&[(ROOT, 50), (TOOL_SHELL, ROOT), (SUB, TOOL_SHELL)]);
    assert_eq!(
        resolve_anchor(
            ROOT,
            true,
            &[HOOK_SHELL, SUB, TOOL_SHELL, ROOT, 50],
            &mut tree.parent()
        ),
        Some(SUB),
        "the nearest live claude-side pid, not the root"
    );
}

#[test]
fn ownership_rejects_other_tabs_reparented_processes_and_exited_anchors() {
    let tree = shell_tree();
    let mut parent = tree.parent();
    // Another tab: the chain never reaches this tab's root.
    assert_eq!(
        resolve_anchor(ROOT, false, &[HOOK_SHELL, 900, 800, 1], &mut parent),
        None
    );
    // A tmux-style process: the recorded chain names the root, but the live
    // process was reparented and no longer descends from it.
    let reparented = Tree::new(&[(ROOT, 50), (CLAUDE, 1)]);
    assert_eq!(
        resolve_anchor(
            ROOT,
            false,
            &[HOOK_SHELL, CLAUDE, ROOT, 50],
            &mut reparented.parent()
        ),
        None
    );
    // The anchor already exited.
    let mut exited = shell_tree();
    exited.kill(CLAUDE);
    assert_eq!(
        resolve_anchor(
            ROOT,
            false,
            &[HOOK_SHELL, CLAUDE, ROOT, 50],
            &mut exited.parent()
        ),
        None
    );
    // A direct tab whose claude exited owns nothing.
    let mut gone = Tree::new(&[(50, 1)]);
    assert_eq!(
        resolve_anchor(ROOT, true, &[HOOK_SHELL, ROOT, 50], &mut gone.parent()),
        None
    );
    gone.kill(50);
    // An empty or unresolved chain is ignored.
    assert_eq!(resolve_anchor(ROOT, false, &[], &mut parent), None);
}

#[test]
fn ownership_stops_at_32_hops() {
    // Claude sits 40 live hops below the root.
    let mut edges = vec![(CLAUDE, 1000)];
    for hop in 0..40_u32 {
        edges.push((1000 + hop, 1001 + hop));
    }
    let far_root = 1000 + 40;
    let tree = Tree::new(&edges);
    assert_eq!(
        resolve_anchor(
            far_root,
            false,
            &[HOOK_SHELL, CLAUDE, 1000, far_root],
            &mut tree.parent()
        ),
        None,
        "live ancestry deeper than {MAX_HOPS} hops is not owned"
    );
    let near = Tree::new(&[(CLAUDE, 1000), (1000, ROOT)]);
    assert_eq!(
        resolve_anchor(
            ROOT,
            false,
            &[HOOK_SHELL, CLAUDE, 1000, ROOT],
            &mut near.parent()
        ),
        Some(CLAUDE)
    );
}

#[test]
fn foreign_and_unresolvable_records_do_not_create_a_session() {
    let tree = shell_tree();
    let mut tab = ClaudeTab::new(ROOT, false);
    let mut foreign = record("s", "/w", "SessionStart", Some(HookStatus::Idle));
    foreign.pids = vec![HOOK_SHELL, 900, 800, 1];
    tab.ingest(vec![foreign], tree.parent());
    assert!(!tab.present());
    assert_eq!(tab.directory(), None);
    assert!(tab.dots().is_empty());
}

#[test]
fn a_record_caught_while_the_hook_shell_lives_is_re_anchored_on_the_next_one() {
    let mut tree = Tree::new(&[(ROOT, 50), (CLAUDE, ROOT), (HOOK_SHELL, CLAUDE)]);
    let mut tab = ClaudeTab::new(ROOT, false);
    tab.ingest(
        vec![record("s", "/w", "SessionStart", Some(HookStatus::Working))],
        tree.parent(),
    );
    assert_eq!(tab.session_count(), 1);
    tree.kill(HOOK_SHELL);
    tab.ingest(
        vec![record("s", "/w", "Stop", Some(HookStatus::Idle))],
        tree.parent(),
    );
    assert_eq!(
        tab.session_count(),
        1,
        "still one session after the shell exits"
    );
    assert_eq!(tab.dots(), vec![ClaudeActivity::Idle]);
    tab.check_liveness(tree.parent());
    assert!(tab.present(), "anchored on the live claude process");
}

#[test]
fn a_descendant_claude_p_is_a_separate_session_that_never_replaces_the_main_one() {
    let tree = Tree::new(&[(ROOT, 50), (TOOL_SHELL, ROOT), (SUB, TOOL_SHELL)]);
    let mut tab = ClaudeTab::new(ROOT, true);
    let mut main = record(
        "main",
        "/main",
        "UserPromptSubmit",
        Some(HookStatus::Working),
    );
    main.title = "main title".to_owned();
    main.pids = vec![HOOK_SHELL, ROOT, 50];
    tab.ingest(vec![main], tree.parent());
    let mut sub = record("sub", "/sub", "UserPromptSubmit", Some(HookStatus::Working));
    sub.title = "sub title".to_owned();
    sub.pids = vec![HOOK_SHELL, SUB, TOOL_SHELL, ROOT, 50];
    tab.ingest(vec![sub], tree.parent());

    assert_eq!(tab.session_count(), 2, "the main session was not replaced");
    assert_eq!(
        tab.directory().as_deref(),
        Some("/main"),
        "the tab follows the main session although the nested one is newer"
    );
    assert_eq!(tab.tooltip_title(None), "main title");

    // Records of the main session keep applying to it.
    let mut stop = record("main", "/main", "Stop", Some(HookStatus::Idle));
    stop.pids = vec![HOOK_SHELL, ROOT, 50];
    tab.ingest(vec![stop], tree.parent());
    assert_eq!(tab.session_count(), 2);

    // The nested process exits; the main session is untouched.
    let mut tree = tree;
    tree.kill(SUB);
    assert!(tab.check_liveness(tree.parent()));
    assert_eq!(tab.session_count(), 1);
    assert_eq!(tab.directory().as_deref(), Some("/main"));
}

#[test]
fn a_nested_shell_session_is_attributed_to_claude_and_a_foreign_one_is_not() {
    // root shell -> bash -> claude; records without a hook shell.
    let tree = Tree::new(&[(ROOT, 50), (150, ROOT), (CLAUDE, 150), (900, 1)]);
    let mut tab = ClaudeTab::new(ROOT, false);
    let mut own = record("own", "/own", "SessionStart", Some(HookStatus::Idle));
    own.pids = vec![CLAUDE, 150, ROOT, 50];
    let mut foreign = record(
        "foreign",
        "/foreign",
        "SessionStart",
        Some(HookStatus::Idle),
    );
    foreign.pids = vec![900, 1];
    tab.ingest(vec![own, foreign], tree.parent());
    assert_eq!(tab.session_count(), 1);
    assert_eq!(tab.directory().as_deref(), Some("/own"));
}

#[test]
fn a_late_record_after_claude_exited_creates_no_session_on_a_shell_tab() {
    // The hook ran without a /bin/sh hop: [claude, tab shell, ...]. claude has
    // exited by the time the record is read, so only the shell is left.
    let tree = Tree::new(&[(ROOT, 50), (50, 1)]);
    let mut tab = ClaudeTab::new(ROOT, false);
    let mut late = record("s", "/w", "Stop", Some(HookStatus::Idle));
    late.pids = vec![CLAUDE, ROOT, 50];
    tab.ingest(vec![late], tree.parent());
    assert_eq!(tab.session_count(), 0);
    assert!(!tab.present(), "the shell is not Claude Code");
    assert_eq!(tab.directory(), None);
}

#[test]
fn records_after_a_session_end_are_ignored_until_the_session_starts_again() {
    let tree = shell_tree();
    let mut tab = ClaudeTab::new(ROOT, false);
    tab.ingest(
        vec![
            record("s", "/w", "SessionStart", Some(HookStatus::Idle)),
            record("s", "/w", "SessionEnd", Some(HookStatus::Ended)),
            record("s", "/w", "Stop", Some(HookStatus::Idle)),
        ],
        tree.parent(),
    );
    assert_eq!(tab.session_count(), 0, "a late Stop does not revive it");

    // A resumed session reuses its id and begins with SessionStart.
    tab.ingest(
        vec![record("s", "/w", "SessionStart", Some(HookStatus::Idle))],
        tree.parent(),
    );
    assert_eq!(tab.session_count(), 1);
    // An end that arrives on its own, with no earlier record, also closes it.
    tab.ingest(
        vec![
            record("other", "/w", "SessionEnd", Some(HookStatus::Ended)),
            record("other", "/w", "Stop", Some(HookStatus::Idle)),
        ],
        tree.parent(),
    );
    assert_eq!(tab.session_count(), 1, "only the resumed session remains");
}

#[test]
fn liveness_re_resolves_a_session_anchored_on_a_dead_transient_pid() {
    let mut tree = Tree::new(&[(ROOT, 50), (CLAUDE, ROOT), (HOOK_SHELL, CLAUDE)]);
    let mut tab = ClaudeTab::new(ROOT, false);
    tab.ingest(
        vec![record("s", "/w", "SessionStart", Some(HookStatus::Working))],
        tree.parent(),
    );
    tree.kill(HOOK_SHELL);
    assert!(
        !tab.check_liveness(tree.parent()),
        "the session lives on claude, not on the exited hook shell"
    );
    assert_eq!(tab.session_count(), 1);
    assert_eq!(tab.dots(), vec![ClaudeActivity::Busy]);

    tree.kill(CLAUDE);
    assert!(tab.check_liveness(tree.parent()));
    assert!(!tab.present());
}

#[test]
fn a_tab_with_an_unknown_root_ingests_nothing() {
    let tree = shell_tree();
    let mut tab = ClaudeTab::new(0, false);
    assert!(!tab.root_known());
    tab.ingest(
        vec![record("s", "/w", "SessionStart", Some(HookStatus::Idle))],
        tree.parent(),
    );
    assert_eq!(tab.session_count(), 0);
    tab.set_root(ROOT);
    assert!(tab.root_known());
    tab.ingest(
        vec![record("s", "/w", "SessionStart", Some(HookStatus::Idle))],
        tree.parent(),
    );
    assert_eq!(tab.session_count(), 1);
}

// ---- terminal reports ---------------------------------------------------------

#[test]
fn a_prompt_ends_the_status_before_it_and_not_the_one_after() {
    // claude's last emission and the shell prompt that followed its exit arrive
    // in one frame: the prompt is the later fact and must win.
    let mut tab = ClaudeTab::new(ROOT, false);
    tab.note_protocol(status(ProtocolState::Working));
    tab.note_protocol(ProtocolEvent::Prompt);
    assert!(
        !tab.present(),
        "the prompt ends the status that preceded it"
    );
    assert!(tab.dots().is_empty());

    // The prompt at which claude was started, then its first emission.
    tab.note_protocol(ProtocolEvent::Prompt);
    tab.note_protocol(status(ProtocolState::Working));
    assert_eq!(tab.dots(), vec![ClaudeActivity::Busy]);
}

// ---- sessions, liveness and the directory ----------------------------------

#[test]
fn liveness_drops_a_killed_session_and_keeps_others() {
    let mut tree = Tree::new(&[(ROOT, 50), (CLAUDE, ROOT), (210, ROOT)]);
    let mut tab = ClaudeTab::new(ROOT, false);
    let first = record_via(
        CLAUDE,
        record("a", "/a", "SessionStart", Some(HookStatus::Idle)),
    );
    let second = record_via(
        210,
        record("b", "/b", "SessionStart", Some(HookStatus::Idle)),
    );
    tab.ingest(vec![first, second], tree.parent());
    assert_eq!(
        tab.dots().len(),
        2,
        "separate processes stay separate sessions"
    );

    tree.kill(210);
    assert!(tab.check_liveness(tree.parent()));
    assert_eq!(tab.dots().len(), 1);
    assert_eq!(tab.directory().as_deref(), Some("/a"));
    assert!(!tab.check_liveness(tree.parent()), "nothing else changed");

    tree.kill(CLAUDE);
    assert!(tab.check_liveness(tree.parent()));
    assert!(!tab.present());
    assert!(tab.dots().is_empty());
}

#[test]
fn a_new_session_id_from_the_same_process_replaces_the_old_one() {
    let tree = shell_tree();
    let mut tab = ClaudeTab::new(ROOT, false);
    tab.ingest(
        vec![record(
            "old",
            "/old",
            "SessionStart",
            Some(HookStatus::Working),
        )],
        tree.parent(),
    );
    tab.ingest(
        vec![
            record("old", "/old", "SessionEnd", Some(HookStatus::Ended)),
            record("new", "/new", "SessionStart", Some(HookStatus::Idle)),
        ],
        tree.parent(),
    );
    assert_eq!(
        tab.dots(),
        vec![ClaudeActivity::Idle],
        "one dot after /clear"
    );
    assert_eq!(tab.directory().as_deref(), Some("/new"));

    // A resume that never recorded the old end still replaces it.
    tab.ingest(
        vec![record(
            "resumed",
            "/resumed",
            "SessionStart",
            Some(HookStatus::Idle),
        )],
        tree.parent(),
    );
    assert_eq!(tab.dots().len(), 1);
    // A late end for a replaced session id does not end the current one.
    tab.ingest(
        vec![record("new", "/new", "SessionEnd", Some(HookStatus::Ended))],
        tree.parent(),
    );
    assert_eq!(tab.dots().len(), 1);
    assert_eq!(tab.directory().as_deref(), Some("/resumed"));
    // Its own end removes it.
    tab.ingest(
        vec![record(
            "resumed",
            "/resumed",
            "SessionEnd",
            Some(HookStatus::Ended),
        )],
        tree.parent(),
    );
    assert!(!tab.present());
}

#[test]
fn the_directory_is_the_cwd_of_the_latest_owned_record_of_any_event() {
    let tree = shell_tree();
    let mut tab = ClaudeTab::new(ROOT, false);
    // `claude -w`: the start reports the original directory, later records the worktree.
    tab.ingest(
        vec![record("w", "/repo", "SessionStart", Some(HookStatus::Idle))],
        tree.parent(),
    );
    assert_eq!(tab.directory().as_deref(), Some("/repo"));
    tab.ingest(
        vec![record(
            "w",
            "/repo/.claude/worktrees/w",
            "UserPromptSubmit",
            Some(HookStatus::Working),
        )],
        tree.parent(),
    );
    assert_eq!(
        tab.directory().as_deref(),
        Some("/repo/.claude/worktrees/w")
    );
    tab.ingest(
        vec![record(
            "w",
            "/elsewhere",
            "Notification",
            Some(HookStatus::Attention),
        )],
        tree.parent(),
    );
    assert_eq!(tab.directory().as_deref(), Some("/elsewhere"));
    // A record without a directory keeps the last one.
    tab.ingest(
        vec![record("w", "", "Stop", Some(HookStatus::Idle))],
        tree.parent(),
    );
    assert_eq!(tab.directory().as_deref(), Some("/elsewhere"));
}

/// The hook leaves the directory out for an event inside a subagent.
#[test]
fn a_record_without_a_directory_changes_the_status_and_not_the_directory() {
    let temp = tempfile::tempdir().unwrap();
    let path = spool(&temp);
    let mut reader = SpoolReader::new(&path);
    let tree = shell_tree();
    let mut tab = ClaudeTab::new(ROOT, false);
    append(&path, &line("s", "/work", "UserPromptSubmit", "working"));
    append(&path, &line("s", "", "PermissionRequest", "attention"));
    tab.ingest(reader.poll(), tree.parent());
    assert_eq!(tab.dots(), vec![ClaudeActivity::Attention]);
    assert_eq!(tab.directory().as_deref(), Some("/work"));
}

#[test]
fn with_two_sessions_the_most_recently_active_one_supplies_the_directory() {
    let tree = Tree::new(&[(ROOT, 50), (CLAUDE, ROOT), (210, ROOT)]);
    let mut tab = ClaudeTab::new(ROOT, false);
    let first = record_via(
        CLAUDE,
        record("a", "/a", "SessionStart", Some(HookStatus::Idle)),
    );
    let second = record_via(
        210,
        record("b", "/b", "SessionStart", Some(HookStatus::Idle)),
    );
    tab.ingest(vec![first, second], tree.parent());
    assert_eq!(tab.directory().as_deref(), Some("/b"));
    let prompt = record_via(
        CLAUDE,
        record("a", "/a", "UserPromptSubmit", Some(HookStatus::Working)),
    );
    tab.ingest(vec![prompt], tree.parent());
    assert_eq!(tab.directory().as_deref(), Some("/a"));
}

// ---- presence -------------------------------------------------------------

fn status(state: ProtocolState) -> ProtocolEvent {
    ProtocolEvent::Status {
        app: made_terminal::ProtocolApp::ClaudeCode,
        state,
        title: None,
    }
}

#[test]
fn each_source_makes_claude_code_present() {
    let tree = shell_tree();

    // Directly launched: the child is enough, before any status or hook record.
    let mut direct = ClaudeTab::new(ROOT, true);
    assert!(!direct.present(), "no child yet");
    direct.set_child_running(true);
    assert!(direct.present());
    assert!(
        direct.dots().is_empty(),
        "no dot before any status or record"
    );

    // Shell tab with a live owned session and hooks only.
    let mut hooks = ClaudeTab::new(ROOT, false);
    hooks.set_child_running(true);
    assert!(!hooks.present(), "a running shell alone is not Claude Code");
    hooks.ingest(
        vec![record("s", "/w", "SessionStart", Some(HookStatus::Idle))],
        tree.parent(),
    );
    assert!(hooks.present());

    // Shell tab whose Claude Code has hooks disabled and sends working.
    let mut protocol = ClaudeTab::new(ROOT, false);
    protocol.note_protocol(status(ProtocolState::Working));
    assert!(protocol.present());
    assert_eq!(protocol.dots(), vec![ClaudeActivity::Busy]);
    assert_eq!(
        protocol.directory(),
        None,
        "presence alone supplies no directory"
    );
}

#[test]
fn protocol_only_presence_ends_on_clear_child_exit_or_the_shell_prompt() {
    let live = || {
        let mut tab = ClaudeTab::new(ROOT, false);
        tab.set_child_running(true);
        tab.note_protocol(status(ProtocolState::Working));
        assert!(tab.present());
        tab
    };
    let mut cleared = live();
    cleared.note_protocol(ProtocolEvent::Clear {
        app: Some(made_terminal::ProtocolApp::ClaudeCode),
    });
    assert!(!cleared.present());

    let mut bare = live();
    bare.note_protocol(ProtocolEvent::Clear { app: None });
    assert!(!bare.present(), "a bare clear ends a live status");

    let mut exited = live();
    exited.set_child_running(false);
    assert!(!exited.present());

    let mut prompt = live();
    prompt.note_shell_prompt();
    assert!(!prompt.present());

    // A bare clear with no live status is ignored and cannot invent presence.
    let mut idle = ClaudeTab::new(ROOT, false);
    idle.note_protocol(ProtocolEvent::Clear { app: None });
    assert!(!idle.present());

    // A prompt report does not end a live owned session.
    let tree = shell_tree();
    let mut session = ClaudeTab::new(ROOT, false);
    session.ingest(
        vec![record("s", "/w", "SessionStart", Some(HookStatus::Idle))],
        tree.parent(),
    );
    session.note_shell_prompt();
    assert!(session.present());
}

#[test]
fn a_direct_tab_stays_present_while_its_child_runs() {
    let mut tab = ClaudeTab::new(ROOT, true);
    tab.set_child_running(true);
    tab.note_protocol(status(ProtocolState::Working));
    tab.note_protocol(ProtocolEvent::Clear {
        app: Some(made_terminal::ProtocolApp::ClaudeCode),
    });
    assert!(tab.present(), "the running child still makes it present");
    tab.set_child_running(false);
    assert!(!tab.present());
}

#[test]
fn channel_observations_are_exposed_for_diagnostics() {
    let mut tab = ClaudeTab::new(ROOT, false);
    assert!(!tab.protocol_status_seen());
    tab.note_protocol(ProtocolEvent::Probe);
    assert!(
        !tab.protocol_status_seen(),
        "the probe alone is not a status emission"
    );
    assert!(!tab.present(), "a probe alone is not presence");
    tab.note_protocol(status(ProtocolState::Idle));
    assert!(tab.protocol_status_seen());
}

// ---- dots -----------------------------------------------------------------

#[test]
fn dot_status_prefers_protocol_then_hook_then_idle() {
    let tree = Tree::new(&[(ROOT, 50), (CLAUDE, ROOT), (210, ROOT)]);
    let mut tab = ClaudeTab::new(ROOT, false);
    let older = record_via(
        CLAUDE,
        record("a", "/a", "SessionStart", Some(HookStatus::Attention)),
    );
    let newer = record_via(
        210,
        record("b", "/b", "UserPromptSubmit", Some(HookStatus::Working)),
    );
    tab.ingest(vec![older, newer], tree.parent());
    assert_eq!(
        tab.dots(),
        vec![ClaudeActivity::Attention, ClaudeActivity::Busy],
        "hook-derived status without a protocol status"
    );

    tab.note_protocol(status(ProtocolState::Done));
    assert_eq!(
        tab.dots(),
        vec![ClaudeActivity::Attention, ClaudeActivity::Idle],
        "the protocol status applies to the most recent session only; a finished turn is idle"
    );
    tab.note_protocol(status(ProtocolState::Blocked));
    assert_eq!(tab.dots()[1], ClaudeActivity::Attention);
    tab.note_protocol(status(ProtocolState::Error));
    assert_eq!(tab.dots()[1], ClaudeActivity::Attention);
    tab.note_protocol(ProtocolEvent::Clear {
        app: Some(made_terminal::ProtocolApp::ClaudeCode),
    });
    assert_eq!(
        tab.dots()[1],
        ClaudeActivity::Busy,
        "back to the hook status"
    );

    let mut idle = ClaudeTab::new(ROOT, false);
    idle.ingest(
        vec![record("s", "/w", "CwdChanged", None)],
        shell_tree().parent(),
    );
    assert_eq!(idle.dots(), vec![ClaudeActivity::Idle], "no status is idle");
}

#[test]
fn hook_statuses_follow_the_event_mapping() {
    let tree = shell_tree();
    let mut tab = ClaudeTab::new(ROOT, false);
    for (event, status, expected) in [
        (
            "UserPromptSubmit",
            Some(HookStatus::Working),
            ClaudeActivity::Busy,
        ),
        (
            "PermissionRequest",
            Some(HookStatus::Attention),
            ClaudeActivity::Attention,
        ),
        (
            "Notification",
            Some(HookStatus::Attention),
            ClaudeActivity::Attention,
        ),
        ("Notification", Some(HookStatus::Idle), ClaudeActivity::Idle),
        ("Stop", Some(HookStatus::Idle), ClaudeActivity::Idle),
        (
            "StopFailure",
            Some(HookStatus::Error),
            ClaudeActivity::Attention,
        ),
        ("CwdChanged", None, ClaudeActivity::Attention),
    ] {
        tab.ingest(vec![record("s", "/w", event, status)], tree.parent());
        assert_eq!(tab.dots(), vec![expected], "{event} {status:?}");
    }
}

// ---- tooltip title ----------------------------------------------------------

#[test]
fn title_chain_uses_the_window_title_only_while_protocol_status_is_live() {
    let tree = shell_tree();
    let mut tab = ClaudeTab::new(ROOT, false);
    let mut titled = record("s", "/w", "UserPromptSubmit", Some(HookStatus::Working));
    titled.title = "foo".to_owned();
    tab.ingest(vec![titled], tree.parent());

    assert_eq!(
        tab.tooltip_title(Some("◐ Refactor parser")),
        "foo",
        "without a protocol status the window title is not read"
    );
    tab.note_protocol(status(ProtocolState::Working));
    assert_eq!(
        tab.tooltip_title(Some("Refactor parser")),
        "Refactor parser"
    );
    assert_eq!(
        tab.tooltip_title(Some("")),
        "foo",
        "an empty window title falls through to the hook title"
    );
    assert_eq!(tab.tooltip_title(None), "foo");

    let mut plain = ClaudeTab::new(ROOT, false);
    plain.note_protocol(status(ProtocolState::Idle));
    assert_eq!(plain.tooltip_title(Some("   ")), "Claude Code");
    assert_eq!(plain.tooltip_title(None), "Claude Code");
    let unprotocolled = ClaudeTab::new(ROOT, true);
    assert_eq!(unprotocolled.tooltip_title(Some("Window")), "Claude Code");
}

#[test]
fn the_window_title_is_sanitized_and_capped() {
    let mut tab = ClaudeTab::new(ROOT, false);
    tab.note_protocol(status(ProtocolState::Working));
    let hostile = format!("a\u{1b}[31m\nb\u{202e}c{}", "x".repeat(300));
    let shown = tab.tooltip_title(Some(&hostile));
    assert!(shown.chars().count() <= 120, "{}", shown.chars().count());
    assert!(
        !shown
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{202e}' | '\n')),
        "{shown:?}"
    );
    assert!(shown.starts_with("a [31m b"), "{shown:?}");
}

#[test]
fn the_hook_title_comes_from_the_most_recent_live_session() {
    let tree = Tree::new(&[(ROOT, 50), (CLAUDE, ROOT), (210, ROOT)]);
    let mut tab = ClaudeTab::new(ROOT, false);
    let mut first = record_via(
        CLAUDE,
        record("a", "/a", "UserPromptSubmit", Some(HookStatus::Working)),
    );
    first.title = "first".to_owned();
    let mut second = record_via(
        210,
        record("b", "/b", "UserPromptSubmit", Some(HookStatus::Working)),
    );
    second.title = "second".to_owned();
    tab.ingest(vec![first, second], tree.parent());
    assert_eq!(tab.tooltip_title(None), "second");
    let stop = record_via(210, record("b", "/b", "Stop", Some(HookStatus::Idle)));
    tab.ingest(vec![stop], tree.parent());
    assert_eq!(
        tab.tooltip_title(None),
        "second",
        "a record without a title keeps the last title of its session"
    );
}

// ---- workspaces -----------------------------------------------------------

#[test]
fn presence_does_not_cross_tabs() {
    let tree = shell_tree();
    let mut a = ClaudeTab::new(ROOT, false);
    let mut b = ClaudeTab::new(777, false);
    a.ingest(
        vec![record("s", "/w", "SessionStart", Some(HookStatus::Idle))],
        tree.parent(),
    );
    b.ingest(
        vec![record("s", "/w", "SessionStart", Some(HookStatus::Idle))],
        tree.parent(),
    );
    assert!(a.present());
    assert!(
        !b.present(),
        "tab B's root is not in the record's live ancestry"
    );
}

// ---- the shipped plugin ----------------------------------------------------------

#[cfg(unix)]
#[test]
fn the_plugin_is_present_only_with_an_executable_hook_binary() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let plugin = temp.path().join("claude-code-made");
    fs::create_dir_all(plugin.join("hooks")).unwrap();
    assert_eq!(ready_claude_plugin_dir(None), None);
    assert_eq!(
        ready_claude_plugin_dir(Some(&plugin)),
        None,
        "no hook binary"
    );

    let hook = plugin.join("bin").join("made-claude-status");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        ready_claude_plugin_dir(Some(&plugin)),
        None,
        "a hook that cannot execute reports nothing"
    );

    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(ready_claude_plugin_dir(Some(&plugin)), Some(plugin.clone()));
}

/// Claude Code moves a conversation to its daemon: the tab's `claude` keeps
/// running as the attached client and its session goes quiet, the
/// conversation continues as a forked session under `claude daemon` and a
/// `--bg-pty-host`, and the daemon may start a spare session. They are one
/// conversation in the tab: one dot, with the most urgent status of the
/// lineage's sessions that the conversation has not moved on from.
#[test]
fn sessions_under_another_session_share_its_dot() {
    const DAEMON: u32 = 610;
    const HOST: u32 = 620;
    const FORK: u32 = 630;
    const SPARE_HOST: u32 = 640;
    const SPARE: u32 = 650;
    let tree = Tree::new(&[
        (ROOT, 50),
        (DAEMON, ROOT),
        (HOST, DAEMON),
        (FORK, HOST),
        (SPARE_HOST, DAEMON),
        (SPARE, SPARE_HOST),
    ]);
    let mut tab = ClaudeTab::new(ROOT, true);
    let mut original = record(
        "original",
        "/w",
        "UserPromptSubmit",
        Some(HookStatus::Working),
    );
    original.pids = vec![HOOK_SHELL, ROOT, 50];
    tab.ingest(vec![original], tree.parent());
    let mut idle = record("original", "/w", "Stop", Some(HookStatus::Idle));
    idle.pids = vec![HOOK_SHELL, ROOT, 50];
    tab.ingest(vec![idle], tree.parent());
    assert_eq!(tab.dots(), vec![ClaudeActivity::Idle]);

    let mut fork = record("fork", "/w", "UserPromptSubmit", Some(HookStatus::Working));
    fork.pids = vec![HOOK_SHELL, FORK, HOST, DAEMON, ROOT, 50];
    let mut spare = record("spare", "/w", "SessionStart", Some(HookStatus::Idle));
    spare.pids = vec![HOOK_SHELL, SPARE, SPARE_HOST, DAEMON, ROOT, 50];
    tab.ingest(vec![fork, spare], tree.parent());
    assert_eq!(tab.session_count(), 3);
    assert_eq!(
        tab.dots(),
        vec![ClaudeActivity::Busy],
        "one dot for the lineage, with the forked session's status"
    );

    let mut done = record("fork", "/w", "Stop", Some(HookStatus::Idle));
    done.pids = vec![HOOK_SHELL, FORK, HOST, DAEMON, ROOT, 50];
    tab.ingest(vec![done], tree.parent());
    assert_eq!(tab.dots(), vec![ClaudeActivity::Idle]);
}

/// A `claude -p` that Claude Code starts runs under the main session: the tab
/// keeps one dot, showing the nested run while it is the most recent.
#[test]
fn a_nested_claude_p_shares_the_main_session_dot() {
    let tree = Tree::new(&[(ROOT, 50), (TOOL_SHELL, ROOT), (SUB, TOOL_SHELL)]);
    let mut tab = ClaudeTab::new(ROOT, true);
    let mut main = record(
        "main",
        "/main",
        "UserPromptSubmit",
        Some(HookStatus::Working),
    );
    main.pids = vec![HOOK_SHELL, ROOT, 50];
    tab.ingest(vec![main], tree.parent());
    let mut sub = record("sub", "/sub", "UserPromptSubmit", Some(HookStatus::Working));
    sub.pids = vec![HOOK_SHELL, SUB, TOOL_SHELL, ROOT, 50];
    tab.ingest(vec![sub], tree.parent());
    assert_eq!(tab.session_count(), 2);
    assert_eq!(tab.dots(), vec![ClaudeActivity::Busy]);

    let mut tree = tree;
    tree.kill(SUB);
    assert!(tab.check_liveness(tree.parent()));
    assert_eq!(tab.dots(), vec![ClaudeActivity::Busy], "the main session");
}

/// Two Claude Code processes that do not run under each other keep a dot
/// each.
#[test]
fn unrelated_sessions_keep_a_dot_each() {
    const OTHER: u32 = 700;
    let tree = Tree::new(&[(ROOT, 50), (CLAUDE, ROOT), (OTHER, ROOT)]);
    let mut tab = ClaudeTab::new(ROOT, false);
    let first = record("first", "/a", "UserPromptSubmit", Some(HookStatus::Working));
    let mut second = record("second", "/b", "Stop", Some(HookStatus::Idle));
    second.pids = vec![HOOK_SHELL, OTHER, ROOT, 50];
    tab.ingest(vec![first, second], tree.parent());
    assert_eq!(tab.session_count(), 2);
    assert_eq!(tab.dots().len(), 2);
}

/// The client Claude Code leaves behind when its daemon takes the
/// conversation over never reports again: a busy status it was left with
/// stops counting once the forked session is active. An unrelated Claude Code
/// in the same shell keeps its own dot and status.
#[test]
fn a_session_the_conversation_moved_on_from_stops_counting() {
    const DAEMON: u32 = 610;
    const FORK: u32 = 630;
    const OTHER: u32 = 700;
    let tree = Tree::new(&[
        (ROOT, 50),
        (CLAUDE, ROOT),
        (DAEMON, CLAUDE),
        (FORK, DAEMON),
        (OTHER, ROOT),
    ]);
    let mut tab = ClaudeTab::new(ROOT, false);
    let stuck = record(
        "original",
        "/w",
        "UserPromptSubmit",
        Some(HookStatus::Working),
    );
    tab.ingest(vec![stuck], tree.parent());
    assert_eq!(tab.dots(), vec![ClaudeActivity::Busy]);
    let mut fork = record("fork", "/w", "UserPromptSubmit", Some(HookStatus::Working));
    fork.pids = vec![HOOK_SHELL, FORK, DAEMON, CLAUDE, ROOT, 50];
    tab.ingest(vec![fork], tree.parent());
    let mut done = record("fork", "/w", "Stop", Some(HookStatus::Idle));
    done.pids = vec![HOOK_SHELL, FORK, DAEMON, CLAUDE, ROOT, 50];
    tab.ingest(vec![done], tree.parent());
    assert_eq!(tab.session_count(), 2);
    assert_eq!(
        tab.dots(),
        vec![ClaudeActivity::Idle],
        "the quiet original no longer holds the dot busy"
    );

    let mut other = record("other", "/o", "Notification", Some(HookStatus::Attention));
    other.pids = vec![HOOK_SHELL, OTHER, ROOT, 50];
    tab.ingest(vec![other], tree.parent());
    assert_eq!(tab.session_count(), 3);
    assert_eq!(
        tab.dots(),
        vec![ClaudeActivity::Idle, ClaudeActivity::Attention]
    );
}
