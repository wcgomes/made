//! Launch-local cwd hooks. No user startup file is written.
use crate::PtyRequest;
use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

/// Convert a decoded local URI path to a native absolute path. Never accepts
/// UNC, device, drive-relative or Windows root-relative paths.
pub fn local_cwd_path(decoded: &str) -> Option<PathBuf> {
    if !decoded.starts_with('/')
        || decoded.starts_with("//")
        || decoded.chars().any(|c| c.is_control() || c == '\\')
    {
        return None;
    }
    let bytes = decoded.as_bytes();
    let drive = bytes.len() >= 3 && bytes[1].is_ascii_alphabetic() && bytes[2] == b':';
    if drive && bytes.get(3) != Some(&b'/') {
        return None;
    }
    #[cfg(windows)]
    let decoded = {
        if !drive || decoded[3..].chars().any(|c| ":<>\"|?*".contains(c)) {
            return None;
        }
        &decoded[1..]
    };
    let path = PathBuf::from(decoded);
    path.is_absolute().then_some(path)
}

/// Native path for cmd.exe's raw OSC 7 form (see `CMD_OSC7_PROMPT`), for
/// example `file://localhost/C:\Users\a b`. Windows only: other hosts never
/// receive this form and get `None`.
pub fn local_cmd_prompt_cwd(uri: &str) -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    local_cwd_path(&windows_prompt_uri_path(uri)?)
}

/// cmd.exe reports its cwd from `PROMPT` as `file://localhost/C:\Users\a b`:
/// raw `$P` text, so no percent-encoding, with backslashes, spaces and non-ASCII
/// characters. Only an explicit `localhost` authority and a `X:\` drive path are
/// accepted. Returns the decoded `/C:/Users/a b` form for
/// [`local_cwd_path`], which still rejects device and stream
/// names. Standard (percent-encoded) URIs never contain a backslash and are
/// handled by the terminal's standard `file://` parser.
fn windows_prompt_uri_path(uri: &str) -> Option<String> {
    let (authority, path) = uri.strip_prefix("file://")?.split_once('/')?;
    let bytes = path.as_bytes();
    if !authority.eq_ignore_ascii_case("localhost")
        || uri.len() > 16_384
        || !(bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && bytes[2] == b'\\')
        || path.chars().any(|c| c.is_control() || c == '/')
    {
        return None;
    }
    Some(format!("/{}", path.replace('\\', "/")))
}

/// Whether a safe emitter was installed for this launch (not proof of a report).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellCwdCapability {
    /// A launch-local emitter was installed, not a claim of platform validation.
    pub supported: bool,
    /// Diagnostic explanation without child environment or command contents.
    pub reason: String,
}
impl ShellCwdCapability {
    /// Whether this launch has an installed emitter.
    pub fn is_supported(&self) -> bool {
        self.supported
    }
}

