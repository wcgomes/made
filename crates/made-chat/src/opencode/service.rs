//! Finding the shared service of the user, and starting it when none runs.
//!
//! This is what OpenCode's own interface does, with two differences. It never
//! ends a service: one of another version is used when it is new enough, and
//! reported as too old when it is not. And it sends the password only to a
//! loopback address from a file that only the user can read.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use made_platform::{HostPlatform, Platform as _};
use serde_json::{json, Value};

use super::http::{Client, Endpoint, HttpError, Sockets};
use crate::{ChatError, Open, Reason};

/// The version the connection was tested with first.
const NEEDED: &str = "2.6.7";
const MAX_FILE: usize = 64 * 1024;
/// How long the interface waits for a service that starts.
const START: Duration = Duration::from_secs(120);
/// How long it waits before it starts one where an unusable one is recorded.
const RECORDED: Duration = Duration::from_secs(5);
const LOOK: Duration = Duration::from_millis(50);
/// A service that works answers this at once.
const ANSWER: Duration = Duration::from_secs(2);
const PROBE: Duration = Duration::from_secs(10);

pub(super) struct Service {
    pub(super) client: Client,
    pub(super) version: String,
}

/// Where and how to look, from what the tab was opened with.
pub(super) struct Finder {
    program: PathBuf,
    environment: Vec<(OsString, OsString)>,
    folder: PathBuf,
    state: Option<PathBuf>,
    config: Option<PathBuf>,
    usage_plugin: Option<PathBuf>,
}

enum Found {
    Ready(Service),
    /// Recorded, and it does not answer yet or any more.
    Silent,
    None,
}

impl Finder {
    pub(super) fn new(open: &Open) -> Self {
        let home = HostPlatform::new().home_dir().ok();
        let folder = |variable: &str, below: &[&str]| {
            let named = open
                .environment
                .iter()
                .rev()
                .find(|(name, _)| name == variable)
                .map(|(_, value)| value.clone())
                .or_else(|| std::env::var_os(variable))
                .filter(|value| !value.is_empty());
            let base = match named {
                Some(folder) => PathBuf::from(folder),
                None => below
                    .iter()
                    .fold(home.clone()?, |path, name| path.join(name)),
            };
            Some(base.join("opencode").join("service.json"))
        };
        Self {
            program: open.program.clone(),
            environment: open.environment.clone(),
            folder: open.folder.clone(),
            state: folder("XDG_STATE_HOME", &[".local", "state"]),
            config: folder("XDG_CONFIG_HOME", &[".config"]),
            usage_plugin: None,
        }
    }

    /// The service that runs now; nothing is started.
    pub(super) fn running(&self, sockets: &Sockets) -> Result<Option<Service>, ChatError> {
        match self.look(sockets)? {
            Found::Ready(service) => Ok(Some(service)),
            Found::Silent | Found::None => Ok(None),
        }
    }

    pub(super) fn with_usage_plugin(mut self, path: Option<PathBuf>) -> Self {
        self.usage_plugin =
            path.filter(|path| path.is_absolute() && path.join("index.ts").is_file());
        self
    }

    /// The running service, or a new one. Ends early when the connection does.
    pub(super) fn find_or_start(&self, sockets: &Sockets) -> Result<Service, ChatError> {
        let began = Instant::now();
        let mut started: Option<Started> = None;
        while began.elapsed() < START && !sockets.is_closed() {
            let found = self.look(sockets)?;
            let wait = match &found {
                Found::Ready(_) => Duration::ZERO,
                Found::Silent => RECORDED,
                Found::None => Duration::ZERO,
            };
            if let Found::Ready(service) = found {
                return Ok(service);
            }
            match &mut started {
                Some(child) => child.check()?,
                None if began.elapsed() >= wait => started = Some(self.start()?),
                None => {}
            }
            std::thread::sleep(LOOK);
        }
        Err(Reason::NotStarted.into())
    }

