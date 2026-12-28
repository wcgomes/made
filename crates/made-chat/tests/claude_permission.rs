//! The permission mode that Claude Code writes when its interface ends. Alone
//! in its file: it sets a variable of the whole process.

use std::fs;
use std::path::Path;

use made_chat::claude::{is_not_stored, permission_since, stored_length};

#[test]
fn only_a_permission_mode_written_after_the_given_length_counts() {
    let data = tempfile::tempdir().unwrap();
    std::env::set_var("CLAUDE_CONFIG_DIR", data.path());
    let project = data.path().join("projects").join("-work");
    fs::create_dir_all(&project).unwrap();
    let path = project.join("one.jsonl");
    let folder = Path::new("/work");
    let mode =
        |name: &str| format!("{{\"type\":\"permission-mode\",\"permissionMode\":\"{name}\"}}\n");

    fs::write(&path, mode("acceptEdits")).unwrap();
    let before = stored_length(folder, "one").unwrap();
    assert_eq!(permission_since(folder, "one", before), None);

    // Another line may name a mode too, and the last one may be cut.
    let more = format!(
        "{}{}{}{}{{\"cut",
        mode("acceptEdits"),
        mode("plan"),
        mode("default"),
        "{\"type\":\"user\",\"permissionMode\":\"auto\"}\n"
    );
    fs::write(&path, more).unwrap();
    assert_eq!(
        permission_since(folder, "one", before).as_deref(),
        Some("default")
    );

    // What could read as another argument is no mode.
    fs::write(&path, mode("--flag")).unwrap();
    assert_eq!(permission_since(folder, "one", 0), None);
    assert_eq!(permission_since(folder, "../one", 0), None);
    assert_eq!(stored_length(folder, "other"), None);
    assert!(is_not_stored("other") && !is_not_stored("one") && !is_not_stored("../one"));

    // What cannot be read is no proof that nothing is there.
    #[cfg(unix)]
    {
        let elsewhere = tempfile::tempdir().unwrap();
        let project = elsewhere.path().join("-work");
        fs::create_dir_all(&project).unwrap();
        fs::write(project.join("linked.jsonl"), mode("plan")).unwrap();
        fs::remove_dir_all(data.path().join("projects")).unwrap();
        assert!(is_not_stored("linked"));
        std::os::unix::fs::symlink(elsewhere.path(), data.path().join("projects")).unwrap();
        assert_eq!(stored_length(folder, "linked"), None);
        assert!(!is_not_stored("linked"));
    }
}
