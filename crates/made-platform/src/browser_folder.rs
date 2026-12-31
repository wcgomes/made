//! What one browser of a conversation is on disk: the files of its CLI, the
//! temporary profile of its Chrome, and how both are started and ended. The
//! same for a local tab and, on its server, for an SSH tab.

use crate::PlatformFamily;
use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// A browser nobody uses closes itself, also when Made did not exit cleanly.
/// Commands and input are use.
pub const IDLE_TIMEOUT_MS: &str = "600000";
/// macOS limits a socket path to 104 bytes, Linux to 108.
const MAX_SOCKET_PATH: usize = 100;
/// The CLI's name of the browser. Each one has a folder of its own, so that a
/// command for all of a folder's browsers reaches no other conversation's.
const SESSION: &str = "b";
/// A sound or video file that a page address names starts by itself in Chrome.
/// This takes that from the page that Chrome makes for a local one, and from
/// no other page.
const QUIET_MEDIA: &str = "\
if (location.protocol === 'file:' && /^(audio|video)\\//.test(document.contentType)) {
    new MutationObserver((_, observer) => {
        const media = document.querySelector('video, audio');
        if (media) {
            media.autoplay = false;
            observer.disconnect();
        }
    }).observe(document, { childList: true, subtree: true });
}
";

/// The files of one browser, in its own folder: the CLI's files, and Chrome's
/// temporary profile, by which its processes are recognized.
#[derive(Debug, Clone)]
pub struct Folder(pub PathBuf);

