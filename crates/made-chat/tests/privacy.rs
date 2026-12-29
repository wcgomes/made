//! No content in `Debug` output or in errors.

mod common;

use common::open;
use made_chat::wire::Message;
use made_chat::*;

const SECRET: &str = "MARKER-7f3a";

fn text() -> Text {
    SECRET.into()
}

fn image(source: ImageSource) -> Image {
    Image {
        source,
        name: Some(text()),
    }
}

fn change(kind: FileChangeKind, diff: Diff) -> FileChange {
    FileChange {
        path: SECRET.into(),
        kind,
        diff,
    }
}

fn question() -> Question {
    let mut option = QuestionOption::new(SECRET, SECRET);
    option.description = Some(text());
    let mut question = Question::new(SECRET, SECRET, vec![option]);
    question.header = Some(text());
    question
}

fn reply() -> Reply {
    Reply {
        question: SECRET.into(),
        selected: vec![SECRET.into()],
        written: Some(text()),
    }
}

fn prompt() -> Prompt {
    Prompt {
        text: text(),
        command: Some(SECRET.into()),
        mentions: vec![Mention {
            path: SECRET.into(),
            folder: false,
            at: 0..3,
        }],
        images: vec![image(ImageSource::Missing)],
    }
}

fn choice() -> Choice {
    let mut choice = Choice::new(SECRET, Effect::Allow, Lasts::Always);
    choice.covers = vec![
        Cover::Rule(text()),
        Cover::Folder(SECRET.into()),
        Cover::Host(text()),
        Cover::Mode {
            name: text(),
            skips_approvals: true,
        },
    ];
    choice.stored = Some(text());
    choice.label = Some(text());
    choice
}

fn items() -> Vec<Item> {
    let uses = [
        ToolUse::Command {
            command: text(),
            directory: Some(SECRET.into()),
        },
        ToolUse::Read(SECRET.into()),
        ToolUse::Edit(vec![SECRET.into()]),
        ToolUse::List(SECRET.into()),
        ToolUse::Search {
            pattern: text(),
            place: Some(SECRET.into()),
        },
        ToolUse::WebSearch(text()),
        ToolUse::Fetch(text()),
        ToolUse::Delegate(text()),
        ToolUse::Skill(text()),
        ToolUse::Other(text()),
    ];
    let mut kinds: Vec<ItemKind> = uses
        .into_iter()
        .map(|what| {
            let mut tool = Tool::new(what);
            tool.description = Some(text());
            tool.input = Some(text());
            tool.output = SECRET.into();
            tool.error = Some(text());
            tool.task = Some(SECRET.into());
            tool.changes = vec![
                change(FileChangeKind::Modified, Diff::Patch(text())),
                change(
                    FileChangeKind::Moved {
                        from: SECRET.into(),
                    },
                    Diff::Texts {
                        before: text(),
                        after: text(),
                    },
                ),
            ];
            ItemKind::Tool(Box::new(tool))
        })
        .collect();
    kinds.extend([
        ItemKind::User(UserMessage {
            text: text(),
            command: Some(SECRET.into()),
            mentions: prompt().mentions,
            images: vec![
                image(ImageSource::Data {
                    media_type: text(),
                    bytes: SECRET.as_bytes().into(),
                }),
                image(ImageSource::File(SECRET.into())),
                image(ImageSource::Remote(text())),
            ],
        }),
        ItemKind::Answer(AnswerText {
            text: text(),
            images: Vec::new(),
        }),
        ItemKind::Thinking(Thinking { text: text() }),
        ItemKind::Plan(Plan {
            text: text(),
            steps: vec![PlanStep {
                text: text(),
                state: StepState::Open,
            }],
        }),
        ItemKind::Question(QuestionRecord {
            questions: vec![question()],
            replies: vec![reply()],
            skipped: false,
        }),
        ItemKind::Notice(Notice {
            kind: NoticeKind::Error,
            text: text(),
        }),
        ItemKind::Unknown(Unknown { name: text() }),
    ]);
    kinds
        .into_iter()
        .map(|kind| Item::new(SECRET, kind, ItemState::Done).of(SECRET.into()))
        .collect()
}

fn requests() -> Vec<Request> {
    let subjects = vec![
        Subject::Command {
            command: text(),
            directory: Some(SECRET.into()),
        },
        Subject::Changes(vec![change(FileChangeKind::Added, Diff::Unknown)]),
        Subject::Files {
            access: Access::Read,
            paths: vec![SECRET.into()],
        },
        Subject::Address(text()),
        Subject::Tool {
            name: text(),
            input: text(),
        },
        Subject::Other {
            label: "trust",
            content: text(),
        },
    ];
    [
        RequestKind::Permission(Permission {
            subjects,
            reason: Some(text()),
            incomplete: None,
            choices: vec![choice()],
        }),
        RequestKind::Questions(Questions {
            text: Some(text()),
            questions: vec![question()],
            can_skip: true,
        }),
        RequestKind::Plan(PlanApproval {
            text: text(),
            incomplete: None,
            choices: vec![choice()],
        }),
        RequestKind::Unknown {
            name: text(),
            choices: vec![choice()],
        },
    ]
    .into_iter()
    .map(|kind| Request::new(SECRET, kind))
    .collect()
}

