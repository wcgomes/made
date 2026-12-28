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
            branch: None,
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
