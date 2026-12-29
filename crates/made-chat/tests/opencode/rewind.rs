//! Taking back, restoring and branching, and the context in use.

use super::*;

const STAGE: &str = "/api/session/ses_1/revert/stage";
const REVERT: &str = "/api/session/ses_1/revert";
const FORK: &str = "/api/session/ses_1/fork";

fn stored() -> Vec<Value> {
    let tokens = json!({ "input": 1000, "output": 200, "reasoning": 30,
        "cache": { "read": 4000, "write": 5 } });
    let mut last = said("m5", "third");
    last["tokens"] = tokens;
    last["model"] = json!({ "id": "big/one", "providerID": "acme" });
    let mut two = message("m2", "two");
    two["time"] = json!({ "created": 5000 });
    two["files"] = json!([{ "data": "AQID", "mime": "image/png", "name": "a.png" }]);
    vec![
        message("m0", "one"),
        said("m1", "first"),
        two,
        said("m3", "second"),
        message("m4", "three"),
        last,
    ]
}

fn open() -> (Server, User) {
    let server = Server::new();
    {
        let mut state = server.state();
        state.messages.insert(SESSION.into(), stored());
        state.changes = vec![json!({ "file": "src/a.rs", "status": "modified" })];
        state.models[0]["limit"] = json!({ "context": 200_000, "output": 32_000 });
    }
    let user = fresh(&server);
    (server, user)
}

/// Everything that the service was asked to change.
fn changes(server: &Server) -> Vec<String> {
    let state = server.state();
    let asked = state.asked.iter().filter(|one| one.method != "GET");
    asked
        .map(|one| format!("{} {}", one.method, one.path))
        .collect()
}

impl User {
    pub fn rewound(&mut self) -> Rewound {
        self.until("what became of it", |user| {
            user.conversation.changing().is_none()
        });
        self.conversation.take_rewound().expect("a result")
    }

    pub fn undo(&mut self) -> Rewound {
        let action = self
            .conversation
            .take_back_last()
            .expect("may be taken back");
        self.act(action);
        self.rewound()
    }

    pub fn redo(&mut self) -> Rewound {
        let action = self.conversation.restore().expect("may be restored");
        self.act(action);
        self.rewound()
    }

    pub fn branched(&mut self, before: Option<&str>) -> Result<Branch, ChatError> {
        let before = before.map(PointId::from);
        let action = self.conversation.branch(before.as_ref(), None);
        self.act(action.expect("may be copied"));
        self.until("a branch", |user| user.conversation.changing().is_none());
        self.conversation.take_branched().expect("an answer")
    }

    pub fn points(&mut self) -> Vec<Point> {
        let action = self.conversation.list_points().expect("may be listed");
        self.act(action);
        self.until("points", |user| {
            *user.conversation.points() != Asked::Waiting
        });
        match self.conversation.points() {
            Asked::Here(points) => points.points.clone(),
            other => panic!("{other:?}"),
        }
    }
}

/// The service names files from there.
fn at_top(file: &str) -> FilePath {
    std::path::Path::new(server::TOP).join(file).into()
}

fn words(rewound: &Rewound) -> &str {
    rewound.message.as_ref().unwrap().text.as_str()
}

#[test]
fn the_offer_has_the_names_and_rules_of_the_program() {
    let (server, mut user) = open();
    let own = user.conversation.capabilities().own.clone();
    assert_eq!(own.escape_twice, Some(EscapeTwice { within: None }));
    let back = own.take_back.unwrap();
    assert!(!back.chosen && back.restorable && !back.returns_unsent);
    assert!(matches!(
        back.files,
        FileRule::Always(Restored {
            loses_later_changes: false,
            loses_changes_meanwhile: true,
            ..
        })
    ));
    let names = |user: &User| -> Vec<_> {
        user.conversation
            .own_commands()
            .map(|own| own.name)
            .collect()
    };
    // There is nothing to restore yet.
    assert_eq!(names(&user), ["undo", "fork", "mcps"]);
    user.undo();
    assert_eq!(names(&user), ["undo", "redo", "fork", "mcps"]);

    let own = |function| Typed::Own {
        function,
        name: None,
    };
    for (text, typed) in [
        ("/undo", own(Function::TakeBack)),
        ("/redo", own(Function::Restore)),
        ("/fork", own(Function::Branch)),
        ("/timeline", Typed::OnlyThere),
        ("/fork this", Typed::OnlyThere),
        ("/review", Typed::Message),
    ] {
        assert_eq!(user.conversation.typed(text), typed, "{text}");
        if typed != Typed::Message {
            let id = user.say(text);
            let queued = user.conversation.queue().iter().find(|it| it.id() == id);
            assert!(
                matches!(queued.unwrap().state(), QueuedState::Refused(error)
                if *error.reason() == Reason::NotAMessage)
            );
        }
    }
    user.settle();
    assert!(server.asked("POST", "/api/session/ses_1/prompt").is_empty());
}