/// Owns the request and private startup directory until the PTY is released.
/// Debug intentionally excludes child arguments/environment.
pub struct ShellLaunchPlan {
    request: PtyRequest,
    capability: ShellCwdCapability,
    directory: Option<PathBuf>,
    cwd_sink: Option<(PathBuf, PathBuf)>,
}
impl std::fmt::Debug for ShellLaunchPlan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShellLaunchPlan")
            .field("request", &self.request)
            .field("capability", &self.capability)
            .field("has_bootstrap", &self.directory.is_some())
            .finish()
    }
}
impl Drop for ShellLaunchPlan {
    fn drop(&mut self) {
        if let Some(path) = &self.directory {
            let _ = fs::remove_dir_all(path);
        }
    }
}
impl ShellLaunchPlan {
    /// Prepare hooks, falling back to the original request on unsafe modes or IO failure.
    pub fn new(request: PtyRequest) -> Self {
        Self::build(request, None)
    }
    /// Launch-local out-of-band reports, independent of the terminal byte stream
    /// and of any user multiplexer. `reporter` is the installed companion with the fixed
    /// `cwd-report SOCKET PATH` mode; the supervisor owns the sink for the
    /// entire detached shell lifetime. No dotfile is modified.
    pub fn with_cwd_sink(request: PtyRequest, reporter: PathBuf, socket: PathBuf) -> Self {
        Self::build(request, Some((reporter, socket)))
    }
    fn build(request: PtyRequest, cwd_sink: Option<(PathBuf, PathBuf)>) -> Self {
        let mut plan = Self {
            request,
            capability: ShellCwdCapability {
                supported: false,
                reason: "shell has no safe launch-local cwd hook".into(),
            },
            directory: None,
            cwd_sink,
        };
        let shell = Path::new(&plan.request.program)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let allowed: &[&str] = match shell.as_str() {
            "bash" => &["-i", "--noprofile", "--norc"],
            "zsh" => &["-i", "-l", "--login"],
            "fish" => &["-i", "--interactive", "-l", "--login"],
            "pwsh" | "powershell" => &["-NoLogo", "-NoProfile", "-NoExit"],
            "cmd" if cfg!(windows) => &["/d"],
            _ => return plan,
        };
        if plan.cwd_sink.is_some()
            && (!cfg!(unix) || !matches!(shell.as_str(), "bash" | "zsh" | "fish"))
        {
            plan.capability.reason = "private cwd sink unsupported for this shell/host".into();
            return plan;
        }
        if plan.cwd_sink.as_ref().is_some_and(|(reporter, socket)| {
            !reporter.is_absolute() || !reporter.is_file() || !socket.is_absolute()
        }) {
            plan.capability.reason = "private cwd reporter unavailable".into();
            return plan;
        }
        let program = Path::new(&plan.request.program);
        let available = if program.components().count() > 1 {
            program.is_file()
        } else {
            plan.env("PATH").is_some_and(|path| {
                std::env::split_paths(&path).any(|dir| {
                    let candidate = dir.join(program);
                    candidate.is_file()
                        || (cfg!(windows) && candidate.with_extension("exe").is_file())
                })
            })
        };
        if !available {
            plan.capability.reason =
                "shell executable unavailable in child PATH; cwd integration not installed".into();
            return plan;
        }
        if cfg!(windows) && matches!(shell.as_str(), "bash" | "zsh" | "fish") {
            plan.capability.reason = "native Windows POSIX-shell cwd path translation is not validated; normal startup retained".into();
            return plan;
        }
        if plan
            .request
            .args
            .iter()
            .any(|a| !allowed.iter().any(|v| a.eq_ignore_ascii_case(v)))
        {
            plan.capability.reason = "launch arguments require unsupported startup, command, restricted or policy semantics".into();
            return plan;
        }
        if matches!(shell.as_str(), "pwsh" | "powershell")
            && !powershell_allows_bootstrap(&plan.request)
        {
            plan.capability.reason = "PowerShell policy/language mode does not permit a local unsigned bootstrap, or preflight unavailable; normal startup retained".into();
            return plan;
        }
        match plan.prepare(&shell) {
            Ok(()) => {
                plan.capability = ShellCwdCapability {
                    supported: true,
                    reason: if plan.cwd_sink.is_some() {
                        "private launch-local cwd sink installed; reports require remote validation"
                    } else {
                        "launch-local OSC 7 hook installed; reports remain untrusted"
                    }
                    .into(),
                }
            }
            Err(_) => {
                plan.capability.reason =
                    "could not prepare private cwd bootstrap; normal startup retained".into();
            }
        }
        plan
    }
    /// Resolved child request with launch-local startup arguments/environment.
    pub fn request(&self) -> &PtyRequest {
        &self.request
    }
    /// Reporting support and explicit fallback reason for this launch.
    pub fn capability(&self) -> &ShellCwdCapability {
        &self.capability
    }
    /// Private launch-owned files. Dropping the plan deletes only this directory.
    pub fn bootstrap_directory(&self) -> Option<&Path> {
        self.directory.as_deref()
    }
    fn env(&self, name: &str) -> Option<OsString> {
        self.request
            .env
            .iter()
            .rev()
            .find(|(k, _)| k == name || (cfg!(windows) && k.eq_ignore_ascii_case(name)))
            .map(|(_, v)| v.clone())
    }
    fn set_env(&mut self, name: &str, value: OsString) {
        self.request
            .env
            .retain(|(k, _)| k != name && !(cfg!(windows) && k.eq_ignore_ascii_case(name)));
        self.request
            .env_remove
            .retain(|key| key != name && !(cfg!(windows) && key.eq_ignore_ascii_case(name)));
        self.request.env.push((name.into(), value));
    }
    fn remove_env(&mut self, name: &str) {
        self.request
            .env
            .retain(|(k, _)| k != name && !(cfg!(windows) && k.eq_ignore_ascii_case(name)));
        self.request
            .env_remove
            .retain(|key| key != name && !(cfg!(windows) && key.eq_ignore_ascii_case(name)));
        self.request.env_remove.push(name.into());
    }
    fn prepare(&mut self, shell: &str) -> std::io::Result<()> {
        if shell == "cmd" {
            // No file or bootstrap directory: the prompt string is the hook.
            let prompt = cmd_prompt(self.env("PROMPT").as_deref());
            self.set_env("PROMPT", prompt);
            return Ok(());
        }
        if let Some((reporter, socket)) = self.cwd_sink.clone() {
            self.set_env("MADE_CWD_REPORTER", reporter.into_os_string());
            self.set_env("MADE_CWD_SOCKET", socket.into_os_string());
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "made-shell-{}-{stamp}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        #[cfg(unix)]
        let mut builder = fs::DirBuilder::new();
        #[cfg(not(unix))]
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&directory)?;
        self.directory = Some(directory.clone());
        match shell {
            "bash" => {
                let path = directory.join("bashrc");
                let no_rc = self.request.args.iter().any(|a| a == "--norc");
                write_bootstrap(
                    &path,
                    format!(
                        "{}\n{BASH}\n{}",
                        if no_rc {
                            ""
                        } else {
                            "[[ -r ~/.bashrc ]] && source ~/.bashrc"
                        },
                        if self.cwd_sink.is_some() {
                            POSIX_CWD_SINK
                        } else {
                            ""
                        }
                    ),
                )?;
                self.request.args.retain(|a| a != "--norc");
                self.request
                    .args
                    .splice(0..0, [OsString::from("--rcfile"), path.into_os_string()]);
                self.request.args.push("-i".into());
            }
            "zsh" => {
                // zsh reads the system files itself; these wrappers chain only user files.
                write_bootstrap(&directory.join(".zshenv"), ZSH_ZSHENV)?;
                for name in [".zprofile", ".zshrc", ".zlogin", ".zlogout"] {
                    let mut script = zsh_chain_script(name);
                    if name == ".zshrc" && self.cwd_sink.is_some() {
                        script.push_str(POSIX_CWD_SINK);
                    }
                    write_bootstrap(&directory.join(name), script)?;
                }
                // Preserve whether the user's ZDOTDIR was set: an unset value
                // must stay unset so zsh uses $HOME for later startup files and
                // child shells. MADE_ORIGINAL_ZDOTDIR is absent (not empty)
                // when the user did not set ZDOTDIR.
                match self.env("ZDOTDIR") {
                    Some(original) => self.set_env("MADE_ORIGINAL_ZDOTDIR", original),
                    None => self.remove_env("MADE_ORIGINAL_ZDOTDIR"),
                }
                self.remove_env("MADE_USER_ZDOTDIR");
                self.remove_env("MADE_ZDOTDIR_UNSET");
                self.set_env("MADE_BOOTSTRAP_ZDOTDIR", directory.clone().into_os_string());
                self.set_env("ZDOTDIR", directory.into_os_string());
                self.request.args.push("-i".into());
            }
            "fish" => {
                let path = directory.join("init.fish");
                write_bootstrap(
                    &path,
                    if self.cwd_sink.is_some() {
                        FISH_CWD_SINK
                    } else {
                        FISH
                    },
                )?;
                self.set_env("MADE_FISH_INIT", path.into_os_string());
                self.request.args.extend([
                    "--interactive".into(),
                    "--init-command".into(),
                    "source \"$MADE_FISH_INIT\"".into(),
                ]);
            }
            _ => {
                let path = directory.join("init.ps1");
                write_bootstrap(&path, POWERSHELL)?;
                self.request
                    .args
                    .extend(["-NoExit".into(), "-File".into(), path.into_os_string()]);
            }
        }
        Ok(())
    }
}