impl Folder {
    /// A new one below `run`. Its name is unique among running Mades, which
    /// [`Self::discard_left`] tells from it, and short, because it is part of
    /// a socket path.
    #[must_use]
    pub fn new_in(run: &Path) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |time| time.subsec_nanos());
        Self(run.join(format!(
            "{:x}-{:x}-{:x}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            nanos & 0xf_ffff
        )))
    }

    /// Make the folder, with nothing that runs.
    ///
    /// # Errors
    ///
    /// Tells why there can be no browser.
    pub fn create(&self) -> Result<(), String> {
        let socket = self.0.join(format!("{SESSION}.sock"));
        // Windows uses a port in place of the socket.
        if PlatformFamily::current() != PlatformFamily::Windows
            && socket.as_os_str().len() > MAX_SOCKET_PATH
        {
            return Err(format!(
                "browser unavailable: the socket path is too long ({} bytes)",
                socket.as_os_str().len()
            ));
        }
        crate::ensure_app_directory(&self.0)
            .map_err(|error| format!("browser unavailable: {error}"))?;
        let script = self.0.join("quiet.js");
        let path = script.to_string_lossy();
        let path = path.replace('\\', r"\\").replace('"', "\\\"");
        let config = format!(r#"{{"initScripts":["{path}"]}}"#);
        std::fs::write(&script, QUIET_MEDIA)
            .and_then(|()| std::fs::write(self.config(), config))
            .map_err(|error| format!("browser unavailable: {error}"))
    }

    #[must_use]
    pub fn pid_file(&self) -> PathBuf {
        self.0.join(format!("{SESSION}.pid"))
    }

    #[must_use]
    pub fn port_file(&self) -> PathBuf {
        self.0.join(format!("{SESSION}.stream"))
    }

    fn config(&self) -> PathBuf {
        self.0.join("config.json")
    }

    /// The CLI's background process, as far as its file says.
    #[must_use]
    pub fn process(&self) -> Option<u32> {
        let pid = std::fs::read_to_string(self.pid_file()).ok()?;
        pid.trim().parse().ok()
    }

    /// Whether the CLI's background process runs. A crashed one leaves its
    /// files behind.
    #[must_use]
    pub fn is_alive(&self) -> bool {
        self.process().is_some_and(crate::process::is_running)
    }

    /// Where the page images are streamed, on this computer.
    #[must_use]
    pub fn stream_port(&self) -> Option<u16> {
        let text = std::fs::read_to_string(self.port_file()).ok()?;
        text.trim().parse().ok()
    }

    /// Where the Chrome listens, on this computer, as it noted itself. Asking
    /// the CLI could start a browser that has just ended.
    #[must_use]
    pub fn chrome_port(&self) -> Option<u16> {
        let (_, note) = crate::browser_helper::chrome_note(&self.0)?;
        let text = std::fs::read_to_string(note).ok()?;
        text.lines().next()?.trim().parse().ok()
    }

    /// The variables that make the CLI use this browser and no other. They
    /// replace every variable of the CLI that the caller inherited. The CLI
    /// looks for a Chrome itself without an `executable`.
    #[must_use]
    pub fn env(
        &self,
        density: f32,
        executable: Option<&Path>,
        more_args: &[&str],
    ) -> Vec<(OsString, OsString)> {
        let dir = self.0.as_os_str();
        // Without a page to start with, Chrome loads Google's new tab page,
        // which nobody asked for.
        let mut args = format!("--force-device-scale-factor={density}\n");
        for arg in more_args {
            args.push_str(arg);
            args.push('\n');
        }
        args.push_str("about:blank");
        let config = self.config();
        let mut pairs: Vec<(&str, &OsStr)> = vec![
            ("AGENT_BROWSER_SESSION", SESSION.as_ref()),
            ("AGENT_BROWSER_SOCKET_DIR", dir),
            // An explicit file replaces the user's and the project's, which
            // could name another browser or a saved profile.
            ("AGENT_BROWSER_CONFIG", config.as_os_str()),
            ("AGENT_BROWSER_ARGS", args.as_ref()),
            ("AGENT_BROWSER_IDLE_TIMEOUT_MS", IDLE_TIMEOUT_MS.as_ref()),
            ("AGENT_BROWSER_NO_VERSION_CHECK", "1".as_ref()),
            // The user has to see that a part of a page scrolls.
            ("AGENT_BROWSER_HIDE_SCROLLBARS", "false".as_ref()),
            ("AGENT_BROWSER_STREAM_QUALITY", "85".as_ref()),
            // Above any page Made asks for, so that frames keep every pixel.
            ("AGENT_BROWSER_STREAM_MAX_WIDTH", "7680".as_ref()),
            ("AGENT_BROWSER_STREAM_MAX_HEIGHT", "4320".as_ref()),
        ];
        // The profile is made in the temporary folder.
        if PlatformFamily::current() == PlatformFamily::Windows {
            pairs.extend([("TMP", dir), ("TEMP", dir)]);
        } else {
            pairs.push(("TMPDIR", dir));
        }
        if let Some(executable) = executable {
            pairs.push(("AGENT_BROWSER_EXECUTABLE_PATH", executable.as_os_str()));
        }
        pairs
            .into_iter()
            .map(|(key, value)| (key.into(), value.to_owned()))
            .collect()
    }

    /// `cli` with these variables and those of [`Self::env`] alone.
    #[must_use]
    pub fn command(cli: &Path, env: Vec<(OsString, OsString)>, args: &[&str]) -> Command {
        let mut command = Command::new(cli);
        for (key, _) in std::env::vars_os() {
            if crate::browser_endpoint::Tool::Browser.is_variable(&key) {
                command.env_remove(key);
            }
        }
        // With it the CLI turns Chrome's sandbox off.
        command.env_remove("CI");
        command.envs(env).args(args).stdin(Stdio::null());
        crate::hide_console_window(&mut command);
        command
    }

    /// End every process of the browser now.
    pub fn end_processes(&self, cli: &Path) {
        let _ = crate::end_browser_processes(&self.0, &self.pid_file(), cli);
        for file in ["pid", "sock", "port", "stream"] {
            let _ = std::fs::remove_file(self.0.join(SESSION).with_extension(file));
        }
    }

    /// End the browser at once and remove all it kept, sign-ins included.
    ///
    /// An empty file takes the folder's place until a later Made clears it: a
    /// command that still waits for the browser would otherwise start another
    /// one there, which nobody ends. So it is there before the processes end.
    pub fn discard(&self, cli: &Path) {
        let gone = self.0.with_extension("gone");
        for _ in 0..20 {
            // Windows refuses to move a folder that a process uses.
            if !self.0.is_file() && std::fs::rename(&self.0, &gone).is_err() {
                self.end_processes(cli);
                let _ = std::fs::remove_dir_all(&self.0);
            }
            let replaced = self.0.is_file() || std::fs::File::create_new(&self.0).is_ok();
            // Another thread may still be at it.
            if gone.is_dir() {
                let pid_file = Self(gone.clone()).pid_file();
                let _ = crate::end_browser_processes(&self.0, &pid_file, cli);
                // Chrome may still write while its processes end.
                let _ = std::fs::remove_dir_all(&gone);
            }
            if replaced && !gone.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// End the browsers in `run` of a Made that was killed, and remove what
    /// they left.
    pub fn discard_left(run: &Path, cli: &Path) {
        for entry in std::fs::read_dir(run).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let owner = name
                .to_str()
                .and_then(|name| name.split_once('-'))
                .and_then(|(owner, _)| u32::from_str_radix(owner, 16).ok());
            if owner.is_some_and(|owner| !crate::process::is_running(owner)) {
                Self(entry.path()).discard(cli);
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}
