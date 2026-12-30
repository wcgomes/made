//! One conversation with the installed Codex, in a process of its own even
//! when the shared server runs.
//!
//! It costs a few short answers at the lowest effort, makes one session in a
//! folder of its own and deletes exactly that one. Run it with
//! `cargo test -p made-chat --test codex -- --ignored`, and with
//! `MADE_CODEX_MODEL=<model>` for another model than the configured one.

use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use made_chat::*;

use crate::peer::text_prompt;

const LONG: Duration = Duration::from_secs(180);

/// A blue square of 32 by 32 pixels.
const PICTURE: &[u8] = include_bytes!("../blue.png");

/// Deletes the session however the test ends. It is made before the
/// connection, so that it goes after it.
#[derive(Default)]
struct Session(Option<String>);

impl Drop for Session {
    fn drop(&mut self) {
        let Some(id) = &self.0 else {
            return;
        };
        // The process that ends holds it for a moment.
        for _ in 0..20 {
            let deleted = Command::new("codex")
                .args(["delete", "--force", id])
                .status();
            if deleted.is_ok_and(|status| status.success()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
        eprintln!("the session {id} is left");
    }
}

struct Chat {
    conversation: Conversation,
    connection: Box<dyn Connection>,
    events: Receiver<Event>,
}

/// As Made starts, not as a child of an agent.
fn forget_other_agents() {
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy().into_owned();
        let foreign = ["CLAUDE", "ANTHROPIC", "AI_AGENT", "CODEX_", "MADE_BROWSER"];
        if foreign.iter().any(|prefix| name.starts_with(prefix)) {
            std::env::remove_var(name);
        }
    }
}

/// Codex behind a script that forgets the home where no server was found.
fn program(home: &Path) -> PathBuf {
    let path = home.join("codex");
    if !path.exists() {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o700)
            .open(&path)
            .unwrap();
        file.write_all(b"#!/bin/sh\nunset CODEX_HOME\nexec codex \"$@\"\n")
            .unwrap();
    }
    path
}

impl Chat {
    fn open(home: &Path, conversation: Option<ConversationId>) -> Self {
        Self::open_in(home, conversation, false)
    }

    /// In a process of its own, or in the shared server where one runs.
    fn open_in(home: &Path, conversation: Option<ConversationId>, shared: bool) -> Self {
        let folder = home.join("work");
        std::fs::create_dir_all(&folder).unwrap();
        let mut options = vec![
            (OptionKind::Effort, "low".into()),
            (OptionKind::Permission, "untrusted/read-only".into()),
        ];
        if let Ok(model) = std::env::var("MADE_CODEX_MODEL") {
            options.push((OptionKind::Model, model.as_str().into()));
        }
        let (program, environment) = if shared {
            let folders = std::env::var_os("PATH").unwrap();
            let program = std::env::split_paths(&folders)
                .map(|folder| folder.join("codex"))
                .find(|program| program.is_file());
            (program.expect("codex is installed"), Vec::new())
        } else {
            let none = home.join("no-server").into();
            (program(home), vec![("CODEX_HOME".into(), none)])
        };
        let open = Open {
            program,
            arguments: Vec::new(),
            folder,
            environment,
            conversation,
            branch: None,
            options,
        };
        let (sender, events) = channel();
        Self {
            conversation: Conversation::new(),
            connection: codex::open(open, sender, Arc::new(|_| {})).unwrap(),
            events,
        }
    }

    #[track_caller]
    fn until(&mut self, wanted: impl Fn(&Conversation) -> bool) {
        let deadline = Instant::now() + LONG;
        while !wanted(&self.conversation) {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(event) = self.events.recv_timeout(left) else {
                panic!("did not happen: {:?}", self.conversation);
            };
            println!("{event:?}");
            self.conversation.apply(event);
        }
    }

    #[track_caller]
    fn idle(&mut self, outcome: Outcome) {
        self.until(|chat| matches!(chat.activity(), Activity::Idle(_)));
        assert_eq!(*self.conversation.activity(), Activity::Idle(outcome));
    }

    fn act(&mut self, action: Action) {
        self.conversation.dispatch(&*self.connection, action);
    }

    #[track_caller]
    fn send(&mut self, prompt: Prompt) {
        let id = self.conversation.enqueue(prompt);
        let action = self.conversation.prompt_now(id).unwrap();
        self.act(action);
        self.until(|chat| chat.queue().is_empty() && *chat.activity() == Activity::Working);
    }

    #[track_caller]
    fn ask(&mut self, text: &str) {
        self.send(text_prompt(text));
    }

