//! Everything a connection says and is told goes to another computer and back
//! without losing anything, and none of it can break the one that reads it.

use std::collections::HashSet;
use std::time::{Duration, SystemTime};

use made_chat::*;
use serde::{de::DeserializeOwned, Serialize};

fn there_and_back<T: Serialize + DeserializeOwned>(value: &T) -> T {
    let sent = serde_json::to_vec(value).unwrap();
    assert!(!sent.contains(&0), "a zero byte ends what is sent");
    let arrived: T = serde_json::from_slice(&sent).unwrap();
    assert_eq!(serde_json::to_vec(&arrived).unwrap(), sent);
    arrived
}

fn when() -> Option<SystemTime> {
    Some(SystemTime::UNIX_EPOCH + Duration::from_millis(1_790_000_000_123))
}

fn image(source: ImageSource) -> Image {
    Image {
        source,
        name: Some("chart".into()),
    }
}

fn images() -> Vec<Image> {
    vec![
        image(ImageSource::Data {
            media_type: "image/png".into(),
            bytes: vec![0, 255, 7].into(),
        }),
        image(ImageSource::File("/work/a b.png".into())),
        image(ImageSource::Remote("https://example.com/a.png".into())),
        image(ImageSource::Missing),
    ]
}

fn mentions() -> Vec<Mention> {
    vec![Mention {
        path: "/work/ação.rs".into(),
        folder: false,
        at: 3..12,
    }]
}

fn made() -> Made {
    Made {
        model: Some("m".into()),
        effort: Some("high".into()),
        written: Some((1200, Duration::from_millis(8500))),
    }
}

fn message() -> UserMessage {
    UserMessage {
        text: "see @ação.rs \u{202e}\0".into(),
        command: Some("review".into()),
        mentions: mentions(),
        images: images(),
    }
}

fn question(written: Written) -> Question {
    let mut option = QuestionOption::new("o", "Yes");
    option.description = Some("do it".into());
    let mut question = Question::new("q", "Go on?", vec![option]);
    question.header = Some("Next".into());
    question.multiple = true;
    question.required = false;
    question.written = written;
    question
}

fn changes() -> Vec<FileChange> {
    let kinds = [
        (FileChangeKind::Added, Diff::Patch("+a".into())),
        (FileChangeKind::Modified, Diff::Unknown),
        (FileChangeKind::Deleted, Diff::Unknown),
        (
            FileChangeKind::Moved {
                from: "/work/old".into(),
            },
            Diff::Texts {
                before: "a".into(),
                after: "b".into(),
            },
        ),
    ];
    let changes = kinds.into_iter().map(|(kind, diff)| FileChange {
        path: "/work/new".into(),
        kind,
        diff,
    });
    changes.collect()
}

fn choices() -> Vec<Choice> {
    let mut choice = Choice::new("c", Effect::Allow, Lasts::Always);
    choice.covers = vec![
        Cover::Rule("git *".into()),
        Cover::Folder("/work".into()),
        Cover::Host("example.com".into()),
        Cover::Mode {
            name: "auto".into(),
            skips_approvals: true,
        },
    ];
    choice.stored = Some("your user settings".into());
    choice.label = Some("Always".into());
    choice.takes_reason = true;
    vec![
        choice,
        Choice::new("r", Effect::Refuse, Lasts::Once),
        Choice::new("s", Effect::RefuseAndStop, Lasts::Conversation),
    ]
}

