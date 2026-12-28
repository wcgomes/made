//! Whether `agent-desktop` can operate the applications on this computer.
//!
//! macOS asks for a permission that the user gives to Made. A process that
//! runs for long does not hear when it is given or withdrawn, but a new one
//! does, so [`access`] always asks a new process of the tool and never the
//! system itself. Linux needs a desktop with its accessibility service.
use crate::PlatformFamily;
use serde_json::Value;
use std::{
    io::{self, Read},
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Duration,
};

/// How long the tool has for its answer. It gives up earlier itself.
const LIMIT: Duration = Duration::from_secs(10);
const MAX_ANSWER_BYTES: u64 = 64 * 1024;

const ABSENT: &str = "This installation of Made lacks its desktop command.";
const NO_DESKTOP: &str = "Made does not run in a graphical session.";
const NO_ANSWER: &str = "The desktop command does not say whether it can work here.";
const NOT_INSTALLED: &str = "The accessibility service of the desktop is missing, which the \
    package at-spi2-core provides.";
const NOT_REACHED: &str = "The accessibility service of the desktop does not answer.";

/// Whether the tool can work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Access {
    Ready,
    /// The user has to give Made the permission first.
    NeedsPermission,
    /// It cannot work here. One sentence for the user says why.
    Unavailable(String),
}

/// Ask whether the tool `cli`, with its state in `home`, can work now. Starts
/// a process on macOS and Linux and waits for it, so not for the UI thread.
/// It asks the user for nothing.
#[must_use]
pub fn access(cli: &Path, home: &Path) -> Access {
    let graphical = ["DISPLAY", "WAYLAND_DISPLAY"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    access_on(PlatformFamily::current(), graphical, cli, home)
}

fn access_on(family: PlatformFamily, graphical: bool, cli: &Path, home: &Path) -> Access {
    let unavailable = |reason: &str| Access::Unavailable(reason.to_owned());
    if !cli.is_file() {
        return unavailable(ABSENT);
    }
    match family {
        PlatformFamily::Windows => Access::Ready,
        PlatformFamily::MacOs => on_macos(&answer(cli, home, "permissions", LIMIT)),
        PlatformFamily::Linux if !graphical => unavailable(NO_DESKTOP),
        PlatformFamily::Linux => on_linux(&answer(cli, home, "status", LIMIT)),
    }
}

fn on_macos(answer: &Value) -> Access {
    match answer["data"]["accessibility"]["state"].as_str() {
        Some("granted") => Access::Ready,
        Some("denied") => Access::NeedsPermission,
        _ => Access::Unavailable(NO_ANSWER.to_owned()),
    }
}

fn on_linux(answer: &Value) -> Access {
    let accessibility = &answer["data"]["permissions"]["accessibility"];
    let reason = match accessibility["state"].as_str() {
        Some("granted") => return Access::Ready,
        // Only for a missing service does the tool name the package.
        _ if accessibility["suggestion"]
            .as_str()
            .is_some_and(|it| it.contains("at-spi2-core")) =>
        {
            NOT_INSTALLED
        }
        _ if answer.is_null() => NO_ANSWER,
        _ => NOT_REACHED,
    };
    Access::Unavailable(reason.to_owned())
}

/// What the tool answers to `question`, or nothing.
fn answer(cli: &Path, home: &Path, question: &str, limit: Duration) -> Value {
    let read = || -> io::Result<Vec<u8>> {
        let mut command = Command::new(cli);
        for (name, _) in std::env::vars_os() {
            if crate::browser_endpoint::Tool::Desktop.is_variable(&name) {
                command.env_remove(name);
            }
        }
        let mut child = command
            .arg(question)
            .env("AGENT_DESKTOP_HOME", home)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let output = child.stdout.take();
        let (sender, answer) = mpsc::channel();
        thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(output) = output {
                let _ = output.take(MAX_ANSWER_BYTES).read_to_end(&mut bytes);
            }
            let _ = sender.send(bytes);
        });
        let bytes = answer.recv_timeout(limit);
        // It said all it had to say, or it hangs.
        let _ = child.kill();
        child.wait()?;
        bytes.map_err(|_| io::ErrorKind::TimedOut.into())
    };
    read()
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Whether the system lets this process control applications. True where it
/// has no such permission. Only for a process that has just started.
#[must_use]
pub fn own_process_trusted() -> bool {
    #[cfg(target_os = "macos")]
    return crate::macos::process_is_trusted();
    #[cfg(not(target_os = "macos"))]
    true
}

