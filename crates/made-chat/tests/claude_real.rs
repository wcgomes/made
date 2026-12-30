//! The connection to Claude Code with the real program. Each test costs a few
//! requests to the smallest model and removes the conversation it began.
//!
//! `cargo test -p made-chat --test claude_real -- --ignored --test-threads=1`
//!
//! `MADE_TEST_FOLDER` names an existing folder to work in instead of a new
//! one. Claude Code keeps an entry for each folder it was used in.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use made_chat::*;

const LIMIT: Duration = Duration::from_secs(120);

/// A blue square of 32 by 32 pixels.
const PICTURE: &[u8] = include_bytes!("blue.png");

struct Chat {
    conversation: Conversation,
    connection: Box<dyn Connection>,
    events: Receiver<Event>,
    folder: PathBuf,
}

/// Removes what Claude Code stored about one conversation, and nothing else.
struct Cleanup(String);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let id = &self.0;
        assert!(id.len() == 36);
        let data = std::env::var_os("CLAUDE_CONFIG_DIR").map_or_else(
            || Path::new(&std::env::var_os("HOME").unwrap()).join(".claude"),
            PathBuf::from,
        );
        for project in std::fs::read_dir(data.join("projects")).unwrap().flatten() {
            let _ = std::fs::remove_file(project.path().join(format!("{id}.jsonl")));
            let _ = std::fs::remove_dir_all(project.path().join(id));
        }
        for kind in ["file-history", "session-env"] {
            let _ = std::fs::remove_dir_all(data.join(kind).join(id));
        }
    }
}

/// As Made starts, not as a child of an agent.
fn forget_other_agents() {
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy().into_owned();
        let foreign = ["CLAUDE", "ANTHROPIC", "AI_AGENT", "MADE_BROWSER"];
        if foreign.iter().any(|prefix| name.starts_with(prefix)) {
            std::env::remove_var(name);
        }
    }
}

fn folder() -> (PathBuf, Option<tempfile::TempDir>) {
    if let Some(folder) = std::env::var_os("MADE_TEST_FOLDER") {
        return (folder.into(), None);
    }
    let folder = tempfile::tempdir().unwrap();
    (folder.path().canonicalize().unwrap(), Some(folder))
}

impl Chat {
    fn open(folder: &Path, conversation: Option<ConversationId>) -> Self {
        Self::open_branch(folder, conversation, None)
    }

