//! Taking back messages, and branches.
//!
//! Files go back with a request of the program. For the conversation it is
//! started again in the same place with an earlier entry as the last one,
//! which is how it lets others do it. Until the next message its stored
//! conversation stays as it was, so when that fails it starts again as before.

use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{Ours, Phase, Session};
use crate::claude::options::{SERVERS, TERMINAL};
use crate::claude::tools::{flag, list, string};
use crate::claude::transcript::{Files, Prompts};
use crate::claude::{command, new_id};
use crate::process::Input;
use crate::{
    Branch, BranchOf, Branching, CacheUse, ChatError, ContextPart, ContextUse, Cost, EscapeTwice,
    Event, FilePath, FileRule, Function, ItemId, ItemKind, NotCovered, OptionKind, OwnCommand,
    OwnFunctions, Part, Point, PointId, Points, Preview, Reason, Restored, Rewound, Scope,
    TakingBack, Text, UserMessage, ValueId,
};

/// Messages that a list offers. The program keeps the files of as many.
const POINTS: usize = 100;

/// How long the program may take to end by itself, and then by force.
const GOODBYE: Duration = Duration::from_secs(5);

const COMMANDS: [OwnCommand; 3] = [
    OwnCommand {
        function: Function::TakeBack,
        name: "rewind",
        aliases: &["checkpoint", "undo"],
        takes_name: false,
    },
    OwnCommand {
        function: Function::Branch,
        name: "branch",
        aliases: &[],
        takes_name: true,
    },
    OwnCommand {
        function: Function::Servers,
        name: SERVERS,
        aliases: &[],
        takes_name: false,
    },
];

/// Both start work in a copy of the conversation.
const COPIES: [&str; 2] = ["fork", "subtask"];

pub(super) fn own() -> OwnFunctions {
    OwnFunctions {
        commands: &COMMANDS,
        escape_twice: Some(EscapeTwice { within: None }),
        take_back: Some(TakingBack {
            chosen: true,
            files: FileRule::Chosen(Restored {
                loses_later_changes: true,
                loses_changes_meanwhile: false,
                not_covered: &[
                    NotCovered::Commands,
                    NotCovered::Subagents,
                    NotCovered::Links,
                ],
            }),
            restorable: false,
            returns_unsent: true,
            ends_commands: true,
        }),
        branch: Some(Branching {
            before_message: false,
        }),
        only_there: COPIES
            .iter()
            .chain(&TERMINAL)
            .map(|name| (*name).into())
            .collect(),
    }
}

/// A message that is being taken back.
pub(super) struct Rewinding {
    id: PointId,
    scope: Scope,
    message: UserMessage,
    /// The entry that becomes the last one, until that was tried.
    until: Option<String>,
    files: Part,
    /// Those that would change, and then those that did.
    changed: Vec<FilePath>,
    skipped: usize,
    /// Why the conversation is as it was.
    error: Option<ChatError>,
}

/// The first message after an earlier entry. Where it is stored shows whether
/// the program really went on from there.
pub(super) struct Unproven {
    message: String,
    /// Messages that no longer count.
    removed: Vec<ItemId>,
}

impl Session {
    fn is_free(&self) -> bool {
        matches!(self.phase, Phase::Open) && !self.working && self.rewinding.is_none()
    }

    /// A branch that has a file of its own no longer needs the original.
    fn settle_branch(&mut self) {
        let Some(data) = self.start.data.as_deref().filter(|_| self.branch.is_some()) else {
            return;
        };
        if Files::find(data, &self.start.open.folder, &self.start.id).is_some() {
            self.branch = None;
            self.files = None;
        }
    }

    fn prompts(&mut self) -> Prompts {
        self.settle_branch();
        let cut = self.cut.clone();
        self.files()
            .and_then(|files| files.prompts(cut.as_deref(), POINTS))
            .unwrap_or_default()
    }