#[test]
fn undo_takes_back_one_message_after_another_and_redo_all_of_them() {
    let (server, mut user) = open();
    assert_eq!(user.lines().len(), 6);
    let rewound = user.undo();
    assert!(rewound.is_complete());
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Changed, Part::Changed)
    );
    assert_eq!(rewound.changed, [at_top("src/a.rs")]);
    assert_eq!(words(&rewound), "three");
    // The event about it is not another change.
    let staged = json!({ "revert": { "messageID": "m4" } });
    server.says("session.revert.staged", staged);
    assert_eq!(
        server.asked("POST", STAGE)[0].body,
        json!({ "messageID": "m4" })
    );
    assert!(user.conversation.can_restore());

    let rewound = user.undo();
    assert_eq!(words(&rewound), "two");
    assert_eq!(rewound.message.as_ref().unwrap().images.len(), 1);
    assert_eq!(user.lines(), ["user: one Done", "answer: first Done"]);
    server.says(
        "session.revert.staged",
        json!({ "revert": { "messageID": "m2" } }),
    );

    let rewound = user.redo();
    assert_eq!(rewound.function, Function::Restore);
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Changed, Part::Changed)
    );
    assert_eq!(rewound.changed, [at_top("src/a.rs")]);
    assert_eq!(words(&rewound), "two");
    assert_eq!(user.lines().len(), 6);
    assert!(!user.conversation.can_restore());
    assert_eq!(user.conversation.restore(), None);
    assert_eq!(server.asked("DELETE", REVERT).len(), 1);

    // The first message can be taken back too, and then nothing is left.
    server.state().changes.clear();
    let rewound = user.undo();
    assert_eq!((rewound.files, rewound.error), (Part::Unchanged, None));
    user.undo();
    user.undo();
    assert!(user.lines().is_empty());
    let rewound = user.undo();
    assert_eq!(rewound.conversation, Part::Unchanged);
    assert_eq!(*rewound.error.unwrap().reason(), Reason::NotFound);
}

#[test]
fn a_chosen_message_is_taken_back_with_all_after_it() {
    let (server, mut user) = open();
    let points = user.points();
    let action = user.conversation.take_back(&points[1].id, Scope::Both);
    user.act(action.expect("may be taken back"));
    let rewound = user.rewound();
    assert!(rewound.is_complete());
    assert_eq!(words(&rewound), "two");
    let asked = server.asked("POST", STAGE);
    assert_eq!(asked[0].body, json!({ "messageID": "m2" }));
    assert_eq!(user.lines(), ["user: one Done", "answer: first Done"]);
    user.redo();
    assert_eq!(user.lines().len(), 6);

    // One that is gone changes nothing.
    user.act(Action::TakeBack {
        point: Some("other".into()),
        scope: Scope::Both,
    });
    user.until("a refusal", |user| {
        user.count(|event| matches!(event, Event::Rewound(it) if it.error.is_some())) == 1
    });
    assert_eq!(server.asked("POST", STAGE).len(), 1);
    assert_eq!(user.lines().len(), 6);
}

#[test]
fn what_was_taken_back_in_the_terminal_can_be_restored_until_the_next_message() {
    let server = Server::new();
    {
        let mut state = server.state();
        state.messages.insert(SESSION.into(), stored());
        state.session["revert"] = json!({ "messageID": "m2", "files": [{ "file": "src/a.rs" }] });
    }
    let mut user = fresh(&server);
    assert_eq!(user.lines().len(), 2);
    assert!(user.conversation.can_restore());
    user.say("another way");
    // The service forgets what was taken back with it.
    server.wait_for("POST", "/api/session/ses_1/prompt");
    {
        let mut state = server.state();
        state.session["revert"] = Value::Null;
        state.messages.get_mut(SESSION).unwrap().truncate(2);
    }
    server.says("session.revert.committed", json!({ "to": "m2" }));
    user.until("nothing to restore", |user| {
        !user.conversation.can_restore()
    });
}