    fn look(&self, sockets: &Sockets) -> Result<Found, ChatError> {
        let Some(recorded) = self.state.as_deref().map(read).transpose()?.flatten() else {
            return Ok(Found::None);
        };
        let (Some(url), Some(pid)) = (recorded["url"].as_str(), recorded["pid"].as_u64()) else {
            return Ok(Found::Silent);
        };
        // The address of a service that ended may be another program's by now,
        // which is not to get the password.
        let is_running = |pid: u32| made_platform::process_parent(pid).is_some();
        if !u32::try_from(pid).is_ok_and(is_running) {
            return Ok(Found::Silent);
        }
        let password = recorded["password"].as_str().unwrap_or_default();
        let endpoint = Endpoint::new(url, password).ok_or_else(|| {
            let detail = "OpenCode's service is not at an address of this computer.";
            ChatError::with_detail(Reason::NotStarted, detail)
        })?;
        let client = Client {
            endpoint,
            sockets: sockets.clone(),
        };
        let info = match client.request_within(ANSWER, "GET", "/api/info", None) {
            Ok(info) => info,
            // An earlier service without this address.
            Err(HttpError::Status { status: 404, .. }) => {
                return Err(too_old(recorded["version"].as_str().unwrap_or("1")));
            }
            Err(HttpError::Status { status: 500, .. }) => {
                let detail = "OpenCode's service failed to start.";
                return Err(ChatError::with_detail(Reason::NotStarted, detail));
            }
            Err(_) => return Ok(Found::Silent),
        };
        // Another program at the address of a service that ended.
        if info["pid"].as_u64() != Some(pid) {
            return Ok(Found::Silent);
        }
        let version = info["version"].as_str().unwrap_or_default().to_owned();
        if !is_enough(&version) {
            return Err(too_old(&version));
        }
        Ok(Found::Ready(Service { client, version }))
    }

    fn start(&self) -> Result<Started, ChatError> {
        let settings = self.config.as_deref().map(read).transpose()?.flatten();
        if settings.is_some_and(|settings| settings["disabled"] == true) {
            let detail = "The shared service is turned off in OpenCode's settings.";
            return Err(ChatError::with_detail(Reason::NotStarted, detail));
        }
        // An older program has no such service, or another one.
        let installed = self.installed()?;
        if !is_enough(&installed) {
            return Err(too_old(&installed));
        }
        let mut command = self.command(&["serve", "--service"]);
        if let Some(plugin) = &self.usage_plugin {
            let name = "OPENCODE_CONFIG_CONTENT";
            let configured = self
                .environment
                .iter()
                .rev()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
                .or_else(|| std::env::var_os(name));
            if let Some(config) = usage_config(configured.as_deref(), plugin) {
                command.env(name, config);
            }
        }
        // Off unless asked for: the tool with which OpenCode keeps a task list.
        let is_flags = |(key, _): &(OsString, OsString)| key == FLAGS;
        if !self.environment.iter().any(is_flags) && std::env::var_os(FLAGS).is_none() {
            command.env(FLAGS, "todo");
        }
        command.stdout(Stdio::null());
        let child = command.spawn().map_err(|_| Reason::NotStarted)?;
        Ok(Started(Some(child)))
    }

    fn installed(&self) -> Result<String, ChatError> {
        let mut command = self.command(&["--version"]);
        let mut child = command
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| Reason::NotStarted)?;
        let (done, output) = mpsc::channel();
        let stdout = child.stdout.take();
        std::thread::spawn(move || {
            use std::io::Read as _;
            let mut text = String::new();
            if let Some(stdout) = stdout {
                let _ = stdout.take(4096).read_to_string(&mut text);
            }
            let _ = done.send(text);
        });
        let text = output.recv_timeout(PROBE);
        made_platform::kill_child_and_group(&mut child);
        let text = text.map_err(|_| Reason::NotStarted)?;
        // `opencode v2.6.7`; earlier ones print the number alone.
        let version = text.split_whitespace().last().unwrap_or_default();
        Ok(version.trim_start_matches('v').to_owned())
    }

    /// The program apart from Made's group and window, so that the service
    /// outlives Made, as it does the interface that started it.
    fn command(&self, arguments: &[&str]) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(arguments)
            .current_dir(&self.folder)
            .envs(self.environment.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null())
            .stderr(Stdio::null());
        // What an AppImage sets for itself only.
        for variable in ["APPIMAGE", "APPDIR", "ARGV0", "OWD"] {
            command.env_remove(variable);
        }
        made_platform::own_process_group(&mut command);
        made_platform::hide_console_window(&mut command);
        command
    }
}

/// The experiments of OpenCode that are on.
const FLAGS: &str = "OPENCODE_FLAGS";

