//! Taking back messages and branching. Codex keeps both to whole answers: the
//! message that began one can be taken back, one that joined it cannot.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::content::{self, error_text, list, string, REPLY};
use super::session::{refused, Ours, Session};
use crate::{
    Branch, Branching, CacheUse, ChatError, ContextPart, ContextUse, EscapeTwice, Event, FileRule,
    Function, ItemKind, OwnCommand, OwnFunctions, Part, Point, PointId, Points, Preview, Reason,
    Rewound, Scope, TakingBack, Text, UserMessage,
};

/// Messages that a list offers.
const POINTS: usize = 100;
/// Answers of a page. A page that is too large is asked for again with fewer.
const PAGE: u32 = 20;
/// How long Codex gets to let go of a new conversation, so that the process
/// of another tab can open it.
const LET_GO: Duration = Duration::from_secs(5);

const COMMANDS: &[OwnCommand] = &[
    OwnCommand {
        function: Function::Branch,
        name: "fork",
        aliases: &[],
        takes_name: true,
    },
    OwnCommand {
        function: Function::Servers,
        name: "mcp",
        aliases: &[],
        takes_name: false,
    },
];

pub(super) fn own(thread: &Value) -> OwnFunctions {
    // It refuses to take anything back in one that an older version began.
    let can_take_back = string(thread, "historyMode") != Some("legacy");
    OwnFunctions {
        commands: COMMANDS,
        escape_twice: can_take_back.then_some(EscapeTwice { within: None }),
        take_back: can_take_back.then_some(TakingBack {
            chosen: true,
            files: FileRule::Stay,
            restorable: false,
            returns_unsent: false,
            ends_commands: true,
        }),
        branch: Some(Branching {
            before_message: false,
        }),
        only_there: vec!["side".into(), "btw".into()],
    }
}

/// Why stored answers are looked through.
#[derive(Clone, PartialEq)]
pub(super) enum Look {
    List,
    /// For the message to take back, by its answer.
    Find(String),
}

/// What the user asked for and Codex has not finished.
#[derive(Default)]
pub(super) struct Rewind {
    /// Newest first.
    points: Vec<Point>,
    /// The newest answer when the list was made.
    latest: Option<String>,
    /// The message that is being taken back.
    message: Option<UserMessage>,
    /// Codex did not say whether it took it back.
    error: Option<ChatError>,
    /// Its notice about what was taken back from here is still to come.
    echo: bool,
    /// The conversation is being read again, so what comes from before is
    /// not part of it.
    pub reads: bool,
    /// A new conversation that this process still holds.
    branch: Option<(String, Instant)>,
}

impl Session {
    pub(super) fn list_points(&mut self) {
        self.rewind.points.clear();
        if !self.is_named() {
            // Nothing was said yet.
            return self.emit(Event::Points(Ok(Points::default())));
        }
        self.look(Look::List, None, PAGE);
    }

    /// Files stay in any case.
    pub(super) fn preview(&mut self, point: PointId) {
        self.emit(Event::Preview {
            point,
            preview: Ok(Preview {
                files: Some(Vec::new()),
                ..Preview::default()
            }),
        });
    }

    pub(super) fn take_back(&mut self, point: Option<PointId>) {
        let Some(point) = point.filter(|_| self.is_free()) else {
            return self.keep(Reason::Refused.into());
        };
        self.look(Look::Find(point.as_str().to_owned()), None, PAGE);
    }

    /// Codex would stop an answer to take a message back.
    fn is_free(&self) -> bool {
        self.is_named() && !self.working && self.turn.is_none() && self.prompts.is_empty()
    }

    fn look(&mut self, look: Look, cursor: Option<Value>, limit: u32) {
        let mut params = json!({
            "threadId": self.thread,
            "limit": limit.max(1),
            "sortDirection": "desc",
            "itemsView": "full",
        });
        if limit == 0 || look == Look::List {
            params["deferImages"] = true.into();
        }
        if let Some(cursor) = &cursor {
            params["cursor"] = cursor.clone();
        }
        let what = Ours::Turns {
            look,
            cursor,
            limit,
        };
        self.ask("thread/turns/list", params, what);
    }

    pub(super) fn turns_too_large(&mut self, look: Look, cursor: Option<Value>, limit: u32) {
        match (limit, &look) {
            (0, Look::List) => self.emit(Event::Points(Err(Reason::Protocol.into()))),
            (0, Look::Find(_)) => self.keep(Reason::Protocol.into()),
            _ => self.look(look, cursor, if limit == 1 { 0 } else { limit / 4 }),
        }
    }