    pub(super) fn list_points(&mut self) {
        if !self.is_free() {
            return self.emit(Event::Points(Err(Reason::Refused.into())));
        }
        let Prompts { prompts, more } = self.prompts();
        let point = |prompt: crate::claude::transcript::Prompt| {
            let ItemKind::User(message) = prompt.item.kind else {
                return None;
            };
            let can = [
                (Scope::Both, prompt.until.is_some() && prompt.begins),
                (Scope::Conversation, prompt.until.is_some()),
                (Scope::Files, prompt.begins),
            ];
            Some(Point {
                id: prompt.item.id.as_str().into(),
                text: match &message.command {
                    Some(command) => {
                        let text = format!("/{} {}", command.as_str(), message.text.as_str());
                        text.trim_end().into()
                    }
                    None => message.text,
                },
                item: Some(prompt.item.id),
                sent: prompt.sent,
                scopes: can
                    .iter()
                    .filter(|(_, can)| *can)
                    .map(|(it, _)| *it)
                    .collect(),
                can_branch: false,
            })
        };
        let points = prompts.into_iter().filter_map(point);
        let points = points.filter(|point| !point.scopes.is_empty()).collect();
        self.emit(Event::Points(Ok(Points { points, more })));
    }

    pub(super) fn preview(&mut self, point: PointId) {
        if !self.is_free() {
            let preview = Err(Reason::Refused.into());
            return self.emit(Event::Preview { point, preview });
        }
        self.ask(files_request(&point, true), Ours::Preview(point));
    }

    pub(super) fn previewed(&mut self, point: PointId, error: Option<String>, body: &Value) {
        let preview = match refusal(error, body) {
            Some(error) => Preview {
                refused: Some(error),
                ..Preview::default()
            },
            None => {
                let number = |key: &str| body.get(key).and_then(Value::as_u64);
                Preview {
                    files: Some(files(body)),
                    lines: number("insertions").zip(number("deletions")),
                    refused: None,
                }
            }
        };
        let preview = Ok(preview);
        self.emit(Event::Preview { point, preview });
    }

    pub(super) fn take_back(&mut self, point: Option<PointId>, scope: Scope) {
        let refuse = |error| Event::Rewound(Rewound::refused(Function::TakeBack, scope, error));
        let Some(id) = point.filter(|_| self.is_free()) else {
            return self.emit(refuse(Reason::Refused.into()));
        };
        let Prompts { prompts, .. } = self.prompts();
        let known = prompts
            .into_iter()
            .find(|prompt| prompt.item.id.as_str() == id.as_str())
            .filter(|prompt| prompt.until.is_some() || !scope.conversation())
            .filter(|prompt| prompt.begins || !scope.files());
        let Some((message, until)) = known.and_then(|prompt| match prompt.item.kind {
            ItemKind::User(message) => Some((message, prompt.until)),
            _ => None,
        }) else {
            let words = "This message cannot be taken back.";
            return self.emit(refuse(ChatError::with_detail(Reason::Refused, words)));
        };
        let asked = |asked| {
            if asked {
                Part::Unchanged
            } else {
                Part::NotAsked
            }
        };
        self.rewinding = Some(Rewinding {
            id: id.clone(),
            scope,
            message,
            until: until.filter(|_| scope.conversation()),
            files: asked(scope.files()),
            changed: Vec::new(),
            skipped: 0,
            error: None,
        });
        if scope.files() {
            // It says beforehand whether it can.
            self.ask(files_request(&id, true), Ours::Files { tries: true });
        } else {
            self.cut();
        }
    }

    pub(super) fn files_told(&mut self, tries: bool, error: Option<String>, body: &Value) {
        let is_unsure = error.is_some() && !tries;
        let refused = refusal(error, body);
        let is_free = !self.working && matches!(self.phase, Phase::Open);
        let Some(rewinding) = &mut self.rewinding else {
            return;
        };
        if let Some(error) = refused.or((!is_free && tries).then(|| Reason::Refused.into())) {
            if is_unsure {
                rewinding.files = Part::Unknown;
            }
            rewinding.changed.clear();
            rewinding.error = Some(error);
            return self.tell_rewound(false);
        }
        let told = files(body);
        if tries {
            // Only now it says which.
            rewinding.changed = told;
            let request = files_request(&rewinding.id, false);
            return self.ask(request, Ours::Files { tries: false });
        }
        if !told.is_empty() {
            rewinding.changed = told;
        }
        if !rewinding.changed.is_empty() {
            rewinding.files = Part::Changed;
        }
        let number = |key: &str| body.get(key).and_then(Value::as_u64);
        // The first counts those of the second too.
        let skipped = number("skippedLinks").or_else(|| number("skippedForFailedBackup"));
        rewinding.skipped = skipped.map_or(0, |skipped| skipped as usize);
        if rewinding.scope == Scope::Files {
            self.tell_rewound(false);
        } else if is_free {
            self.cut();
        } else {
            // It went on by itself in the meantime.
            rewinding.error = Some(Reason::Refused.into());
            self.tell_rewound(false);
        }
    }