    fn open_branch(
        folder: &Path,
        conversation: Option<ConversationId>,
        branch: Option<BranchOf>,
    ) -> Self {
        forget_other_agents();
        let program = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|folder| folder.join("claude"))
            .find(|program| program.is_file())
            .expect("claude is installed");
        let (sender, events) = channel();
        let open = Open {
            program,
            arguments: Vec::new(),
            folder: folder.to_owned(),
            environment: Vec::new(),
            conversation,
            branch,
            options: vec![
                (OptionKind::Model, "haiku".into()),
                (OptionKind::Effort, "low".into()),
                (OptionKind::Permission, "default".into()),
            ],
        };
        Self {
            conversation: Conversation::new(),
            connection: claude::open(open, sender, Arc::new(|_| {})).unwrap(),
            events,
            folder: folder.to_owned(),
        }
    }

    #[track_caller]
    fn until(&mut self, wanted: impl Fn(&Conversation) -> bool) {
        let deadline = Instant::now() + LIMIT;
        while !wanted(&self.conversation) {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok(event) = self.events.recv_timeout(left) else {
                panic!("did not happen: {:?}", self.conversation);
            };
            println!("{event:?}");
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
        self.send(Prompt {
            text: text.into(),
            ..Prompt::default()
        });
    }

    /// Asks and allows everything until the answer is complete.
    #[track_caller]
    fn ask_allowing(&mut self, text: &str) {
        self.ask(text);
        loop {
            self.until(|chat| {
                chat.needs_attention() || matches!(chat.activity(), Activity::Idle(_))
            });
            if !self.conversation.needs_attention() {
                break;
            }
            self.choose("allow");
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
    fn preview(&mut self, point: &Point) -> Preview {
        let preview = self.conversation.preview(&point.id).unwrap();
        self.act(preview);
        self.until(|chat| *chat.preview_of(&point.id) != Asked::Waiting);
        let Asked::Here(preview) = self.conversation.preview_of(&point.id) else {
            panic!("{:?}", self.conversation.preview_of(&point.id));
        };
        preview.clone()
    }

    #[track_caller]
    fn take_back(&mut self, point: &Point, scope: Scope) -> Rewound {
        let action = self.conversation.take_back(&point.id, scope).unwrap();
        self.act(action);
        self.until(|chat| chat.changing().is_none());
        self.conversation.take_rewound().expect("what became of it")
    }

    #[track_caller]
    fn branch(&mut self, name: Option<&str>) -> Branch {
        let action = self.conversation.branch(None, name.map(Text::from));
        self.act(action.unwrap());
        self.until(|chat| chat.changing().is_none());
        self.conversation.take_branched().unwrap().unwrap()
    }

    #[track_caller]
    fn has_plausible_context(&mut self) {
        self.until(|chat| chat.context().is_some());
        let context = self.conversation.context().unwrap();
        println!("# context: {context:?}");
        assert!(context.used > 1000 && context.used < context.total);
        assert!(context.total >= 100_000);
    }

    fn answer(&mut self, answer: Answer) {
        let ticket = self.conversation.requests()[0].ticket();
        let action = self.conversation.answer(ticket, answer).unwrap();
        self.act(action);
    }

    fn choose(&mut self, choice: &str) {
        self.answer(Answer::Choice {
            choice: choice.into(),
            reason: None,
        });
    }

    #[track_caller]
    fn idle(&mut self, outcome: Outcome) {
        self.until(|chat| matches!(chat.activity(), Activity::Idle(_)));
        assert_eq!(*self.conversation.activity(), Activity::Idle(outcome));
    }

    fn tools(&self) -> Vec<&Item> {
        let items = self.conversation.items(None).iter();
        items
            .filter(|item| matches!(item.kind, ItemKind::Tool(_)))
            .collect()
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
                    "user {} {}",
                    message.text.as_str(),
                    message.images.len()
                )),
                ItemKind::Answer(answer) => Some(format!("answer {}", answer.text.as_str())),
                ItemKind::Tool(tool) => Some(format!("{:?} {}", item.state, tool.output.head())),
                ItemKind::Question(asked) => {
                    Some(format!("{:?} {}", item.state, asked.replies.len()))
                }
                _ => None,
            })
            .collect()
    }
}

