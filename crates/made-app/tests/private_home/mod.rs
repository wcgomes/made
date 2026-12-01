//! The check behind every `isolated` helper: a child that a test runs in never
//! resolves app data in the developer's real home.
//!
//! The parent calls [`mark`] on the child's command and the child calls
//! [`require`] before the test body. Setting a helper's child variable by hand,
//! which would skip the isolation and run the test in the real home, fails
//! there instead.

use std::path::Path;
use std::process::Command;

use made_platform::Platform;

/// The private home the parent made for this child.
const PRIVATE_HOME_ENV: &str = "MADE_TEST_PRIVATE_HOME";

/// Tell the child that `command` starts which private home it runs in. Its
/// temporary directory is `home/tmp` on every platform.
pub fn mark(command: &mut Command, home: &Path) {
    let tmp = home.join("tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    command
        .env(PRIVATE_HOME_ENV, home)
        .env("TMPDIR", &tmp)
        .env("TEMP", &tmp)
        .env("TMP", &tmp);
}

thread_local! {
    /// Dropped when the test of this child ends, which is when the child ends.
    static LAST: LastTest = const { LastTest };
}

/// A child that ends while a thread starts a program can leave that program
/// behind on Windows, suspended and holding the child's output, which its
/// parent then reads for ever.
struct LastTest;

impl Drop for LastTest {
    fn drop(&mut self) {
        made_platform::no_more_spawns(std::time::Duration::from_secs(10));
    }
}

/// Fail unless this process runs in the private home its parent made and
/// resolves all app data in there.
#[track_caller]
pub fn require() {
    LAST.with(|_| ());
    let private = std::env::var_os(PRIVATE_HOME_ENV)
        .expect("an isolated test child must be started by its `isolated` helper");
    let private = Path::new(&private);
    let canonical = private.canonicalize().unwrap();
    let platform = made_platform::host_platform();
    let paths = platform.app_paths().expect("app paths of an isolated test");
    let home = platform
        .home_dir()
        .expect("home directory of an isolated test");
    for resolved in [
        &home,
        &paths.data_dir,
        &paths.log_dir,
        &paths.temp_dir,
        &paths.opencode_config_path,
    ] {
        assert!(
            resolved.starts_with(private) || resolved.starts_with(&canonical),
            "an isolated test would use {} outside its private home {}",
            resolved.display(),
            private.display()
        );
    }
}