    fn cut(&mut self) {
        let until = self.rewinding.as_ref().and_then(|it| it.until.clone());
        self.start_again(until);
    }

    /// Starts the program again with `until` as the last entry. What it says
    /// then leads to [`Session::started_again`] or [`Session::turns_back`].
    fn start_again(&mut self, until: Option<String>) {
        self.phase = Phase::Opening(Vec::new());
        if !self.goodbye() {
            return;
        }
        for event in self.servers.restart() {
            self.emit(event);
        }
        self.settle_branch();
        self.keep_mode();
        let which = which(&self.start.id, self.branch.as_ref(), until.as_deref());
        match self.process.replace(&mut command(&self.start.open, &which)) {
            Ok(()) => {
                self.reads = true;
                self.ours.clear();
                self.greet();
            }
            Err(error) => self.fail(error),
        }
    }

    /// Waits for the end of the program. False when nothing follows it.
    fn goodbye(&mut self) -> bool {
        self.process.close_input();
        let mut until = Instant::now() + GOODBYE;
        let mut is_forced = false;
        while self.reads {
            let left = until.saturating_duration_since(Instant::now());
            match self.inbox.recv_timeout(left) {
                Ok(Input::Message(_)) => {}
                Ok(Input::Ended) => self.reads = false,
                Ok(Input::Action(action)) => self.action(action),
                Ok(Input::Close) | Err(RecvTimeoutError::Disconnected) => {
                    self.close();
                    return false;
                }
                Err(RecvTimeoutError::Timeout) if is_forced => {
                    if let Some(rewinding) = &mut self.rewinding {
                        rewinding.until = None;
                    }
                    self.fail(Reason::Ended.into());
                    return false;
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.process.end();
                    is_forced = true;
                    until = Instant::now() + GOODBYE;
                }
            }
        }
        self.process.exit(Duration::from_secs(2));
        self.process.end();
        true
    }

    /// The mode may have changed since the start, also by itself.
    fn keep_mode(&mut self) {
        if let Some(mode) = self.settings.mode.clone() {
            self.keep_option(OptionKind::Permission, &mode);
        }
    }

    /// Notes a setting for when the program starts again.
    pub(super) fn keep_option(&mut self, option: OptionKind, value: &str) {
        let options = &mut self.start.open.options;
        options.retain(|(known, _)| *known != option);
        options.push((option, ValueId::from(value)));
    }

    /// The program did not start with an earlier entry as the last one, so it
    /// starts as before. False when that was tried too, or is not the matter.
    pub(super) fn turns_back(&mut self, error: &ChatError) -> bool {
        if !matches!(self.phase, Phase::Opening(_)) {
            return false;
        }
        let Some(rewinding) = &mut self.rewinding else {
            return false;
        };
        rewinding.error.get_or_insert_with(|| error.clone());
        if rewinding.until.take().is_none() {
            self.tell_rewound(false);
            return false;
        }
        self.start_again(self.cut.clone());
        true
    }

    /// Nothing that the program had open goes on after it ended.
    pub(super) fn forget(&mut self) {
        for id in self.requests.keys().cloned().collect::<Vec<_>>() {
            self.request_ended(&id);
        }
        self.pages = None;
        self.forget_lists();
        self.subagents.clear();
        self.stored.clear();
        self.efforts.clear();
        self.message.clear();
        self.texts.clear();
        self.calls.clear();
        self.tasks.clear();
        self.current.clear();
        self.followed.clear();
        self.waiting.clear();
        self.sending.clear();
        self.commands.clear();
        self.running = false;
        self.stopping = false;
        self.outcome = crate::Outcome::None;
        self.told = false;
        self.set_context(None);
        if let Some(until) = self.rewinding.as_ref().and_then(|it| it.until.clone()) {
            self.cut = Some(until);
        }
    }

