//! The connections to Grok Build and Antigravity with the real programs. Each
//! test costs a few requests with the lowest effort and removes the
//! conversation it began.
//!
//! `cargo test -p made-chat --test acp_real -- --ignored --test-threads=1`
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command as Program;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use made_chat::*;

const LIMIT: Duration = Duration::from_secs(150);

/// A blue square of 32 by 32 pixels.
const PICTURE: &[u8] = include_bytes!("blue.png");

#[derive(Clone, Copy, PartialEq)]
enum Agent {
    Grok,
    Antigravity,
}
use Agent::{Antigravity, Grok};

impl Agent {
    fn program(self) -> PathBuf {
        home().join(match self {
            Grok => ".grok/bin/grok",
            Antigravity => ".local/bin/agy",
        })
    }

    fn allow(self) -> &'static str {
        match self {
            Grok => "allow-once",
            Antigravity => "allow",
        }
    }
}

struct Chat {
    agent: Agent,
    conversation: Conversation,
    connection: Box<dyn Connection>,
    events: Receiver<Event>,
}

/// Removes one conversation with the agent's own command, and nothing else.
struct Cleanup(Agent, String);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let Self(agent, id) = self;
        assert!(id.len() == 36 && !id.contains(['/', '.']));
        let mut command = Program::new(agent.program());
        match agent {
            Grok => command.args(["sessions", "delete", id]),
            Antigravity => command.args(["conversations", "clean", "--yes", id]),
        };
        println!("removed: {:?}", command.output().map(|done| done.status));
        if *agent == Antigravity {
            let left = home().join(".gemini/antigravity-cli/brain").join(id);
            let _ = std::fs::remove_dir_all(left);
        }
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").unwrap().into()
}

/// As Made starts, not as a child of an agent.
fn forget_other_agents() {
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy().into_owned();
        let foreign = ["CLAUDE", "ANTHROPIC", "AI_AGENT", "CODEX", "GROK", "MADE_"];
        if foreign.iter().any(|prefix| name.starts_with(prefix)) {
            std::env::remove_var(name);
        }
    }
}

fn folder() -> (PathBuf, tempfile::TempDir) {
    let folder = tempfile::tempdir().unwrap();
    (folder.path().canonicalize().unwrap(), folder)
}

impl Chat {
    fn open(agent: Agent, folder: &Path, conversation: Option<ConversationId>) -> Self {
        forget_other_agents();
        let (sender, events) = channel();
        let mut options = vec![
            (OptionKind::Effort, "low".into()),
            (OptionKind::Permission, "default".into()),
        ];
        if agent == Antigravity {
            options.insert(0, (OptionKind::Model, "gemini-helium".into()));
        }
        let open = Open {
            program: agent.program(),
            arguments: Vec::new(),
            folder: folder.to_owned(),
            environment: Vec::new(),
            conversation,
            branch: None,
            options,
        };
        let connect = match agent {
            Grok => acp::grok::open,
            Antigravity => acp::antigravity::open,
        };
        Self {
            agent,
            conversation: Conversation::new(),
            connection: connect(open, sender, Arc::new(|_| {})).unwrap(),
            events,
        }
    }

    fn new(agent: Agent, folder: &Path) -> (Self, Cleanup) {
        let mut chat = Self::open(agent, folder, None);
        chat.idle(Outcome::None);
        let id = chat.conversation.id().unwrap().as_str().to_owned();
        let cleanup = Cleanup(agent, id);
        chat.until(|chat| {
            let current = |kind| chat.option(kind).and_then(|option| option.current.clone());
            current(OptionKind::Effort) == Some("low".into())
                && current(OptionKind::Permission) == Some("default".into())
        });
        (chat, cleanup)
    }

