//! Real temporary git repositories for tests.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Run git in `dir` with an isolated identity and no user configuration;
/// panics unless it succeeds. The output is trimmed.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Made Test")
        .env("GIT_AUTHOR_EMAIL", "made@example.invalid")
        .env("GIT_COMMITTER_NAME", "Made Test")
        .env("GIT_COMMITTER_EMAIL", "made@example.invalid")
        .output()
        .expect("git must be installed for these tests");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// A folder `name` under `temp` holding `files` (name, content), canonical.
pub fn workspace(temp: &Path, name: &str, files: &[(&str, &[u8])]) -> PathBuf {
    let root = temp.join(name);
    fs::create_dir_all(&root).unwrap();
    for (file, content) in files {
        let path = root.join(file);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, content).unwrap();
    }
    root.canonicalize().unwrap()
}

/// A repository whose first commit holds `files`, canonical. Its files are kept
/// byte for byte, whatever line endings the machine's git is set to write.
pub fn repo(temp: &Path, files: &[(&str, &[u8])]) -> PathBuf {
    let root = workspace(temp, "repo", files);
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["config", "user.name", "Made Test"]);
    git(&root, &["config", "user.email", "made@example.invalid"]);
    git(&root, &["config", "commit.gpgsign", "false"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "base"]);
    root
}