#[test]
#[ignore = "uses the installed Claude Code and its sign-in"]
fn a_conversation_from_its_beginning_to_opening_it_again() {
    let (folder, _temp) = folder();
    let mut chat = Chat::open(&folder, None);
    chat.idle(Outcome::None);
    let id = chat.conversation.id().unwrap().clone();
    let _cleanup = Cleanup(id.as_str().to_owned());
    assert!(chat.conversation.commands().len() > 5);
    chat.until(|chat| {
        let current = |kind| chat.option(kind).and_then(|option| option.current.clone());
        current(OptionKind::Model) == Some("haiku".into())
            && current(OptionKind::Effort) == Some("low".into())
    });

    // An answer, and a message during it.
    chat.ask("Count from one to forty in words, one per line.");
    chat.until(|chat| {
        chat.items(None)
            .iter()
            .any(|item| matches!(&item.kind, ItemKind::Answer(text) if !text.text.is_empty()))
    });
    chat.ask("Then also say the word pear.");
    chat.idle(Outcome::Completed);
    assert!(chat.last_answer().contains("pear"));

    // Approved and refused.
    chat.ask("Run with Bash exactly: echo plum > made-one.txt && echo done. Then reply ok.");
    chat.until(|chat| chat.needs_attention());
    chat.choose("allow");
    chat.idle(Outcome::Completed);
    assert_eq!(chat.tools().last().unwrap().state, ItemState::Done);
    let made = chat.folder.join("made-one.txt");
    assert_eq!(std::fs::read_to_string(&made).unwrap().trim(), "plum");
    let _ = std::fs::remove_file(&made);
    chat.ask("Run with Bash exactly: echo plum > made-two.txt. If that is refused, reply ok.");
    chat.until(|chat| chat.needs_attention());
    chat.choose("refuse");
    chat.idle(Outcome::Completed);
    assert_eq!(chat.tools().last().unwrap().state, ItemState::Refused);
    assert!(!chat.folder.join("made-two.txt").exists());

    // A question.
    chat.ask(
        "Ask me with the AskUserQuestion tool which fruit I like, with the options Fig and Plum. \
         Then reply with just my answer.",
    );
    chat.until(|chat| chat.needs_attention());
    let RequestKind::Questions(asked) = &chat.conversation.requests()[0].kind else {
        panic!("no question");
    };
    let question = asked.questions[0].id.clone();
    chat.answer(Answer::Replies(vec![Reply {
        question,
        selected: vec!["1".into()],
        written: None,
    }]));
    chat.idle(Outcome::Completed);
    assert!(chat.last_answer().contains("plum"));

    // An image.
    chat.send(Prompt {
        text: "Which colour is this? One word.".into(),
        images: vec![Image {
            source: ImageSource::Data {
                media_type: "image/png".into(),
                bytes: PICTURE.into(),
            },
            name: None,
        }],
        ..Prompt::default()
    });
    chat.idle(Outcome::Completed);
    assert!(chat.last_answer().contains("blue"));

    // Stopped, and going on after it.
    chat.ask("Count from one to three hundred in words, one per line.");
    chat.until(|chat| {
        matches!(chat.items(None).back().map(|item| &item.kind),
            Some(ItemKind::Answer(text)) if text.text.len() > 20)
    });
    let stop = chat.conversation.stop().unwrap();
    chat.act(stop);
    chat.idle(Outcome::Stopped);
    chat.ask("Reply with just the word fig.");
    chat.idle(Outcome::Completed);
    assert!(chat.last_answer().contains("fig"));

    let story = chat.story();
    let began = Instant::now();
    chat.connection.close(Duration::from_secs(5));
    println!("closed after {:?}", began.elapsed());

    let mut chat = Chat::open(&folder, Some(id));
    chat.idle(Outcome::None);
    while chat.conversation.older(None) == Older::Yes {
        let load = chat.conversation.load_older(None).unwrap();
        chat.act(load);
        chat.until(|chat| chat.older(None) != Older::Loading);
    }
    let again = chat.story();
    for (before, after) in story.iter().zip(&again) {
        println!("{before:.60?}\n  {after:.60?}");
    }
    // The answer that was stopped may be stored up to its last whole part.
    let same = |story: &[String]| -> Vec<String> {
        let long = |text: &&String| !(text.starts_with("answer") && text.contains("seven"));
        story.iter().filter(long).cloned().collect()
    };
    assert_eq!(same(&story), same(&again));
    chat.connection.close(Duration::from_secs(5));
}

#[test]
#[ignore = "uses the installed Claude Code and its sign-in"]
fn background_work_is_watched_and_ends_with_the_connection() {
    let (folder, _temp) = folder();
    let mut chat = Chat::open(&folder, None);
    chat.idle(Outcome::None);
    let _cleanup = Cleanup(chat.conversation.id().unwrap().as_str().to_owned());
    chat.ask(
        "Run with Bash and run_in_background true: echo started; sleep 613. \
         Then start one general-purpose subagent in the foreground that only replies with the \
         word plum. Then reply ok.",
    );
    chat.until(|chat| chat.tasks().len() == 2 && matches!(chat.activity(), Activity::Idle(_)));
    let subagent = |task: &&Task| task.kind == TaskKind::Subagent;
    let task = chat.conversation.tasks().iter().find(subagent).unwrap();
    assert_eq!(task.state, TaskState::Done);
    assert!(!chat.conversation.items(Some(&task.id)).is_empty());
    let command = |task: &&Task| task.kind != TaskKind::Subagent;
    let task = chat.conversation.tasks().iter().find(command).unwrap();
    assert_eq!(task.state, TaskState::Running);
    let id = task.id.clone();
    chat.act(Action::Follow {
        task: id.clone(),
        open: true,
    });
    let watched = id.clone();
    chat.until(move |chat| chat.task(&watched).unwrap().output.head() == "started\n");
    let sleeps = || {
        let list = std::process::Command::new("pgrep")
            .args(["-f", "sleep 613$"])
            .output();
        !list.unwrap().stdout.is_empty()
    };
    assert!(sleeps());
    let began = Instant::now();
    chat.connection.close(Duration::from_secs(4));
    println!("closed after {:?}", began.elapsed());
    assert!(began.elapsed() < Duration::from_millis(4500));
    assert!(!sleeps());
}