    #[track_caller]
    fn until(&mut self, wanted: impl Fn(&Conversation) -> bool) {
        let deadline = Instant::now() + LIMIT;
        while !wanted(&self.conversation) {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(event) = self.events.recv_timeout(left) else {
                panic!("did not happen: {:?}", self.conversation);
            };
            if !matches!(
                event,
                Event::Append { .. } | Event::Commands(_) | Event::Options(_)
            ) {
                println!("{event:?}");
            }
            self.conversation.apply(event);
        }
    }

    fn act(&mut self, action: Action) {
        self.conversation.dispatch(&*self.connection, action);
    }

    fn send(&mut self, prompt: Prompt) {
        let id = self.conversation.enqueue(prompt);
        let action = self.conversation.prompt_now(id).unwrap();
        self.act(action);
        self.until(|chat| chat.queue().is_empty());
    }

    fn ask(&mut self, text: &str) {
        println!("# {text}");
        self.send(Prompt {
            text: text.into(),
            ..Prompt::default()
        });
    }

    fn answer(&mut self, answer: Answer) {
        let ticket = self.conversation.requests()[0].ticket();
        let action = self.conversation.answer(ticket, answer).unwrap();
        self.act(action);
    }

    fn choose(&mut self, choice: &str, reason: Option<&str>) {
        self.answer(Answer::Choice {
            choice: choice.into(),
            reason: reason.map(Text::from),
        });
    }

    #[track_caller]
    fn idle(&mut self, outcome: Outcome) {
        self.until(|chat| matches!(chat.activity(), Activity::Idle(_)));
        let notices = self
            .conversation
            .items(None)
            .iter()
            .filter_map(|item| match &item.kind {
                ItemKind::Notice(notice) => Some(notice.text.as_str()),
                _ => None,
            });
        let notices: Vec<_> = notices.collect();
        let activity = self.conversation.activity();
        assert_eq!(*activity, Activity::Idle(outcome), "{notices:?}");
    }