fn items() -> Vec<Item> {
    let uses = [
        ToolUse::Command {
            command: "ls".into(),
            directory: Some("/work".into()),
        },
        ToolUse::Read("/work/a".into()),
        ToolUse::Edit(vec!["/work/a".into()]),
        ToolUse::List("/work".into()),
        ToolUse::Search {
            pattern: "x".into(),
            place: None,
        },
        ToolUse::WebSearch("x".into()),
        ToolUse::Fetch("https://example.com".into()),
        ToolUse::Delegate("look".into()),
        ToolUse::Skill("s".into()),
        ToolUse::Other("t".into()),
    ];
    let mut kinds: Vec<ItemKind> = uses
        .into_iter()
        .map(|what| {
            let mut tool = Tool::new(what);
            tool.description = Some("d".into());
            tool.input = Some("i".into());
            tool.output = "o\u{1b}[0m".into();
            tool.changes = changes();
            tool.images = images();
            tool.error = Some("e".into());
            tool.exit_code = Some(-1);
            tool.task = Some("t".into());
            ItemKind::Tool(Box::new(tool))
        })
        .collect();
    let steps = [
        StepState::Open,
        StepState::Running,
        StepState::Done,
        StepState::Dropped,
    ];
    let steps = steps.map(|state| PlanStep {
        text: "s".into(),
        state,
    });
    kinds.extend([
        ItemKind::User(message()),
        ItemKind::Answer(AnswerText {
            text: "# a".into(),
            images: images(),
        }),
        ItemKind::Thinking(Thinking { text: "h".into() }),
        ItemKind::Plan(Plan {
            text: "p".into(),
            steps: steps.into(),
        }),
        ItemKind::Question(QuestionRecord {
            questions: vec![question(Written::Text), question(Written::Secret)],
            replies: vec![Reply {
                question: "q".into(),
                selected: vec!["o".into()],
                written: Some("w".into()),
            }],
            skipped: true,
        }),
        ItemKind::Unknown(Unknown { name: "n".into() }),
    ]);
    let notices = [
        NoticeKind::Information,
        NoticeKind::Warning,
        NoticeKind::Error,
        NoticeKind::Limit,
        NoticeKind::Compaction,
    ];
    kinds.extend(notices.map(|kind| {
        ItemKind::Notice(Notice {
            kind,
            text: "n".into(),
        })
    }));
    let states = [
        ItemState::Running,
        ItemState::Done,
        ItemState::Failed,
        ItemState::Refused,
        ItemState::Interrupted,
    ];
    let items = kinds.into_iter().zip(states.into_iter().cycle());
    items
        .enumerate()
        .map(|(index, (kind, state))| {
            Item::new(format!("i{index}"), kind, state)
                .of("t".into())
                .at(when())
        })
        .collect()
}

fn requests() -> Vec<Request> {
    let subjects = vec![
        Subject::Command {
            command: "ls".into(),
            directory: Some("/work".into()),
        },
        Subject::Changes(changes()),
        Subject::Files {
            access: Access::Write,
            paths: vec!["/work/a".into()],
        },
        Subject::Address("example.com".into()),
        Subject::Tool {
            name: "t".into(),
            input: "{}".into(),
        },
        Subject::Other {
            label: "Working folder",
            content: "/work".into(),
        },
    ];
    let kinds = [
        RequestKind::Permission(Permission {
            subjects,
            reason: Some("why".into()),
            incomplete: Some(Incomplete::Cut),
            choices: choices(),
        }),
        RequestKind::Questions(Questions {
            text: Some("t".into()),
            questions: vec![question(Written::No), question(Written::Number)],
            can_skip: true,
        }),
        RequestKind::Plan(PlanApproval {
            text: "p".into(),
            incomplete: Some(Incomplete::TooLarge),
            choices: choices(),
        }),
        RequestKind::Unknown {
            name: "n".into(),
            choices: choices(),
        },
    ];
    let requests = kinds.into_iter().map(|kind| {
        let mut request = Request::new("r", kind);
        request.task = Some("t".into());
        request.item = Some("i0".into());
        request.optional = true;
        request
    });
    requests.collect()
}

fn capabilities() -> Capabilities {
    const COMMANDS: &[OwnCommand] = &[
        OwnCommand {
            function: Function::TakeBack,
            name: "rewind",
            aliases: &["checkpoint", "undo"],
            takes_name: false,
        },
        OwnCommand {
            function: Function::Branch,
            name: "fork",
            aliases: &[],
            takes_name: true,
        },
    ];
    Capabilities {
        images: Some(ImageLimits {
            bytes: 5_000_000,
            per_prompt: 20,
            media_types: &["image/png", "image/jpeg"],
        }),
        prompt_during_answer: true,
        own: OwnFunctions {
            commands: COMMANDS,
            escape_twice: Some(EscapeTwice {
                within: Some(Duration::from_millis(800)),
            }),
            take_back: Some(TakingBack {
                chosen: true,
                files: FileRule::Chosen(Restored {
                    loses_later_changes: true,
                    loses_changes_meanwhile: false,
                    not_covered: &[
                        NotCovered::Commands,
                        NotCovered::Subagents,
                        NotCovered::Links,
                        NotCovered::LargeFiles,
                        NotCovered::OutsideGit,
                        NotCovered::Ignored,
                    ],
                }),
                restorable: true,
                returns_unsent: true,
                ends_commands: true,
            }),
            branch: Some(Branching {
                before_message: true,
            }),
            only_there: vec!["login".into()],
        },
    }
}