/// Needs the sign-in of a plan with quotas. It sends no message.
#[test]
#[ignore = "uses the installed Claude Code and its sign-in"]
fn the_quota_of_the_plan_is_told_before_the_first_message() {
    let (folder, _temp) = folder();
    let mut chat = Chat::open(&folder, None);
    chat.until(|chat| {
        chat.provider_usage()
            .is_some_and(|usage| !usage.windows.is_empty())
    });
    let usage = chat.conversation.provider_usage().unwrap();
    assert!(usage.plan.is_some());
    let known = |id: &str| usage.windows.iter().any(|window| window.id == id);
    assert!(known("five_hour") && known("seven_day"));
    chat.connection.close(Duration::from_secs(5));
}

#[test]
#[ignore = "uses the installed Claude Code"]
fn a_conversation_that_is_missing_is_not_replaced() {
    let (folder, _temp) = folder();
    let missing = "00000000-0000-4000-8000-000000000000";
    let mut chat = Chat::open(&folder, Some(missing.into()));
    chat.until(|chat| matches!(chat.activity(), Activity::Ended(_)));
    assert!(matches!(chat.conversation.activity(),
        Activity::Ended(error) if *error.reason() == Reason::NotFound));
}

/// A Git project with the one file `plum.txt`.
fn project(folder: &Path) -> PathBuf {
    let git = std::process::Command::new("git")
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

/// What Claude Code stored of a conversation.
fn stored(id: &ConversationId) -> Option<Vec<u8>> {
    let projects = Path::new(&std::env::var_os("HOME").unwrap()).join(".claude/projects");
    let name = format!("{}.jsonl", id.as_str());
    let mut projects = std::fs::read_dir(projects).unwrap().flatten();
    projects.find_map(|project| std::fs::read(project.path().join(&name)).ok())
}

const WORDS: &str = "Without tools: list every fruit that I named in my messages so far, except \
                     in names of files. Name nothing else.";

#[test]
#[ignore = "uses the installed Claude Code and its sign-in"]
fn messages_and_files_are_taken_back() {
    let (folder, _temp) = folder();
    let file = project(&folder);
    let mut chat = Chat::open(&folder, None);
    chat.idle(Outcome::None);
    let id = chat.conversation.id().unwrap().clone();
    let _cleanup = Cleanup(id.as_str().to_owned());

    chat.ask_allowing("Remember the fruit mango. Reply ok.");
    chat.ask_allowing(
        "Remember the fruit lemon. Then replace the text of plum.txt with just the word two, \
         with your tools for files and not with Bash.",
    );
    assert_eq!(read(&file), "two");
    chat.ask_allowing("Remember the fruit papaya. Reply ok.");
    chat.has_plausible_context();

    let story = chat.story();
    let points = chat.points();
    let texts: Vec<_> = points.iter().map(|point| point.text.as_str()).collect();
    assert_eq!(points.len(), 3, "{texts:?}");
    assert!(texts[1].contains("lemon") && points.iter().all(|point| point.sent.is_some()));
    assert_eq!(points[0].scopes, [Scope::Files]);
    let all = [Scope::Both, Scope::Conversation, Scope::Files];
    assert_eq!(points[1].scopes, all);
    assert_eq!(points[2].scopes, all);

    // Asking changes nothing, and tells the file.
    let preview = chat.preview(&points[1]);
    println!("# preview: {preview:?}");
    assert_eq!(preview.files, Some(vec![file.clone().into()]));
    assert_eq!(preview.lines, Some((1, 1)));
    let nothing = chat.preview(&points[2]);
    println!("# preview of nothing: {nothing:?}");
    assert_eq!(nothing.files, Some(Vec::new()));
    assert_eq!((read(&file).as_str(), chat.story()), ("two", story.clone()));

    // Files alone, with a change by hand that is lost.
    std::fs::write(&file, "by hand\n").unwrap();
    let rewound = chat.take_back(&points[1], Scope::Files);
    println!("# files: {rewound:?}");
    assert!(rewound.is_complete());
    assert_eq!(rewound.conversation, Part::NotAsked);
    assert_eq!(rewound.files, Part::Changed);
    assert_eq!(rewound.changed, [FilePath::from(file.clone())]);
    assert_eq!((read(&file).as_str(), chat.story()), ("one", story.clone()));

    // The conversation alone. Until the next message it comes back when the
    // chat closes.
    std::fs::write(&file, "by hand\n").unwrap();
    let points = chat.points();
    let rewound = chat.take_back(&points[2], Scope::Conversation);
    println!("# conversation: {rewound:?}");
    assert!(rewound.is_complete());
    assert_eq!(rewound.conversation, Part::Changed);
    assert_eq!(rewound.files, Part::NotAsked);
    assert!(rewound.message.unwrap().text.contains("papaya"));
    let shorter = chat.story();
    assert_eq!(shorter[..], story[..shorter.len()]);
    assert!(!shorter.iter().any(|line| line.contains("papaya")));
    chat.connection.close(Duration::from_secs(5));
    let mut chat = Chat::open(&folder, Some(id.clone()));
    chat.idle(Outcome::None);
    assert_eq!(chat.story(), story);
    chat.has_plausible_context();

    // Straight after opening, before any message.
    let points = chat.points();
    assert_eq!(points.len(), 3);
    let preview = chat.preview(&points[1]);
    println!("# preview after opening: {preview:?}");
    assert_eq!(preview.files, Some(vec![file.clone().into()]));
    let rewound = chat.take_back(&points[1], Scope::Both);
    println!("# both: {rewound:?}");
    assert!(rewound.is_complete());
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Changed, Part::Changed)
    );
    assert!(rewound.message.unwrap().text.contains("lemon"));
    assert_eq!(read(&file), "one");
    let shorter = chat.story();
    assert_eq!(shorter[..], story[..2]);

    // The program does not know them any more, also when opened again.
    chat.ask_allowing(WORDS);
    let said = chat.last_answer();
    assert!(said.contains("mango") && !said.contains("lemon") && !said.contains("papaya"));
    let story = chat.story();
    assert_eq!((story.len(), &story[..2]), (4, &shorter[..]));
    assert_eq!(chat.points().len(), 2);
    chat.connection.close(Duration::from_secs(5));
    let mut chat = Chat::open(&folder, Some(id));
    chat.idle(Outcome::None);
    assert_eq!(chat.story(), story);
    assert_eq!(chat.points().len(), 2);
    chat.connection.close(Duration::from_secs(5));
}