    /// The conversation was read again.
    pub(super) fn started_again(&mut self) {
        if self.pages.is_some() {
            return self.tell_rewound(true);
        }
        // What was reported last may not be what the program has.
        if let Some(rewinding) = &mut self.rewinding {
            rewinding.error.get_or_insert(Reason::Protocol.into());
        }
        self.tell_rewound(false);
        self.fail(Reason::Protocol.into());
    }

    fn tell_rewound(&mut self, is_read: bool) {
        let Some(it) = self.rewinding.take() else {
            return;
        };
        let conversation = match it.scope {
            Scope::Files => Part::NotAsked,
            _ if is_read && it.until.is_some() => Part::Changed,
            _ if it.until.is_some() && self.cut == it.until => Part::Unknown,
            _ => Part::Unchanged,
        };
        self.emit(Event::Rewound(Rewound {
            function: Function::TakeBack,
            conversation,
            files: it.files,
            changed: it.changed,
            skipped: it.skipped,
            message: (conversation == Part::Changed).then_some(it.message),
            error: it.error,
        }));
    }

    /// Notes what the program may no longer have once `message` is stored.
    pub(super) fn expect_cut(&mut self, message: &str) {
        let is_noted = |it: &Unproven| self.waiting.contains(&it.message);
        if self.unproven.as_ref().is_some_and(is_noted) {
            return;
        }
        let Some(cut) = self.cut.clone() else {
            return;
        };
        let kept = self.stored_prompts(Some(&cut));
        let mut removed = self.stored_prompts(None);
        removed.retain(|id| !kept.contains(id));
        self.unproven = Some(Unproven {
            message: message.to_owned(),
            removed,
        });
    }

    /// Whether the program goes on from the earlier entry, as far as its
    /// stored conversation tells by now. If not, the chat shows what the
    /// program has, and ends.
    pub(super) fn has_cut(&mut self) -> bool {
        if self.unproven.is_none() {
            return true;
        }
        let stored = self.stored_prompts(None);
        let is_stored = |it: &Unproven| stored.iter().any(|id| id.as_str() == it.message);
        let Some(unproven) = self.unproven.take_if(|it| is_stored(it)) else {
            return true;
        };
        if !unproven.removed.iter().any(|id| stored.contains(id)) {
            return true;
        }
        self.history();
        let words = "Claude Code still has the messages that were taken back.";
        self.fail(ChatError::with_detail(Reason::Protocol, words));
        false
    }

    pub(super) fn stored_prompts(&mut self, until: Option<&str>) -> Vec<ItemId> {
        self.settle_branch();
        let files = self.files();
        let found = files.and_then(|files| files.prompts(until, POINTS));
        let prompts = found.unwrap_or_default().prompts.into_iter();
        prompts.map(|prompt| prompt.item.id).collect()
    }

    /// The program makes the copy when it starts with it.
    pub(super) fn branch(&mut self, before: Option<PointId>, name: Option<Text>) {
        self.settle_branch();
        let is_possible = self.is_free() && before.is_none() && self.files().is_some();
        let branch = match new_id() {
            Ok(id) if is_possible => Ok(Branch {
                conversation: id.as_str().into(),
                of: Some(BranchOf {
                    conversation: match &self.branch {
                        Some(of) => of.conversation.clone(),
                        None => self.start.id.as_str().into(),
                    },
                    until: self.cut.as_deref().map(Text::from),
                    name,
                }),
                message: None,
            }),
            Ok(_) => Err(Reason::Refused.into()),
            Err(error) => Err(error),
        };
        self.emit(Event::Branched(branch));
    }

    /// The short form asks nobody, so it costs nothing.
    pub(super) fn ask_context(&mut self) {
        let request = json!({ "subtype": "get_context_usage", "detail": "summary" });
        self.ask(request, Ours::Context);
    }

