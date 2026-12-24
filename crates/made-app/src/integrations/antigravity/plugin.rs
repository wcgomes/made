//! Install the shipped `antigravity-made` package after PATH detection finds
//! `agy`. Uses the persistent install model (`agy plugin install <path>`),
//! never edits `settings.json`, never redirects configuration directories, and
//! never uninstalls.

use std::cmp::Ordering;
use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use crate::integrations::{lacks_browser_skill, ANTIGRAVITY};
use made_bridge::config::CONFIG_CONTENT_ENV;
use made_platform::{find_executable_on_path, host_platform, Platform};

/// Expected manifest `name` field.
const PLUGIN_NAME: &str = "antigravity-made";
/// Bounded timeout for the one-shot `agy plugin install` call.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(30);

/// Outcome of the one-shot ensure worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnsureOutcome {
    /// The install command succeeded.
    Installed,
    /// The installed version is equal or newer, so installation was skipped.
    Skipped,
    /// The shipped package, version check, or install command failed.
    Unavailable,
}

/// Installed plugin directory for `home`.
///
/// Built inside the function body rather than a declaration constant so the
/// integration neutrality guard stays intact.
pub(crate) fn installed_plugin_dir(home: &Path) -> PathBuf {
    let mut path = home.to_path_buf();
    path.push(".gemini");
    path.push("config");
    path.push("plugins");
    path.push(PLUGIN_NAME);
    path
}

/// Start the ensure worker once per process.
pub(crate) fn spawn_ensure() -> Option<Receiver<EnsureOutcome>> {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, AtomicOrdering::AcqRel) {
        return None;
    }
    let (sender, receiver) = mpsc::channel();
    let wake = crate::wake::ambient();
    match thread::Builder::new()
        .name("made-antigravity-plugin".to_owned())
        .spawn(move || {
            let _ = sender.send(ensure_shipped_plugin());
            wake.wake();
        }) {
        Ok(_) => Some(receiver),
        Err(error) => {
            eprintln!("made: antigravity plugin install thread could not start ({error})");
            Some(receiver)
        }
    }
}

fn ensure_shipped_plugin() -> EnsureOutcome {
    let Some(program) = detected_program() else {
        return EnsureOutcome::Unavailable;
    };
    let Some((package, shipped)) = shipped_plugin() else {
        return EnsureOutcome::Unavailable;
    };
    let Some(home) = host_platform().home_dir().ok() else {
        return EnsureOutcome::Unavailable;
    };
    if let Some(installed) = installed_version(&home) {
        let current = match cmp_dotted(&installed, &shipped) {
            Ordering::Less => false,
            Ordering::Equal => !lacks_browser_skill(&package, &installed_plugin_dir(&home)),
            Ordering::Greater => true,
        };
        if current {
            return EnsureOutcome::Skipped;
        }
    }
    if install_shipped_plugin(&program, &package) {
        EnsureOutcome::Installed
    } else {
        EnsureOutcome::Unavailable
    }
}

fn detected_program() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    find_executable_on_path(OsStr::new(ANTIGRAVITY.descriptor().program), &path)
}

fn shipped_plugin() -> Option<(PathBuf, Vec<u64>)> {
    let paths = host_platform().app_paths().ok()?;
    let directory = std::fs::canonicalize(paths.plugin_package_dir(PLUGIN_NAME)?).ok()?;
    if !directory.is_dir() {
        return None;
    }
    let version = manifest_version(&directory.join("plugin.json"))?;
    Some((directory, version))
}

fn installed_version(home: &Path) -> Option<Vec<u64>> {
    manifest_version(&installed_plugin_dir(home).join("plugin.json"))
}

/// Read the dotted numeric version core of a `plugin.json` manifest whose
/// `name` matches [`PLUGIN_NAME`].
pub(crate) fn manifest_version(path: &Path) -> Option<Vec<u64>> {
    let mut file = File::open(path).ok()?;
    let mut raw = String::new();
    file.by_ref()
        .take(64 * 1024)
        .read_to_string(&mut raw)
        .ok()?;
    let parsed: serde_json::Value = serde_json::from_str(&raw).ok()?;
    if parsed.get("name")?.as_str()? != PLUGIN_NAME {
        return None;
    }
    parse_dotted(parsed.get("version")?.as_str()?)
}

/// Parse the dotted numeric core of a semver string, ignoring prerelease/build.
pub(crate) fn parse_dotted(version: &str) -> Option<Vec<u64>> {
    let core = version.split(['-', '+']).next()?;
    if core.is_empty() {
        return None;
    }
    core.split('.')
        .map(|part| part.parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()
}

/// Compare dotted numeric cores, treating absent trailing components as zero.
pub(crate) fn cmp_dotted(left: &[u64], right: &[u64]) -> Ordering {
    let len = left.len().max(right.len());
    for idx in 0..len {
        let a = left.get(idx).copied().unwrap_or(0);
        let b = right.get(idx).copied().unwrap_or(0);
        match a.cmp(&b) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    Ordering::Equal
}

fn install_shipped_plugin(program: &Path, package: &Path) -> bool {
    let mut cmd = Command::new(program);
    cmd.args(["plugin", "install"])
        .arg(package)
        .env_remove(CONFIG_CONTENT_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    made_platform::hide_console_window(&mut cmd);
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) if start.elapsed() < INSTALL_TIMEOUT => {
                thread::sleep(Duration::from_millis(50));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotted_version_compare_ignores_prerelease_and_build() {
        let a = parse_dotted("0.4.10-beta.1").unwrap();
        let b = parse_dotted("0.4.10+build.5").unwrap();
        let c = parse_dotted("0.5.0").unwrap();
        assert_eq!(cmp_dotted(&a, &b), Ordering::Equal);
        assert_eq!(cmp_dotted(&b, &c), Ordering::Less);
        assert_eq!(cmp_dotted(&c, &a), Ordering::Greater);
    }

    #[test]
    fn manifest_version_requires_matching_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plugin.json");
        std::fs::write(&path, r#"{"name":"other","version":"1.0.0"}"#).unwrap();
        assert!(manifest_version(&path).is_none());
        std::fs::write(
            &path,
            r#"{"name":"antigravity-made","version":"1.2.3-rc.1"}"#,
        )
        .unwrap();
        assert_eq!(manifest_version(&path), Some(vec![1, 2, 3]));
    }
}
