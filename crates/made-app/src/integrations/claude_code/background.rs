//! Hands a conversation to Claude Code's own background service.

use std::path::Path;
use std::process::Command;

use made_chat::{OptionKind, ValueId};
use made_remote::sessions::{resume_arguments, SessionProgram};

use super::agents;
use crate::integrations::shared::background;
use crate::integrations::{GoOn, CLAUDE_CODE};

/// Goes on with a conversation in the background, under its identifier, as
/// `claude agents` lists it. It starts what was interrupted from its beginning,
/// so the message has to say that it was.
pub(super) fn go_on(work: GoOn) {
    let Some(program) = background::program(CLAUDE_CODE.descriptor()) else {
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
    // It returns by itself, and may do so after Made.
    if let Some(command) = command(&program, &work, &options) {
        background::start(command);
    }
}

fn command(program: &Path, work: &GoOn, options: &[(OptionKind, ValueId)]) -> Option<Command> {
    let resume = resume_arguments(SessionProgram::Claude, &work.conversation)?;
    let mut command = background::command(program, &work.folder);
    command.arg("--bg").args(resume);
    background::give(&mut command, CLAUDE_CODE.chat()?.options, options);
    command.arg(&work.message);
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
            began: None,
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
