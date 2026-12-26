//! `ssh::end_all` is for a process that is about to end, so it has a test
//! process of its own.
#![cfg(unix)]

use made_platform::ssh::{end_all, SshCommand, SshDestination, SshEvent, SshOptions, SshProcess};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::time::{Duration, Instant};

fn write_file(path: &Path, content: &str, mode: u32) {
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(mode)
        .open(path)
        .unwrap()
        .write_all(content.as_bytes())
        .unwrap();
}

/// A connected fake ssh that runs `script`.
fn connected(root: &Path, script: &str) -> SshProcess {
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
    write_file(&root.join("known_hosts"), "", 0o600);
    write_file(
        &root.join("ssh"),
        &format!(
            "#!/bin/sh\nif [ \"$1\" = -V ]; then printf 'OpenSSH_9.6p1\\n' >&2; exit 0; fi\n\
             echo $$ > \"${{0%/*}}/pid\"\nprintf ready\n{script}\n"
        ),
        0o700,
    );
    write_file(&root.join("askpass"), "#!/bin/sh\nexit 0\n", 0o700);
    let mut process = SshProcess::spawn(SshOptions {
        executable: root.join("ssh"),
        askpass_executable: root.join("askpass"),
        private_directory: root.to_path_buf(),
        known_hosts: root.join("known_hosts"),
        destination: SshDestination {
            host: "fixture.example".to_owned(),
            user: None,
            port: None,
            identity_file: None,
        },
        command: SshCommand::Companion,
        timeout: None,
    })
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !matches!(process.poll(), Some(SshEvent::Data(_))) {
        assert!(Instant::now() < deadline, "no output came");
        std::thread::sleep(Duration::from_millis(5));
    }
    process
}

fn is_alive(root: &Path) -> bool {
    let pid = std::fs::read_to_string(root.join("pid")).unwrap();
    std::process::Command::new("/bin/ps")
        .args(["-p", pid.trim()])
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

#[test]
fn quitting_lets_a_detached_ssh_end_and_kills_one_that_is_stuck() {
    let temp = tempfile::tempdir().unwrap();
    let root = |name: &str| {
        let root = temp.path().join(name);
        std::fs::create_dir(&root).unwrap();
        root
    };
    let ends = root("a");
    connected(&ends, "cat >/dev/null\nsleep 0.3\n: > \"${0%/*}/ended\"").detach();
    let started = Instant::now();
    end_all(Duration::from_secs(8));
    assert!(ends.join("ended").exists(), "it was not waited for");
    assert!(
        started.elapsed() < Duration::from_secs(7),
        "no need to wait"
    );

    let stuck = root("b");
    let mut process = connected(&stuck, "exec sleep 60");
    process.detach();
    assert!(is_alive(&stuck));
    end_all(Duration::from_millis(300));
    assert!(!is_alive(&stuck), "it would outlive this process");

    // Too late to wait for.
    let late = root("c");
    let mut process = connected(&late, "exec sleep 60");
    process.detach();
    let deadline = Instant::now() + Duration::from_secs(3);
    while is_alive(&late) {
        assert!(Instant::now() < deadline, "it was given time");
        std::thread::sleep(Duration::from_millis(10));
    }
}