    #[track_caller]
    fn reply(&mut self, answer: Answer) {
        let ticket = self.conversation.requests()[0].ticket();
        let action = self.conversation.answer(ticket, answer).unwrap();
        self.act(action);
    }

    /// Answers every permission until the answer ends, and says how many
    /// there were.
    #[track_caller]
    fn choose(&mut self, choice: &str) -> usize {
        let mut count = 0;
        loop {
            self.until(|chat| {
                chat.needs_attention() || matches!(chat.activity(), Activity::Idle(_))
            });
            let requests = self.conversation.requests();
            if requests.is_empty() {
                return count;
            }
            assert!(matches!(&requests[0].kind, RequestKind::Permission(asked)
                if asked.incomplete.is_none() && !asked.subjects.is_empty()));
            count += 1;
            self.reply(Answer::Choice {
                choice: choice.into(),
                reason: None,
            });
        }
    }

    /// Asks and allows everything until the answer is complete.
    #[track_caller]
    fn ask_allowing(&mut self, text: &str) {
        self.ask(text);
        self.choose("allow");
        let done = Activity::Idle(Outcome::Completed);
        assert_eq!(*self.conversation.activity(), done);
    }

    #[track_caller]
    fn points(&mut self) -> Vec<Point> {
        let list = self.conversation.list_points().unwrap();
        self.act(list);
        self.until(|chat| *chat.points() != Asked::Waiting);
        let Asked::Here(points) = self.conversation.points() else {
            panic!("{:?}", self.conversation.points());
        };
        assert!(!points.more);
        points.points.clone()
    }

    #[track_caller]
    fn take_back(&mut self, point: &Point) -> Rewound {
        let action = self.conversation.take_back(&point.id, Scope::Conversation);
        self.act(action.unwrap());
        self.until(|chat| chat.changing().is_none());
        self.conversation.take_rewound().expect("what became of it")
    }

    fn last_answer(&self) -> String {
        let mut items = self.conversation.items(None).iter().rev();
        items
            .find_map(|item| match &item.kind {
                ItemKind::Answer(answer) => Some(answer.text.as_str().to_lowercase()),
                _ => None,
            })
            .expect("an answer")
    }

    /// The ends of all calls of tools, with the changes to files.
    fn tools(&self) -> Vec<(ItemState, Vec<FileChange>)> {
        let items = self.conversation.items(None).iter();
        items
            .filter_map(|item| match &item.kind {
                ItemKind::Tool(tool) => Some((item.state, tool.changes.clone())),
                _ => None,
            })
            .collect()
    }

    /// What of the conversation has to be the same when it is opened again.
    fn story(&self) -> Vec<String> {
        let items = self.conversation.items(None).iter();
        items
            .filter_map(|item| match &item.kind {
                ItemKind::User(user) => {
                    Some(format!("user {} {}", user.text.as_str(), user.images.len()))
                }
                ItemKind::Answer(answer) if item.state == ItemState::Done => {
                    Some(format!("answer {}", answer.text.as_str()))
                }
                ItemKind::Question(asked) => {
                    Some(format!("{:?} {:?}", item.state, asked.replies.len()))
                }
                _ => None,
            })
            .collect()
    }
}

