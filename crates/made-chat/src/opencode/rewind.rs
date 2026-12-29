//! Taking back, restoring and branching, and how much context is in use.

use std::time::{Duration, UNIX_EPOCH};

use serde_json::{json, Value};

use super::content::{self, str_of};
use super::http::{escape, HttpError};
use super::settings::SERVERS;
use super::worker::{Halt, Step, Worker};
use crate::{
    Branch, Branching, CacheUse, ChatError, ContextPart, ContextUse, Cost, EscapeTwice, Event,
    FilePath, FileRule, Function, NotCovered, OwnCommand, OwnFunctions, Part, Point, PointId,
    Points, Reason, Restored, Rewound, Scope, TakingBack, UserMessage,
};

/// Messages of the user that a list offers.
const POINTS: usize = 100;

const fn command(function: Function, name: &'static str) -> OwnCommand {
    OwnCommand {
        function,
        name,
        aliases: &[],
        takes_name: false,
    }
}

const COMMANDS: &[OwnCommand] = &[
    command(Function::TakeBack, "undo"),
    command(Function::Restore, "redo"),
    command(Function::Branch, "fork"),
    command(Function::Servers, SERVERS),
];

pub(super) fn own() -> OwnFunctions {
    OwnFunctions {
        commands: COMMANDS,
        escape_twice: Some(EscapeTwice { within: None }),
        take_back: Some(TakingBack {
            chosen: false,
            files: FileRule::Always(Restored {
                // It keeps the files as they were before the first step only.
                loses_later_changes: false,
                loses_changes_meanwhile: true,
                not_covered: &[
                    NotCovered::OutsideGit,
                    NotCovered::Ignored,
                    NotCovered::LargeFiles,
                    NotCovered::Subagents,
                ],
            }),
            restorable: true,
            returns_unsent: false,
            ends_commands: false,
        }),
        branch: Some(Branching {
            before_message: true,
        }),
        only_there: vec!["timeline".into()],
    }
}

/// Something that the service was asked to do, until it is known whether it
/// did.
pub(super) struct Rewinding {
    function: Function,
    /// Where the conversation ends afterwards; `None` for all of it.
    target: Option<String>,
    message: Option<UserMessage>,
    /// Files that restoring changes.
    files: Vec<FilePath>,
    error: ChatError,
}

impl Worker {
    pub(super) fn list_points(&mut self) -> Step {
        let points = self.find_points();
        self.reply(points.map(Ok), Event::Points)
    }

    fn find_points(&self) -> Step<Points> {
        let mut points = Vec::new();
        let Some(session) = self.session.as_deref() else {
            return Ok(Points::default());
        };
        let mut page = Some(self.newest(session)?);
        while let Some(read) = page.take() {
            for message in read.messages.iter().rev().filter(|one| is_user(one)) {
                if points.len() == POINTS {
                    points.reverse();
                    return Ok(Points { points, more: true });
                }
                let id = str_of(message, "id").unwrap_or_default();
                let sent = message["time"]["created"].as_u64();
                points.push(Point {
                    id: id.into(),
                    item: Some(id.into()),
                    text: self.written(message).text,
                    sent: sent.and_then(|at| UNIX_EPOCH.checked_add(Duration::from_millis(at))),
                    scopes: vec![Scope::Both],
                    can_branch: true,
                });
            }
            if let Some(older) = read.older {
                page = Some(self.page(session, Some(&older))?);
            }
        }
        points.reverse();
        Ok(Points {
            points,
            more: false,
        })
    }

    /// Takes back from `point` on, as the menu of a message does, or without
    /// one the last message that has words, as `/undo` does.
    pub(super) fn take_back(&mut self, point: Option<PointId>) -> Step {
        if self.works() {
            return self.refuse(Function::TakeBack, Reason::Refused.into());
        }
        let found = match point {
            Some(point) => {
                let path = format!("/message/{}", escape(point.as_str()));
                match self.post("GET", &path, None) {
                    Ok(mut stored) => Ok(Some(stored["data"].take())),
                    Err(HttpError::Lost) => Err(Halt::Lost),
                    Err(error) => {
                        return self.refuse(Function::TakeBack, Self::refused(&error));
                    }
                }
            }
            None => self.last_message(),
        };
        let message = match found {
            Err(Halt::Lost) => {
                self.refuse(Function::TakeBack, Reason::Ended.into())?;
                return Err(Halt::Lost);
            }
            found => found?,
        };
        let Some(message) = message else {
            return self.refuse(Function::TakeBack, Reason::NotFound.into());
        };
        let id = str_of(&message, "id").unwrap_or_default();
        let body = json!({ "messageID": id });
        self.rewinding = Some(Rewinding {
            function: Function::TakeBack,
            target: Some(id.to_owned()),
            message: Some(self.written(&message)),
            files: Vec::new(),
            error: Reason::Ended.into(),
        });
        let staged = self.post("POST", "/revert/stage", Some(&body));
        self.rewound(staged.map(|mut staged| staged["data"].take()))
    }

