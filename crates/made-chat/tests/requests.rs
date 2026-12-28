//! Permissions, questions and options.

mod common;

use common::*;
use made_chat::fake::FakeAgent;
use made_chat::*;

#[test]
fn an_answer_reaches_the_agent_once() {
    let mut chat = Chat::new(FakeAgent::silent());
    let change = chat.say(Event::Request(permission("r", "make")));
    assert!(change.requests && change.status);
    assert!(chat.conversation.needs_attention());

    let ticket = chat.conversation.requests()[0].ticket();
    let action = chat.conversation.answer(ticket, choose("allow")).unwrap();
    chat.send(action);
    assert_eq!(
        chat.conversation.answer(ticket, choose("allow")),
        Err(AnswerError::Gone)
    );
    assert_eq!(
        chat.agent.taken(),
        [Action::Answer {
            request: "r".into(),
            answer: choose("allow"),
        }]
    );

    // A repeated report does not ask again.
    assert!(chat.say(Event::Request(permission("r", "make"))).is_empty());
    chat.say(Event::RequestEnded("r".into()));
    assert!(chat.say(Event::Request(permission("r", "make"))).is_empty());
    assert!(!chat.conversation.needs_attention());
}

#[test]
fn a_request_withdrawn_as_the_user_approves_approves_nothing() {
    let mut chat = Chat::new(FakeAgent::silent());
    chat.say(Event::Request(permission("one", "make")));
    let ticket = chat.conversation.requests()[0].ticket();

    // The agent has withdrawn it and asks another, but the window has not
    // taken those events yet.
    chat.agent.say(Event::RequestEnded("one".into()));
    chat.agent.say(Event::Request(permission("two", "rm -r x")));
    let action = chat.conversation.answer(ticket, choose("allow")).unwrap();
    chat.send(action);
    assert!(chat.agent.taken().is_empty());

    // Now it has. The press still names the first request.
    let shown: Vec<_> = chat.conversation.requests().iter().collect();
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].id.as_str(), "two");
    assert_eq!(
        chat.conversation.answer(ticket, choose("allow")),
        Err(AnswerError::Gone)
    );
    assert!(chat.agent.taken().is_empty());
}

#[test]
fn a_ticket_does_not_fit_a_changed_request_or_one_of_a_later_connection() {
    let mut chat = Conversation::new();
    chat.apply(Event::Request(permission("1", "make")));
    let first = chat.requests()[0].ticket();

    assert!(chat
        .apply(Event::Request(permission("1", "make")))
        .is_empty());
    assert_eq!(chat.requests()[0].ticket(), first);

    chat.apply(Event::Request(permission("1", "make install")));
    assert_eq!(chat.requests().len(), 1);
    assert_eq!(chat.answer(first, choose("allow")), Err(AnswerError::Gone));

    let second = chat.requests()[0].ticket();
    chat.reopen();
    assert!(!chat.needs_attention());
    chat.apply(Event::Request(permission("1", "rm -r x")));
    assert_eq!(chat.answer(second, choose("allow")), Err(AnswerError::Gone));
}

#[test]
fn an_answer_that_does_not_arrive_brings_the_request_back() {
    let mut refuse = true;
    let mut chat = Chat::new(FakeAgent::new(move |_| {
        if std::mem::take(&mut refuse) {
            return Err(Reason::Protocol.into());
        }
        Ok(Vec::new())
    }));
    chat.say(Event::Request(permission("r", "make")));
    let ticket = chat.conversation.requests()[0].ticket();
    let action = chat.conversation.answer(ticket, choose("allow")).unwrap();
    assert!(chat.send(action).requests);

    let again = chat.conversation.requests()[0].ticket();
    assert_ne!(again, ticket);
    let action = chat.conversation.answer(again, choose("refuse")).unwrap();
    chat.send(action);
    assert_eq!(chat.agent.taken().len(), 1);
}

#[test]
fn an_incomplete_or_unknown_request_can_only_be_refused() {
    let mut incomplete = permission("cut", "make");
    if let RequestKind::Permission(asked) = &mut incomplete.kind {
        asked.incomplete = Some(Incomplete::Cut);
    }
    let unknown = Request::new(
        "new",
        RequestKind::Unknown {
            name: "teleport".into(),
            choices: vec![
                Choice::new("allow", Effect::Allow, Lasts::Once),
                Choice::new("refuse", Effect::RefuseAndStop, Lasts::Once),
            ],
        },
    );
    for request in [incomplete, unknown] {
        let mut chat = Conversation::new();
        chat.apply(Event::Request(request));
        let shown = &chat.requests()[0];
        let offered: Vec<_> = shown.choices().map(|choice| choice.id.as_str()).collect();
        assert_eq!(offered, ["refuse"]);
        let ticket = shown.ticket();
        assert_eq!(
            chat.answer(ticket, choose("allow")),
            Err(AnswerError::NotOffered)
        );
        assert!(chat.answer(ticket, choose("refuse")).is_ok());
    }
}