/// OSC 7 emitted by cmd.exe's own `PROMPT` before every prompt: `$E` is ESC,
/// `$P` the current drive and path, and `$E\` ends the OSC with ST. cmd cannot
/// percent-encode, so the path is raw (backslashes, spaces, non-ASCII); the
/// terminal's OSC 7 parser accepts that form only for `X:\...` drive paths.
const CMD_OSC7_PROMPT: &str = r"$E]7;file://localhost/$P$E\";
/// cmd's own default prompt, used when the user has no `PROMPT` set.
const CMD_DEFAULT_PROMPT: &str = "$P$G";

/// Launch-local `PROMPT` value: the OSC 7 emitter followed by the user's
/// existing prompt, or cmd's default `$P$G`. An existing prompt that already
/// carries the emitter (a nested Made) is kept as is; an empty one means cmd's
/// default.
fn cmd_prompt(existing: Option<&std::ffi::OsStr>) -> OsString {
    let existing = existing.filter(|value| !value.is_empty());
    if existing.is_some_and(|value| value.to_string_lossy().contains(CMD_OSC7_PROMPT)) {
        return existing.map(OsString::from).unwrap_or_default();
    }
    let mut prompt = OsString::from(CMD_OSC7_PROMPT);
    prompt.push(existing.unwrap_or(std::ffi::OsStr::new(CMD_DEFAULT_PROMPT)));
    prompt
}

// A fresh, fixed helper invocation, not discovery injected into a live shell.
// Unix datagram send is nonblocking and bounded; a full sink is retried at the
// next prompt. Quoted argv preserves spaces/newlines/non-UTF8 POSIX path bytes.
//
// `__made_cd` reports a folder changed while a command runs (`cd x && make`);
// the prompt's report follows when the command ends. It is told apart because
// a command may come back from the folder at once, see [`CWD_SETTLE`].
const POSIX_CWD_SINK: &str = r#"
__made_cwd() {
    "$MADE_CWD_REPORTER" cwd-report "$MADE_CWD_SOCKET" "$PWD" >/dev/null 2>&1 || :
}
__made_cd() {
    __made_main_shell || return 0
    "$MADE_CWD_REPORTER" cd-report "$MADE_CWD_SOCKET" "$PWD" >/dev/null 2>&1 || :
}
"#;
const FISH_CWD_SINK: &str = r#"
function __made_cwd --on-event fish_prompt
    "$MADE_CWD_REPORTER" cwd-report "$MADE_CWD_SOCKET" "$PWD" >/dev/null 2>&1
