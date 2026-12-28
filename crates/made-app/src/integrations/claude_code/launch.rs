//! Claude Code launch environment: the session-only plugin list and the
//! per-tab hook spool binding.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use made_platform::{AppPaths, PlatformFamily};

use crate::integrations::CLAUDE_CODE;
use crate::tui::TerminalTarget;

pub use made_remote::claude::{
    compose_plugin_dirs as compose_claude_plugin_dirs, CLAUDE_CODE_PLUGIN_DIRS_ENV,
    CLAUDE_SPOOL_ENV,
};

/// The Claude Code environment a tab's terminal child receives.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClaudeLaunchEnv {
    /// Variables to set on the PTY child. Empty when the target gets none.
    pub env: Vec<(OsString, OsString)>,
    /// A target that loads the plugin could not: the shipped plugin is missing
    /// or unreadable, or the tab has no spool. Session-status hooks are then
    /// unavailable for that tab.
    pub hooks_unavailable: bool,
}

/// The `CLAUDE_CODE_PLUGIN_DIRS` entry and per-tab spool path for `target`.
///
/// `existing` is the inherited `CLAUDE_CODE_PLUGIN_DIRS` value; its entries
/// keep their order and Made's `shipped` entry is appended once. Targets
/// that do not load the plugin get an empty result. With no `shipped`
/// directory, or one whose path cannot be written into the list safely, no
/// entry or spool binding is added and hooks are reported unavailable.
/// Without a `spool` the entry is still added, but no spool binding is set
/// and hooks are reported unavailable.
pub fn claude_launch_env(
    target: TerminalTarget,
    shipped: Option<&Path>,
    existing: Option<&OsStr>,
    spool: Option<&Path>,
) -> ClaudeLaunchEnv {
    if !CLAUDE_CODE.env_policy().covers(CLAUDE_CODE, target) {
        return ClaudeLaunchEnv::default();
    }
    let Some(shipped) = shipped else {
        return ClaudeLaunchEnv {
            env: Vec::new(),
            hooks_unavailable: true,
        };
    };
    let separator = claude_plugin_dirs_separator(PlatformFamily::current());
    let composed = compose_claude_plugin_dirs(existing, shipped, separator);
    // An unsafe shipped path composes to nothing. An empty plugin list is
    // never set: it would only hide the user's own.
    if composed.is_empty() {
        return ClaudeLaunchEnv {
            env: Vec::new(),
            hooks_unavailable: true,
        };
    }
    let mut env = vec![(OsString::from(CLAUDE_CODE_PLUGIN_DIRS_ENV), composed)];
    if let Some(spool) = spool {
        env.push((
            OsString::from(CLAUDE_SPOOL_ENV),
            spool.as_os_str().to_owned(),
        ));
    }
    ClaudeLaunchEnv {
        env,
        hooks_unavailable: spool.is_none(),
    }
}

/// The shipped claude-code-made package when it is a readable directory.
///
/// `None` when the install root is unknown or the package is missing or
/// unreadable, or its path cannot be written into the plugin list safely, in
/// which case no `CLAUDE_CODE_PLUGIN_DIRS` entry may point at it.
pub fn shipped_claude_plugin_dir(paths: &AppPaths) -> Option<PathBuf> {
    let dir = paths.plugin_package_dir("claude-code-made")?;
    // Only this host's list separator can split the entry: a Windows drive
    // colon is part of an ordinary `C:\...` path.
    let separator = claude_plugin_dirs_separator(PlatformFamily::current());
    if !made_remote::claude::plugin_entry_is_safe(&dir, separator) {
        return None;
    }
    std::fs::read_dir(&dir).ok()?;
    Some(dir)
}

/// Entry separator of [`CLAUDE_CODE_PLUGIN_DIRS_ENV`]: `:` on POSIX, `;` on
/// Windows (candidate; unverified on a Windows host).
pub const fn claude_plugin_dirs_separator(family: PlatformFamily) -> char {
    match family {
        PlatformFamily::Linux | PlatformFamily::MacOs => ':',
        PlatformFamily::Windows => ';',
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Claude Code loads the package where it is, so its `skills/` folder needs
    /// nothing more from Made.
    #[test]
    fn the_launch_names_the_whole_package() {
        // Absolute on every system.
        let package = std::env::temp_dir().join("plugins/claude-code-made");
        let target = TerminalTarget::Tui(CLAUDE_CODE);
        let launch = claude_launch_env(target, Some(&package), None, None);
        assert_eq!(
            launch.env,
            [(
                OsString::from(CLAUDE_CODE_PLUGIN_DIRS_ENV),
                package.into_os_string()
            )]
        );
    }
}