fn error() -> ChatError {
    ChatError::with_detail(Reason::Refused, "no")
}

fn errors() -> Vec<ChatError> {
    let reasons = [
        Reason::TooOld {
            needed: "2.0.0",
            installed: "1.9".into(),
        },
        Reason::SignedOut,
        Reason::InUse,
        Reason::NotFound,
        Reason::NotStarted,
        Reason::Ended,
        Reason::Protocol,
        Reason::Withdrawn,
        Reason::NotAMessage,
    ];
    reasons
        .into_iter()
        .map(ChatError::from)
        .chain([error()])
        .collect()
}

fn options() -> Vec<AgentOption> {
    let model = |maker, price| {
        let mut value = OptionValue::new("m", "M");
        value.description = Some("d".into());
        value.skips_approvals = true;
        value.model = ModelFacts {
            provider: Some(Provider {
                id: "p".into(),
                name: "P".into(),
                known_as: Some("k".into()),
            }),
            maker: Some(maker),
            context: Some(200_000),
            price: Some(price),
        };
        value
    };
    let tokens = Price::Tokens {
        input: 5_000_000,
        output: 25_000_000,
        from: true,
    };
    let values = vec![
        model(Maker::Anthropic, tokens),
        model(Maker::OpenAi, Price::Free),
    ];
    let kinds = [
        OptionKind::Model,
        OptionKind::Effort,
        OptionKind::Mode,
        OptionKind::Permission,
    ];
    let options = kinds.map(|kind| {
        let mut option = AgentOption::new(kind, Some("m".into()), values.clone());
        option.changes_default = true;
        option
    });
    options.into()
}

fn tasks() -> Vec<Task> {
    let states = [
        TaskState::Running,
        TaskState::Done,
        TaskState::Failed,
        TaskState::Stopped,
        TaskState::Lost,
    ];
    let tasks = states.map(|state| {
        let mut task = Task::new("t", TaskKind::Command("sleep 1".into()), "waits");
        task.parent = Some("p".into());
        task.name = Some("n".into());
        task.model = Some("m".into());
        task.effort = Some("high".into());
        task.background = true;
        task.prompt = Some("p".into());
        task.result = Some("r".into());
        task.output = "o".into();
        task.state = state;
        task.started = when();
        task.ended = when();
        task.can_stop = true;
        task.takes_messages = true;
        task
    });
    let subagent = Task::new("s", TaskKind::Subagent, "looks");
    tasks.into_iter().chain([subagent]).collect()
}

fn servers() -> Servers {
    let states = [
        ServerState::On,
        ServerState::Connecting,
        ServerState::Connected,
        ServerState::NeedsSignIn,
        ServerState::Failed,
        ServerState::Off,
    ];
    let list = states.map(|state| {
        let mut server = Server::new("s", state);
        server.tools = Some(3);
        server.error = Some("e".into());
        server.can_reconnect = true;
        server.after_reopening = true;
        server
    });
    let mut servers = Servers::new(
        list.into(),
        Some(Switch {
            kept: Kept::Project,
        }),
    );
    servers.answers = vec!["s".into()];
    servers
}

fn branch() -> Branch {
    Branch {
        conversation: "b".into(),
        of: Some(BranchOf {
            conversation: "a".into(),
            until: Some("u".into()),
            name: Some("n".into()),
        }),
        message: Some(message()),
    }
}