fn events() -> Vec<Event> {
    let error = || ChatError::with_detail(Reason::Refused, SECRET);
    let mut task = Task::new(SECRET, TaskKind::Command(text()), SECRET);
    task.prompt = Some(text());
    task.result = Some(text());
    task.output = SECRET.into();
    let mut value = OptionValue::new(SECRET, SECRET);
    value.description = Some(text());
    let mut events = vec![
        Event::Opened(Opened {
            conversation: Some(SECRET.into()),
            version: Some(text()),
            capabilities: Capabilities::default(),
        }),
        Event::Identity(SECRET.into()),
        Event::Title(text()),
        Event::Directory(SECRET.into()),
        Event::Activity(Activity::Ended(ChatError::from(Reason::TooOld {
            needed: "2.0.0",
            installed: text(),
        }))),
        Event::History {
            parent: Some(SECRET.into()),
            items: items(),
            more: false,
        },
        Event::Older {
            parent: None,
            items: items(),
            more: false,
        },
        Event::Append {
            id: SECRET.into(),
            text: text(),
        },
        Event::Task(task),
        Event::TaskOutput {
            id: SECRET.into(),
            text: text(),
        },
        Event::RequestEnded(SECRET.into()),
        Event::AnswerRefused {
            request: SECRET.into(),
            error: error(),
        },
        Event::Options(vec![AgentOption::new(
            OptionKind::Model,
            Some(SECRET.into()),
            vec![value],
        )]),
        Event::OptionRefused {
            option: OptionKind::Model,
            error: error(),
        },
        Event::Commands(vec![Command {
            id: SECRET.into(),
            kind: CommandKind::Skill,
            name: text(),
            description: text(),
            hint: Some(text()),
            aliases: vec![text()],
        }]),
        Event::OnlyThere(vec![text()]),
    ];
    events.extend(items().into_iter().map(Event::Item));
    events.extend(requests().into_iter().map(Event::Request));
    events
}

fn assert_silent(shown: &str) {
    // The marker itself would repeat the content in the failure message.
    assert!(!shown.contains(SECRET), "content in diagnostic output");
    assert!(!shown.contains("77, 65, 82"), "content bytes in output");
}

#[test]
fn events_and_the_conversation_print_no_content() {
    let mut chat = Conversation::new();
    chat.enqueue(prompt());
    for event in events() {
        assert_silent(&format!("{event:?} {event:#?}"));
        let change = chat.apply(event);
        assert_silent(&format!("{change:?} {chat:?}"));
        assert_silent(&format!("{:?}", chat.queue()));
    }
}

#[test]
fn actions_and_what_opens_a_connection_print_no_content() {
    let mut chat = Conversation::new();
    let id = chat.enqueue(prompt());
    let actions = [
        Action::Prompt {
            id,
            prompt: prompt(),
        },
        Action::Answer {
            request: SECRET.into(),
            answer: Answer::Choice {
                choice: SECRET.into(),
                reason: Some(text()),
            },
        },
        Action::Answer {
            request: SECRET.into(),
            answer: Answer::Replies(vec![reply()]),
        },
        Action::SetOption {
            option: OptionKind::Mode,
            value: SECRET.into(),
        },
        Action::StopTask(SECRET.into()),
        Action::LoadOlder {
            parent: Some(SECRET.into()),
        },
        Action::Follow {
            task: SECRET.into(),
            open: true,
        },
    ];
    for action in actions {
        assert_silent(&format!("{action:?}"));
    }
    let mut start = open();
    start.program = SECRET.into();
    start.arguments = vec![SECRET.into()];
    start.folder = SECRET.into();
    start.environment = vec![(SECRET.into(), SECRET.into())];
    start.conversation = Some(SECRET.into());
    start.options = vec![(OptionKind::Model, SECRET.into())];
    assert_silent(&format!("{start:?}"));
    assert_silent(&format!("{:?}", Message::Whole(SECRET.into())));
}

#[test]
fn errors_show_fixed_words_and_keep_the_detail_apart() {
    let error = ChatError::with_detail(Reason::NotFound, SECRET);
    assert_silent(&format!("{error} {error:?}"));
    assert_eq!(
        error.to_string(),
        "the agent does not have this conversation"
    );
    assert_eq!(error.detail(), Some(&text()));
}