#[test]
#[ignore = "uses the installed Claude Code and its sign-in"]
fn commands_are_not_covered_and_a_branch_is_a_copy() {
    let (folder, _temp) = folder();
    let file = project(&folder);
    let mut chat = Chat::open(&folder, None);
    chat.idle(Outcome::None);
    let id = chat.conversation.id().unwrap().clone();
    let _cleanup = Cleanup(id.as_str().to_owned());
    chat.ask_allowing("Remember the fruit mango. Reply ok.");
    chat.ask_allowing(
        "Remember the fruit lemon. Replace the text of plum.txt with just the word two, with \
         your tools for files and not with Bash. Then run with Bash exactly: echo x > shell.txt",
    );
    let shell = folder.join("shell.txt");
    assert_eq!((read(&file).as_str(), read(&shell).as_str()), ("two", "x"));
    let story = chat.story();
    let before = stored(&id).unwrap();

    let branch = chat.branch(Some("Made test")).clone();
    println!("# branch: {branch:?}");
    let _copy = Cleanup(branch.conversation.as_str().to_owned());
    assert!(branch.of.is_some());
    let open = || {
        Chat::open_branch(
            &folder,
            Some(branch.conversation.clone()),
            branch.of.clone(),
        )
    };
    let mut copy = open();
    copy.idle(Outcome::None);
    assert_eq!(copy.conversation.id(), Some(&branch.conversation));
    assert_eq!(copy.story(), story);
    copy.has_plausible_context();
    copy.ask_allowing(WORDS);
    let said = copy.last_answer();
    assert!(said.contains("mango") && said.contains("lemon"));
    let longer = copy.story();
    assert_eq!(longer[..story.len()], story[..]);
    println!("# title: {:?}", copy.conversation.title());
    let points = copy.points();
    assert_eq!(points.len(), 3);
    let preview = copy.preview(&points[1]);
    println!("# preview in the copy: {preview:?}");
    copy.connection.close(Duration::from_secs(5));
    assert!(stored(&branch.conversation).is_some());

    let mut copy = open();
    copy.idle(Outcome::None);
    assert_eq!(copy.story(), longer);
    println!("# title: {:?}", copy.conversation.title());
    let points = copy.points();
    let preview = copy.preview(&points[1]);
    println!("# preview in the copy opened again: {preview:?}");
    assert_eq!(preview.files, Some(vec![file.clone().into()]));
    copy.connection.close(Duration::from_secs(5));

    // The original is as it was, and what the command made stays.
    assert!(stored(&id).unwrap().starts_with(&before));
    assert_eq!(chat.story(), story);
    let points = chat.points();
    assert_eq!(points.len(), 2);
    let preview = chat.preview(&points[1]);
    assert_eq!(preview.files, Some(vec![file.clone().into()]));
    let rewound = chat.take_back(&points[1], Scope::Both);
    println!("# both: {rewound:?}");
    assert!(rewound.is_complete());
    assert_eq!(rewound.changed, [FilePath::from(file.clone())]);
    assert_eq!((read(&file).as_str(), read(&shell).as_str()), ("one", "x"));

    // A copy of what is left, before the original goes on.
    let branch = chat.branch(None);
    assert!(branch.of.as_ref().unwrap().until.is_some());
    let _shorter = Cleanup(branch.conversation.as_str().to_owned());
    let mut copy = Chat::open_branch(&folder, Some(branch.conversation), branch.of);
    copy.idle(Outcome::None);
    assert_eq!(copy.story(), story[..2]);
    copy.ask_allowing(WORDS);
    let said = copy.last_answer();
    assert!(said.contains("mango") && !said.contains("lemon"), "{said}");
    copy.connection.close(Duration::from_secs(5));
    assert!(stored(&id).unwrap().starts_with(&before));
    chat.connection.close(Duration::from_secs(5));
}

