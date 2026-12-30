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

/// Needs an account with Go, and a model of it in `MADE_OPENCODE_MODEL`. It
/// sends no message, so no session begins.
#[test]
#[ignore = "talks to the installed OpenCode and its account"]
fn the_quota_of_go_is_told_before_the_first_message() {
    let program = PathBuf::from(std::env::var_os("MADE_OPENCODE").expect("MADE_OPENCODE"));
    let folder = tempfile::tempdir().unwrap();
    let mut user = open(&program, &folder.path().canonicalize().unwrap(), None);
    user.until_within("the quota", LONG, |user| {
        user.conversation.provider_usage().is_some()
    });
    let usage = user.conversation.provider_usage().unwrap();
    assert_eq!(usage.provider, "OpenCode Go");
    assert_eq!(usage.windows.len(), 3);
    leave(user);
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

/// A Git project with the one file `plum.txt`.
fn project(folder: &Path) -> PathBuf {
    let git = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(folder)
        .status();
    assert!(git.unwrap().success());
    let file = folder.join("plum.txt");
    std::fs::write(&file, "one\n").unwrap();
    file
}

fn read(file: &Path) -> String {
    std::fs::read_to_string(file).unwrap().trim().to_owned()
}

const WORDS: &str = "Without tools: list every fruit that I named in my messages so far, except \
                     in names of files. Name nothing else.";

/// A message and its whole answer. What it asks for is allowed.
fn say(user: &mut User, text: &str) {
    user.say(text);
    complete(user);
}

fn complete(user: &mut User) {
    user.until_within("the message", LONG, |user| {
        user.conversation.queue().is_empty()
    });
    loop {
        user.until_within("the end", LONG, |user| {
            user.conversation.needs_attention() || !user.conversation.is_working()
        });
        if !user.conversation.needs_attention() {
            break;
        }
        user.choose("once");
    }
    assert_eq!(finish(user), Outcome::Completed);
}

fn first(user: &mut User, program: &Path, text: &str) -> Session {
    user.say(text);
    user.until_within("a session", LONG, |user| user.conversation.id().is_some());
    let session = Session {
        program: program.into(),
        id: user.conversation.id().unwrap().as_str().to_owned(),
    };
    println!("# session {}", session.id);
    complete(user);
    session
}

fn leave(mut user: User) {
    let connection = user.connection.take().unwrap();
    connection.close(Duration::from_secs(5));
}

fn last_line(user: &User) -> String {
    user.lines().last().unwrap().to_lowercase()
}

fn names(rewound: &Rewound) -> Vec<String> {
    let mut names: Vec<_> = rewound
        .changed
        .iter()
        .map(|path| path.as_path().file_name().unwrap())
        .map(|name| name.to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn has_redo(user: &User) -> bool {
    user.conversation
        .own_commands()
        .any(|own| own.name == "redo")
}

#[test]
#[ignore = "talks to the installed OpenCode and a model"]
fn messages_and_files_go_back_and_return() {
    let program = PathBuf::from(std::env::var_os("MADE_OPENCODE").expect("MADE_OPENCODE"));
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().canonicalize().unwrap();
    let file = project(&folder);
    let shell = folder.join("shell.txt");
    let mut user = open(&program, &folder, None);
    let session = first(&mut user, &program, "Remember the fruit mango. Reply ok.");
    say(
        &mut user,
        "Remember the fruit lemon. Then replace the text of plum.txt with just the word two, \
         with your tools for files. Then run with your shell exactly: echo x > shell.txt",
    );
    assert_eq!((read(&file).as_str(), read(&shell).as_str()), ("two", "x"));
    say(&mut user, "Remember the fruit papaya. Reply ok.");
    let context = user.conversation.context().unwrap();
    println!("# context: {context:?}");
    assert!(context.used > 1000 && context.used < context.total && context.total >= 60_000);

    let all = user.lines();
    let points = user.points();
    println!("# points: {points:?}");
    assert_eq!(points.len(), 3);
    assert!(points[1].text.contains("lemon") && points.iter().all(|point| point.can_branch));
    assert_eq!(user.lines(), all);
    assert!(!has_redo(&user));

    let rewound = user.undo();
    println!("# undo: {rewound:?}");
    assert!(rewound.is_complete());
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Changed, Part::Unchanged)
    );
    assert!(rewound.message.unwrap().text.contains("papaya"));
    let two = user.lines();
    assert_eq!(two[..], all[..two.len()]);
    assert!(two.len() < all.len() && has_redo(&user) && read(&file) == "two");

    // Files go back too, also those of the command. What was changed by hand
    // while something was taken back already is lost, also for `/redo`.
    std::fs::write(&file, "lost\n").unwrap();
    let rewound = user.undo();
    println!("# undo with files: {rewound:?} {:?}", names(&rewound));
    assert!(rewound.is_complete());
    assert_eq!(rewound.files, Part::Changed);
    assert!(rewound.message.as_ref().unwrap().text.contains("lemon"));
    assert_eq!(names(&rewound), ["plum.txt", "shell.txt"]);
    assert_eq!((read(&file).as_str(), shell.exists()), ("one", false));
    let one = user.lines();
    assert_eq!(one[..], all[..one.len()]);

    // It is still so when it is opened again.
    leave(user);
    let mut user = open(&program, &folder, Some(&session.id));
    assert_eq!(user.lines(), one);
    assert!(user.conversation.can_restore() && has_redo(&user));
    let rewound = user.redo();
    println!("# redo: {rewound:?} {:?}", names(&rewound));
    assert!(rewound.is_complete());
    assert_eq!(rewound.function, Function::Restore);
    assert!(rewound.message.as_ref().unwrap().text.contains("lemon"));
    assert_eq!(names(&rewound), ["plum.txt", "shell.txt"]);
    assert_eq!((read(&file).as_str(), read(&shell).as_str()), ("two", "x"));
    assert_eq!(user.lines(), all);
    assert!(!has_redo(&user));

    // A change by hand from before comes back, one from after the first
    // `/undo` does not.
    std::fs::write(&file, "by hand\n").unwrap();
    user.undo();
    let rewound = user.undo();
    assert_eq!(names(&rewound), ["plum.txt", "shell.txt"]);
    assert_eq!(read(&file), "one");
    std::fs::write(&file, "lost\n").unwrap();
    user.redo();
    assert_eq!(read(&file), "by hand");

    // A message chosen in the list goes back with the later ones at once.
    let points = user.points();
    let action = user.conversation.take_back(&points[1].id, Scope::Both);
    user.act(action.expect("may be taken back"));
    let rewound = user.rewound();
    println!("# chosen: {rewound:?} {:?}", names(&rewound));
    assert!(rewound.is_complete());
    assert!(rewound.message.as_ref().unwrap().text.contains("lemon"));
    assert_eq!((user.lines(), read(&file).as_str()), (one.clone(), "one"));
    user.redo();
    assert_eq!((user.lines(), read(&file).as_str()), (all, "by hand"));

    // The next message makes it final.
    user.undo();
    user.undo();
    assert_eq!(user.lines(), one);
    say(&mut user, WORDS);
    let said = last_line(&user);
    println!("# {said}");
    assert!(said.contains("mango") && !said.contains("lemon") && !said.contains("papaya"));
    assert!(!has_redo(&user) && user.conversation.restore().is_none());
    assert_eq!(read(&file), "one");
    let lines = user.lines();
    assert_eq!(lines[..one.len()], one[..]);
    leave(user);
    let mut user = open(&program, &folder, Some(&session.id));
    assert_eq!(user.lines(), lines);
    assert_eq!(user.points().len(), 2);
    assert!(!user.conversation.can_restore());
    leave(user);
}

#[test]
#[ignore = "talks to the installed OpenCode and a model"]
fn a_branch_begins_whole_or_before_a_message() {
    let program = PathBuf::from(std::env::var_os("MADE_OPENCODE").expect("MADE_OPENCODE"));
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().canonicalize().unwrap();
    project(&folder);
    let mut user = open(&program, &folder, None);
    let session = first(&mut user, &program, "Remember the fruit mango. Reply ok.");
    say(&mut user, "Remember the fruit lemon. Reply ok.");
    let all = user.lines();
    let points = user.points();
    let mut copies = Vec::new();
    for before in [None, Some(points[1].id.as_str())] {
        let branch = user.branched(before).unwrap();
        println!("# branch {before:?}: {branch:?}");
        let id = branch.conversation.as_str().to_owned();
        assert!(id != session.id && branch.of.is_none());
        let copied = Session {
            program: program.clone(),
            id: id.clone(),
        };
        let mut copy = open(&program, &folder, Some(&id));
        let begin = copy.lines();
        assert_eq!(begin[..], all[..begin.len()]);
        assert_eq!(begin.len() < all.len(), before.is_some());
        let said = branch.message.map(|message| message.text);
        assert_eq!(
            said.is_some_and(|text| text.contains("lemon")),
            before.is_some()
        );
        say(&mut copy, WORDS);
        let said = last_line(&copy);
        println!("# {said}");
        assert_eq!(
            (said.contains("mango"), said.contains("lemon")),
            (true, before.is_none())
        );
        let lines = copy.lines();
        leave(copy);
        let copy = open(&program, &folder, Some(&id));
        assert_eq!(copy.lines(), lines);
        leave(copy);
        copies.push(copied);
    }
    user.settle();
    assert_eq!(user.lines(), all);
    leave(user);
    let user = open(&program, &folder, Some(&session.id));
    assert_eq!(user.lines(), all);
    leave(user);
}

/// What the confirmation says is not covered, and a folder inside a project.
#[test]
#[ignore = "talks to the installed OpenCode and a model"]
fn some_files_do_not_go_back() {
    let program = PathBuf::from(std::env::var_os("MADE_OPENCODE").expect("MADE_OPENCODE"));
    let top = tempfile::tempdir().unwrap();
    let top = top.path().canonicalize().unwrap();
    project(&top);
    std::fs::write(top.join(".gitignore"), "ignored.txt\n").unwrap();
    let folder = top.join("deep");
    std::fs::create_dir(&folder).unwrap();
    let mut user = open(&program, &folder, None);
    let _session = first(
        &mut user,
        &program,
        "Run with your shell exactly: head -c 3000000 /dev/zero > large.bin; echo x > small.txt; \
         echo x > ignored.txt; echo x > ../above.txt",
    );
    let exists = |name: &str| folder.join(name).exists();
    let made = ["large.bin", "small.txt", "ignored.txt", "../above.txt"];
    assert!(made.iter().all(|name| exists(name)));
    say(
        &mut user,
        "Use your subagent tool once with the general agent and wait for it. Its prompt: create \
         the file child.txt with the one word fig with your tool for files. Then reply ok.",
    );
    // It works in the background.
    let done = Duration::from_millis(500);
    for _ in 0..120 {
        user.settle();
        if exists("child.txt") && !user.conversation.is_working() {
            break;
        }
        std::thread::sleep(done);
    }
    std::thread::sleep(6 * done);
    user.settle();
    finish(&mut user);
    assert!(exists("child.txt"));
    let mut undone = Vec::new();
    while !user.lines().is_empty() {
        let rewound = user.undo();
        assert!(rewound.is_complete());
        println!("# undo: {rewound:?} {:?}", names(&rewound));
        undone.extend(rewound.changed);
    }
    for name in made.iter().chain(&["child.txt"]) {
        println!("# {name} stays: {}", exists(name));
    }
    assert_eq!(made.map(exists), [true, false, true, true]);
    assert!(undone.contains(&folder.join("small.txt").into()));
    leave(user);

    let plain = tempfile::tempdir().unwrap();
    let plain = plain.path().canonicalize().unwrap();
    let mut user = open(&program, &plain, None);
    let _session = first(
        &mut user,
        &program,
        "Create the file pear.txt with the one word pear, with your tool for files. Reply ok.",
    );
    let rewound = user.undo();
    println!("# undo outside Git: {rewound:?}");
    assert_eq!(rewound.conversation, Part::Changed);
    assert!(plain.join("pear.txt").exists() && rewound.files == Part::Unchanged);
    leave(user);
}

#[test]
#[ignore = "talks to the installed OpenCode and a model"]
fn a_subagent_takes_a_message_of_the_user() {
    let program = PathBuf::from(std::env::var_os("MADE_OPENCODE").expect("MADE_OPENCODE"));
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().canonicalize().unwrap();
    let mut user = open(&program, &folder, None);
    let _session = first(
        &mut user,
        &program,
        "Start one subagent of the kind general with this prompt: Reply with the word: pear. \
         Wait for it, then reply with: done",
    );
    let subagent = |task: &&Task| task.kind == TaskKind::Subagent;
    let task = user.conversation.tasks().iter().find(subagent).cloned();
    let task = task.expect("a subagent");
    assert!(task.takes_messages);
    user.act(Action::Follow {
        task: task.id.clone(),
        open: true,
    });
    user.until_within("its steps", LONG, |user| {
        user.lines_of(Some(&task.id)).len() >= 2
    });
    let main = user.lines().len();
    let prompt = Prompt {
        text: "Now reply with only the word: MANGO".into(),
        ..Prompt::default()
    };
    let action = user.conversation.tell(&task.id, prompt).unwrap();
    user.act(action);
    user.until_within("its answer", LONG, |user| {
        let lines = user.lines_of(Some(&task.id));
        let last = lines.last().cloned().unwrap_or_default();
        last.starts_with("answer") && last.contains("MANGO")
    });
    assert_eq!(user.conversation.told(&task.id).count(), 0);
    let sent = "user: Now reply with only the word: MANGO Done";
    assert!(user.lines_of(Some(&task.id)).iter().any(|it| it == sent));
    assert!(!user.lines()[..main].iter().any(|it| it == sent));
    complete(&mut user);
}

/// The service must have been started by Made: the test starts one when none
/// runs, for example with `XDG_STATE_HOME` and the like set to new folders.
#[test]
#[ignore = "talks to the installed OpenCode and a model"]
fn a_list_of_tasks_is_one_list_also_when_it_is_opened_again() {
    let program = PathBuf::from(std::env::var_os("MADE_OPENCODE").expect("MADE_OPENCODE"));
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().canonicalize().unwrap();
    let mut user = open(&program, &folder, None);
    user.say(
        "Use your own tool for a list of tasks or todos and keep it up to date: put two tasks on it, \
         'Think of a fruit' and 'Name the fruit'. Begin and complete the first, then the second, \
         each with its own call of that tool. Run no command. Then reply with just the fruit.",
    );
    user.until_within("a session", LONG, |user| user.conversation.id().is_some());
    let id = user.conversation.id().unwrap().as_str().to_owned();
    let _session = Session {
        program: program.clone(),
        id: id.clone(),
    };
    user.until_within("the message", LONG, |user| {
        user.conversation.queue().is_empty()
    });
    assert_eq!(finish(&mut user), Outcome::Completed);
    let lists = |user: &User| -> Vec<Vec<StepState>> {
        let items = user.conversation.items(None).iter();
        items
            .filter_map(|item| match &item.kind {
                ItemKind::Plan(plan) => Some(plan.steps.iter().map(|step| step.state).collect()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(lists(&user), [[StepState::Done; 2]]);
    drop(user);

    let user = open(&program, &folder, Some(&id));
    assert_eq!(lists(&user), [[StepState::Done; 2]]);
}