    pub(super) fn restore(&mut self) -> Step {
        let Some(reverted) = self.revert.clone().filter(|_| !self.works()) else {
            return self.refuse(Function::Restore, Reason::Refused.into());
        };
        // Only to take it out of the field again.
        let path = format!("/message/{}", escape(&reverted));
        let message = self.post("GET", &path, None).ok();
        self.rewinding = Some(Rewinding {
            function: Function::Restore,
            target: None,
            message: message.map(|message| self.written(&message["data"])),
            files: self.reverted_files.clone(),
            error: Reason::Ended.into(),
        });
        let cleared = self.post("DELETE", "/revert", None);
        self.rewound(cleared.map(|_| Value::Null))
    }

    /// The service answered, with what is taken back now.
    fn rewound(&mut self, answer: Result<Value, HttpError>) -> Step {
        let Some(session) = self.session.clone() else {
            return Ok(());
        };
        match answer {
            Ok(revert) => {
                self.set_revert(&revert);
                self.echoes.push(self.revert.clone());
            }
            Err(HttpError::Lost) => return Err(Halt::Lost),
            Err(error) => {
                let refused = error.status().is_some_and(|status| status < 500);
                let error = Self::refused(&error);
                if refused {
                    // It looks before it does anything.
                    let rewinding = self.rewinding.take();
                    return rewinding.map_or(Ok(()), |it| self.refuse(it.function, error));
                }
                if let Some(rewinding) = &mut self.rewinding {
                    rewinding.error = error;
                }
                self.read_session(&session)?;
            }
        }
        self.reload(&session)?;
        self.settle_rewinding();
        Ok(())
    }

    /// Reads the conversation again after another part of it counts.
    pub(super) fn reload(&mut self, session: &str) -> Step {
        self.load(session)?;
        let active = self.active()?;
        self.find_tasks(session, &active)?;
        self.compare_requests(None)
    }

    /// Says what became of it, once the conversation was read again.
    pub(super) fn settle_rewinding(&mut self) {
        let Some(rewinding) = self.rewinding.take() else {
            return;
        };
        let rewound = if self.revert == rewinding.target {
            let changed = self.in_project(match rewinding.function {
                Function::Restore => rewinding.files,
                _ => self.reverted_files.clone(),
            });
            Rewound {
                function: rewinding.function,
                conversation: Part::Changed,
                files: if changed.is_empty() {
                    Part::Unchanged
                } else {
                    Part::Changed
                },
                changed,
                skipped: 0,
                message: rewinding.message,
                error: None,
            }
        } else {
            Rewound {
                conversation: Part::Unchanged,
                // They come first, so they may have changed.
                ..Rewound::failed(
                    rewinding.function,
                    Scope::Both,
                    Part::Unknown,
                    rewinding.error,
                )
            }
        };
        self.emit(Event::Rewound(rewound));
    }

    /// Files that the service names from the top of the Git project, which can
    /// be above the folder.
    fn in_project(&self, files: Vec<FilePath>) -> Vec<FilePath> {
        if files.is_empty() {
            return files;
        }
        let place = self.at_folder("/api/location");
        let place = self.client.as_ref().and_then(|it| it.get(&place).ok());
        match place.as_ref().map(|it| str_of(&it["project"], "directory")) {
            Some(Some(top)) => files
                .iter()
                .map(|file| content::path(top.as_ref(), &file.to_string_lossy()))
                .collect(),
            _ => files,
        }
    }

    fn refuse(&mut self, function: Function, error: ChatError) -> Step {
        let rewound = Rewound::refused(function, Scope::Both, error);
        self.emit(Event::Rewound(rewound));
        Ok(())
    }

    pub(super) fn branch(&mut self, before: Option<PointId>) -> Step {
        let branched = self.fork(before);
        self.reply(branched, Event::Branched)
    }