#[test]
#[ignore = "uses the installed Claude Code and its sign-in"]
fn a_message_during_an_answer_is_taken_back() {
    let (folder, _temp) = folder();
    let mut chat = Chat::open(&folder, None);
    chat.idle(Outcome::None);
    let _cleanup = Cleanup(chat.conversation.id().unwrap().as_str().to_owned());
    chat.ask("Remember the fruit mango. Run with Bash exactly: sleep 6 && echo done. Reply ok.");
    // It runs without a question.
    let runs = |item: &Item| {
        item.state == ItemState::Running
            && matches!(&item.kind, ItemKind::Tool(tool) if matches!(tool.what, ToolUse::Command { .. }))
    };
    chat.until(|chat| chat.items(None).back().is_some_and(runs));
    chat.ask("Remember the fruit kiwi too.");
    chat.idle(Outcome::Completed);
    let story = chat.story();
    println!("# {story:?}");
    let points = chat.points();
    assert_eq!(points.len(), 2);
    assert_eq!(points[1].scopes, [Scope::Conversation]);
    let rewound = chat.take_back(&points[1], Scope::Conversation);
    println!("# conversation: {rewound:?}");
    assert!(rewound.is_complete());
    println!("# {:?}", chat.story());
    assert!(!chat.story().iter().any(|line| line.contains("kiwi")));
    chat.ask_allowing(WORDS);
    let said = chat.last_answer();
    assert!(said.contains("mango") && !said.contains("kiwi"), "{said}");
    chat.connection.close(Duration::from_secs(5));
}

#[test]
#[ignore = "uses the installed Claude Code and its sign-in"]
fn messages_are_taken_back_to_a_compaction_and_no_further() {
    let (folder, _temp) = folder();
    let file = project(&folder);
    let mut chat = Chat::open(&folder, None);
    chat.idle(Outcome::None);
    let id = chat.conversation.id().unwrap().clone();
    let _cleanup = Cleanup(id.as_str().to_owned());
    chat.ask_allowing("Remember the fruit mango. Reply ok.");
    chat.ask_allowing(
        "Remember the fruit lemon. Then replace the text of plum.txt with just the word two, \
         with your tools for files and not with Bash.",
    );
    chat.send(Prompt {
        command: Some("compact".into()),
        ..Prompt::default()
    });
    chat.idle(Outcome::Completed);
    chat.ask_allowing("Remember the fruit papaya. Reply ok.");
    chat.ask_allowing("Remember the fruit cherry. Reply ok.");
    let points = chat.points();
    let texts: Vec<_> = points.iter().map(|point| point.text.as_str()).collect();
    assert_eq!(points.len(), 4, "{texts:?}");
    assert_eq!(points[1].scopes, [Scope::Files]);
    let preview = chat.preview(&points[1]);
    println!("# preview before the compaction: {preview:?}");
    let all = [Scope::Both, Scope::Conversation, Scope::Files];
    assert_eq!(
        (&points[2].scopes[..], &points[3].scopes[..]),
        (&all[..], &all[..])
    );

    let story = chat.story();
    let rewound = chat.take_back(&points[2], Scope::Conversation);
    println!("# conversation: {rewound:?}");
    assert!(rewound.is_complete());
    let shorter = chat.story();
    println!("# {} -> {}", story.len(), shorter.len());
    assert!(shorter.len() < story.len() && !shorter.iter().any(|line| line.contains("papaya")));
    chat.ask_allowing(WORDS);
    let said = chat.last_answer();
    println!("# {said}");
    assert!(!said.contains("papaya") && !said.contains("cherry"));
    let story = chat.story();
    chat.connection.close(Duration::from_secs(5));

    let mut chat = Chat::open(&folder, Some(id));
    chat.idle(Outcome::None);
    assert_eq!(chat.story(), story);
    let points = chat.points();
    let preview = chat.preview(&points[1]);
    println!("# preview before the compaction, opened again: {preview:?}");
    assert_eq!(read(&file), "two");
    chat.connection.close(Duration::from_secs(5));
}

