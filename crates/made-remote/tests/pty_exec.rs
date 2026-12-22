//! On macOS `made-remote` started with `--pty-exec` execs a terminal's program
//! and does nothing else, see `made_platform::pty_exec_startup`.
#![cfg(target_os = "macos")]

#[test]
fn the_program_serves_the_pty_exec_step() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_made-remote"))
        .args([
            "--pty-exec",
            "",
            "/bin/sh",
            "name",
            "-c",
            "echo \"$0 $1\"",
            "a",
            "b",
        ])
        .env_clear()
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&output.stdout), "a b\n");
    assert!(output.status.success());
}