end
function __made_cd --on-variable PWD
    "$MADE_CWD_REPORTER" cd-report "$MADE_CWD_SOCKET" "$PWD" >/dev/null 2>&1
end
"#;

/// How long a folder reported while a command runs must stay the shell's
/// before it counts, so a function that only passes through one moves nothing.
pub const CWD_SETTLE: std::time::Duration = std::time::Duration::from_millis(300);

/// Private datagram sink survives SSH detach when owned by the supervisor.
/// Reports are raw POSIX bytes, not host paths and not filesystem attestation.
#[cfg(unix)]
pub struct CwdReportSink {
    socket: std::os::unix::net::UnixDatagram,
    directory: PathBuf,
    path: PathBuf,
    /// Set by [`CwdReportSink::set_wake`]: a thread receives the reports.
    reader: Option<CwdReader>,
    /// The folder changed to while a command runs, and when it counts.
    moving: std::sync::Mutex<Option<(Vec<u8>, std::time::Instant)>>,
}

/// The thread that receives reports for a sink with a wake callback.
#[cfg(unix)]
struct CwdReader {
    /// The latest valid report not yet taken by `poll`.
    latest: std::sync::Arc<std::sync::Mutex<Option<Vec<u8>>>>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// Callback a sink's thread calls right after it queues something for the
/// owner's `poll`. It must be cheap and must not block.
pub type SinkWake = std::sync::Arc<dyn Fn() + Send + Sync>;
/// AF_UNIX `sockaddr_un.sun_path` holds 104 bytes on macOS and 108 on Linux,
/// terminator included. 103 is the strictest portable endpoint-path budget.
#[cfg(unix)]
pub(crate) const AF_UNIX_ENDPOINT_CHARS: usize = 103;

/// Temp-root sink name for one exclusive directory. Clock nanoseconds keep
/// the name unknowable before its creation, so a hostile local user cannot
/// pre-create the path and displace the sink; the process-unique counter
/// keeps concurrent attempts distinct.
#[cfg(unix)]
pub(crate) fn sink_directory_name(next: &AtomicU64) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    format!(
        "cwd-{}-{}-{:x}",
        std::process::id(),
        next.fetch_add(1, Ordering::Relaxed),
        nanos
    )
}

/// Sink directory under the OS temp root for session runtime paths that
/// exceed [`AF_UNIX_ENDPOINT_CHARS`]. The temp root never grows with HOME or
/// data roots, and `/tmp` is the last resort when TMPDIR itself is too long.
/// The directory is created exclusively, published owner-only, and must then
/// be a real owner-only directory owned by this user: a symlinked, foreign or
/// permissive leftover is refused, never repaired. Nothing about the endpoint
/// or its owner is encoded in the name. A crashed owner leaves one 0700
/// directory for the OS temp cleaner.
#[cfg(unix)]
pub(crate) fn temp_root_sink_directory(name: &str) -> std::io::Result<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    // SAFETY: getuid only reads the real user id.
    let uid = unsafe { libc::getuid() };
    let mut last = None;
    for root in [std::env::temp_dir(), PathBuf::from("/tmp")] {
        let directory = root.join(name);
        if directory.join("report.sock").as_os_str().len() > AF_UNIX_ENDPOINT_CHARS {
            continue;
        }
        match fs::DirBuilder::new().mode(0o700).create(&directory) {
            Ok(()) => {}
            Err(error) => {
                last = Some(error);
                continue;
            }
        }
        // umask can only clear bits; publish the exact owner-only mode the
        // same way the private temp directory discipline does.
        let _ = fs::set_permissions(&directory, fs::Permissions::from_mode(0o700));
        let meta = fs::symlink_metadata(&directory)?;
        if meta.file_type().is_symlink()
            || !meta.is_dir()
            || meta.uid() != uid
            || meta.permissions().mode() & 0o777 != 0o700
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "cwd sink directory is not a private owner-only directory",
            ));
        }
        return Ok(directory);
    }
    Err(last.unwrap_or_else(|| {
        std::io::Error::other("no temp root is short enough for a cwd sink endpoint")
    }))
}

