//! Goes on with a conversation of Grok Build without an interface: `grok -p`
//! ends with the answer, and refuses what it would have to ask about.
//!
//! Not in Grok's shared leader process, which took minutes to answer at times.

use std::path::Path;
use std::process::Command;

use made_chat::{grok, OptionKind};
use made_remote::sessions::{resume_arguments, SessionProgram};

use super::plugin::grok_home_dir;
use crate::integrations::shared::background;
use crate::integrations::{GoOn, GROK};

pub(super) fn go_on(work: GoOn) {
    let program = background::program(GROK.descriptor());
    if let Some(command) = program.and_then(|program| command(&program, &work)) {
        background::start(command);
    }
}

fn command(program: &Path, work: &GoOn) -> Option<Command> {
    let resume = resume_arguments(SessionProgram::Grok, &work.conversation)?;
    let mut command = background::command(program, &work.folder);
    command
        .args(["--no-leader", "-p", &work.message])
        .args(resume);
    let known = |kind| background::value(&work.options, kind);
    let permission = match (known(OptionKind::Mode), known(OptionKind::Permission)) {
        // It is a permission mode on the command line.
        (Some("plan"), _) => "plan",
        (_, Some(mode)) => mode,
        // A chat without a known one asks, and so does a program that began
        // with arguments of the user.
        (_, None) => match (&work.began, grok_home_dir()) {
            (Some(began), Some(home)) => {
                let given = background::value(&began.options, OptionKind::Permission);
                grok::permission_in_use(&home, &work.conversation, began.at, given)
            }
            _ => "default",
        },
    };
    command.args(["--permission-mode", permission]);
    let declared = GROK.chat()?.options;
    let others = declared
        .iter()
        .filter(|(kind, _)| *kind != OptionKind::Permission);
    let others: Vec<_> = others.copied().collect();
    background::give(&mut command, &others, &work.options);
    Some(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arguments(options: &[(OptionKind, &str)]) -> String {
        let work = GoOn {
            folder: "/work".into(),
            conversation: "0a1b-2c".to_owned(),
            options: Vec::from_iter(options.iter().map(|(kind, value)| (*kind, (*value).into()))),
            message: "Continue.".to_owned(),
            began: None,
        };
        let command = command(Path::new("/bin/grok"), &work).unwrap();
        let arguments = command.get_args().map(|it| it.to_string_lossy());
        arguments.collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn it_goes_on_in_the_mode_in_use_or_asks() {
        let begin = "--no-leader -p Continue. --resume 0a1b-2c --permission-mode";
        assert_eq!(arguments(&[]), format!("{begin} default"));
        let auto = (OptionKind::Permission, "auto");
        let model = (OptionKind::Model, "grok-9");
        assert_eq!(
            arguments(&[auto, model]),
            format!("{begin} auto --model grok-9")
        );
        let plan = (OptionKind::Mode, "plan");
        assert_eq!(arguments(&[auto, plan]), format!("{begin} plan"));
    }
}
