//! Install the shipped `grok-made` package after PATH detection reports grok.
//!
//! The lookup itself stays metadata-only. This worker compares `plugin.json`
//! versions by their dotted numeric core (a prerelease or build suffix is
//! ignored) and, when the installed copy is missing or older, or lacks the
//! shipped browser skill, runs `grok plugin install <absolute shipped path>
//! --trust`. Grok refuses a path that it installed before and keeps one copy
//! per path, so Made's own older copies are uninstalled first. It never edits
//! `config.toml` and never runs from an explicit catalog.

use std::cmp::Ordering;
use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use crate::integrations::{lacks_browser_skill, GROK};
use made_bridge::config::CONFIG_CONTENT_ENV;
use made_platform::{find_executable_on_path, host_platform, Platform};

/// Outcome of the one-shot ensure worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnsureOutcome {
    /// The install command succeeded.
    Installed,
    /// The installed version is equal or newer, so the command was skipped.
    Skipped,
    /// The version check or the install command failed.
    Unavailable,
}

/// Start the ensure worker once per process.
///
/// `None` means this process already started it. A disconnected receiver means
/// the thread could not be spawned.
pub(crate) fn spawn_ensure() -> Option<Receiver<EnsureOutcome>> {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, AtomicOrdering::AcqRel) {
        return None;
    }
    let (sender, receiver) = mpsc::channel();
    let wake = crate::wake::ambient();
    match thread::Builder::new()
        .name("made-grok-plugin".to_owned())
        .spawn(move || {
            let _ = sender.send(ensure_shipped_grok_plugin());
            wake.wake();
        }) {
        Ok(_) => Some(receiver),
        Err(error) => {
            eprintln!("made: grok plugin install thread could not start ({error})");
            Some(receiver)
        }
    }
}

fn ensure_shipped_grok_plugin() -> EnsureOutcome {
    let Some(grok) = detected_grok() else {
        return EnsureOutcome::Unavailable;
    };
    let Some((package, shipped)) = shipped_grok_plugin() else {
        return EnsureOutcome::Unavailable;
    };
    let Some(home) = grok_home_dir() else {
        return EnsureOutcome::Unavailable;
    };
    let copies = installed_copies(&home);
    if is_current(&copies, &package, &shipped) {
        return EnsureOutcome::Skipped;
    }
    // Each run removes one copy.
    for _ in &copies {
        if !run_plugin_command(
            &grok,
            &["uninstall", "grok-made", "--confirm"].map(OsStr::new),
        ) {
            break;
        }
    }
    if install_shipped_plugin(&grok, &package) {
        EnsureOutcome::Installed
    } else {
        EnsureOutcome::Unavailable
    }
}

fn detected_grok() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    find_executable_on_path(OsStr::new(GROK.descriptor().program), &path)
}

fn shipped_grok_plugin() -> Option<(PathBuf, Vec<u64>)> {
    // The staged copy beside the install root; a missing one is an install
    // failure, and the repository's source-only package is never a fallback.
    let paths = host_platform().app_paths().ok()?;
    let directory = std::fs::canonicalize(paths.plugin_package_dir("grok-made")?).ok()?;
    if !directory.is_dir() {
        return None;
    }
    let version = manifest_version(&directory.join("plugin.json"))?;
    Some((directory, version))
}

/// The Grok home: a non-empty `GROK_HOME`, otherwise the platform home
/// joined with `.grok`, the same rule the grok-made hook writes by.
pub(crate) fn grok_home_dir() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("GROK_HOME").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(value));
    }
    Some(std::env::home_dir()?.join(".grok"))
}