    fn fork(&self, before: Option<PointId>) -> Step<Result<Branch, ChatError>> {
        if self.works() || self.session.is_none() {
            return Ok(Err(Reason::Refused.into()));
        }
        let mut message = None;
        let before = match before {
            Some(before) => {
                let path = format!("/message/{}", escape(before.as_str()));
                match self.post("GET", &path, None) {
                    Ok(stored) => message = Some(self.written(&stored["data"])),
                    Err(HttpError::Lost) => return Err(Halt::Lost),
                    Err(error) => return Ok(Err(Self::refused(&error))),
                }
                Some(before.as_str().to_owned())
            }
            // Without what was taken back.
            None => self.revert.clone(),
        };
        let body = match before {
            Some(before) => json!({ "before": before }),
            None => json!({}),
        };
        let made = match self.post("POST", "/fork", Some(&body)) {
            Ok(made) => made,
            Err(HttpError::Lost) => return Err(Halt::Lost),
            Err(error) => return Ok(Err(Self::refused(&error))),
        };
        Ok(str_of(&made["data"], "id")
            .map(|id| Branch {
                conversation: id.into(),
                of: None,
                message,
            })
            .ok_or_else(|| Reason::Protocol.into()))
    }

    fn works(&self) -> bool {
        !self.sent.is_empty()
            || self
                .session
                .as_deref()
                .is_some_and(|session| self.is_running(session))
    }

    fn last_message(&self) -> Step<Option<Value>> {
        let Some(session) = self.session.as_deref() else {
            return Ok(None);
        };
        let mut page = self.newest(session)?;
        loop {
            let has_words = |message: &Value| {
                is_user(message)
                    && str_of(message, "text").is_some_and(|text| !text.trim().is_empty())
            };
            let last = page.messages.into_iter().rfind(has_words);
            match (last, page.older) {
                (None, Some(older)) => page = self.page(session, Some(&older))?,
                (last, _) => return Ok(last),
            }
        }
    }

    /// A message as the user wrote it.
    fn written(&self, message: &Value) -> UserMessage {
        let typed = str_of(message, "id").and_then(|id| self.typed.get(id));
        typed.cloned().unwrap_or_else(|| content::user(message))
    }

    /// Takes over what the service says is taken back.
    pub(super) fn set_revert(&mut self, revert: &Value) {
        let was = self.revert.is_some();
        self.revert = str_of(revert, "messageID").map(str::to_owned);
        let files = revert["files"].as_array().into_iter().flatten();
        self.reverted_files = files
            .filter_map(|file| str_of(file, "file"))
            .map(FilePath::from)
            .collect();
        let is = self.revert.is_some();
        if self.opened && is != was {
            self.emit(Event::Restorable(is));
        }
    }

    // How much context is in use.

    /// Looks for the last answer that says how much it used, among the newest
    /// messages.
    pub(super) fn find_usage(&mut self, messages: &[Value]) {
        let begin = messages
            .iter()
            .rposition(|one| one["type"] == "compaction" && one["status"] == "completed")
            .map_or(0, |compaction| compaction + 1);
        let last = messages[begin..]
            .iter()
            .rfind(|one| one["type"] == "assistant" && one["tokens"].is_object());
        self.usage = last.map(|last| (last["model"].clone(), last["tokens"].clone()));
        self.tell_context();
    }

    pub(super) fn tell_context(&mut self) {
        let context = self.usage.as_ref().and_then(|(model, tokens)| {
            let parts = ContextPart::list([
                ("Cached input", tokens["cache"]["read"].as_u64()),
                ("Newly cached input", tokens["cache"]["write"].as_u64()),
                ("New input", tokens["input"].as_u64()),
                ("Reasoning", tokens["reasoning"].as_u64()),
                ("Answer", tokens["output"].as_u64()),
            ]);
            let used = parts.iter().map(|part| part.tokens).sum();
            let total = self.offer.context(model)?;
            let (read, written) = (&tokens["cache"]["read"], &tokens["cache"]["write"]);
            let input = [read, written, &tokens["input"]];
            let input = input.into_iter().filter_map(Value::as_u64).sum();
            (used > 0).then_some(ContextUse {
                used,
                total,
                parts,
                cache: CacheUse::of(read, written, Some(input)),
            })
        });
        if self.context != context {
            self.context.clone_from(&context);
            self.emit(Event::Context(context));
        }
    }

    /// Takes over what the whole session cost, by the prices of the list.
    pub(super) fn tell_cost(&mut self, cost: &Value) {
        if let Some(cost) = cost.as_f64().and_then(|cost| Cost::of(cost, true)) {
            self.emit(Event::Cost(cost));
        }
    }

    /// Reports the answer to a question. When the connection was lost, that is
    /// said before it is made again.
    fn reply<T>(
        &mut self,
        answer: Step<Result<T, ChatError>>,
        event: fn(Result<T, ChatError>) -> Event,
    ) -> Step {
        let (answer, then) = match answer {
            Ok(answer) => (answer, Ok(())),
            Err(Halt::Lost) => (Err(Reason::Ended.into()), Err(Halt::Lost)),
            Err(halt) => return Err(halt),
        };
        self.emit(event(answer));
        then
    }
}

fn is_user(message: &Value) -> bool {
    message["type"] == "user"
}
