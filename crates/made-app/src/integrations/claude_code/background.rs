//! Hands a conversation to Claude Code's own background service.

use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};

use made_chat::{OptionKind, ValueId};
use made_remote::sessions::{resume_arguments, SessionProgram};

use super::agents;
use crate::integrations::{GoOn, CLAUDE_CODE};

/// Goes on with a conversation in the background, under its identifier, as
/// `claude agents` lists it. It starts what was interrupted from its beginning,
/// so the message has to say that it was.
pub(super) fn go_on(work: GoOn) {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let name = OsStr::new(CLAUDE_CODE.descriptor().program);
    let Some(program) = made_platform::find_executable_on_path(name, &path) else {
        return;
    };
    // The program would make a copy of what another process has open, such as
    // a background session that the terminal only showed.
    if agents::has_open(&program, &work.conversation) {
        return;
    }
    // What only the interface was told is not in the arguments of a resume:
    // it would go on as the user configured new conversations.
    let mut options = made_chat::claude::in_use(&work.folder, &work.conversation);
    options.retain(|(kind, _)| !work.options.iter().any(|(known, _)| known == kind));
    options.extend(work.options.iter().cloned());
    let Some(mut command) = command(&program, &work, &options) else {
        return;
    };
    let Some(_starting) = made_platform::spawning() else {
        return;
    };
    // It returns by itself, and may do so after Made.
    let _ = command.spawn();
}

fn command(program: &Path, work: &GoOn, options: &[(OptionKind, ValueId)]) -> Option<Command> {
    let resume = resume_arguments(SessionProgram::Claude, &work.conversation)?;
    let mut command = Command::new(program);
    command.arg("--bg").args(resume);
    let declared = CLAUDE_CODE.chat()?.options;
    for (kind, option) in declared {
        let value = options.iter().find(|(known, _)| known == kind);
        let value = value.map(|(_, value)| value.as_str());
        if let Some(value) = value.filter(|value| !value.is_empty() && !value.starts_with('-')) {
            command.args([option, value]);
        }
    }
    command
        .arg(&work.message)
        .current_dir(&work.folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // The service outlives Made and what its variables name.
    let own = |name: &OsStr| name.to_string_lossy().starts_with("MADE_");
    for (name, _) in std::env::vars_os().filter(|(name, _)| own(name)) {
        command.env_remove(name);
    }
    made_platform::own_process_group(&mut command);
    made_platform::hide_console_window(&mut command);
    Some(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(options: &[(OptionKind, ValueId)], id: &str) -> Option<Vec<String>> {
        let work = GoOn {
            folder: "/work".into(),
            conversation: id.to_owned(),
            options: Vec::new(),
            message: "Continue.".to_owned(),
        };
        let command = command(Path::new("/bin/claude"), &work, options)?;
        let arguments = command.get_args();
        Some(
            arguments
                .map(|argument| argument.to_string_lossy().into_owned())
                .collect(),
        )
    }

    #[test]
    fn the_conversation_goes_on_with_what_was_in_use() {
        let options = [
            (OptionKind::Permission, "acceptEdits".into()),
            (OptionKind::Model, "claude-big-1".into()),
            (OptionKind::Effort, "--evil".into()),
        ];
        assert_eq!(
            arguments(&options, "0a1b-2c").unwrap().join(" "),
            "--bg --resume 0a1b-2c --model claude-big-1 --permission-mode acceptEdits Continue."
        );
        assert_eq!(arguments(&[], "--evil"), None);
    }
}