    /// Waits for the end of the answer; everything asked for is allowed.
    fn allow_all(&mut self) {
        loop {
            self.until(|chat| {
                chat.needs_attention() || matches!(chat.activity(), Activity::Idle(_))
            });
            if !self.conversation.needs_attention() {
                break;
            }
            self.choose(self.agent.allow(), None);
        }
        self.idle(Outcome::Completed);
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

    #[track_caller]
    fn has_plausible_context(&self) {
        let context = self.conversation.context().unwrap();
        println!("# context: {context:?}");
        assert!(context.used > 1000 && context.used < context.total);
        assert!(context.total >= 100_000);
    }

    fn last_tool(&self) -> &Item {
        let mut items = self.conversation.items(None).iter().rev();
        items
            .find(|item| matches!(item.kind, ItemKind::Tool(_)))
            .expect("a call")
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

    /// What of the conversation has to be the same when it is opened again.
    fn story(&self) -> Vec<String> {
        let items = self.conversation.items(None).iter();
        items
            .filter_map(|item| match &item.kind {
                ItemKind::User(message) => Some(format!(
                    "user {} {} {}",
                    message.text.as_str(),
                    message.images.len(),
                    message.mentions.len(),
                )),
                ItemKind::Answer(answer) => Some(format!("answer {}", answer.text.as_str())),
                ItemKind::Tool(tool) => Some(format!(
                    "{:?} {} {}",
                    item.state,
                    tool.output.head(),
                    tool.changes.len()
                )),
                ItemKind::Question(asked) => {
                    Some(format!("{:?} {}", item.state, asked.replies.len()))
                }
                ItemKind::Plan(plan) => Some(format!("plan {:?} {}", item.state, plan.steps.len())),
                _ => None,
            })
            .collect()
    }
}

fn from_beginning_to_opening_again(agent: Agent) {
    let (folder, _temp) = folder();
    let (mut chat, _cleanup) = Chat::new(agent, &folder);
    let id = chat.conversation.id().unwrap().clone();
    chat.until(|chat| chat.commands().len() > 5);

    // Approved.
    chat.ask(
        "Run this exact shell command and then reply ok: echo plum > made-one.txt && echo done",
    );
    chat.until(|chat| chat.needs_attention());
    chat.choose(agent.allow(), None);
    chat.idle(Outcome::Completed);
    assert_eq!(chat.last_tool().state, ItemState::Done);
    let made = folder.join("made-one.txt");
    assert_eq!(std::fs::read_to_string(&made).unwrap().trim(), "plum");

    // Refused.
    chat.ask("Run this exact shell command, once: echo plum > made-two.txt . If it is refused, just reply ok.");
    chat.until(|chat| chat.needs_attention());
    let refuse = {
        let request = &chat.conversation.requests()[0];
        let refuse = request
            .choices()
            .find(|choice| choice.effect == Effect::Refuse);
        refuse.unwrap().id.clone()
    };
    chat.choose(refuse.as_str(), None);
    chat.until(|chat| matches!(chat.activity(), Activity::Idle(_)));
    println!("# after a refusal: {:?}", chat.conversation.activity());
    assert_eq!(chat.last_tool().state, ItemState::Refused);
    assert!(!folder.join("made-two.txt").exists());

    // A question.
    chat.ask(
        "Ask me with your question tool which fruit I like, with the options Fig and Plum. \
         Then reply with just my answer.",
    );
    chat.until(|chat| chat.needs_attention());
    let reply = {
        let RequestKind::Questions(asked) = &chat.conversation.requests()[0].kind else {
            panic!("no question");
        };
        let question = &asked.questions[0];
        let plum = question
            .options
            .iter()
            .find(|option| option.label.contains("Plum"));
        Reply {
            question: question.id.clone(),
            selected: vec![plum.unwrap().id.clone()],
            written: None,
        }
    };
    chat.answer(Answer::Replies(vec![reply]));
    chat.idle(Outcome::Completed);
    assert!(chat.last_answer().contains("plum"));

    // An image and a file.
    chat.send(Prompt {
        text: "Without tools: which colour is this image, and what is the name of @made-one.txt ?"
            .into(),
        mentions: vec![Mention {
            path: made.clone().into(),
            folder: false,
            at: 67..80,
        }],
        images: vec![Image {
            source: ImageSource::Data {
                media_type: "image/png".into(),
                bytes: PICTURE.into(),
            },
            name: None,
        }],
        ..Prompt::default()
    });
    chat.allow_all();
    assert!(chat.last_answer().contains("blue"));

    // Stopped, and going on after it.
    chat.ask("Count from one to three hundred in words, one per line, without tools.");
    chat.until(|chat| {
        matches!(chat.items(None).back().map(|item| &item.kind),
            Some(ItemKind::Answer(text)) if text.text.len() > 20)
    });
    let stop = chat.conversation.stop().unwrap();
    chat.act(stop);
    chat.idle(Outcome::Stopped);
    chat.ask("/usage is no command here, just text. Reply with just the word fig.");
    chat.idle(Outcome::Completed);
    assert!(chat.last_answer().contains("fig"));

    let story = chat.story();
    let began = Instant::now();
    chat.connection.close(Duration::from_secs(5));
    println!("# closed after {:?}", began.elapsed());

    let mut chat = Chat::open(agent, &folder, Some(id));
    chat.idle(Outcome::None);
    let again = chat.story();
    for line in &story {
        println!("before {line:.90?}");
    }
    for line in &again {
        println!("after  {line:.90?}");
    }
    // The answer that was stopped may be stored up to its last whole part, and
    // not every agent keeps what was answered or sent beside the text.
    let same = |story: &[String]| -> Vec<String> {
        let long = |text: &&String| !(text.starts_with("answer") && text.contains("seven"));
        story.iter().filter(long).cloned().collect()
    };
    assert_eq!(same(&story).len(), same(&again).len());
    chat.connection.close(Duration::from_secs(5));
}

fn sleeps() -> bool {
    let list = Program::new("pgrep").args(["-f", "sleep 6143$"]).output();
    !list.unwrap().stdout.is_empty()
}

#[test]
#[ignore = "uses the installed Grok Build and its sign-in"]
fn grok_from_beginning_to_opening_again() {
    from_beginning_to_opening_again(Grok);
}

#[test]
#[ignore = "uses the installed Antigravity and its sign-in"]
fn antigravity_from_beginning_to_opening_again() {
    from_beginning_to_opening_again(Antigravity);
}

#[test]
#[ignore = "uses the installed Grok Build and its sign-in"]
fn grok_works_in_the_background_and_plans() {
    let (folder, _temp) = folder();
    let (mut chat, _cleanup) = Chat::new(Grok, &folder);
    chat.ask(
        "Start one general-purpose subagent in the foreground that only replies with the word \
         plum. Load no skill for it. Then reply ok.",
    );
    chat.allow_all();
    let task = chat.conversation.tasks()[0].clone();
    assert_eq!(
        (task.kind, task.state),
        (TaskKind::Subagent, TaskState::Done)
    );
    assert!(!chat.conversation.items(Some(&task.id)).is_empty());

    // In this mode nothing is asked, and afterwards it is again.
    for (mode, asks) in [("bypassPermissions", false), ("default", true)] {
        let set = chat
            .conversation
            .set_option(OptionKind::Permission, &mode.into());
        chat.act(set.unwrap());
        chat.ask(&format!(
            "Run this exact shell command and reply ok: echo x > made-{asks}.txt"
        ));
        chat.until(|chat| chat.needs_attention() || matches!(chat.activity(), Activity::Idle(_)));
        assert_eq!(chat.conversation.needs_attention(), asks);
        chat.allow_all();
    }

    let set = chat
        .conversation
        .set_option(OptionKind::Mode, &"plan".into());
    chat.act(set.unwrap());
    chat.ask(
        "Plan, in one line and without any research or question, to reply with the word pear. \
         Submit the plan for approval, then carry it out.",
    );
    chat.until(|chat| chat.needs_attention());
    assert!(matches!(
        chat.conversation.requests()[0].kind,
        RequestKind::Plan(_)
    ));
    chat.choose("approve", None);
    chat.allow_all();
    assert_eq!(
        chat.conversation.option(OptionKind::Mode).unwrap().current,
        Some("default".into())
    );

    chat.ask(
        "Run in the background exactly: echo started; sleep 6143 . Then reply ok without waiting.",
    );
    chat.allow_all();
    let task = chat.conversation.tasks()[1].id.clone();
    chat.act(Action::Follow {
        task: task.clone(),
        open: true,
    });
    chat.until(|chat| chat.tasks()[1].output.head() == "started\n");
    assert!(sleeps());
    let stop = chat.conversation.stop_task(&task).unwrap();
    chat.act(stop);
    chat.until(|chat| chat.tasks()[1].state == TaskState::Stopped);
    chat.until(|chat| matches!(chat.activity(), Activity::Idle(_)));
    assert!(!sleeps());
    chat.ask("Do that once more.");
    chat.allow_all();
    assert!(sleeps());
    let began = Instant::now();
    chat.connection.close(Duration::from_secs(4));
    println!("# closed after {:?}", began.elapsed());
    assert!(began.elapsed() < Duration::from_millis(4500));
    assert!(!sleeps());
}

fn keeps_a_list_of_tasks(agent: Agent) {
    let (folder, _temp) = folder();
    let (mut chat, _cleanup) = Chat::new(agent, &folder);
    chat.ask(
        "Use your own tool for a list of tasks or todos and keep it up to date: put two tasks on it, \
         'Think of a fruit' and 'Name the fruit'. Begin and complete the first, then the second, \
         each with its own call of that tool. Run no command. Then reply with just the fruit.",
    );
    chat.allow_all();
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
    let id = chat.conversation.id().unwrap().clone();
    chat.connection.close(Duration::from_secs(5));

    let mut chat = Chat::open(agent, &folder, Some(id));
    chat.idle(Outcome::None);
    assert_eq!(lists(&chat), [[StepState::Done; 2]]);
    chat.connection.close(Duration::from_secs(5));
}

#[test]
#[ignore = "uses the installed Grok Build and its sign-in"]
fn grok_keeps_a_list_of_tasks() {
    keeps_a_list_of_tasks(Grok);
}

#[test]
#[ignore = "uses the installed Antigravity and its sign-in"]
fn antigravity_keeps_a_list_of_tasks() {
    keeps_a_list_of_tasks(Antigravity);
}

#[test]
#[ignore = "uses the installed Antigravity and its sign-in"]
fn antigravity_works_in_the_background() {
    let (folder, _temp) = folder();
    let (mut chat, _cleanup) = Chat::new(Antigravity, &folder);
    chat.ask(
        "Run exactly this shell command as a background command, without waiting for it: \
         echo started; sleep 6143 . Then reply ok at once.",
    );
    chat.until(|chat| chat.needs_attention());
    chat.choose("allow", None);
    chat.until(|chat| {
        matches!(
            chat.items(None).back().map(|item| &item.kind),
            Some(ItemKind::Answer(_))
        )
    });
    // The answer lasts as long as the command.
    assert_eq!(*chat.conversation.activity(), Activity::Working);
    assert_eq!(chat.last_tool().state, ItemState::Running);
    assert!(sleeps());
    let began = Instant::now();
    chat.connection.close(Duration::from_secs(4));
    println!("# closed after {:?}", began.elapsed());
    assert!(began.elapsed() < Duration::from_millis(4500));
    assert!(!sleeps());
}

#[test]
#[ignore = "uses the installed programs"]
fn a_conversation_that_is_missing_is_not_replaced() {
    let (folder, _temp) = folder();
    let missing = "00000000-0000-4000-8000-000000000000";
    for agent in [Grok, Antigravity] {
        let mut chat = Chat::open(agent, &folder, Some(missing.into()));
        chat.until(|chat| matches!(chat.activity(), Activity::Ended(_)));
        assert!(matches!(chat.conversation.activity(),
            Activity::Ended(error) if *error.reason() == Reason::NotFound));
    }
}

/// A Git project with the one file `plum.txt`.
fn project(folder: &Path) -> PathBuf {
    let git = Program::new("git")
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

#[test]
#[ignore = "uses the installed Grok Build and its sign-in"]
fn grok_takes_messages_back_and_files_stay() {
    let (folder, _temp) = folder();
    let file = project(&folder);
    let (mut chat, _cleanup) = Chat::new(Grok, &folder);
    let id = chat.conversation.id().unwrap().clone();
    let back = chat.conversation.capabilities().own.take_back.unwrap();
    assert_eq!(back.files, FileRule::Stay);
    chat.ask("Remember the fruit mango. Reply ok.");
    chat.allow_all();
    chat.ask(
        "Remember the fruit lemon. Then replace the text of plum.txt with just the word two, \
         with your tools for files and not with the shell.",
    );
    chat.allow_all();
    assert_eq!(read(&file), "two");
    chat.ask("Remember the fruit papaya. Reply ok.");
    chat.allow_all();
    chat.has_plausible_context();

    let story = chat.story();
    let points = chat.points();
    println!("# points: {points:?}");
    assert_eq!(points.len(), 3);
    assert!(points[1].text.contains("lemon") && points[1].scopes == [Scope::Conversation]);
    assert!(points.iter().all(|point| point.sent.is_some()));
    assert_eq!(chat.story(), story);

    let rewound = chat.take_back(&points[1]);
    println!("# {rewound:?}");
    assert!(rewound.is_complete());
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Changed, Part::NotAsked)
    );
    let words = rewound.message.unwrap().text;
    assert!(words.starts_with("Remember the fruit lemon") && words.ends_with("the shell."));
    assert_eq!(read(&file), "two");
    let shorter = chat.story();
    println!("# {shorter:?}");
    assert_eq!(shorter[..], story[..2]);

    chat.ask(WORDS);
    chat.allow_all();
    let said = chat.last_answer();
    println!("# {said}");
    assert!(said.contains("mango") && !said.contains("lemon") && !said.contains("papaya"));
    let story = chat.story();
    assert_eq!(chat.points().len(), 2);
    chat.connection.close(Duration::from_secs(5));

    let mut chat = Chat::open(Grok, &folder, Some(id.clone()));
    chat.idle(Outcome::None);
    assert_eq!(chat.story(), story);
    println!("# context when opened: {:?}", chat.conversation.context());

    // All of it.
    let points = chat.points();
    assert_eq!(points.len(), 2);
    let rewound = chat.take_back(&points[0]);
    println!("# all: {rewound:?}");
    assert!(rewound.is_complete());
    assert_eq!(chat.story(), Vec::<String>::new());
    chat.connection.close(Duration::from_secs(5));
    let mut chat = Chat::open(Grok, &folder, Some(id));
    chat.idle(Outcome::None);
    assert_eq!(chat.story(), Vec::<String>::new());
    chat.connection.close(Duration::from_secs(5));
}

fn a_branch_is_a_copy(agent: Agent) {
    let (folder, _temp) = folder();
    project(&folder);
    let (mut chat, _cleanup) = Chat::new(agent, &folder);
    let id = chat.conversation.id().unwrap().clone();
    chat.ask("Remember the fruit mango. Reply ok.");
    chat.allow_all();
    chat.has_plausible_context();
    let story = chat.story();

    let began = Instant::now();
    let branch = chat.conversation.branch(None, None).unwrap();
    chat.act(branch);
    chat.until(|chat| chat.changing().is_none());
    let branch = chat.conversation.take_branched().unwrap().unwrap();
    println!("# {branch:?} after {:?}", began.elapsed());
    let copied = branch.conversation;
    assert!(copied != id && branch.of.is_none());
    let _copied = Cleanup(agent, copied.as_str().to_owned());

    // At once, while the original is open.
    let mut copy = Chat::open(agent, &folder, Some(copied.clone()));
    copy.idle(Outcome::None);
    assert_eq!(copy.story(), story);
    copy.ask(&format!("Remember the fruit fig. {WORDS}"));
    copy.allow_all();
    assert!(copy.last_answer().contains("mango"));
    let longer = copy.story();
    copy.connection.close(Duration::from_secs(5));

    assert_eq!(chat.story(), story);
    chat.ask(WORDS);
    chat.allow_all();
    let said = chat.last_answer();
    println!("# {said}");
    assert!(said.contains("mango") && !said.contains("fig"));
    let story = chat.story();
    chat.connection.close(Duration::from_secs(5));
    for (id, story) in [(id, story), (copied, longer)] {
        let mut chat = Chat::open(agent, &folder, Some(id));
        chat.idle(Outcome::None);
        assert_eq!(chat.story(), story);
        chat.connection.close(Duration::from_secs(5));
    }
}

#[test]
#[ignore = "uses the installed Grok Build and its sign-in"]
fn grok_branches() {
    a_branch_is_a_copy(Grok);
}

#[test]
#[ignore = "uses the installed Antigravity and its sign-in"]
fn antigravity_branches_and_takes_nothing_back() {
    let (folder, _temp) = folder();
    let (mut chat, cleanup) = Chat::new(Antigravity, &folder);
    assert_eq!(chat.conversation.capabilities().own.take_back, None);
    assert_eq!(chat.conversation.typed("/rewind"), Typed::OnlyThere);
    assert_eq!(chat.conversation.list_points(), None);
    // The last gate: nothing reaches the model.
    let id = chat.conversation.enqueue(Prompt {
        text: "/undo".into(),
        ..Prompt::default()
    });
    let action = chat.conversation.prompt_now(id).unwrap();
    chat.act(action);
    assert!(!chat.conversation.is_working());
    chat.connection.close(Duration::from_secs(5));
    drop(cleanup);
    a_branch_is_a_copy(Antigravity);
}
