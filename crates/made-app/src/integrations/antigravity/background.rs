//! Goes on with a conversation of Antigravity without an interface: `agy -p`
//! ends with the answer, and refuses what it would have to ask about. A resumed
//! conversation does not keep its model, so it is named.
//!
//! Not in its shared server: one that starts also resumes other conversations
//! that were interrupted, and runs their commands again.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use made_chat::OptionKind;
use made_remote::sessions::{antigravity_answers, resume_arguments, SessionProgram};

use crate::integrations::shared::background;
use crate::integrations::{GoOn, RecordedPermission, ANTIGRAVITY};

/// For reading the conversation.
const LIMIT: Duration = Duration::from_secs(1);

const ASKS: &str = "default";

/// It stores the mode with an answer, also with one that its own end
/// interrupts. The length counts the answers from one, so that zero never
/// stands for a known one.
pub(super) const RECORDED: RecordedPermission = RecordedPermission {
    length: |_, id| Some(answers(id)?.0 + 1),
    nothing: |_| false,
    since: |_, id, before| new_mode(answers(id)?, before).map(str::to_owned),
    strictest: ASKS,
};

/// The mode of the last answer, if it was stored after `before` was read.
fn new_mode((count, is_auto): (u64, bool), before: u64) -> Option<&'static str> {
    let is_new = before > 0 && count >= before;
    is_new.then_some(if is_auto { "auto" } else { ASKS })
}

fn answers(id: &str) -> Option<(u64, bool)> {
    let environment = made_platform::Environment::current();
    antigravity_answers(&environment, id, LIMIT)
}

pub(super) fn go_on(work: GoOn) {
    let program = background::program(ANTIGRAVITY.descriptor());
    if let Some(command) = program.and_then(|program| command(&program, &work)) {
        background::start(command);
    }
}

fn command(program: &Path, work: &GoOn) -> Option<Command> {
    let resume = resume_arguments(SessionProgram::Antigravity, &work.conversation)?;
    let mut command = background::command(program, &work.folder);
    command.arg("--no-server").args(resume);
    match background::value(&work.options, OptionKind::Permission) {
        Some(mode @ ("auto" | "accept-edits" | "plan")) => command.args(["--mode", mode]),
        // It has no name on the command line for the mode that asks.
        _ => command.args(["--settings", r#"{"agentMode":""}"#]),
    };
    let mut options = work.options.clone();
    if let Some(began) = &work.began {
        let told = began.options.iter();
        options.extend(
            told.filter(|(kind, _)| *kind != OptionKind::Permission)
                .cloned(),
        );
    }
    background::give(&mut command, ANTIGRAVITY.chat()?.options, &options);
    command.args(["-p", &work.message]);
    Some(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_answer_stored_since_tells_the_mode() {
        let one_answer_before = 2;
        assert_eq!(new_mode((1, true), one_answer_before), None);
        assert_eq!(new_mode((2, true), one_answer_before), Some("auto"));
        assert_eq!(new_mode((2, false), one_answer_before), Some(ASKS));
        assert_eq!(new_mode((1, true), 0), None, "the store was not readable");
    }

    #[test]
    fn it_goes_on_in_the_mode_in_use_or_asks() {
        let arguments = |mode: &str| {
            let began = crate::integrations::Began {
                at: std::time::SystemTime::now(),
                options: vec![
                    (OptionKind::Permission, "auto".into()),
                    (OptionKind::Model, "m1".into()),
                ],
            };
            let work = GoOn {
                folder: "/work".into(),
                conversation: "0a1b-2c".to_owned(),
                options: vec![
                    (OptionKind::Permission, mode.into()),
                    (OptionKind::Effort, "high".into()),
                ],
                message: "Continue.".to_owned(),
                began: Some(began),
            };
            let command = command(Path::new("/bin/agy"), &work).unwrap();
            let arguments = command.get_args().map(|it| it.to_string_lossy());
            arguments.collect::<Vec<_>>().join(" ")
        };
        let begin = "--no-server --conversation 0a1b-2c";
        let end = "--model m1 --effort high -p Continue.";
        assert_eq!(arguments("auto"), format!("{begin} --mode auto {end}"));
        let asks = format!("{begin} --settings {{\"agentMode\":\"\"}} {end}");
        assert_eq!(arguments("default"), asks);
        assert_eq!(arguments("something new"), asks);
    }
}