#[cfg(unix)]
impl CwdReportSink {
    /// Binds one private datagram endpoint. The endpoint lives under `parent`
    /// while that path fits the kernel AF_UNIX address limit; otherwise it
    /// lives in its own owner-only directory under the OS temp root, so a long
    /// HOME or data root cannot prevent publication. Exclusive creation keeps
    /// a reused pid from aliasing a live or stale sink. Dropping the sink
    /// removes the endpoint and its directory.
    pub fn new(parent: &Path) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::DirBuilderExt;
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let mut directory = None;
        let mut last = None;
        for _ in 0..16 {
            let name = format!(
                "cwd-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            let attempt = if parent.join(&name).join("report.sock").as_os_str().len()
                <= AF_UNIX_ENDPOINT_CHARS
            {
                let directory = parent.join(name);
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&directory)
                    .map(|()| directory)
            } else {
                temp_root_sink_directory(&sink_directory_name(&NEXT))
            };
            match attempt {
                Ok(created) => {
                    directory = Some(created);
                    break;
                }
                Err(error) => last = Some(error),
            }
        }
        let Some(directory) = directory else {
            return Err(last.unwrap_or_else(|| std::io::Error::other("no cwd sink directory")));
        };
        let path = directory.join("report.sock");
        let socket = match std::os::unix::net::UnixDatagram::bind(&path) {
            Ok(s) => s,
            Err(e) => {
                let _ = fs::remove_dir(&directory);
                return Err(e);
            }
        };
        publish_private_socket(socket.as_raw_fd(), &path)?;
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            directory,
            path,
            reader: None,
            moving: std::sync::Mutex::default(),
        })
    }
    /// Receive reports on a thread of the sink's own, which calls `wake` after
    /// each valid report, so the owner can sleep until there is one instead
    /// of polling. [`Self::poll`] then returns the latest report since the
    /// previous poll. Without it the sink starts no thread and `poll` reads
    /// the socket. A second call does nothing.
    pub fn set_wake(&mut self, wake: SinkWake) -> std::io::Result<()> {
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};
        if self.reader.is_some() {
            return Ok(());
        }
        let socket = self.socket.try_clone()?;
        // The clone shares the socket: from now on only the thread receives.
        socket.set_nonblocking(false)?;
        let latest = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (thread_latest, thread_stop) = (Arc::clone(&latest), Arc::clone(&stop));
        std::thread::Builder::new()
            .name("made-cwd-sink".to_owned())
            .spawn(move || {
                let mut bytes = [0; 4098];
                loop {
                    let received = socket.recv(&mut bytes);
                    if thread_stop.load(Ordering::Acquire) {
                        break;
                    }
                    match received {
                        Ok(n) if valid_datagram(&bytes[..n]) => {
                            *thread_latest
                                .lock()
                                .unwrap_or_else(|error| error.into_inner()) =
                                Some(bytes[..n].to_vec());
                            wake();
                        }
                        Ok(_) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(_) => break,
                    }
                }
            })?;
        self.reader = Some(CwdReader { latest, stop });
        Ok(())
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// Bounded work, returns latest report. The caller must validate the real
    /// directory on this authority before publishing it as shell cwd.
    ///
    /// A folder reported while a command runs is returned once it has stayed
    /// the shell's for [`CWD_SETTLE`]; see [`Self::settles_at`].
    pub fn poll(&self) -> std::io::Result<Option<Vec<u8>>> {
        let report = self.latest_report()?;
        let now = std::time::Instant::now();
        let mut moving = self
            .moving
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(report) = report {
            match report.strip_prefix(MOVING) {
                Some(path) => *moving = Some((path.to_vec(), now + CWD_SETTLE)),
                None => {
                    *moving = None;
                    return Ok(Some(report));
                }
            }
        }
        Ok(moving.take_if(|(_, due)| now >= *due).map(|(path, _)| path))
    }
    /// When a folder reported while a command runs counts: [`Self::poll`] then
    /// returns it, and nothing wakes the owner for it.
    pub fn settles_at(&self) -> Option<std::time::Instant> {
        self.moving
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .map(|(_, due)| *due)
    }
    fn latest_report(&self) -> std::io::Result<Option<Vec<u8>>> {
        if let Some(reader) = &self.reader {
            return Ok(reader
                .latest
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .take());
        }
        let mut latest = None;
        let mut bytes = [0; 4098];
        for _ in 0..32 {
            match self.socket.recv(&mut bytes) {
                Ok(n) if valid_datagram(&bytes[..n]) => latest = Some(bytes[..n].to_vec()),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        Ok(latest)
    }
}
#[cfg(unix)]
impl Drop for CwdReportSink {
    fn drop(&mut self) {
        if let Some(reader) = &self.reader {
            // Wake the thread out of its receive so it sees the stop: an
            // empty datagram while the endpoint still exists, and a shutdown.
            reader.stop.store(true, Ordering::Release);
            if let Ok(sender) = std::os::unix::net::UnixDatagram::unbound() {
                let _ = sender.set_nonblocking(true);
                let _ = sender.send_to(&[], &self.path);
            }
            let _ = self.socket.shutdown(std::net::Shutdown::Both);
        }
        let _ = fs::remove_file(&self.path);
        let _ = fs::remove_dir(&self.directory);
    }
}

/// Windows builds the headless companion, but cwd reports use a Unix datagram.
/// The type stays available so that crate does not grow a host `cfg`. `poll`
/// never returns a report, and no socket is bound.
#[cfg(not(unix))]
pub struct CwdReportSink {
    path: PathBuf,
}

#[cfg(not(unix))]
impl CwdReportSink {
    pub fn new(parent: &Path) -> std::io::Result<Self> {
        Ok(Self {
            path: parent.join("cwd-report-unsupported"),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn poll(&self) -> std::io::Result<Option<Vec<u8>>> {
        Ok(None)
    }

    pub fn settles_at(&self) -> Option<std::time::Instant> {
        None
    }

    /// No report ever arrives, so `wake` is never called.
    pub fn set_wake(&mut self, _wake: SinkWake) -> std::io::Result<()> {
        Ok(())
    }
}
fn write_bootstrap(path: &Path, contents: impl AsRef<[u8]>) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        file.write_all(contents.as_ref())?;
        // umask can only clear bits, but fchmod publishes the exact owner-only
        // mode even if a later caller inspects the inode before drop.
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        fs::write(path, contents)
    }
}

#[cfg(unix)]
pub(crate) fn publish_private_socket(fd: std::os::fd::RawFd, path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    // fchmod removes the umask-dependent group/other bits bind published. Some
    // Linux filesystems and macOS sockets do not reflect it immediately (macOS
    // returns EINVAL), so always confirm the inode mode and fall back to chmod.
    // SAFETY: fd is the socket just bound in a 0700 directory.
    let _ = unsafe { libc::fchmod(fd, 0o600) };
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_socket() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "private socket path is not a socket",
        ));
    }
    if meta.permissions().mode() & 0o777 != 0o600 {
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() || meta.permissions().mode() & 0o777 != 0o600 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "private socket is not owner-only",
            ));
        }
    }
    Ok(())
}