    pub(super) fn turns(
        &mut self,
        look: Look,
        cursor: Option<Value>,
        answer: Result<Value, Value>,
    ) {
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => {
                let error = refused(&error);
                return match look {
                    Look::List => self.emit(Event::Points(Err(error))),
                    Look::Find(_) => self.keep(error),
                };
            }
        };
        let turns = list(&answer, "data");
        let next = answer.get("nextCursor").filter(|next| next.is_string());
        let latest = turns.first().and_then(|turn| string(turn, "id"));
        match look {
            Look::List => {
                if cursor.is_none() {
                    self.rewind.latest = latest.map(str::to_owned);
                }
                self.add_points(turns);
                let more = self.rewind.points.len() > POINTS;
                match next {
                    Some(next) if !more => self.look(Look::List, Some(next.clone()), PAGE),
                    _ => self.tell_points(more),
                }
            }
            Look::Find(wanted) => {
                if cursor.is_none() && latest != self.rewind.latest.as_deref() {
                    let words = "The conversation went on after the list was made.";
                    return self.keep(ChatError::with_detail(Reason::Refused, words));
                }
                let found = turns
                    .iter()
                    .find(|turn| string(turn, "id") == Some(&wanted));
                match (found.map(prompt), next) {
                    (Some(Some((_, message))), _) => self.revert(&wanted, message),
                    (None, Some(next)) => {
                        self.look(Look::Find(wanted), Some(next.clone()), PAGE);
                    }
                    _ => self.keep(Reason::NotFound.into()),
                }
            }
        }
    }

    fn add_points(&mut self, turns: &[Value]) {
        for turn in turns {
            let (Some(id), Some((value, message))) = (string(turn, "id"), prompt(turn)) else {
                continue;
            };
            // One that was sent from here has the name that it got here.
            let own = string(value, "clientId").filter(|id| self.shown.contains(*id));
            self.rewind.points.push(Point {
                id: id.into(),
                item: own.or_else(|| string(value, "id")).map(Into::into),
                text: message.text,
                sent: super::threads::time(turn, "startedAt", Duration::from_secs),
                scopes: vec![Scope::Conversation],
                can_branch: false,
            });
        }
    }

    fn tell_points(&mut self, more: bool) {
        let mut points = std::mem::take(&mut self.rewind.points);
        points.truncate(POINTS);
        points.reverse();
        self.emit(Event::Points(Ok(Points { points, more })));
    }

    fn revert(&mut self, turn: &str, message: UserMessage) {
        if !self.is_free() {
            return self.keep(Reason::Refused.into());
        }
        self.rewind.message = Some(message);
        self.rewind.error = None;
        self.rewind.echo = true;
        let params = json!({ "threadId": self.thread, "beforeTurnId": turn });
        self.ask("thread/revert", params, Ours::Revert);
    }

    pub(super) fn revert_answered(&mut self, answer: Result<Value, Value>) {
        if let Err(error) = answer {
            self.rewind.echo = false;
            // Codex's own interface takes these for a refusal before anything
            // was done, and any other error for not knowing.
            let code = error.get("code").and_then(Value::as_i64);
            if code.is_some_and(|code| (-32602..=-32600).contains(&code)) {
                self.rewind.message = None;
                return self.keep(refused(&error));
            }
            let words = error_text(&error);
            self.rewind.error = Some(ChatError::with_detail(Reason::Protocol, words));
        }
        self.read_again();
    }

    /// Messages were taken back, here or elsewhere.
    pub(super) fn reverted(&mut self) {
        if std::mem::take(&mut self.rewind.echo) {
            return;
        }
        self.read_again();
    }

    /// Reads the conversation in place of what was reported. Codex starts it
    /// anew for this, which ends its commands.
    fn read_again(&mut self) {
        let thread = self.thread.clone();
        let requests: Vec<_> = self
            .requests
            .iter()
            .filter(|(_, asked)| asked.thread == thread)
            .map(|(id, _)| id.clone())
            .collect();
        for request in requests {
            self.request_ended(&request);
        }
        self.questions.clear();
        self.shown.clear();
        self.background.clear();
        self.agents.retain(|_, agent| agent.turn.is_some());
        self.pages.clear();
        self.emit(Event::Context(None));
        self.rewind.reads = true;
        self.ask_page(&thread, false);
    }

    /// The conversation was read again. `latest` is its newest answer; an
    /// error means that it could not be read.
    pub(super) fn read_done(&mut self, latest: Result<Option<&str>, ()>) {
        if !std::mem::take(&mut self.rewind.reads) {
            return;
        }
        let latest = latest.map(|latest| latest == self.rewind.latest.as_deref());
        let agents: Vec<_> = self.agents.keys().cloned().collect();
        for thread in agents {
            self.tell_agent(&thread);
            self.ask_page(&thread, false);
        }
        let thread = self.thread.clone();
        self.ask_terminals(&thread);
        let Some(message) = self.rewind.message.take() else {
            return;
        };
        let (conversation, error) = match (self.rewind.error.take(), latest) {
            // It said that it did it, and has the last answer all the same.
            (None, Ok(true)) => (Part::Unknown, Some(Reason::Protocol.into())),
            (None, _) | (_, Ok(false)) => (Part::Changed, None),
            (error, Ok(true)) => (Part::Unchanged, error),
            (error, Err(())) => (Part::Unknown, error),
        };
        let is_changed = conversation == Part::Changed;
        self.emit(Event::Rewound(Rewound {
            function: Function::TakeBack,
            conversation,
            files: Part::NotAsked,
            changed: Vec::new(),
            skipped: 0,
            message: is_changed.then_some(message),
            error,
        }));
    }

    /// Nothing was taken back.
    fn keep(&mut self, error: ChatError) {
        let rewound = Rewound::refused(Function::TakeBack, Scope::Conversation, error);
        self.emit(Event::Rewound(rewound));
    }

    // Branches.

    pub(super) fn branch(&mut self, name: Option<Text>) {
        if !self.is_free() {
            return self.emit(Event::Branched(Err(Reason::Refused.into())));
        }
        let mut params = json!({ "threadId": self.thread, "excludeTurns": true });
        if self.link.own().is_some() {
            // Only one process can have a conversation, and the new tab has
            // its own.
            params["config"] = json!({ "thread_unload_delay_secs": 0 });
        }
        self.ask("thread/fork", params, Ours::Fork(name));
    }

    pub(super) fn forked(&mut self, name: Option<Text>, answer: Result<Value, Value>) {
        let answer = match answer {
            Ok(answer) => answer,
            Err(error) => return self.emit(Event::Branched(Err(refused(&error)))),
        };
        let thread = answer.get("thread").and_then(|thread| string(thread, "id"));
        let Some(thread) = thread.filter(|thread| *thread != self.thread) else {
            return self.emit(Event::Branched(Err(Reason::Protocol.into())));
        };
        match name {
            Some(name) => {
                let params = json!({ "threadId": thread, "name": name.as_str() });
                self.ask("thread/name/set", params, Ours::Named(thread.to_owned()));
            }
            None => self.let_go(thread),
        }
    }

    /// Leaves the new conversation to the tab that will show it.
    pub(super) fn let_go(&mut self, thread: &str) {
        self.rewind.branch = Some((thread.to_owned(), Instant::now() + LET_GO));
        let params = json!({ "threadId": thread });
        self.ask("thread/unsubscribe", params, Ours::Other);
        if self.link.own().is_none() {
            self.branch_is_free();
        }
    }

    /// Whether `thread` is the new conversation, which Codex has let go.
    pub(super) fn is_branch(&self, thread: &str) -> bool {
        matches!(&self.rewind.branch, Some((branch, _)) if branch == thread)
    }

    pub(super) fn branch_due(&self) -> Option<Instant> {
        self.rewind.branch.as_ref().map(|(_, due)| *due)
    }

    pub(super) fn branch_is_free(&mut self) {
        if let Some((thread, _)) = self.rewind.branch.take() {
            self.emit(Event::Branched(Ok(Branch {
                conversation: thread.into(),
                of: None,
                message: None,
            })));
        }
    }

    pub(super) fn usage(&mut self, params: &Value) {
        let usage = params.get("tokenUsage").unwrap_or(&Value::Null);
        let used = usage["last"]["totalTokens"].as_u64();
        let total = usage["modelContextWindow"].as_u64();
        let context = used
            .zip(total.filter(|total| *total > 0))
            .map(|(used, total)| ContextUse {
                used,
                total,
                parts: parts(&usage["last"]),
                cache: CacheUse::of(
                    &usage["last"]["cachedInputTokens"],
                    &usage["last"]["cacheWriteInputTokens"],
                    usage["last"]["inputTokens"].as_u64(),
                ),
            });
        self.emit(Event::Context(context));
    }
}

