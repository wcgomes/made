//! Runs a test in a child process that has a home of its own, so the test never
//! reads or changes the developer's real Made data.
//!
//! Shared by the test binaries of several crates and by the unit tests of
//! `made-app`. `app_data_isolation.rs` checks that every test that resolves app
//! data uses this or one of the older `isolated` helpers.

#[path = "../bounded_child/mod.rs"]
pub mod bounded_child;
#[path = "../private_home/mod.rs"]
pub mod private_home;

use std::path::Path;
use std::process::Command;

use bounded_child::BoundedOutput;

/// Set in the child, where the test itself runs.
pub const CHILD_ENV: &str = "MADE_ISOLATED_HOME_CHILD";

/// Variables that would lead the child back to the developer's own data or
/// shell.
const REMOVED_ENV: [&str; 5] = [
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "GROK_HOME",
    "OPENCODE_CLI_CONFIG_CONTENT",
    made_platform::SHELL_ENV,
];

/// Run the test called `name` (its full path in this binary) in a child process
/// with a home, app data and temporary directory of its own. Returns `true` in
/// the parent, after the child ran the test.
pub fn isolated(name: &str) -> bool {
    if std::env::var_os(CHILD_ENV).is_some() {
        private_home::require();
        return false;
    }
    // Not under `TMPDIR`: a sibling test may point it at a directory it deletes
    // while the child still runs.
    let base = if cfg!(unix) {
        Path::new("/tmp").to_path_buf()
    } else {
        std::env::temp_dir()
    };
    let home = tempfile::tempdir_in(base).unwrap();
    let runtime = home.path().join("runtime");
    let roaming = home.path().join("AppData").join("Roaming");
    let local = home.path().join("AppData").join("Local");
    for directory in [&runtime, &roaming, &local] {
        std::fs::create_dir_all(directory).unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", name, "--nocapture"])
        .env(CHILD_ENV, "1")
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("XDG_DATA_HOME", home.path().join("data"))
        .env("XDG_STATE_HOME", home.path().join("state"))
        .env("XDG_CACHE_HOME", home.path().join("cache"))
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("APPDATA", &roaming)
        .env("LOCALAPPDATA", &local);
    private_home::mark(&mut command, home.path());
    for variable in REMOVED_ENV {
        command.env_remove(variable);
    }
    let output = command.bounded_output(None);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    true
}