    /// An answer tells the cost by itself; one that was opened again had some
    /// before.
    pub(super) fn ask_cost(&mut self) {
        self.ask(json!({ "subtype": "get_session_cost" }), Ours::Cost);
    }

    /// It answers with a text for the user, of which only the amount is read.
    pub(super) fn cost_told(&mut self, body: &Value) {
        let text = string(body, "text").unwrap_or_default();
        let amount = text.lines().find_map(|line| {
            let amount = line.strip_prefix("Estimated cost:")?.trim();
            let amount = amount.strip_prefix('$')?.split_whitespace().next()?;
            amount.replace(',', "").parse().ok()
        });
        self.set_cost(amount);
    }

    pub(super) fn set_cost(&mut self, dollars: Option<f64>) {
        if let Some(cost) = dollars.and_then(|dollars| Cost::of(dollars, true)) {
            self.emit(Event::Cost(cost));
        }
    }

    pub(super) fn context_told(&mut self, error: Option<String>, body: &Value) {
        let number = |key: &str| body.get(key).and_then(Value::as_u64);
        let context = number("totalTokens").zip(number("rawMaxTokens"));
        // Others are free, kept free, or loaded when they are needed.
        let used = list(body, "categories")
            .iter()
            .filter(|part| string(part, "kind") == Some("used"));
        let parts = used.filter_map(|part| {
            Some(ContextPart {
                name: string(part, "name")?.into(),
                tokens: part["tokens"].as_u64().filter(|tokens| *tokens > 0)?,
            })
        });
        self.set_context(
            context
                .filter(|(_, total)| error.is_none() && *total > 0)
                .map(|(used, total)| ContextUse {
                    used,
                    total,
                    parts: parts.collect(),
                    cache: cache(&body["apiUsage"]),
                }),
        );
    }

    fn set_context(&mut self, context: Option<ContextUse>) {
        if self.context != context {
            self.context.clone_from(&context);
            self.emit(Event::Context(context));
        }
    }
}

/// The cache in the last request, whose new input is counted by itself.
fn cache(usage: &Value) -> Option<CacheUse> {
    let (read, written) = (
        &usage["cache_read_input_tokens"],
        &usage["cache_creation_input_tokens"],
    );
    let all = [read, written, &usage["input_tokens"]];
    let input = all.into_iter().filter_map(Value::as_u64).sum();
    CacheUse::of(read, written, Some(input))
}

/// The arguments that name the conversation `id`, which exists.
pub(in crate::claude) fn which(
    id: &str,
    branch: Option<&BranchOf>,
    until: Option<&str>,
) -> Vec<String> {
    let mut which = vec!["--resume".to_owned()];
    match branch {
        Some(of) => {
            which.push(of.conversation.as_str().to_owned());
            which.extend(["--fork-session", "--session-id", id].map(str::to_owned));
            if let Some(name) = &of.name {
                // One argument, so that it never reads as another.
                which.push(format!("--name={}", name.as_str()));
            }
        }
        None => which.push(id.to_owned()),
    }
    if let Some(until) = until {
        which.extend(["--resume-session-at", until].map(str::to_owned));
    }
    which
}

fn files_request(point: &PointId, tries: bool) -> Value {
    let mut request = json!({ "subtype": "rewind_files", "user_message_id": point.as_str() });
    if tries {
        request["dry_run"] = true.into();
    }
    request
}

/// Why the program cannot put files back.
fn refusal(error: Option<String>, body: &Value) -> Option<ChatError> {
    if error.is_none() && flag(body, "canRewind") {
        return None;
    }
    let words = error.or_else(|| string(body, "error").map(str::to_owned));
    Some(match words.filter(|words| !words.is_empty()) {
        Some(words) => ChatError::with_detail(Reason::Refused, words),
        None => Reason::Refused.into(),
    })
}

fn files(body: &Value) -> Vec<FilePath> {
    let paths = list(body, "filesChanged").iter();
    paths
        .filter_map(Value::as_str)
        .map(FilePath::from)
        .collect()
}