#[test]
#[ignore = "uses the installed Codex and its sign-in"]
fn a_conversation_from_its_beginning_to_opening_it_again() {
    forget_other_agents();
    let home = tempfile::tempdir().unwrap();
    let root = home.path().canonicalize().unwrap();
    let work = root.join("work");
    let mut session = Session::default();
    let mut chat = Chat::open(&root, None);
    chat.idle(Outcome::None);

    // An answer about an image, and a message during it.
    chat.send(Prompt {
        text: "Which colour is this? Answer, then count from one to forty in words.".into(),
        images: vec![Image {
            source: ImageSource::Data {
                media_type: "image/png".into(),
                bytes: PICTURE.into(),
            },
            name: None,
        }],
        ..Prompt::default()
    });
    chat.until(|chat| chat.id().is_some());
    let id = chat.conversation.id().unwrap().clone();
    session.0 = Some(id.as_str().to_owned());
    chat.ask("Also say the word pear at the end.");
    chat.idle(Outcome::Completed);
    let said = chat.story().join("\n").to_lowercase();
    assert!(said.contains("blue") && chat.last_answer().contains("pear"));

    // Approved, as a change of a file and as a command.
    chat.ask(
        "Add the file plum.txt with the one line plum by apply_patch, ask for approval if needed. \
         Then reply ok.",
    );
    assert!(chat.choose("allow") > 0);
    let kept = std::fs::read_to_string(work.join("plum.txt")).unwrap();
    assert_eq!(kept.trim(), "plum");
    let tools = chat.tools();
    let (_, changes) = tools
        .iter()
        .find(|(state, changes)| *state == ItemState::Done && !changes.is_empty())
        .expect("a change of a file");
    assert_eq!(changes[0].kind, FileChangeKind::Added);
    assert!(
        matches!(&changes[0].diff, Diff::Texts { after, .. } if after.as_str() == "plum\n"),
        "the text and not a patch"
    );

    // Refused, and the answer goes on.
    chat.ask(
        "Run exactly this command once, with escalated permissions: touch fig.txt. \
         If it is refused, do not try again and reply with just the word lemon.",
    );
    assert!(chat.choose("refuse") > 0);
    assert_eq!(
        *chat.conversation.activity(),
        Activity::Idle(Outcome::Completed)
    );
    assert!(!work.join("fig.txt").exists());
    assert!(chat.last_answer().contains("lemon"));
    assert_eq!(chat.tools().last().unwrap().0, ItemState::Refused);

    // A question.
    let plan = chat
        .conversation
        .set_option(OptionKind::Mode, &"plan".into())
        .unwrap();
    chat.act(plan);
    chat.until(|chat| {
        chat.option(OptionKind::Mode)
            .is_some_and(|mode| mode.current == Some("plan".into()))
    });
    chat.ask(
        "Ask me with your tool for questions which fruit I like, with the options Fig and Plum. \
         Then reply with just my answer and make no plan.",
    );
    chat.until(|chat| !chat.requests().is_empty());
    let request = &chat.conversation.requests()[0];
    let RequestKind::Questions(asked) = &request.kind else {
        panic!("no question");
    };
    println!("optional: {}", request.optional);
    let reply = Reply {
        question: asked.questions[0].id.clone(),
        selected: vec![asked.questions[0].options[1].id.clone()],
        written: None,
    };
    chat.reply(Answer::Replies(vec![reply]));
    // The answer to a question in a message may begin another answer.
    chat.until(|chat| {
        matches!(chat.items(None).back().map(|item| &item.kind),
            Some(ItemKind::Answer(answer)) if answer.text.to_lowercase().contains("plum"))
            && matches!(chat.activity(), Activity::Idle(_))
    });

    // Stopped, and going on after it.
    chat.ask("Count from one to five hundred in words, one per line.");
    chat.until(|chat| {
        matches!(chat.items(None).back().map(|item| &item.kind),
            Some(ItemKind::Answer(answer)) if answer.text.len() > 20)
    });
    let stop = chat.conversation.stop().unwrap();
    chat.act(stop);
    chat.idle(Outcome::Stopped);
    chat.ask("Reply with just the word cherry.");
    chat.idle(Outcome::Completed);
    assert!(chat.last_answer().contains("cherry"));

    let story = chat.story();
    let began = Instant::now();
    chat.connection.close(Duration::from_secs(5));
    println!("closed after {:?}", began.elapsed());

    let mut chat = Chat::open(&root, Some(id));
    chat.idle(Outcome::None);
    while chat.conversation.older(None) == Older::Yes {
        let load = chat.conversation.load_older(None).unwrap();
        chat.act(load);
        chat.until(|chat| chat.older(None) != Older::Loading);
    }
    let again = chat.story();
    for story in [&story, &again] {
        println!("--");
        for part in story {
            println!("{part:.70?}");
        }
    }
    // The answer that was stopped may be stored up to its last whole part.
    let same = |story: &[String]| -> Vec<String> {
        let counts = |text: &&String| !(text.starts_with("answer") && text.contains("seven\n"));
        story.iter().filter(counts).cloned().collect()
    };
    assert_eq!(same(&story), same(&again));
    chat.connection.close(Duration::from_secs(5));
}