/// What a report of a folder changed while a command runs starts with.
#[cfg(unix)]
const MOVING: &[u8] = b"+";

#[cfg(unix)]
fn valid_datagram(bytes: &[u8]) -> bool {
    valid_report(bytes.strip_prefix(MOVING).unwrap_or(bytes))
}

fn valid_report(bytes: &[u8]) -> bool {
    bytes.first() == Some(&b'/')
        && bytes.len() <= 4096
        && !bytes.contains(&0)
        && (bytes == b"/"
            || !bytes[1..]
                .split(|b| *b == b'/')
                .any(|part| part.is_empty() || part == b"." || part == b".."))
}
/// Companion `cwd-report SOCKET PATH` entry mode. No terminal output or file
/// writes. Full/unavailable sink fails immediately; normal shell startup lives.
///
/// The signature is the same on every target. Unix sends one datagram. Windows
/// returns [`std::io::ErrorKind::Unsupported`] and does not send one.
pub fn emit_cwd_report(socket: &Path, bytes: &[u8]) -> std::io::Result<()> {
    emit_report(socket, bytes, false)
}

/// Companion `cd-report SOCKET PATH` entry mode: [`emit_cwd_report`] for a
/// folder changed while a command runs.
pub fn emit_cd_report(socket: &Path, bytes: &[u8]) -> std::io::Result<()> {
    emit_report(socket, bytes, true)
}

fn emit_report(socket: &Path, bytes: &[u8], moving: bool) -> std::io::Result<()> {
    if !valid_report(bytes) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    #[cfg(unix)]
    {
        let mark = if moving { MOVING } else { b"" };
        let bytes = &[mark, bytes].concat();
        let sender = std::os::unix::net::UnixDatagram::unbound()?;
        sender.set_nonblocking(true)?;
        sender.send_to(bytes, socket)?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (socket, moving);
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "cwd report datagrams are unsupported on this platform",
        ))
    }
}

// This is a fresh, noninteractive preflight process, never a command injected
// into the live PTY. No execution policy is changed or bypassed.
fn powershell_allows_bootstrap(request: &PtyRequest) -> bool {
    use std::{
        io::Read,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    let child = crate::hide_console_window(
        Command::new(&request.program)
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", "[Console]::Write([string]$ExecutionContext.SessionState.LanguageMode + ':' + [string](Get-ExecutionPolicy))"])
            .env_clear().envs(request.env.iter().cloned())
            .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()),
    )
    .spawn();
    let Ok(mut child) = child else {
        return false;
    };
    // Cold PowerShell start can exceed 2s on loaded CI runners. This is only
    // a capability probe; a timeout still falls back to normal startup.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return false;
                }
                let mut output = String::new();
                if let Some(stdout) = child.stdout.take() {
                    if stdout.take(256).read_to_string(&mut output).is_err() {
                        return false;
                    }
                }
                return matches!(
                    output.trim(),
                    "FullLanguage:Unrestricted"
                        | "FullLanguage:RemoteSigned"
                        | "FullLanguage:Bypass"
                );
            }
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