/// Open the page of the system's settings where the user gives the permission.
///
/// # Errors
///
/// Fails when the page cannot be opened, and where the system has none.
pub fn open_permission_settings() -> io::Result<()> {
    #[cfg(target_os = "macos")]
    return crate::macos::open_accessibility_settings();
    #[cfg(not(target_os = "macos"))]
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(output: &str) -> Value {
        serde_json::from_str(output).unwrap()
    }

    fn unavailable(reason: &str) -> Access {
        Access::Unavailable(reason.to_owned())
    }

    /// What the tool printed on macOS, with the permission and, in a sandbox
    /// that hides it, without.
    #[test]
    fn macos_follows_the_accessibility_state_alone() {
        let granted =
            include_str!("../tests/fixtures/agent-desktop/permissions-macos-granted.json");
        // Images are a permission of their own.
        assert_eq!(read(granted)["data"]["screen_recording"]["state"], "denied");
        assert_eq!(on_macos(&read(granted)), Access::Ready);
        let denied = include_str!("../tests/fixtures/agent-desktop/permissions-macos-denied.json");
        assert_eq!(on_macos(&read(denied)), Access::NeedsPermission);
        for strange in [
            "null",
            "[]",
            "{}",
            r#"{"ok":false,"error":{"code":"INTERNAL"}}"#,
        ] {
            assert_eq!(on_macos(&read(strange)), unavailable(NO_ANSWER));
        }
    }

    /// The texts of `crates/linux/src/system/bus/bus_fault.rs` in the source
    /// of the tool.
    #[test]
    fn linux_without_the_accessibility_service_names_it() {
        let status = |accessibility: &str| {
            on_linux(&read(&format!(
                r#"{{"version":"2.7","ok":true,"command":"status","data":{{"permissions":{{
                "accessibility":{accessibility},"automation":{{"state":"not_required"}},
                "screen_recording":{{"state":"unknown"}}}},"platform":"linux"}}}}"#
            )))
        };
        assert_eq!(status(r#"{"state":"granted"}"#), Access::Ready);
        let denied = |suggestion: &str| {
            status(&format!(
                r#"{{"state":"denied","suggestion":"{suggestion}"}}"#
            ))
        };
        assert_eq!(
            denied(
                "AT-SPI is not installed or not visible to this process. Install the \
                 at-spi2-core package, then retry."
            ),
            unavailable(NOT_INSTALLED)
        );
        assert!(NOT_INSTALLED.contains("accessibility service"));
        assert!(NOT_INSTALLED.contains("at-spi2-core"));
        for other in [
            denied("No D-Bus session bus is reachable."),
            denied("AT-SPI is installed but its bus launcher could not start."),
            status(r#"{"state":"unknown"}"#),
            on_linux(&read(r#"{"ok":false,"error":{"code":"TIMEOUT"}}"#)),
        ] {
            assert_eq!(other, unavailable(NOT_REACHED));
        }
        assert_eq!(on_linux(&Value::Null), unavailable(NO_ANSWER));
    }

    #[test]
    fn a_missing_tool_or_desktop_is_said_without_a_process() {
        let data = tempfile::tempdir().unwrap();
        let home = data.path().join("home");
        for family in [
            PlatformFamily::MacOs,
            PlatformFamily::Linux,
            PlatformFamily::Windows,
        ] {
            assert_eq!(
                access_on(family, true, &data.path().join("absent"), &home),
                unavailable(ABSENT)
            );
        }
        // Not a program: whoever starts it gets no answer.
        let cli = data.path().join("cli");
        std::fs::write(&cli, "").unwrap();
        let on = |family, graphical| access_on(family, graphical, &cli, &home);
        assert_eq!(on(PlatformFamily::Windows, true), Access::Ready);
        assert_eq!(on(PlatformFamily::Linux, false), unavailable(NO_DESKTOP));
        assert_eq!(on(PlatformFamily::Linux, true), unavailable(NO_ANSWER));
        assert_eq!(on(PlatformFamily::MacOs, true), unavailable(NO_ANSWER));
    }

    #[cfg(unix)]
    #[test]
    fn the_tool_gets_its_home_and_a_limited_time() {
        use std::os::unix::fs::PermissionsExt;
        let data = tempfile::tempdir().unwrap();
        let cli = data.path().join("cli");
        let script = "#!/bin/sh\n\
            [ \"$1\" = hangs ] && { sleep 60; exit; }\n\
            printf '{\"asked\":\"%s\",\"home\":\"%s\"}' \"$*\" \"$AGENT_DESKTOP_HOME\"\n";
        std::fs::write(&cli, script).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        let home = data.path().join("home");
        let said = answer(&cli, &home, "permissions", LIMIT);
        assert_eq!(said["asked"], "permissions");
        assert_eq!(said["home"], home.to_str().unwrap());
        assert!(!home.exists());
        let asked = std::time::Instant::now();
        assert!(answer(&cli, &home, "hangs", Duration::from_millis(300)).is_null());
        assert!(asked.elapsed() < Duration::from_secs(30));
    }
}