#[test]
fn a_reason_is_accepted_only_where_the_choice_takes_one() {
    let because = Answer::Choice {
        choice: "refuse".into(),
        reason: Some("not now".into()),
    };
    let mut chat = Conversation::new();
    let mut request = permission("r", "make");
    chat.apply(Event::Request(request.clone()));
    let ticket = chat.requests()[0].ticket();
    assert_eq!(
        chat.answer(ticket, because.clone()),
        Err(AnswerError::NotOffered)
    );

    if let RequestKind::Permission(asked) = &mut request.kind {
        asked.choices[1].takes_reason = true;
    }
    chat.apply(Event::Request(request));
    let ticket = chat.requests()[0].ticket();
    assert!(chat.answer(ticket, because).is_ok());
}

fn reply(question: &str, selected: &[&str], written: Option<&str>) -> Reply {
    Reply {
        question: question.into(),
        selected: selected.iter().map(|id| (*id).into()).collect(),
        written: written.map(Text::from),
    }
}

#[test]
fn questions_take_single_multiple_and_written_answers() {
    let options = || {
        vec![
            QuestionOption::new("red", "Red"),
            QuestionOption::new("blue", "Blue"),
        ]
    };
    let single = Question::new("single", "Which color?", options());
    let mut multiple = Question::new("multiple", "Which colors?", options());
    multiple.multiple = true;
    multiple.required = false;
    let mut written = Question::new("written", "Which name?", Vec::new());
    written.written = Written::Text;
    let mut chat = Conversation::new();
    chat.apply(Event::Request(Request::new(
        "q",
        RequestKind::Questions(Questions {
            text: None,
            questions: vec![single, multiple, written],
            can_skip: false,
        }),
    )));
    let ticket = chat.requests()[0].ticket();
    let name = || reply("written", &[], Some("Ada"));

    for wrong in [
        vec![name()],
        vec![reply("single", &["red", "blue"], None), name()],
        vec![reply("single", &["green"], None), name()],
        vec![reply("single", &[], Some("green")), name()],
        vec![
            reply("single", &["red"], None),
            reply("written", &[], Some("")),
        ],
        vec![
            reply("single", &["red"], None),
            reply("single", &["blue"], None),
            name(),
        ],
        vec![
            reply("single", &["red"], None),
            name(),
            reply("other", &[], None),
        ],
    ] {
        assert_eq!(
            chat.answer(ticket, Answer::Replies(wrong)),
            Err(AnswerError::NotOffered)
        );
    }
    assert_eq!(
        chat.answer(ticket, Answer::Skip),
        Err(AnswerError::NotOffered)
    );
    let right = Answer::Replies(vec![
        reply("single", &["blue"], None),
        reply("multiple", &["red", "blue"], None),
        name(),
    ]);
    assert!(chat.answer(ticket, right).is_ok());
}

#[test]
fn a_refused_option_keeps_the_earlier_value_and_the_reason() {
    let mut chat = Chat::new(FakeAgent::new(|_| {
        Err(ChatError::with_detail(Reason::Refused, "not in your plan"))
    }));
    chat.say(Event::Options(vec![AgentOption::new(
        OptionKind::Model,
        Some("small".into()),
        vec![
            OptionValue::new("small", "Small"),
            OptionValue::new("large", "Large"),
        ],
    )]));
    let kind = OptionKind::Model;
    assert_eq!(chat.conversation.set_option(kind, &"huge".into()), None);
    assert_eq!(
        chat.conversation
            .set_option(OptionKind::Effort, &"low".into()),
        None
    );

    let action = chat.conversation.set_option(kind, &"large".into()).unwrap();
    let option = chat.conversation.option(kind).unwrap();
    assert_eq!(option.changing(), Some(&"large".into()));
    assert_eq!(option.current, Some("small".into()));

    chat.send(action);
    let option = chat.conversation.option(kind).unwrap();
    assert_eq!(option.changing(), None);
    assert_eq!(option.current, Some("small".into()));
    let refused = option.refused().unwrap();
    assert_eq!(refused.detail(), Some(&"not in your plan".into()));
}

#[test]
fn a_list_from_before_a_change_does_not_end_the_waiting() {
    let list = |state| {
        Servers::new(
            vec![Server::new("a", state)],
            Some(Switch {
                kept: Kept::Project,
            }),
        )
    };
    let mut chat = Chat::new(FakeAgent::silent());
    chat.say(Event::Servers(list(ServerState::Connected)));
    let off = chat.conversation.switch_server(&"a".into(), false);
    chat.send(off.unwrap());
    let is_off = |chat: &Chat| {
        let server = &chat.conversation.servers().unwrap().list[0];
        (server.is_changing(), server.is_on())
    };
    chat.say(Event::Servers(list(ServerState::Connected)));
    assert_eq!(is_off(&chat), (true, false));
    assert!(chat
        .conversation
        .switch_server(&"a".into(), false)
        .is_none());
    let mut answer = list(ServerState::Off);
    answer.answers = vec!["a".into()];
    chat.say(Event::Servers(answer));
    assert_eq!(is_off(&chat), (false, false));
}