/// Appends the bundled plugin to an inline config without changing other
/// settings. An unreadable override stays authoritative.
fn usage_config(configured: Option<&std::ffi::OsStr>, plugin: &Path) -> Option<String> {
    let plugin = plugin.to_str()?;
    let mut config = match configured {
        Some(config) if !config.is_empty() => serde_json::from_str(config.to_str()?).ok()?,
        _ => json!({}),
    };
    let fields = config.as_object_mut()?;
    let key = if fields.contains_key("plugin") && !fields.contains_key("plugins") {
        "plugin"
    } else {
        "plugins"
    };
    let plugins = fields
        .entry(key)
        .or_insert_with(|| json!([]))
        .as_array_mut()?;
    if !plugins.iter().any(|entry| {
        entry == plugin
            || entry
                .as_array()
                .and_then(|entry| entry.first())
                .is_some_and(|entry| entry == plugin)
    }) {
        plugins.push(json!(plugin));
    }
    Some(config.to_string())
}

/// A service that was started here and may not answer yet.
struct Started(Option<Child>);

impl Started {
    /// Fails when it ended with an error. One that found another service
    /// ends without one.
    fn check(&mut self) -> Result<(), ChatError> {
        let Some(child) = &mut self.0 else {
            return Ok(());
        };
        match child.try_wait() {
            Ok(None) => Ok(()),
            Ok(Some(status)) if status.success() => {
                self.0 = None;
                Ok(())
            }
            Ok(Some(status)) => {
                self.0 = None;
                let detail = format!("OpenCode's service ended with {status}.");
                Err(ChatError::with_detail(Reason::NotStarted, detail))
            }
            Err(_) => Err(Reason::NotStarted.into()),
        }
    }
}

impl Drop for Started {
    /// The service is the user's and goes on. Something has to take its exit
    /// status while Made runs.
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            std::thread::spawn(move || child.wait());
        }
    }
}

fn read(path: &Path) -> Result<Option<Value>, ChatError> {
    let bytes = made_platform::read_user_secret(path, MAX_FILE).map_err(|_| {
        let detail = "OpenCode's service file cannot be read, or other users can read it.";
        ChatError::with_detail(Reason::NotStarted, detail)
    })?;
    // One that is being written is looked at again.
    Ok(bytes.map(|bytes| serde_json::from_slice(&bytes).unwrap_or(Value::Null)))
}

fn too_old(installed: &str) -> ChatError {
    Reason::TooOld {
        needed: NEEDED,
        installed: installed.into(),
    }
    .into()
}

fn is_enough(version: &str) -> bool {
    fn numbers(version: &str) -> Option<[u64; 3]> {
        let mut parts = version.split(['-', '+']).next()?.split('.');
        let mut next = || parts.next()?.parse().ok();
        Some([next()?, next()?, next()?])
    }
    // A trial version comes before the one it is named after.
    let early = version == format!("{NEEDED}-") || version.starts_with(&format!("{NEEDED}-"));
    numbers(version) >= numbers(NEEDED) && !early
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_plugin_preserves_custom_inline_configuration() {
        use std::ffi::OsStr;

        let package = Path::new("/app/plugins/opencode-made");
        let config =
            OsStr::new(r#"{"plugins":[["user-plugin",{"enabled":true}]],"model":"go/model"}"#);
        let get = |configured| {
            let composed = usage_config(Some(configured), package).unwrap();
            serde_json::from_str::<Value>(&composed).unwrap()
        };
        let composed = get(config);
        assert_eq!(
            composed["plugins"][0],
            json!(["user-plugin", {"enabled":true}])
        );
        assert_eq!(composed["plugins"][1], "/app/plugins/opencode-made");
        assert_eq!(composed["model"], "go/model");
        assert_eq!(get(OsStr::new(&composed.to_string())), composed);
        assert!(usage_config(Some(OsStr::new("bad config")), package).is_none());
    }

    #[test]
    fn versions_from_the_tested_one_on_are_enough() {
        for version in [
            "2.6.7",
            "2.6.8",
            "2.10.0",
            "3.0.0",
            "2.6.8-beta.1",
            "2.6.7+1",
        ] {
            assert!(is_enough(version), "{version}");
        }
        for version in [
            "2.6.6",
            "1.18.20",
            "2.6",
            "",
            "dev",
            "2.6.7-beta.1",
            "0.0.0-dev",
        ] {
            assert!(!is_enough(version), "{version}");
        }
    }
}