/// What the tokens of an answer are. The input counts what was cached, and the
/// output the reasoning.
fn parts(last: &Value) -> Vec<ContextPart> {
    let count = |key: &str| last[key].as_u64();
    let rest = |all: &str, part: &str| Some(count(all)?.saturating_sub(count(part).unwrap_or(0)));
    let written = count("cacheWriteInputTokens").unwrap_or(0);
    let new = rest("inputTokens", "cachedInputTokens").map(|new| new.saturating_sub(written));
    ContextPart::list([
        ("Cached input", count("cachedInputTokens")),
        ("Newly cached input", count("cacheWriteInputTokens")),
        ("New input", new),
        ("Reasoning", count("reasoningOutputTokens")),
        ("Answer", rest("outputTokens", "reasoningOutputTokens")),
    ])
}

/// The message that began an answer, as it is stored and as it was written.
/// One about the changes of a review is not the user's.
fn prompt(turn: &Value) -> Option<(&Value, UserMessage)> {
    let first = list(turn, "items").iter().find(|item| {
        matches!(
            string(item, "type"),
            Some("userMessage" | "enteredReviewMode")
        )
    })?;
    let is_reply = string(first, "clientId").is_some_and(|id| id.starts_with(REPLY));
    if is_reply || string(turn, "status") == Some("inProgress") {
        return None;
    }
    let place = content::Place {
        task: None,
        thread: None,
    };
    match content::item(first, &place)?.kind {
        ItemKind::User(message) => Some((first, message)),
        _ => None,
    }
}