#[test]
fn a_refusal_changes_nothing() {
    let (server, mut user) = open();
    let busy = (409, json!({ "message": "Session is busy" }));
    server
        .state()
        .answers
        .insert(format!("POST {STAGE}"), busy.clone());
    let rewound = user.undo();
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Unchanged, Part::Unchanged)
    );
    assert_eq!(rewound.message, None);
    assert!(rewound.error.unwrap().detail().is_some());
    assert_eq!(user.lines().len(), 6);
    assert!(!user.conversation.can_restore());

    server.state().answers.clear();
    user.undo();
    server
        .state()
        .answers
        .insert(format!("DELETE {REVERT}"), busy);
    let rewound = user.redo();
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Unchanged, Part::Unchanged)
    );
    assert!(user.conversation.can_restore());
    assert_eq!(user.lines().len(), 4);
}

#[test]
fn a_failure_half_way_is_told_as_the_service_has_it() {
    let (server, mut user) = open();
    let broken = (500, json!({ "message": "snapshot failed" }));
    server
        .state()
        .answers
        .insert(format!("POST {STAGE}"), broken);
    // The files may have changed, and the conversation did not.
    let rewound = user.undo();
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Unchanged, Part::Unknown)
    );
    assert!(rewound.error.is_some() && rewound.message.is_none());
    assert_eq!(user.lines().len(), 6);

    // It failed after it was done.
    server.state().session["revert"] =
        json!({ "messageID": "m4", "files": [{ "file": "src/a.rs" }] });
    let rewound = user.undo();
    assert_eq!(
        (rewound.conversation, rewound.files),
        (Part::Changed, Part::Changed)
    );
    assert_eq!(rewound.changed, [at_top("src/a.rs")]);
    assert_eq!(user.lines().len(), 4);
}

#[test]
fn after_a_loss_the_service_says_what_it_has() {
    for done in [false, true] {
        let (server, mut user) = open();
        {
            let mut state = server.state();
            state.hang_up.push(format!("POST {STAGE}"));
            if done {
                state.session["revert"] = json!({ "messageID": "m4", "files": [] });
            }
        }
        let rewound = user.undo();
        let (part, left) = if done {
            (Part::Changed, 4)
        } else {
            (Part::Unchanged, 6)
        };
        assert_eq!(rewound.conversation, part);
        assert_eq!(rewound.error.is_some(), !done);
        assert_eq!(user.lines().len(), left);
    }
}

#[test]
fn nothing_happens_while_it_works() {
    let (server, mut user) = open();
    server.says("session.execution.started", json!({}));
    user.until("work", |user| user.conversation.is_working());
    assert_eq!(user.conversation.take_back_last(), None);
    assert_eq!(user.conversation.list_points(), None);
    assert_eq!(user.conversation.branch(None, None), None);
    for action in [
        Action::TakeBack {
            point: None,
            scope: Scope::Both,
        },
        Action::Branch {
            before: None,
            name: None,
        },
    ] {
        user.act(action);
    }
    user.settle();
    assert!(!user.conversation.take_rewound().unwrap().is_complete());
    assert!(user.conversation.take_branched().unwrap().is_err());
    assert_eq!(changes(&server), [""; 0]);
}

