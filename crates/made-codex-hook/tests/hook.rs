use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use made_codex_hook::{parse_record, State, MAX_RECORD, MAX_SPOOL, SPOOL_ENV};
use serde_json::json;

fn create_spool(root: &Path) -> PathBuf {
    let directory = root.join("codex-test");
    std::fs::create_dir(&directory).unwrap();
    let spool = directory.join("status.jsonl");
    std::fs::write(directory.join("owner.lock"), []).unwrap();
    std::fs::write(&spool, []).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::set_permissions(&spool, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    spool
}

fn run_hook(spool: &Path, cwd: &Path, event: &str) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_made-codex-status"))
        .env(SPOOL_ENV, spool)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(stdin) = child.stdin.as_mut() {
        let _ = write!(
            stdin,
            "{}",
            json!({
                "hook_event_name": event,
                "session_id": "test-session",
                "cwd": cwd,
                "prompt": "secret prompt",
                "transcript_path": "secret transcript",
                "tool_input": {"command": "secret command"},
            }),
        );
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
}

#[test]
fn lifecycle_records_contain_only_session_metadata() {
    let root = tempfile::tempdir().unwrap();
    let spool = create_spool(root.path());
    let events = [
        ("SessionStart", State::Idle),
        ("UserPromptSubmit", State::Working),
        ("Stop", State::Idle),
        ("Interrupt", State::Idle),
        ("SessionEnd", State::Ended),
    ];
    for (event, _) in events {
        run_hook(&spool, root.path(), event);
    }
    run_hook(&spool, root.path(), "PostToolUse");

    let text = std::fs::read_to_string(spool).unwrap();
    assert!(!text.contains("secret"));
    let records: Vec<_> = text
        .lines()
        .map(|line| parse_record(line.as_bytes()).unwrap())
        .collect();
    assert_eq!(records.len(), events.len());
    for (record, (_, state)) in records.iter().zip(events) {
        assert_eq!(record.session_id, "test-session");
        assert_eq!(record.cwd, root.path());
        assert_eq!(record.state, state);
        assert_eq!(record.pids.first(), Some(&std::process::id()));
    }
}

#[test]
fn refuses_oversized_event_and_full_spool() {
    let root = tempfile::tempdir().unwrap();
    let spool = create_spool(root.path());
    let huge_cwd = root.path().join("a".repeat(MAX_RECORD));
    run_hook(&spool, &huge_cwd, "SessionStart");
    assert_eq!(std::fs::metadata(&spool).unwrap().len(), 0);

    std::fs::OpenOptions::new()
        .write(true)
        .open(&spool)
        .unwrap()
        .set_len(MAX_SPOOL)
        .unwrap();
    run_hook(&spool, root.path(), "SessionStart");
    assert_eq!(std::fs::metadata(&spool).unwrap().len(), MAX_SPOOL);
}

#[test]
fn refuses_foreign_and_unmarked_files() {
    let root = tempfile::tempdir().unwrap();
    let victim = root.path().join("status.jsonl");
    std::fs::write(&victim, "keep").unwrap();
    run_hook(&victim, root.path(), "SessionStart");
    assert_eq!(std::fs::read_to_string(victim).unwrap(), "keep");

    let spool = create_spool(root.path());
    std::fs::remove_file(spool.with_file_name("owner.lock")).unwrap();
    run_hook(&spool, root.path(), "SessionStart");
    assert_eq!(std::fs::metadata(spool).unwrap().len(), 0);
}

#[cfg(unix)]
#[test]
fn refuses_symlinks_and_hardlinks() {
    let root = tempfile::tempdir().unwrap();
    let spool = create_spool(root.path());
    let victim = spool.with_file_name("victim");
    std::fs::rename(&spool, &victim).unwrap();
    for make_link in [
        std::os::unix::fs::symlink::<&Path, &Path>,
        std::fs::hard_link::<&Path, &Path>,
    ] {
        make_link(&victim, &spool).unwrap();
        run_hook(&spool, root.path(), "SessionStart");
        assert_eq!(std::fs::metadata(&victim).unwrap().len(), 0);
        std::fs::remove_file(&spool).unwrap();
    }
}
