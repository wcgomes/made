//! Commands of an agent's own program that run beside the conversation, for
//! what the program does not say in it.

use std::ffi::OsString;
use std::io::Read;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use made_platform::AgentChild;
use serde_json::{json, Value};

use crate::process::{start, Input};
use crate::wire::Message;

/// How long a command may take.
const LIMIT: Duration = Duration::from_secs(10);
/// The same for one that changes something. It is not ended with the
/// conversation, and nothing outlives a closed tab by more than 5 s.
const CHANGE: Duration = Duration::from_secs(4);
/// The most of its output that is taken.
const OUTPUT: u64 = 256 * 1024;
/// How often its end is looked for.
const LOOK: Duration = Duration::from_millis(20);

pub(super) type UsageScopeCheck = fn(&Command, &Value) -> bool;

/// Starts them as the conversation's own process was started. The answer to
/// one comes as the agent's answer to a request.
pub(super) struct Beside {
    program: OsString,
    folder: Option<PathBuf>,
    environment: Vec<(OsString, OsString)>,
    inputs: Sender<Input>,
    /// The conversation is over.
    over: Arc<AtomicBool>,
}

impl Beside {
    pub(super) fn new(command: &Command, inputs: Sender<Input>) -> Self {
        let set = command.get_envs();
        Self {
            program: command.get_program().to_owned(),
            folder: command.get_current_dir().map(Into::into),
            environment: set
                .filter_map(|(name, value)| Some((name.to_owned(), value?.to_owned())))
                .collect(),
            inputs,
            over: Arc::default(),
        }
    }

    /// Runs the program with `arguments`; what it says answers the request
    /// `id`. One that `changes` something is not ended with the conversation.
    pub(super) fn run(&self, id: u64, arguments: Vec<String>, changes: bool) {
        self.run_with(id, &arguments, changes, None);
    }

    pub(super) fn usage(&self, id: u64, args: &[&str], no_update: (&str, &str)) {
        self.run_with(id, args, false, Some(no_update));
    }

    pub(super) fn usage_scope(&self, id: u64, no_update: (&str, &str), check: UsageScopeCheck) {
        let mut help = self.command();
        help.args(["--help"]).env(no_update.0, no_update.1);
        let mut inspect = self.command();
        inspect
            .args(["inspect", "--json"])
            .env(no_update.0, no_update.1);
        let (inputs, over) = (self.inputs.clone(), self.over.clone());
        let answer = move |stock, cli_usage| {
            let response = json!({ "id": id, "result": { "stock": stock, "cliUsage": cli_usage } });
            let _ = inputs.send(Input::Message(Message::Whole(
                response.to_string().into_bytes(),
            )));
        };
        let failed = answer.clone();
        let run = move || {
            let ends = || over.load(Ordering::SeqCst);
            let Ok(help) = said(&mut help, CHANGE, ends) else {
                return answer(false, false);
            };
            // Older Grok binaries may interpret an unknown subcommand as a prompt.
            let stock = lists_command(&help, "inspect")
                && !ends()
                && said(&mut inspect, LIMIT, ends)
                    .ok()
                    .and_then(|text| serde_json::from_str(&text).ok())
                    .is_some_and(|report| check(&inspect, &report));
            answer(stock, lists_command(&help, "usage"));
        };
        if start("made-chat-usage-scope", run).is_err() {
            failed(false, false);
        }
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.envs(self.environment.iter().map(|(name, value)| (name, value)));
        if let Some(folder) = &self.folder {
            command.current_dir(folder);
        }
        command
    }

    fn run_with(
        &self,
        id: u64,
        arguments: &[impl AsRef<std::ffi::OsStr>],
        changes: bool,
        usage: Option<(&str, &str)>,
    ) {
        let mut command = self.command();
        command.args(arguments);
        if let Some((name, value)) = usage {
            command.env(name, value);
        }
        let quiet = usage.is_some();
        let (inputs, over) = (self.inputs.clone(), self.over.clone());
        let answer = move |said: Result<String, String>| {
            let answer = match said {
                Ok(text) => json!({ "id": id, "result": text }),
                Err(words) => {
                    json!({ "id": id, "error": { "message": if quiet { String::new() } else { words } } })
                }
            };
            let line = Message::Whole(answer.to_string().into_bytes());
            let _ = inputs.send(Input::Message(line));
        };
        let failed = answer.clone();
        let limit = if changes { CHANGE } else { LIMIT };
        let run = move || {
            let ends = || !changes && over.load(Ordering::SeqCst);
            answer(said(&mut command, limit, ends));
        };
        if start("made-chat-beside", run).is_err() {
            failed(Err(String::new()));
        }
    }
}

fn lists_command(help: &str, command: &str) -> bool {
    help.lines()
        .skip_while(|line| line.trim() != "Commands:")
        .skip(1)
        .take_while(|line| line.starts_with([' ', '\t']))
        .any(|line| line.split_whitespace().next() == Some(command))
}

impl Drop for Beside {
    fn drop(&mut self) {
        self.over.store(true, Ordering::SeqCst);
    }
}

/// The text in the answer to a command.
pub(super) fn text(answer: &Value) -> Option<&str> {
    answer.as_str()
}

/// What `command` wrote, or what it said about its failure.
fn said(command: &mut Command, limit: Duration, ends: impl Fn() -> bool) -> Result<String, String> {
    let failed = |_| String::new();
    let (mut child, pipes) = AgentChild::spawn(command).map_err(failed)?;
    // It asks nobody.
    drop(pipes.input);
    let output = read(pipes.output);
    let errors = read(pipes.errors);
    let deadline = Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(None) if Instant::now() < deadline && !ends() => std::thread::sleep(LOOK),
            Ok(status) => break status,
            Err(_) => break None,
        }
    };
    // What it left behind would keep the pipes open.
    child.end();
    let Some(status) = status else {
        return Err("It took too long.".into());
    };
    let taken = |text: Receiver<Vec<u8>>| {
        let text = text.recv_timeout(LOOK * 50).unwrap_or_default();
        String::from_utf8_lossy(&text).into_owned()
    };
    if status.success() {
        Ok(taken(output))
    } else {
        Err(taken(errors).trim().to_owned())
    }
}

/// Reads on a thread of its own, so that no pipe fills. One that writes too
/// much finds nobody who reads the rest.
fn read(pipe: impl Read + Send + 'static) -> Receiver<Vec<u8>> {
    let (sender, text) = channel();
    let _ = start("made-chat-beside-read", move || {
        let mut taken = Vec::new();
        let _ = pipe.take(OUTPUT).read_to_end(&mut taken);
        let _ = sender.send(taken);
    });
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grok_usage_must_be_a_subcommand_before_running_it() {
        assert!(lists_command(
            "Usage: grok [PROMPT]\n\nCommands:\n  usage  Show plan usage\n",
            "usage"
        ));
        assert!(!lists_command(
            "Usage: grok [PROMPT]\n\nCommands:\n  models  Show models\n\nOptions:\n  usage  Other text\n", "usage"
        ));
    }
}