#[test]
#[ignore = "uses the installed Codex and its sign-in"]
fn a_background_command_outlives_the_answer_but_not_the_connection() {
    forget_other_agents();
    let home = tempfile::tempdir().unwrap();
    let root = home.path().canonicalize().unwrap();
    let mut session = Session::default();
    let mut chat = Chat::open(&root, None);
    chat.idle(Outcome::None);
    chat.ask(
        "Run exactly this command and leave it running, do not wait for its end: sleep 617. \
         Then reply ok.",
    );
    chat.until(|chat| chat.id().is_some());
    session.0 = Some(chat.conversation.id().unwrap().as_str().to_owned());
    assert!(chat.choose("allow") > 0);
    chat.until(|chat| chat.tasks().len() == 1);
    let task = &chat.conversation.tasks()[0];
    assert!(task.state == TaskState::Running && task.can_stop);
    let sleeps = || {
        let list = Command::new("pgrep").args(["-f", "sleep 617$"]).output();
        !list.unwrap().stdout.is_empty()
    };
    assert!(sleeps());

    chat.send(Prompt {
        command: Some("compact".into()),
        ..Prompt::default()
    });
    chat.idle(Outcome::Completed);
    let notices = chat.conversation.items(None).iter().filter(|item| {
        matches!(&item.kind, ItemKind::Notice(notice) if notice.kind == NoticeKind::Compaction)
    });
    assert_eq!(notices.count(), 1);

    let began = Instant::now();
    chat.connection.close(Duration::from_secs(5));
    println!("closed after {:?}", began.elapsed());
    assert!(!sleeps());
}

/// A Git project with the one file `plum.txt`.
fn project(home: &Path) -> PathBuf {
    let folder = home.join("work");
    std::fs::create_dir_all(&folder).unwrap();
    let git = Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(&folder)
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

fn messages_are_taken_back(shared: bool) {
    forget_other_agents();
    let home = tempfile::tempdir().unwrap();
    let root = home.path().canonicalize().unwrap();
    let file = project(&root);
    let mut session = Session::default();
    let mut chat = Chat::open_in(&root, None, shared);
    chat.idle(Outcome::None);
    let back = chat.conversation.capabilities().own.take_back.unwrap();
    assert_eq!(back.files, FileRule::Stay);

    chat.ask("Remember the fruit mango. Reply ok.");
    chat.until(|chat| chat.id().is_some());
    let id = chat.conversation.id().unwrap().clone();
    session.0 = Some(id.as_str().to_owned());
    chat.idle(Outcome::Completed);
    chat.ask_allowing(
        "Remember the fruit lemon. Then replace the text of plum.txt with just the word two by \
         apply_patch, ask for approval if needed.",
    );
    assert_eq!(read(&file), "two");
    chat.ask_allowing("Remember the fruit papaya. Reply ok.");
    let context = chat.conversation.context().unwrap();
    println!("# context: {context:?}");
    assert!(context.used > 1000 && context.used < context.total && context.total >= 100_000);

    let story = chat.story();
    let points = chat.points();
    println!("# points: {points:?}");
    let named = |name: &str| points.iter().position(|point| point.text.contains(name));
    assert_eq!(points.len(), 3);
    assert_eq!((named("mango"), named("lemon")), (Some(0), Some(1)));
    for point in &points {
        assert_eq!(point.scopes, [Scope::Conversation]);
        let item = chat.conversation.item(point.item.as_ref().unwrap());
        assert!(matches!(&item.unwrap().kind, ItemKind::User(_)) && point.sent.is_some());
    }
    let preview = chat.conversation.preview(&points[1].id).unwrap();
    chat.act(preview);
    chat.until(|chat| *chat.preview_of(&points[1].id) != Asked::Waiting);
    assert!(
        matches!(chat.conversation.preview_of(&points[1].id), Asked::Here(preview)
        if preview.files == Some(Vec::new()))
    );
    assert_eq!(chat.story(), story);

    let rewound = chat.take_back(&points[1]);
    println!("# {rewound:?}");
    assert!(rewound.is_complete());
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Changed, Part::NotAsked)
    );
    assert!(rewound.message.unwrap().text.contains("lemon"));
    assert_eq!(read(&file), "two");
    let shorter = chat.story();
    assert_eq!(shorter[..], story[..2]);

    // Codex has it at once, and does not know them any more.
    chat.connection.close(Duration::from_secs(5));
    let mut chat = Chat::open_in(&root, Some(id.clone()), shared);
    chat.idle(Outcome::None);
    assert_eq!(chat.story(), shorter);
    println!("# context when opened: {:?}", chat.conversation.context());
    chat.ask_allowing(WORDS);
    let said = chat.last_answer();
    println!("# {said}");
    assert!(said.contains("mango") && !said.contains("lemon") && !said.contains("papaya"));
    let story = chat.story();
    chat.connection.close(Duration::from_secs(5));
    let mut chat = Chat::open_in(&root, Some(id), shared);
    chat.idle(Outcome::None);
    assert_eq!(chat.story(), story);

    // All of it, and the conversation goes on.
    let points = chat.points();
    assert_eq!(points.len(), 2);
    let rewound = chat.take_back(&points[0]);
    println!("# all: {rewound:?}");
    assert!(rewound.is_complete());
    assert_eq!(chat.story(), Vec::<String>::new());
    assert_eq!(chat.points().len(), 0);
    chat.ask_allowing(WORDS);
    assert!(!chat.last_answer().contains("mango"));
    assert_eq!(chat.points().len(), 1);
    chat.connection.close(Duration::from_secs(5));
}