fn events() -> Vec<Event> {
    let mut events = vec![
        Event::Opened(Opened {
            conversation: Some("c".into()),
            version: Some("1.2.3".into()),
            capabilities: capabilities(),
        }),
        Event::Identity("c".into()),
        Event::Title("t".into()),
        Event::Directory("/work".into()),
        Event::Activity(Activity::Connecting),
        Event::Activity(Activity::Loading),
        Event::Activity(Activity::Working),
        Event::History {
            parent: None,
            items: items(),
            more: true,
        },
        Event::Older {
            parent: Some("t".into()),
            items: items(),
            more: false,
        },
        Event::Append {
            id: "i0".into(),
            text: "more".into(),
        },
        Event::ItemState {
            id: "i0".into(),
            state: ItemState::Done,
        },
        Event::TaskOutput {
            id: "t".into(),
            text: "more".into(),
        },
        Event::RequestEnded("r".into()),
        Event::AnswerRefused {
            request: "r".into(),
            error: error(),
        },
        Event::PromptAccepted(prompt().0),
        Event::PromptRefused {
            prompt: prompt().0,
            error: error(),
        },
        Event::Given {
            task: Some("t".into()),
            id: prompt().0,
            prompt: prompt().1,
            refused: Some(error()),
        },
        Event::Options(options()),
        Event::OptionRefused {
            option: OptionKind::Effort,
            error: error(),
        },
        Event::Commands(
            [CommandKind::Command, CommandKind::Skill]
                .map(|kind| Command {
                    id: "c".into(),
                    kind,
                    name: "review".into(),
                    description: "d".into(),
                    hint: Some("h".into()),
                    aliases: vec![Text::from("r")],
                })
                .into(),
        ),
        Event::OnlyThere(vec![Text::from("hidden")]),
        Event::Servers(servers()),
        Event::ServerRefused {
            server: "s".into(),
            error: error(),
        },
        Event::Context(None),
        Event::Context(Some(ContextUse {
            used: 1,
            total: 2,
            parts: vec![ContextPart {
                name: "n".into(),
                tokens: 1,
            }],
            cache: Some(CacheUse {
                read: 1,
                written: 2,
                input: 3,
            }),
        })),
        Event::ProviderUsage(None),
        Event::ProviderUsage(Some(ProviderUsage {
            provider: "OpenAI".into(),
            plan: Some("ChatGPT Plus".into()),
            windows: vec![UsageWindow {
                id: "primary".into(),
                label: "5 hours".into(),
                duration_minutes: Some(300),
                remaining_percent: Some(0.0),
                resets_at: Some(1_900_000_000),
            }],
            balance: Some(UsageBalance {
                amount: "12.50".into(),
                unit: "credits".into(),
                kind: UsageBilling::ExtraCredits,
            }),
            billing: Some(UsageBilling::ExtraCredits),
            fallback_enabled: Some(true),
            triggered_windows: vec!["primary".into()],
            stale: false,
        })),
        Event::Cost(Cost {
            millionths: 1,
            estimate: true,
        }),
        Event::Compacting(true),
        Event::Suggestion("s".into()),
        Event::Points(Err(error())),
        Event::Points(Ok(Points {
            points: vec![Point {
                id: "p".into(),
                item: Some("i0".into()),
                text: "t".into(),
                sent: when(),
                scopes: vec![Scope::Both, Scope::Conversation, Scope::Files],
                can_branch: true,
            }],
            more: true,
        })),
        Event::Preview {
            point: "p".into(),
            preview: Ok(Preview {
                files: Some(vec!["/work/a".into()]),
                lines: Some((1, 2)),
                refused: Some(error()),
            }),
        },
        Event::Restorable(true),
        Event::Rewound(Rewound {
            function: Function::Restore,
            conversation: Part::Changed,
            files: Part::Unknown,
            changed: vec!["/work/a".into()],
            skipped: 2,
            message: Some(message()),
            error: Some(error()),
        }),
        Event::Branched(Ok(branch())),
        Event::Branched(Err(error())),
        Event::Earlier {
            items: items().into(),
            whole: true,
        },
        Event::Made {
            id: "i".into(),
            made: made(),
        },
    ];
    events.extend(
        errors()
            .into_iter()
            .map(Activity::Ended)
            .map(Event::Activity),
    );
    let outcomes = [
        Outcome::None,
        Outcome::Completed,
        Outcome::Stopped,
        Outcome::Failed,
    ];
    events.extend(outcomes.map(Activity::Idle).map(Event::Activity));
    events.extend(items().into_iter().map(Event::Item));
    events.extend(tasks().into_iter().map(Event::Task));
    events.extend(requests().into_iter().map(Event::Request));
    events
}

