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

/// Fail unless this process runs in the private home its parent made and
/// resolves all app data in there.
#[track_caller]
pub fn require() {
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