// LC_ALL=C makes substring indexing byte-oriented, percent-encoding UTF-8 bytes.
const BASH: &str = r#"
__made_cwd() {
    local LC_ALL=C p=$PWD out='' c n i v
    (( ${#p} <= 4096 )) || return 0
    for ((i=0; i<${#p}; i++)); do
        c=${p:i:1}
        case "$c" in [a-zA-Z0-9/._~-]) out+=$c;; *) printf -v v '%d' "'$c"; printf -v n '%%%02X' "$((v & 255))"; out+=$n;; esac
    done
    (( ${#out} <= 8000 )) || return 0
    printf '\033]7;%sfile://%s\007' "${1-}" "$out"
}
# Bash before 4 has no BASHPID and counts `<(...)` as no subshell: a child tells
# which process asks. Its path is absolute: one looked up in PATH could be a
# program of the folder just entered.
__made_main_shell() {
    (( BASH_SUBSHELL == 0 )) || return 1
    [[ ${BASHPID:-$(exec /bin/sh -c 'echo $PPID' 2>/dev/null)} == "$$" ]]
}
# A folder changed while a command runs, written past any redirection.
__made_cd() {
    __made_main_shell || return 0
    { __made_cwd +; } 2>/dev/null >/dev/tty || :
}
# Bash has no hook for a changed folder: the builtins are wrapped, unless the
# user has a command of that name. Without `cd` the others would say where the
# shell went and not that it came back.
for __made_name in cd pushd popd; do
    if [[ $(type -t "$__made_name") == builtin ]]; then
        eval "$__made_name() { builtin $__made_name \"\$@\" && __made_cd; }"
        export -nf "$__made_name"
    elif [[ $__made_name == cd ]]; then
        break
    fi
done
unset __made_name
if [[ $(declare -p PROMPT_COMMAND 2>/dev/null) == 'declare -a '* ]]; then
    # Bash 5.1 added PROMPT_COMMAND array execution. Older shells (including
    # macOS /bin/bash 3.2) execute only element zero, so flatten every hook
    # into a newline-separated command string before appending ours.
    if (( BASH_VERSINFO[0] > 5 || (BASH_VERSINFO[0] == 5 && BASH_VERSINFO[1] >= 1) )); then
        PROMPT_COMMAND+=(__made_cwd)
    else
        __made_ifs=$IFS
        IFS=$'\n'
        __made_prompt="${PROMPT_COMMAND[*]}"
        IFS=$__made_ifs
        unset __made_ifs
        unset PROMPT_COMMAND
        PROMPT_COMMAND="${__made_prompt:+$__made_prompt$'\n'}__made_cwd"
        unset __made_prompt
    fi
else
    PROMPT_COMMAND="${PROMPT_COMMAND:+$PROMPT_COMMAND$'\n'}__made_cwd"
fi
"#;
// Keeps the user-visible ZDOTDIR state separate from the private bootstrap
// directory. `MADE_ZDOTDIR_UNSET` records that the user left ZDOTDIR unset, so
// later startup files and the resulting shell can fall back to $HOME without
// turning "unset" into an empty assignment.
const ZSH_CAPTURE_ZDOTDIR: &str = r#"if [[ -n ${ZDOTDIR+x} ]]; then
    MADE_USER_ZDOTDIR=$ZDOTDIR
    unset MADE_ZDOTDIR_UNSET
else
    MADE_USER_ZDOTDIR=$HOME
    MADE_ZDOTDIR_UNSET=1
fi
"#;
const ZSH_RESTORE_ZDOTDIR: &str = r#"if [[ -n ${MADE_ZDOTDIR_UNSET+x} ]]; then
    unset ZDOTDIR
else
    ZDOTDIR=$MADE_USER_ZDOTDIR
fi
"#;
const ZSH_ZSHENV: &str = r#"if [[ -n ${MADE_ORIGINAL_ZDOTDIR+x} ]]; then
    ZDOTDIR=$MADE_ORIGINAL_ZDOTDIR
else
    unset ZDOTDIR
fi
__made_zdotdir=${ZDOTDIR:-$HOME}
if [[ -r $__made_zdotdir/.zshenv ]]; then
    source "$__made_zdotdir/.zshenv"
fi
if [[ -n ${ZDOTDIR+x} ]]; then
    MADE_USER_ZDOTDIR=$ZDOTDIR
    unset MADE_ZDOTDIR_UNSET
else
    MADE_USER_ZDOTDIR=$HOME
    MADE_ZDOTDIR_UNSET=1
fi
unset __made_zdotdir MADE_ORIGINAL_ZDOTDIR
ZDOTDIR=$MADE_BOOTSTRAP_ZDOTDIR
"#;

fn zsh_chain_script(name: &str) -> String {
    let mut script = String::new();
    script.push_str("if [[ -n ${MADE_ZDOTDIR_UNSET+x} ]]; then\n    unset ZDOTDIR\nelse\n    ZDOTDIR=$MADE_USER_ZDOTDIR\nfi\n");
    script.push_str("__made_zdotdir=${ZDOTDIR:-$HOME}\n");
    script.push_str(&format!(
        "if [[ -r $__made_zdotdir/{name} ]]; then\n    source \"$__made_zdotdir/{name}\"\nfi\nunset __made_zdotdir\n"
    ));
    script.push_str(ZSH_CAPTURE_ZDOTDIR);
    script.push_str("ZDOTDIR=$MADE_BOOTSTRAP_ZDOTDIR\n");
    match name {
        ".zshrc" => {
            script.push_str(ZSH);
            script.push_str("if [[ ! -o login ]]; then\n");
            script.push_str(ZSH_RESTORE_ZDOTDIR);
            script.push_str(
                "unset MADE_BOOTSTRAP_ZDOTDIR MADE_USER_ZDOTDIR MADE_ZDOTDIR_UNSET\nfi\n",
            );
        }
        ".zlogin" => {
            script.push_str(ZSH_RESTORE_ZDOTDIR);
            script.push_str("unset MADE_BOOTSTRAP_ZDOTDIR MADE_USER_ZDOTDIR MADE_ZDOTDIR_UNSET\n");
        }
        ".zlogout" => script.push_str(ZSH_RESTORE_ZDOTDIR),
        _ => {}
    }
    script
}

const ZSH: &str = r#"
__made_cwd() {
    local LC_ALL=C p=$PWD out='' c n v
    local -i i
    (( ${#p} <= 4096 )) || return 0
    for ((i=1; i<=${#p}; i++)); do
        c=$p[i]
        case "$c" in [a-zA-Z0-9/._~-]) out+=$c;; *) printf -v v '%d' "'$c"; printf -v n '%%%02X' "$((v & 255))"; out+=$n;; esac
    done
    (( ${#out} <= 8000 )) || return 0
    printf '\033]7;%sfile://%s\007' "${1-}" "$out"
}
# `zpty` forks a shell that counts as no subshell but has a pid of its own.
typeset -g __made_pid=$$
__made_main_shell() { (( ZSH_SUBSHELL == 0 && $$ == __made_pid )); }
# A folder changed while a command runs, written past any redirection.
__made_cd() {
    __made_main_shell || return 0
    { __made_cwd +; } 2>/dev/null >$TTY || :
}
precmd_functions+=(__made_cwd)
chpwd_functions+=(__made_cd)
"#;
const FISH: &str = r#"
function __made_cwd --on-event fish_prompt
    if test (string length -- "$PWD") -le 4096
        set -l encoded (string replace -a '%2F' '/' -- (string escape --style=url -- "$PWD"))
        if test (string length -- "$encoded") -le 8000
            printf '\e]7;%sfile://%s\a' "$argv[1]" "$encoded"
        end
    end
end
function __made_cd --on-variable PWD
    __made_cwd + 2>/dev/null >/dev/tty
end
"#;
const POWERSHELL: &str = r#"
$global:__MadeOriginalPrompt = $function:prompt
function global:prompt {
    $result = & $global:__MadeOriginalPrompt
    if ($PWD.Provider.Name -eq 'FileSystem' -and $PWD.Path.Length -le 4096) {
        $uri = [System.Uri]::new($PWD.Path).AbsoluteUri
        if ($uri.Length -le 8000) { [Console]::Write(([char]27 + ']7;' + $uri + [char]7)) }
    }
    $result
}
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn cmd_prompt_prefixes_the_default_when_unset_or_empty() {
        let expected = OsString::from(r"$E]7;file://localhost/$P$E\$P$G");
        assert_eq!(cmd_prompt(None), expected);
        assert_eq!(cmd_prompt(Some(OsStr::new(""))), expected);
    }

    #[test]
    fn cmd_prompt_preserves_the_user_prompt() {
        assert_eq!(
            cmd_prompt(Some(OsStr::new("$T $P$_$G "))),
            OsString::from(r"$E]7;file://localhost/$P$E\$T $P$_$G ")
        );
    }

    #[test]
    fn cmd_prompt_is_not_stacked_for_nested_launches() {
        let once = cmd_prompt(Some(OsStr::new("$P$G")));
        assert_eq!(cmd_prompt(Some(&once)), once);
    }

    #[test]
    fn cmd_prompt_uri_accepts_raw_drive_paths() {
        for (uri, expected) in [
            (r"file://localhost/C:\Users\wylle", "/C:/Users/wylle"),
            (
                r"file://LOCALHOST/c:\Program Files\Made",
                "/c:/Program Files/Made",
            ),
            (
                r"file://localhost/C:\Users\wylle\Configurações Locais",
                "/C:/Users/wylle/Configurações Locais",
            ),
            (r"file://localhost/D:\", "/D:/"),
        ] {
            assert_eq!(
                windows_prompt_uri_path(uri).as_deref(),
                Some(expected),
                "{uri}"
            );
        }
    }

    #[test]
    fn cmd_prompt_uri_rejects_other_forms() {
        for uri in [
            r"file:///C:\Users\wylle",
            r"file://remote/C:\Users",
            r"file://localhost/\\server\share",
            r"file://localhost//server/share",
            r"file://localhost/C:relative",
            r"file://localhost/C:/Users/mixed\slashes",
            "file://localhost/C:\\bad\x07name",
            "file://localhost/C:\\bad\nname",
            r"file://localhost/Users\wylle",
            "file:///C:/Users/wylle",
        ] {
            assert_eq!(windows_prompt_uri_path(uri), None, "{uri}");
        }
    }
}
