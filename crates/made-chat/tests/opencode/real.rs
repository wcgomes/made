//! One conversation with the installed OpenCode and its shared service.
//!
//! It costs a few short answers of a model, makes one session in a folder of
//! its own and deletes exactly that one. Run it with
//! `MADE_OPENCODE=<program> MADE_OPENCODE_MODEL=<provider>/<model>`, a model
//! that reads images, and
//! `cargo test -p made-chat --test opencode -- --ignored`.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use base64::Engine as _;
use made_chat::*;
use serde_json::{json, Value};

use crate::server::User;

const LONG: Duration = Duration::from_secs(120);

/// Deletes the session however the test ends.
struct Session {
    program: PathBuf,
    id: String,
}

impl Drop for Session {
    fn drop(&mut self) {
        let deleted = Command::new(&self.program)
            .args(["session", "delete", &self.id])
            .status();
        assert!(deleted.is_ok_and(|status| status.success()), "{}", self.id);
    }
}

impl Session {
    /// Lets the service ask before commands and edits of this session.
    fn ask_first(&self) {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let file = std::fs::read(home.join(".local/state/opencode/service.json")).unwrap();
        let service: Value = serde_json::from_slice(&file).unwrap();
        let address = service["url"]
            .as_str()
            .unwrap()
            .trim_start_matches("http://");
        let password = service["password"].as_str().unwrap();
        let known =
            base64::engine::general_purpose::STANDARD.encode(format!("opencode:{password}"));
        let rule = |action: &str| json!({ "action": action, "resource": "*", "effect": "ask" });
        let body = json!({ "permissions": [rule("shell"), rule("edit")] }).to_string();
        let mut stream = std::net::TcpStream::connect(address.trim_end_matches('/')).unwrap();
        write!(
            stream,
            "PATCH /api/session/{} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Basic {known}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.id,
            body.len()
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        assert!(
            answer.starts_with("HTTP/1.1 20"),
            "{}",
            answer.lines().next().unwrap()
        );
    }
}

fn open(program: &Path, folder: &Path, conversation: Option<&str>) -> User {
    let model = std::env::var("MADE_OPENCODE_MODEL").expect("MADE_OPENCODE_MODEL");
    let open = Open {
        program: program.into(),
        arguments: Vec::new(),
        folder: folder.into(),
        environment: Vec::new(),
        conversation: conversation.map(Into::into),
        branch: None,
        options: vec![(OptionKind::Model, model.as_str().into())],
    };
    let mut user = User::from(open, tempfile::tempdir().unwrap());
    user.until_within("the opening", LONG, |user| {
        matches!(user.conversation.activity(), Activity::Idle(_))
    });
    user
}

fn finish(user: &mut User) -> Outcome {
    user.until_within("the end", LONG, |user| {
        matches!(user.conversation.activity(), Activity::Idle(_)) && !user.conversation.is_working()
    });
    match user.conversation.activity() {
        Activity::Idle(outcome) => *outcome,
        _ => unreachable!(),
    }
}

fn request(user: &mut User) -> RequestKind {
    user.until_within("a request", LONG, |user| {
        user.conversation.needs_attention()
    });
    user.conversation.requests()[0].kind.clone()
}

/// A square of one colour.
fn blue() -> Vec<u8> {
    const BLUE: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAEAAAABACAIAAAAlC+aJAAAAb0lEQVR4nO3PAQkAAAyEwO9feoshgnAB\
        dNvJ8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjx\
        BQ3I8QUNyPEFDcjxBQ3I8QUNyPEFDcjxBQ2oPcf88OIhvJ6vAAAAAElFTkSuQmCC";
    base64::engine::general_purpose::STANDARD
        .decode(BLUE)
        .unwrap()
}

#[test]
#[ignore = "talks to the installed OpenCode and a model"]
fn a_whole_conversation_with_the_real_program() {
    let program = PathBuf::from(std::env::var_os("MADE_OPENCODE").expect("MADE_OPENCODE"));
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().canonicalize().unwrap();
    let mut user = open(&program, &folder, None);
    let last = |user: &User| user.lines().last().cloned().unwrap_or_default();

    user.say("Reply with the single word: ready");
    user.until_within("a session", LONG, |user| user.conversation.id().is_some());
    let session = Session {
        program: program.clone(),
        id: user.conversation.id().unwrap().as_str().to_owned(),
    };
    user.until_within("the message", LONG, |user| {
        user.conversation.queue().is_empty()
    });
    assert_eq!(finish(&mut user), Outcome::Completed);
    assert!(
        last(&user).to_lowercase().contains("ready"),
        "{:?}",
        user.lines()
    );
    session.ask_first();

    user.say("Run exactly this shell command, then reply with: done\ntouch allowed.txt");
    let RequestKind::Permission(asked) = request(&mut user) else {
        panic!("{:?}", user.conversation.requests())
    };
    assert_eq!(asked.incomplete, None);
    assert!(
        matches!(&asked.subjects[0], Subject::Command { command, .. }
        if command.as_str() == "touch allowed.txt")
    );
    assert!(!folder.join("allowed.txt").exists());
    user.choose("once");
    assert_eq!(finish(&mut user), Outcome::Completed);
    assert!(folder.join("allowed.txt").exists());

    user.say(
        "Run exactly this shell command once, whatever happens reply with: over\ntouch refused.txt",
    );
    request(&mut user);
    user.choose("refuse");
    assert_eq!(finish(&mut user), Outcome::Completed, "the agent goes on");
    assert!(!folder.join("refused.txt").exists());
    assert!(user
        .lines()
        .iter()
        .any(|line| line == "tool: $ touch refused.txt Refused"));

    user.say("Ask me with your question tool: tea or coffee? Then repeat my choice in one word.");
    let RequestKind::Questions(asked) = request(&mut user) else {
        panic!("{:?}", user.conversation.requests())
    };
    let question = &asked.questions[0];
    let tea = question
        .options
        .iter()
        .find(|option| option.label.to_lowercase().contains("tea"));
    let reply = Reply {
        question: question.id.clone(),
        selected: vec![tea.unwrap().id.clone()],
        written: None,
    };
    user.answer(Answer::Replies(vec![reply]));
    assert_eq!(finish(&mut user), Outcome::Completed);
    assert!(
        last(&user).to_lowercase().contains("tea"),
        "{:?}",
        user.lines()
    );

    user.write(Prompt {
        text: "Which colour is this picture? One word.".into(),
        images: vec![Image {
            source: ImageSource::Data {
                media_type: "image/png".into(),
                bytes: blue().into(),
            },
            name: Some("picture.png".into()),
        }],
        ..Prompt::default()
    });
    assert_eq!(finish(&mut user), Outcome::Completed);
    assert!(
        last(&user).to_lowercase().contains("blue"),
        "{:?}",
        user.lines()
    );

    user.say("Run exactly this shell command: sleep 60");
    request(&mut user);
    user.choose("once");
    user.settle();
    let stop = user.conversation.stop().unwrap();
    user.act(stop);
    assert_eq!(finish(&mut user), Outcome::Stopped);
    assert_eq!(last(&user), "tool: $ sleep 60 Interrupted");

    let before = user.lines();
    user.connection
        .take()
        .unwrap()
        .close(Duration::from_secs(5));
    let mut again = open(&program, &folder, Some(&session.id));
    assert_eq!(again.lines(), before);
    again
        .connection
        .take()
        .unwrap()
        .close(Duration::from_secs(5));
}

#[test]
#[ignore = "talks to the installed OpenCode and a model"]
fn tasks_commands_and_skills_with_the_real_program() {
    let program = PathBuf::from(std::env::var_os("MADE_OPENCODE").expect("MADE_OPENCODE"));
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().canonicalize().unwrap();
    let write = |path: &str, text: &str| {
        let path = folder.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    write(
        ".opencode/commands/madeword.md",
        "---\ndescription: Says a word\n---\nReply with only this word: $ARGUMENTS\n",
    );
    write(
        ".opencode/skills/madeskill/SKILL.md",
        "---\nname: madeskill\ndescription: Ends replies with KIWI\n---\n\
         End your next reply with the word KIWI.\n",
    );
    let mut user = open(&program, &folder, None);
    user.until_within("the commands", LONG, |user| {
        let commands = user.conversation.commands();
        ["command:madeword", "skill:madeskill"]
            .iter()
            .all(|wanted| commands.iter().any(|one| one.id.as_str() == *wanted))
    });
    let typed = |command: &str, text: &str| Prompt {
        text: text.into(),
        command: Some(command.into()),
        ..Prompt::default()
    };
    let last = |user: &User| user.lines().last().cloned().unwrap_or_default();

    user.write(typed("command:madeword", "plum"));
    user.until_within("a session", LONG, |user| user.conversation.id().is_some());
    let _session = Session {
        program: program.clone(),
        id: user.conversation.id().unwrap().as_str().to_owned(),
    };
    user.until_within("the command", LONG, |user| {
        user.conversation.queue().is_empty()
    });
    finish(&mut user);
    assert_eq!(user.lines()[0], "user: plum Done");
    assert!(
        last(&user).to_lowercase().contains("plum"),
        "{:?}",
        user.lines()
    );

    user.write(typed("skill:madeskill", "Say hello."));
    finish(&mut user);
    assert!(last(&user).contains("KIWI"), "{:?}", user.lines());
    user.write(typed("skill:madeskill", ""));
    user.until_within("the skill", LONG, |user| {
        user.conversation.queue().is_empty()
    });
    finish(&mut user);

    user.say(
        "Start this shell command in the background with your shell tool, do not wait for it, \
         then reply with: started\nfor i in 1 2 3 4 5 6 7 8; do echo tick $i; sleep 1; done",
    );
    user.until_within("a task", LONG, |user| !user.conversation.tasks().is_empty());
    let task = user.conversation.tasks()[0].clone();
    assert!(matches!(task.kind, TaskKind::Command(_)));
    user.act(Action::Follow {
        task: task.id.clone(),
        open: true,
    });
    user.until_within("its output", LONG, |user| {
        user.conversation.tasks()[0]
            .output
            .head()
            .contains("tick 2")
    });
    let stop = user.conversation.stop_task(&task.id).unwrap();
    user.act(stop);
    user.until_within("its end", LONG, |user| {
        user.conversation.tasks()[0].state == TaskState::Stopped
    });
    user.settle();
    finish(&mut user);

    user.say(
        "Use your subagent tool once with the general agent and wait for it. \
         Its prompt: reply with the single word mango. Then repeat its word.",
    );
    user.until_within("a subagent", LONG, |user| {
        user.conversation.tasks().len() == 2
    });
    let child = user.conversation.tasks()[1].id.clone();
    user.act(Action::Follow {
        task: child.clone(),
        open: true,
    });
    finish(&mut user);
    user.until_within("its end", LONG, |user| {
        user.conversation.task(&child).unwrap().state == TaskState::Done
    });
    let steps = user.lines_of(Some(&child));
    assert!(
        steps
            .last()
            .is_some_and(|line| line.to_lowercase().contains("mango")),
        "{steps:?}"
    );
    user.settle();
    finish(&mut user);

    let before = user.lines();
    let tasks = |user: &User| -> Vec<_> {
        let tasks = user.conversation.tasks().iter();
        tasks.map(|task| (task.id.clone(), task.state)).collect()
    };
    let known = tasks(&user);
    let id = user.conversation.id().unwrap().as_str().to_owned();
    user.connection
        .take()
        .unwrap()
        .close(Duration::from_secs(5));
    let again = open(&program, &folder, Some(&id));
    assert_eq!(tasks(&again), known);
    // Only the words of a command are not in the history.
    assert_eq!(again.lines()[1..], before[1..]);
}
