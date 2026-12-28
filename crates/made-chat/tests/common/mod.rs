//! A conversation with a fake agent on the other side.
#![allow(dead_code)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

use made_chat::fake::FakeAgent;
use made_chat::*;

pub struct Chat {
    pub agent: FakeAgent,
    pub conversation: Conversation,
    pub connection: Box<dyn Connection>,
    pub events: Receiver<Event>,
    pub status_wakes: Arc<AtomicUsize>,
}

impl Chat {
    /// An open, idle conversation.
    pub fn new(agent: FakeAgent) -> Self {
        let (sender, events) = channel();
        let status_wakes = Arc::new(AtomicUsize::new(0));
        let counter = status_wakes.clone();
        let waker: Waker = Arc::new(move |wake| {
            if wake == Wake::Status {
                counter.fetch_add(1, Ordering::SeqCst);
            }
        });
        let connection = agent.open(open(), sender, waker).expect("open");
        let mut chat = Self {
            agent,
            conversation: Conversation::new(),
            connection,
            events,
            status_wakes,
        };
        chat.agent.say(Event::Opened(Opened {
            conversation: Some("conversation-1".into()),
            version: Some("1.0.0".into()),
            capabilities: Capabilities::default(),
        }));
        chat.say(Event::Activity(Activity::Idle(Outcome::None)));
        chat
    }

    /// The agent reports `event` and the conversation takes all that waits.
    pub fn say(&mut self, event: Event) -> Change {
        self.agent.say(event);
        self.take()
    }

    pub fn take(&mut self) -> Change {
        let mut change = Change::default();
        while let Ok(event) = self.events.try_recv() {
            change.merge(self.conversation.apply(event));
        }
        change
    }

    pub fn send(&mut self, action: Action) -> Change {
        let mut change = self.conversation.dispatch(&*self.connection, action);
        change.merge(self.take());
        change
    }
}

pub fn open() -> Open {
    Open {
        program: "agent".into(),
        arguments: Vec::new(),
        folder: "workspace".into(),
        environment: Vec::new(),
        conversation: None,
        branch: None,
        options: Vec::new(),
    }
}

pub fn prompt(text: &str) -> Prompt {
    Prompt {
        text: text.into(),
        ..Prompt::default()
    }
}

pub fn answer(id: &str, text: &str, state: ItemState) -> Item {
    let kind = ItemKind::Answer(AnswerText {
        text: text.into(),
        images: Vec::new(),
    });
    Item::new(id, kind, state)
}

pub fn command(id: &str, state: ItemState) -> Item {
    let tool = Tool::new(ToolUse::Command {
        command: "make test".into(),
        directory: None,
    });
    Item::new(id, ItemKind::Tool(Box::new(tool)), state)
}

pub fn append(id: &str, text: &str) -> Event {
    Event::Append {
        id: id.into(),
        text: text.into(),
    }
}

pub fn permission(id: &str, command: &str) -> Request {
    let kind = RequestKind::Permission(Permission {
        subjects: vec![Subject::Command {
            command: command.into(),
            directory: None,
        }],
        reason: None,
        incomplete: None,
        choices: vec![
            Choice::new("allow", Effect::Allow, Lasts::Once),
            Choice::new("refuse", Effect::Refuse, Lasts::Once),
        ],
    });
    Request::new(id, kind)
}

pub fn choose(choice: &str) -> Answer {
    Answer::Choice {
        choice: choice.into(),
        reason: None,
    }
}

pub fn text_of<'a>(conversation: &'a Conversation, id: &str) -> &'a str {
    match &conversation.item(&id.into()).expect("known item").kind {
        ItemKind::Answer(answer) => &answer.text,
        ItemKind::Thinking(thinking) => &thinking.text,
        _ => panic!("the item has no text"),
    }
}

pub fn ids(conversation: &Conversation, parent: Option<&TaskId>) -> Vec<String> {
    conversation
        .items(parent)
        .iter()
        .map(|item| item.id.as_str().to_owned())
        .collect()
}