/// Every installed copy of Made's plugin, with its version.
fn installed_copies(home: &Path) -> Vec<(PathBuf, Vec<u64>)> {
    std::fs::read_dir(home.join("installed-plugins"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| {
            let version = manifest_version(&entry.path().join("plugin.json"))?;
            Some((entry.path(), version))
        })
        .collect()
}

/// Whether the installed copies need nothing: one is newer than the shipped
/// one, or all are as good as it.
fn is_current(copies: &[(PathBuf, Vec<u64>)], package: &Path, shipped: &[u64]) -> bool {
    let compared = |version: &Vec<u64>| cmp_dotted(version, shipped);
    copies
        .iter()
        .any(|(_, version)| compared(version) == Ordering::Greater)
        || !copies.is_empty()
            && copies.iter().all(|(copy, version)| {
                compared(version) == Ordering::Equal && !lacks_browser_skill(package, copy)
            })
}

fn manifest_version(path: &Path) -> Option<Vec<u64>> {
    let text = read_limited(path)?;
    if json_string(&text, "name").as_deref() != Some("grok-made") {
        return None;
    }
    parse_dotted_version(&json_string(&text, "version")?)
}

fn read_limited(path: &Path) -> Option<String> {
    let file = File::open(path).ok()?;
    let mut text = String::new();
    file.take(65_536).read_to_string(&mut text).ok()?;
    Some(text)
}

fn install_shipped_plugin(grok: &Path, package: &Path) -> bool {
    let arguments = [
        OsStr::new("install"),
        package.as_os_str(),
        OsStr::new("--trust"),
    ];
    run_plugin_command(grok, &arguments)
}

fn run_plugin_command(grok: &Path, arguments: &[&OsStr]) -> bool {
    let mut command = Command::new(grok);
    command
        .arg("plugin")
        .args(arguments)
        .env_remove(CONFIG_CONTENT_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    made_platform::hide_console_window(&mut command);
    command.status().is_ok_and(|status| status.success())
}

fn parse_dotted_version(text: &str) -> Option<Vec<u64>> {
    // A pre-release or build suffix (the `0.0.0-dev` development placeholder)
    // does not change the numeric core that orders versions.
    let text = text.trim().split(['-', '+']).next()?;
    if text.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for part in text.split('.') {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        parts.push(part.parse().ok()?);
    }
    Some(parts)
}

fn cmp_dotted(left: &[u64], right: &[u64]) -> Ordering {
    let len = left.len().max(right.len());
    for index in 0..len {
        let ordering = left
            .get(index)
            .copied()
            .unwrap_or(0)
            .cmp(&right.get(index).copied().unwrap_or(0));
        if ordering != Ordering::Equal {
            return ordering;
        }
    }
    Ordering::Equal
}

fn json_string(object: &str, key: &str) -> Option<String> {
    let pattern = format!("\"{key}\"");
    let rest = object.split(&pattern).nth(1)?.trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => return Some(out),
            '\\' => out.push(chars.next().unwrap_or('\\')),
            other => out.push(other),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotted_versions_compare_numerically() {
        let older = parse_dotted_version("0.2.0").unwrap();
        let shipped = parse_dotted_version("0.10.0").unwrap();
        let equal_short = parse_dotted_version("0.10").unwrap();
        let newer = parse_dotted_version("0.10.1").unwrap();
        assert_eq!(cmp_dotted(&older, &shipped), Ordering::Less);
        assert_eq!(cmp_dotted(&equal_short, &shipped), Ordering::Equal);
        assert_eq!(cmp_dotted(&newer, &shipped), Ordering::Greater);
        // The development placeholder and other suffixes order by their core.
        assert_eq!(parse_dotted_version("0.0.0-dev").unwrap(), vec![0, 0, 0]);
        assert_eq!(
            parse_dotted_version("0.10.0-beta+7").unwrap(),
            vec![0, 10, 0]
        );
        assert!(parse_dotted_version("-dev").is_none());
        assert!(parse_dotted_version("beta").is_none());
        assert!(parse_dotted_version("").is_none());
    }

    #[test]
    fn manifest_version_requires_the_grok_made_name() {
        let root = tempfile::tempdir().unwrap();
        let manifest = root.path().join("plugin.json");
        std::fs::write(
            &manifest,
            "{\n  \"name\": \"grok-made\",\n  \"version\": \"0.10.0\"\n}\n",
        )
        .unwrap();
        assert_eq!(manifest_version(&manifest).unwrap(), vec![0, 10, 0]);
        std::fs::write(
            &manifest,
            "{\n  \"name\": \"other\",\n  \"version\": \"9.0.0\"\n}\n",
        )
        .unwrap();
        assert!(manifest_version(&manifest).is_none());
    }

    #[test]
    fn only_copies_as_good_as_the_shipped_one_are_current() {
        let root = tempfile::tempdir().unwrap();
        let copy = |name: &str, skill: bool| {
            let copy = root.path().join(name);
            let folder = copy.join(if skill {
                "skills/made-browser"
            } else {
                "hooks"
            });
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("SKILL.md"), "").unwrap();
            copy
        };
        let (with, without) = (copy("with", true), copy("without", false));
        let shipped = vec![0, 10, 0];
        let current = |copies: &[(&PathBuf, [u64; 3])], package: &Path| {
            let copies: Vec<_> = copies
                .iter()
                .map(|(copy, version)| ((*copy).clone(), version.to_vec()))
                .collect();
            is_current(&copies, package, &shipped)
        };
        assert!(!current(&[], &with));
        assert!(current(&[(&with, [0, 10, 0])], &with));
        assert!(!current(&[(&without, [0, 10, 0])], &with));
        // A package without the skill asks for none.
        assert!(current(&[(&without, [0, 10, 0])], &without));
        assert!(!current(&[(&with, [0, 9, 0])], &with));
        // An older copy beside the current one would still run.
        assert!(!current(
            &[(&with, [0, 10, 0]), (&without, [0, 9, 0])],
            &with
        ));
        assert!(current(&[(&without, [0, 11, 0])], &with));
    }

    /// `grok` takes the whole package, so its `skills/` folder needs nothing
    /// more from Made.
    #[cfg(unix)]
    #[test]
    fn the_install_hands_over_the_whole_package() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let (program, package) = (root.path().join("grok"), root.path().join("package"));
        std::fs::write(&program, "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$0.args\"\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(install_shipped_plugin(&program, &package));
        assert_eq!(
            std::fs::read_to_string(program.with_extension("args")).unwrap(),
            format!("plugin\ninstall\n{}\n--trust\n", package.display())
        );
    }

    const CHILD: &str = "MADE_TEST_GROK_HOME_CHILD";
    const EXPECT: &str = "MADE_TEST_GROK_HOME_EXPECT";

    /// Rerun `name` in a child with `HOME` removed and `GROK_HOME` as given,
    /// so this process's environment is never mutated.
    fn run_child(name: &str, grok_home: Option<&str>, expect: Option<&str>) {
        use crate::isolated_home::bounded_child::BoundedOutput as _;

        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", name, "--nocapture"])
            .env(CHILD, "1")
            .env_remove("HOME")
            .env_remove("GROK_HOME")
            .env_remove(EXPECT);
        if let Some(value) = grok_home {
            command.env("GROK_HOME", value);
        }
        if let Some(value) = expect {
            command.env(EXPECT, value);
        }
        let output = command.bounded_output(None);
        assert!(
            output.status.success(),
            "child failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }

    /// In the child: the resolution equals `EXPECT`, or else the platform
    /// home joined with `.grok`, the directory the hook's
    /// `log_path(None, std::env::home_dir())` writes into.
    fn assert_child_resolution() {
        let expected = match std::env::var_os(EXPECT) {
            Some(value) => Some(PathBuf::from(value)),
            None => std::env::home_dir().map(|home| home.join(".grok")),
        };
        assert!(std::env::var_os("HOME").is_none());
        assert_eq!(grok_home_dir(), expected);
        if std::env::home_dir().is_some() {
            assert!(grok_home_dir().is_some());
        }
    }

    #[test]
    fn grok_home_without_home_uses_the_platform_home() {
        if std::env::var_os(CHILD).is_some() {
            return assert_child_resolution();
        }
        run_child(
            "integrations::grok::plugin::tests::grok_home_without_home_uses_the_platform_home",
            None,
            None,
        );
    }

    #[test]
    fn grok_home_empty_value_falls_through_to_the_platform_home() {
        if std::env::var_os(CHILD).is_some() {
            return assert_child_resolution();
        }
        run_child(
            "integrations::grok::plugin::tests::grok_home_empty_value_falls_through_to_the_platform_home",
            Some(""),
            None,
        );
    }

    #[test]
    fn grok_home_non_empty_value_wins() {
        if std::env::var_os(CHILD).is_some() {
            return assert_child_resolution();
        }
        let root = tempfile::tempdir().unwrap();
        let custom = root.path().join("custom-grok");
        let custom = custom.to_str().unwrap();
        run_child(
            "integrations::grok::plugin::tests::grok_home_non_empty_value_wins",
            Some(custom),
            Some(custom),
        );
    }
}