#[test]
fn a_copy_is_whole_or_ends_before_a_message() {
    let (server, mut user) = open();
    let points = user.points();
    let told: Vec<_> = points
        .iter()
        .map(|it| (it.id.as_str(), it.text.as_str()))
        .collect();
    assert_eq!(told, [("m0", "one"), ("m2", "two"), ("m4", "three")]);
    assert!(points
        .iter()
        .all(|it| it.can_branch && it.scopes == [Scope::Both]));
    assert!(points[1].sent.is_some());
    // It does not say beforehand which files would change.
    let action = user.conversation.preview(&points[1].id).unwrap();
    user.act(action);
    user.until("a preview", |user| {
        *user.conversation.preview_of(&points[1].id) == Asked::Here(Preview::default())
    });
    assert_eq!(changes(&server), [""; 0], "looking changes nothing");

    let branch = user.branched(Some("m2")).unwrap();
    assert_eq!((branch.conversation, branch.of), ("ses_2".into(), None));
    assert_eq!(branch.message.unwrap().text, "two".into());
    let branch = user.branched(None).unwrap();
    assert_eq!(branch.message, None);
    let bodies = |server: &Server| -> Vec<Value> {
        let asked = server.asked("POST", FORK).into_iter();
        asked.map(|one| one.body).collect()
    };
    assert_eq!(bodies(&server), [json!({ "before": "m2" }), json!({})]);
    assert_eq!(user.lines().len(), 6, "the original stays");

    // Without what was taken back.
    user.undo();
    user.branched(None).unwrap();
    assert_eq!(bodies(&server)[2], json!({ "before": "m4" }));

    assert_eq!(user.conversation.branch(Some(&"other".into()), None), None);
    let action = Action::Branch {
        before: Some("other".into()),
        name: None,
    };
    user.act(action);
    user.until("a refusal", |user| {
        user.count(|event| matches!(event, Event::Branched(Err(_)))) == 1
    });
    for answer in [
        (400, json!({ "message": "no" })),
        (200, json!({ "data": {} })),
    ] {
        server
            .state()
            .answers
            .insert(format!("POST {FORK}"), answer);
        assert!(user.branched(None).is_err());
    }
    server.state().answers.clear();
    server.state().hang_up.push(format!("POST {FORK}"));
    assert!(user.branched(None).is_err());
}

fn parts(told: &[(&str, u64)]) -> Vec<ContextPart> {
    let parts = told.iter().map(|(name, tokens)| ContextPart {
        name: (*name).into(),
        tokens: *tokens,
    });
    parts.collect()
}

#[test]
fn the_context_in_use_is_that_of_the_last_answer() {
    let (server, mut user) = open();
    let context = |user: &User| user.conversation.context().cloned();
    assert_eq!(
        context(&user),
        Some(ContextUse {
            used: 5235,
            total: 200_000,
            parts: parts(&[
                ("Cached input", 4000),
                ("Newly cached input", 5),
                ("New input", 1000),
                ("Reasoning", 30),
                ("Answer", 200)
            ]),
            cache: Some(CacheUse {
                read: 4000,
                written: 5,
                input: 5005
            }),
        })
    );
    server.says("session.execution.started", json!({}));
    let model =
        json!({ "assistantMessageID": "m7", "model": { "id": "big/one", "providerID": "acme" } });
    server.says("session.step.started", model);
    server.says(
        "session.step.ended",
        json!({ "assistantMessageID": "m7", "tokens": { "input": 10, "output": 1, "reasoning": 0,
            "cache": { "read": 6000, "write": 0 } } }),
    );
    user.until("new counts", |user| {
        context(user)
            == Some(ContextUse {
                used: 6011,
                total: 200_000,
                parts: parts(&[("Cached input", 6000), ("New input", 10), ("Answer", 1)]),
                cache: Some(CacheUse {
                    read: 6000,
                    written: 0,
                    input: 6010,
                }),
            })
    });
    // The size of the other model is not known.
    server.says(
        "session.step.started",
        json!({ "assistantMessageID": "m8", "model": { "id": "small", "providerID": "acme" } }),
    );
    server.says(
        "session.step.ended",
        json!({ "assistantMessageID": "m8", "tokens": { "input": 10 } }),
    );
    user.until("no counts", |user| context(user).is_none());
}

#[test]
fn the_cost_is_that_of_the_whole_session() {
    let (server, mut user) = open();
    let cost = |user: &User| user.conversation.cost();
    assert_eq!(cost(&user), None);
    let told = |cost: f64| json!({ "cost": cost, "tokens": { "input": 10 } });
    server.says("session.usage.updated", told(0.0375));
    let known = Some(Cost {
        millionths: 37_500,
        estimate: true,
    });
    user.until("the cost", |user| cost(user) == known);
}

#[test]
fn no_content_of_it_reaches_debug() {
    const MARKER: &str = "MARKER-0455";
    let (server, _) = open();
    {
        let mut state = server.state();
        state.messages.get_mut(SESSION).unwrap()[4]["text"] = MARKER.into();
        state.changes = vec![json!({ "file": MARKER })];
    }
    let mut user = fresh(&server);
    user.points();
    let mut told = format!("{:?}", user.conversation.points());
    told += &format!("{:?}", user.branched(Some("m4")));
    let rewound = user.undo();
    assert_eq!(words(&rewound), MARKER);
    told += &format!("{rewound:?} {:?} {:?}", user.log, user.conversation);
    assert!(!told.contains(MARKER), "{told}");
}