fn prompt() -> (PromptId, Prompt) {
    let prompt = Prompt {
        text: "t".into(),
        command: Some("review".into()),
        mentions: mentions(),
        images: images(),
    };
    (Conversation::new().enqueue(prompt.clone()), prompt)
}

fn actions() -> Vec<Action> {
    let (id, prompt) = prompt();
    let answer = |answer| Action::Answer {
        request: "r".into(),
        answer,
    };
    vec![
        Action::PromptTask {
            task: "t".into(),
            id,
            prompt: prompt.clone(),
        },
        Action::Prompt { id, prompt },
        Action::LookBack,
        answer(Answer::Choice {
            choice: "c".into(),
            reason: Some("why".into()),
        }),
        answer(Answer::Replies(vec![Reply {
            question: "q".into(),
            selected: vec!["o".into()],
            written: Some("w".into()),
        }])),
        answer(Answer::Skip),
        Action::Stop,
        Action::SetOption {
            option: OptionKind::Permission,
            value: "v".into(),
        },
        Action::StopTask("t".into()),
        Action::ListServers,
        Action::SwitchServer {
            server: "s".into(),
            on: true,
        },
        Action::ReconnectServer("s".into()),
        Action::LoadOlder {
            parent: Some("t".into()),
        },
        Action::Follow {
            task: "t".into(),
            open: true,
        },
        Action::ListPoints,
        Action::Preview { point: "p".into() },
        Action::TakeBack {
            point: Some("p".into()),
            scope: Scope::Files,
        },
        Action::Restore,
        Action::Branch {
            before: Some("p".into()),
            name: Some("n".into()),
        },
    ]
}

/// A new variant does not compile here until it has a number, and the test
/// below then asks for a sample of it.
fn event_number(event: &Event) -> usize {
    match event {
        Event::Opened(_) => 0,
        Event::Identity(_) => 1,
        Event::Title(_) => 2,
        Event::Directory(_) => 3,
        Event::Activity(_) => 4,
        Event::History { .. } => 5,
        Event::Older { .. } => 6,
        Event::Item(_) => 7,
        Event::Append { .. } => 8,
        Event::ItemState { .. } => 9,
        Event::Task(_) => 10,
        Event::TaskOutput { .. } => 11,
        Event::Request(_) => 12,
        Event::RequestEnded(_) => 13,
        Event::AnswerRefused { .. } => 14,
        Event::PromptAccepted(_) => 15,
        Event::PromptRefused { .. } => 16,
        Event::Options(_) => 17,
        Event::OptionRefused { .. } => 18,
        Event::Commands(_) => 19,
        Event::OnlyThere(_) => 20,
        Event::Servers(_) => 21,
        Event::ServerRefused { .. } => 22,
        Event::Context(_) => 23,
        Event::Cost(_) => 24,
        Event::Compacting(_) => 25,
        Event::Suggestion(_) => 26,
        Event::Points(_) => 27,
        Event::Preview { .. } => 28,
        Event::Restorable(_) => 29,
        Event::Rewound(_) => 30,
        Event::Branched(_) => 31,
        Event::Earlier { .. } => 32,
        Event::Made { .. } => 33,
        Event::ProviderUsage(_) => 34,
        Event::Given { .. } => 35,
    }
}

fn action_number(action: &Action) -> usize {
    match action {
        Action::Prompt { .. } => 0,
        Action::Answer { .. } => 1,
        Action::Stop => 2,
        Action::SetOption { .. } => 3,
        Action::StopTask(_) => 4,
        Action::ListServers => 5,
        Action::SwitchServer { .. } => 6,
        Action::ReconnectServer(_) => 7,
        Action::LoadOlder { .. } => 8,
        Action::Follow { .. } => 9,
        Action::ListPoints => 10,
        Action::Preview { .. } => 11,
        Action::TakeBack { .. } => 12,
        Action::Restore => 13,
        Action::Branch { .. } => 14,
        Action::PromptTask { .. } => 15,
        Action::LookBack => 16,
    }
}

/// Every number from zero on is there.
fn assert_all(numbers: impl Iterator<Item = usize>, count: usize) {
    let found: HashSet<usize> = numbers.collect();
    let missing: Vec<usize> = (0..count)
        .filter(|number| !found.contains(number))
        .collect();
    assert_eq!(missing, [0; 0], "variants without a sample");
    assert_eq!(found.len(), count);
}