#[test]
#[ignore = "uses the installed Codex and its sign-in"]
fn messages_are_taken_back_and_files_stay() {
    messages_are_taken_back(false);
}

#[test]
#[ignore = "uses the installed Codex, its shared server and its sign-in"]
fn messages_are_taken_back_in_the_shared_server() {
    messages_are_taken_back(true);
}

fn a_branch_is_a_copy(shared: bool) {
    forget_other_agents();
    let home = tempfile::tempdir().unwrap();
    let root = home.path().canonicalize().unwrap();
    project(&root);
    let (mut session, mut copied) = (Session::default(), Session::default());
    let mut chat = Chat::open_in(&root, None, shared);
    chat.idle(Outcome::None);
    chat.ask("Remember the fruit mango. Reply ok.");
    chat.until(|chat| chat.id().is_some());
    let id = chat.conversation.id().unwrap().clone();
    session.0 = Some(id.as_str().to_owned());
    chat.idle(Outcome::Completed);
    let story = chat.story();

    let began = Instant::now();
    let action = chat.conversation.branch(None, Some("Made test".into()));
    chat.act(action.unwrap());
    chat.until(|chat| chat.changing().is_none());
    let branch = chat.conversation.take_branched().unwrap().unwrap();
    println!("# {branch:?} after {:?}", began.elapsed());
    copied.0 = Some(branch.conversation.as_str().to_owned());
    assert!(branch.conversation != id && branch.of.is_none());
    assert!(began.elapsed() < Duration::from_secs(4), "it was let go");

    // At once, while the original is open.
    let mut copy = Chat::open_in(&root, Some(branch.conversation.clone()), shared);
    copy.idle(Outcome::None);
    assert_eq!(copy.story(), story);
    println!("# title: {:?}", copy.conversation.title());
    copy.ask_allowing(&format!("Remember the fruit fig. {WORDS}"));
    assert!(copy.last_answer().contains("mango"));
    let longer = copy.story();
    copy.connection.close(Duration::from_secs(5));

    assert_eq!(chat.story(), story);
    chat.ask_allowing(WORDS);
    let said = chat.last_answer();
    assert!(said.contains("mango") && !said.contains("fig"));
    let story = chat.story();
    chat.connection.close(Duration::from_secs(5));
    for (id, story) in [(id, story), (branch.conversation, longer)] {
        let mut chat = Chat::open_in(&root, Some(id), shared);
        chat.idle(Outcome::None);
        assert_eq!(chat.story(), story);
        chat.connection.close(Duration::from_secs(5));
    }
}

#[test]
#[ignore = "uses the installed Codex and its sign-in"]
fn a_branch_opens_beside_the_original() {
    a_branch_is_a_copy(false);
}

#[test]
#[ignore = "uses the installed Codex, its shared server and its sign-in"]
fn a_branch_opens_in_the_shared_server() {
    a_branch_is_a_copy(true);
}

#[test]
#[ignore = "uses the installed Codex and its sign-in"]
fn a_list_of_tasks_is_one_list() {
    forget_other_agents();
    let home = tempfile::tempdir().unwrap();
    let root = home.path().canonicalize().unwrap();
    let mut session = Session::default();
    let mut chat = Chat::open(&root, None);
    chat.idle(Outcome::None);
    chat.ask(
        "Use your own tool for a list of tasks or todos and keep it up to date: put two tasks on it, \
         'Think of a fruit' and 'Name the fruit'. Begin and complete the first, then the second, \
         each with its own call of that tool. Run no command. Then reply with just the fruit.",
    );
    chat.until(|chat| chat.id().is_some());
    session.0 = Some(chat.conversation.id().unwrap().as_str().to_owned());
    chat.choose("allow");
    let lists = |chat: &Chat| -> Vec<Vec<StepState>> {
        let items = chat.conversation.items(None).iter();
        items
            .filter_map(|item| match &item.kind {
                ItemKind::Plan(plan) => Some(plan.steps.iter().map(|step| step.state).collect()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(lists(&chat), [[StepState::Done; 2]]);
    chat.connection.close(Duration::from_secs(5));
}
