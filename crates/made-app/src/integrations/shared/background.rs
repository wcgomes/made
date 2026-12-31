//! Agents whose program answers one message without an interface and ends: they
//! go on that way with a conversation after Made.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use made_chat::{OptionKind, ValueId};

use crate::integrations::Descriptor;

/// The program of an agent as a terminal of this computer finds it.
pub(crate) fn program(descriptor: &Descriptor) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    made_platform::find_executable_on_path(OsStr::new(descriptor.program), &path)
}

/// `program` in `folder`, which outlives Made: nobody reads it, and it gets
/// none of Made's variables, which name what is gone then.
pub(crate) fn command(program: &Path, folder: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let own = |name: &OsStr| name.to_string_lossy().starts_with("MADE_");
    for (name, _) in std::env::vars_os().filter(|(name, _)| own(name)) {
        command.env_remove(name);
    }
    made_platform::own_process_group(&mut command);
    made_platform::hide_console_window(&mut command);
    command
}

/// Starts it and does not wait for it.
pub(crate) fn start(mut command: Command) {
    if let Some(_starting) = made_platform::spawning() {
        let _ = command.spawn();
    }
}

/// Gives `command` those of `declared` that are known. A value that looks like
/// an option is left out.
pub(crate) fn give(
    command: &mut Command,
    declared: &[(OptionKind, &str)],
    options: &[(OptionKind, ValueId)],
) {
    for (kind, option) in declared {
        if let Some(value) = value(options, *kind) {
            command.args([option, value]);
        }
    }
}

pub(crate) fn value(options: &[(OptionKind, ValueId)], kind: OptionKind) -> Option<&str> {
    let (_, value) = options.iter().find(|(known, _)| *known == kind)?;
    let value = value.as_str();
    (!value.is_empty() && !value.starts_with('-')).then_some(value)
}