#[test]
fn every_event_arrives_as_it_was_sent() {
    assert_all(events().iter().map(event_number), 36);
    for event in events() {
        let arrived = there_and_back(&event);
        // The lengths of everything, and with items and requests all of it.
        assert_eq!(format!("{arrived:?}"), format!("{event:?}"));
        match (&event, &arrived) {
            (Event::ProviderUsage(sent), Event::ProviderUsage(received)) => {
                assert_eq!(sent, received)
            }
            (Event::Item(sent), Event::Item(item)) => {
                assert!(sent.kind == item.kind && sent.at == item.at);
                assert!(sent.state == item.state && sent.made == item.made);
            }
            (Event::Request(sent), Event::Request(request)) => {
                assert!(sent.kind == request.kind && sent.optional == request.optional);
            }
            (Event::Opened(sent), Event::Opened(opened)) => assert_eq!(sent, opened),
            (Event::Activity(sent), Event::Activity(activity)) => assert_eq!(sent, activity),
            (Event::Options(sent), Event::Options(options)) => assert_eq!(sent, options),
            (Event::Servers(sent), Event::Servers(servers)) => assert_eq!(sent, servers),
            (Event::Task(sent), Event::Task(task)) => assert_eq!(sent, task),
            (Event::Rewound(sent), Event::Rewound(rewound)) => assert_eq!(sent, rewound),
            (Event::Branched(sent), Event::Branched(branched)) => assert_eq!(sent, branched),
            _ => {}
        }
    }
}

#[test]
fn every_action_arrives_as_it_was_sent() {
    assert_all(actions().iter().map(action_number), 17);
    for action in actions() {
        assert_eq!(there_and_back(&action), action);
    }
    there_and_back(&branch().of);
}

#[test]
fn a_conversation_from_another_computer_is_the_same() {
    let mut here = Conversation::new();
    let mut there = Conversation::new();
    for event in events() {
        let arrived = there_and_back(&event);
        assert_eq!(here.apply(event), there.apply(arrived));
    }
    let commands = here.own_commands().map(|own| own.name);
    assert!(commands.eq(there.own_commands().map(|own| own.name)));
}

/// The bytes of images go another way than as text.
#[test]
fn images_can_be_taken_out_and_put_back() {
    let count = |event: &mut Event| event.images_mut().len();
    let mut history = Event::History {
        parent: None,
        items: items(),
        more: false,
    };
    // Ten tools, a message and an answer with four each.
    assert_eq!(count(&mut history), 48);
    let mut earlier = Event::Earlier {
        items: items().into(),
        whole: true,
    };
    assert_eq!(count(&mut earlier), 48);
    assert_eq!(count(&mut Event::Branched(Ok(branch()))), 4);
    assert_eq!(count(&mut Event::Compacting(true)), 0);
    let (id, prompt) = prompt();
    let mut to_task = Action::PromptTask {
        task: "t".into(),
        id,
        prompt: prompt.clone(),
    };
    assert_eq!(to_task.images_mut().len(), 4);
    assert_eq!(Action::Prompt { id, prompt }.images_mut().len(), 4);
}

#[test]
fn what_no_connection_says_is_refused() {
    let head = "x".repeat(MAX_OUTPUT);
    let output = serde_json::json!({ "head": head, "tail": "", "cut": 0 });
    assert!(serde_json::from_value::<Output>(output).is_err());

    let limits = |types: Vec<String>| {
        let limits = serde_json::json!({ "bytes": 1, "per_prompt": 1, "media_types": types });
        serde_json::from_value::<ImageLimits>(limits)
    };
    assert!(limits(vec!["image/png".to_owned(); 1000]).is_err());
    assert!(limits(vec!["x".repeat(1000)]).is_err());
}

#[test]
fn reopening_a_conversation_discards_the_prior_connections_billing() {
    let mut chat = Conversation::new();
    let usage = events()
        .into_iter()
        .find(|event| matches!(event, Event::ProviderUsage(Some(_))))
        .unwrap();
    assert!(chat.apply(usage).context);
    assert!(chat.provider_usage().is_some());
    assert!(chat.reopen().context);
    assert!(chat.provider_usage().is_none());
}