#[test]
#[ignore = "uses the installed Claude Code and its sign-in"]
fn a_message_that_a_stop_gives_up_comes_back() {
    let (folder, _temp) = folder();
    let mut chat = Chat::open(&folder, None);
    chat.idle(Outcome::None);
    let _cleanup = Cleanup(chat.conversation.id().unwrap().as_str().to_owned());
    chat.ask("Run with Bash exactly: sleep 20 && echo done. Reply ok.");
    let runs = |item: &Item| {
        item.state == ItemState::Running
            && matches!(&item.kind, ItemKind::Tool(tool) if matches!(tool.what, ToolUse::Command { .. }))
    };
    chat.until(|chat| chat.items(None).back().is_some_and(runs));
    let id = chat.conversation.enqueue(Prompt {
        text: "Reply only: kiwi.".into(),
        ..Prompt::default()
    });
    let action = chat.conversation.prompt_now(id).unwrap();
    chat.act(action);
    chat.act(Action::Stop);
    // It is in the conversation or with the user again, and never neither.
    let failed = |chat: &Conversation| {
        let mut queue = chat.queue().iter();
        queue.any(|it| matches!(it.state(), made_chat::QueuedState::Refused(_)))
    };
    chat.until(|chat| {
        matches!(chat.activity(), Activity::Idle(_)) && (chat.queue().is_empty() || failed(chat))
    });
    let shown = chat.story().iter().any(|line| line.contains("kiwi"));
    println!("# shown {shown}, returned {}", failed(&chat.conversation));
    assert_ne!(shown, failed(&chat.conversation));
    chat.connection.close(Duration::from_secs(5));
}

#[test]
#[ignore = "uses the installed Claude Code and its sign-in"]
fn a_list_of_tasks_is_one_list_also_when_it_is_opened_again() {
    let (folder, _temp) = folder();
    let mut chat = Chat::open(&folder, None);
    chat.idle(Outcome::None);
    chat.ask_allowing(
        "Use your own tool for a list of tasks or todos and keep it up to date: put two tasks on it, \
         'Think of a fruit' and 'Name the fruit'. Begin and complete the first, then the second, \
         each with its own call of that tool. Run no command. Then reply with just the fruit.",
    );
    let lists = |chat: &Chat| -> Vec<Vec<StepState>> {
        let items = chat.conversation.items(None).iter();
        items
            .filter_map(|item| match &item.kind {
                ItemKind::Plan(plan) => Some(plan.steps.iter().map(|step| step.state).collect()),
                _ => None,
            })
            .collect()
    };
    // It may look for the tools of the list first.
    let shows_calls = |chat: &Chat| {
        let mut tools = chat.tools().into_iter();
        tools.any(|item| {
            matches!(&item.kind, ItemKind::Tool(tool)
                if matches!(&tool.what, ToolUse::Other(name) if name.starts_with("Task")))
        })
    };
    assert_eq!(lists(&chat), [[StepState::Done; 2]]);
    assert!(!shows_calls(&chat));
    let id = chat.conversation.id().unwrap().clone();
    chat.connection.close(Duration::from_secs(5));

    let mut chat = Chat::open(&folder, Some(id));
    chat.idle(Outcome::None);
    assert_eq!(lists(&chat), [[StepState::Done; 2]]);
    assert!(!shows_calls(&chat));
    chat.connection.close(Duration::from_secs(5));
}
