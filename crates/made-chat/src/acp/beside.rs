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

    pub(super) fn usage(&self, id: u64, no_update: (&str, &str)) {
        self.run_with(id, &["usage", "--json"], false, Some(no_update));
    }

    fn run_with(
        &self,
        id: u64,
        arguments: &[impl AsRef<std::ffi::OsStr>],
        changes: bool,
        usage: Option<(&str, &str)>,
    ) {
        let mut command = Command::new(&self.program);
        command.args(arguments);
        command.envs(self.environment.iter().map(|(name, value)| (name, value)));
        if let Some((name, value)) = usage {
            command.env(name, value);
        }
        if let Some(folder) = &self.folder {
            command.current_dir(folder);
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
