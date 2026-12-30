//! The chat against a scripted agent: what shows, what reaches the agent, and
//! what it costs. Work is counted, not timed.

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, accesskit, Id, Key, Modifiers, Pos2, Rect, Shape};
use made_chat::fake::FakeAgent;
use made_chat::{
    Action, Activity, AnswerText, Capabilities, Connection, Conversation, Diff, Event, FileChange,
    FileChangeKind, Image, ImageLimits, ImageSource, Item, ItemKind, ItemState, Notice, NoticeKind,
    Open, Opened, Outcome, Plan, PlanStep, StepState, Thinking, Tool, ToolUse, Unknown,
    UserMessage,
};

use super::{ChatContext, ChatIntent, ChatView};
use crate::theme;

mod artifacts;
mod asked;
mod blocks;
mod costs;
mod far;
mod models;
mod narrow;
mod pictures;
mod reading;
mod recipients;
mod references;
mod rewinding;
mod servers;
mod writing;

const FOLDER: &str = "/work/project";

/// A text on screen.
#[derive(Debug, Clone)]
struct Painted {
    text: String,
    rect: Rect,
    /// The part of it that is not cut off.
    seen: Rect,
    job: Arc<egui::text::LayoutJob>,
}

fn texts(output: &egui::FullOutput) -> Vec<Painted> {
    fn visit(shape: &Shape, clip: Rect, found: &mut Vec<Painted>) {
        match shape {
            Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, clip, found)),
            Shape::Text(text) => {
                // Text at the right of its place begins left of its position.
                let rect = text.galley.rect.translate(text.pos.to_vec2());
                if clip.intersects(rect) {
                    found.push(Painted {
                        text: text.galley.job.text.clone(),
                        rect,
                        seen: rect.intersect(clip),
                        job: text.galley.job.clone(),
                    });
                }
            }
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, clipped.clip_rect, &mut found);
    }
    found
}

/// A control as a screen reader knows it.
#[derive(Debug, Clone)]
struct Control {
    id: accesskit::NodeId,
    name: String,
    role: accesskit::Role,
    rect: Rect,
}

/// Draws the control that the tab draws over the chat, left of the switch and
/// the globe.
fn show_top(view: &mut ChatView, ui: &egui::Ui, active: bool) {
    let Some(width) = view.artifacts_width(ui).filter(|_| !view.is_filled()) else {
        return;
    };
    let corner = ui.max_rect().right_top();
    let at = corner + egui::vec2(-58.0 - width, 6.0);
    let rect = Rect::from_min_size(at, egui::vec2(width, 24.0));
    view.show_artifacts(ui, rect, Id::unique("artifacts"), active);
}

/// The tab around one chat.
struct Bench {
    ctx: egui::Context,
    agent: FakeAgent,
    connection: Box<dyn Connection>,
    events: Receiver<Event>,
    chat: Conversation,
    view: ChatView,
    size: egui::Vec2,
    time: f64,
    step: f64,
    files: Vec<PathBuf>,
    files_for: String,
    browser: bool,
    active: bool,
    /// Where the agent works.
    folder: PathBuf,
    /// What the agent calls an image in a text.
    form: &'static str,
    /// Everything the user wanted, in order.
    intents: Vec<ChatIntent>,
    texts: Vec<Painted>,
    /// Makes the triangles of each frame, for what it costs.
    triangles: bool,
    /// What was drawn, for a test that wants it.
    drawing: Option<Vec<egui::epaint::ClippedShape>>,
    controls: Vec<Control>,
    focus: Option<accesskit::NodeId>,
    /// When the view asked for its next frame.
    delay: Duration,
    copied: Option<String>,
}

impl Bench {
    /// A chat whose agent is connected and idle.
    fn new() -> Self {
        let mut bench = Self::connecting(FakeAgent::silent());
        bench.open(Vec::new(), false);
        bench
    }

    fn connecting(agent: FakeAgent) -> Self {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        ctx.enable_accesskit();
        let (sender, events) = mpsc::channel();
        let connection = agent.open(open(), sender, Arc::new(|_| {})).unwrap();
        let mut bench = Self {
            ctx,
            agent,
            connection,
            events,
            chat: Conversation::new(),
            view: ChatView::default(),
            size: egui::vec2(1000.0, 700.0),
            time: 10.0,
            step: 1.0 / 60.0,
            files: Vec::new(),
            files_for: String::new(),
            browser: true,
            active: true,
            folder: FOLDER.into(),
            form: "Image #",
            intents: Vec::new(),
            texts: Vec::new(),
            triangles: false,
            drawing: None,
            controls: Vec::new(),
            focus: None,
            delay: Duration::MAX,
            copied: None,
        };
        // The fonts are installed after the first frame.
        bench.frames(2);
        bench
    }

    /// The agent opened the conversation with these items.
    fn open(&mut self, items: Vec<Item>, more: bool) {
        self.say(Event::Opened(Opened {
            conversation: None,
            version: None,
            capabilities: capabilities(),
        }));
        self.say(Event::History {
            parent: None,
            items,
            more,
        });
        self.say(Event::Activity(Activity::Idle(Outcome::None)));
        self.frames(3);
    }

    fn with(items: Vec<Item>) -> Self {
        let mut bench = Self::connecting(FakeAgent::silent());
        bench.open(items, false);
        bench.settle();
        bench
    }

    /// The agent says something. It shows in the next frame.
    fn say(&mut self, event: Event) {
        self.agent.say(event);
        self.take_events();
    }

    fn take_events(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.chat.apply(event);
        }
        if let Some(rewound) = self.chat.take_rewound() {
            self.view.rewound(rewound, &self.chat);
        }
    }

    fn frames(&mut self, count: usize) {
        for _ in 0..count {
            self.frame(Vec::new());
        }
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.frame_of(egui::RawInput {
            events,
            ..Default::default()
        });
    }

    fn frame_of(&mut self, raw: egui::RawInput) {
        self.time += self.step;
        let screen = Rect::from_min_size(Pos2::ZERO, self.size);
        let raw = egui::RawInput {
            screen_rect: Some(screen),
            time: Some(self.time),
            focused: true,
            ..raw
        };
        let folder = self.folder.clone();
        let mut intents = Vec::new();
        let output = self.ctx.run_ui(raw, |ui| {
            theme::track_focus_visible(ui.ctx());
            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(screen));
            ui.set_clip_rect(screen);
            let context = ChatContext {
                agent: "Agent",
                active: self.active,
                files: &self.files,
                files_for: &self.files_for,
                folder: &folder,
                browser: self.browser,
                mark: None,
                branch: None,
                image_form: self.form,
            };
            intents.extend(self.view.show(&mut ui, &self.chat, &context));
            show_top(&mut self.view, &ui, self.active);
        });
        self.read(output);
        for intent in intents {
            self.carry_out(intent);
        }
        self.take_events();
    }

    fn read(&mut self, mut output: egui::FullOutput) {
        output.textures_delta.clear();
        self.texts = texts(&output);
        if let Some(drawing) = &mut self.drawing {
            drawing.clone_from(&output.shapes);
        }
        if self.triangles {
            let shapes = std::mem::take(&mut output.shapes);
            let _ = self.ctx.tessellate(shapes, output.pixels_per_point);
        }
        self.delay = output
            .viewport_output
            .values()
            .map(|viewport| viewport.repaint_delay)
            .min()
            .unwrap_or(Duration::MAX);
        for command in &output.platform_output.commands {
            if let egui::OutputCommand::CopyText(text) = command {
                self.copied = Some(text.clone());
            }
        }
        if let Some(update) = output.platform_output.accesskit_update.take() {
            self.focus = Some(update.focus);
            self.controls = update
                .nodes
                .iter()
                .map(|(id, node)| {
                    let bounds = node.bounds().unwrap_or_default();
                    // Words that are no control have them as their value.
                    let is_words = node.role() == accesskit::Role::Label;
                    let words = node.value().filter(|_| is_words);
                    Control {
                        id: *id,
                        name: node.label().or(words).unwrap_or_default().to_owned(),
                        role: node.role(),
                        rect: Rect::from_min_max(
                            Pos2::new(bounds.x0 as f32, bounds.y0 as f32),
                            Pos2::new(bounds.x1 as f32, bounds.y1 as f32),
                        ),
                    }
                })
                .collect();
        }
    }

    /// Does what the tab does with an intent.
    fn carry_out(&mut self, intent: ChatIntent) {
        self.intents.push(intent.clone());
        let action = match intent {
            ChatIntent::Send(prompt) => {
                self.chat.enqueue(prompt);
                self.chat.next_prompt()
            }
            ChatIntent::SendTask { task, prompt } => self.chat.tell(&task, prompt),
            ChatIntent::SendQueued(id) => self.chat.prompt_now(id),
            ChatIntent::RemoveQueued(id) => {
                self.chat.remove_queued(id);
                None
            }
            ChatIntent::Stop => self.chat.stop(),
            ChatIntent::Answer { ticket, answer } => Some(
                self.chat
                    .answer(ticket, answer)
                    .expect("the answer is taken"),
            ),
            ChatIntent::SetOption { option, value } => self.chat.set_option(option, &value),
            ChatIntent::StopTask(id) => self.chat.stop_task(&id),
            ChatIntent::ListServers => self.chat.list_servers(),
            ChatIntent::SwitchServer { server, on } => self.chat.switch_server(&server, on),
            ChatIntent::ReconnectServer(server) => self.chat.reconnect_server(&server),
            ChatIntent::FollowTask { task, open } => Some(Action::Follow { task, open }),
            ChatIntent::LookBack => self.chat.look_back(),
            ChatIntent::LoadOlder { parent } => self.chat.load_older(parent.as_ref()),
            ChatIntent::ListPoints => self.chat.list_points(),
            ChatIntent::Preview(point) => self.chat.preview(&point),
            ChatIntent::TakeBack { point, scope } => self.chat.take_back(&point, scope),
            ChatIntent::TakeBackLast => self.chat.take_back_last(),
            ChatIntent::Restore => self.chat.restore(),
            ChatIntent::Branch { before, name } => self.chat.branch(before.as_ref(), name),
            _ => None,
        };
        if let Some(action) = action {
            self.chat.dispatch(self.connection.as_ref(), action);
        }
    }

    /// Frames until documents, images and motions are done.
    fn settle(&mut self) {
        for _ in 0..30 {
            self.frame(Vec::new());
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut tries = 0;
        while self.delay < Duration::from_millis(40) {
            self.frame(Vec::new());
            std::thread::sleep(Duration::from_millis(1));
            tries += 1;
            assert!(tries < 5000, "the view did not settle");
        }
    }

    /// Frames until new text is drawn. While the agent works the dot pulses,
    /// so there is no rest to wait for.
    fn settle_text(&mut self) {
        for _ in 0..40 {
            self.frame(Vec::new());
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Lets time pass without a frame.
    fn wait(&mut self, seconds: f64) {
        self.time += seconds;
        self.frame(Vec::new());
    }

    fn has(&self, text: &str) -> bool {
        self.texts.iter().any(|item| item.text.contains(text))
    }

    /// Where `text` is on screen.
    #[track_caller]
    fn at(&self, text: &str) -> Rect {
        let item = self.texts.iter().find(|item| item.text.contains(text));
        let shown: Vec<&str> = self.texts.iter().map(|item| item.text.as_str()).collect();
        item.unwrap_or_else(|| panic!("{text:?} is not on screen: {shown:#?}"))
            .rect
    }

    fn control(&self, name: &str) -> Option<&Control> {
        let mut controls = self.controls.iter();
        controls.find(|control| {
            control.role != accesskit::Role::Label && control.name.starts_with(name)
        })
    }

    #[track_caller]
    fn press(&mut self, name: &str) {
        let at = self.place(name);
        self.click(at);
    }

    #[track_caller]
    fn place(&self, name: &str) -> Pos2 {
        let names: Vec<&str> = self
            .controls
            .iter()
            .map(|known| known.name.as_str())
            .collect();
        self.control(name)
            .unwrap_or_else(|| panic!("no control {name:?}: {names:#?}"))
            .rect
            .center()
    }

    fn button(&mut self, at: Pos2, pressed: bool) {
        self.frame(vec![egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }]);
    }

    fn click(&mut self, at: Pos2) {
        self.frame(vec![egui::Event::PointerMoved(at)]);
        self.button(at, true);
        self.button(at, false);
        self.frames(2);
    }

    fn key(&mut self, key: Key) {
        self.key_with(key, Modifiers::NONE);
    }

    fn key_with(&mut self, key: Key, modifiers: Modifiers) {
        for pressed in [true, false] {
            self.frame(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            }]);
        }
    }

    fn write(&mut self, text: &str) {
        for letter in text.chars() {
            self.frame(vec![egui::Event::Text(letter.to_string())]);
        }
        self.frame(Vec::new());
    }

    /// Puts the keyboard into the message field.
    fn enter(&mut self) {
        self.view.focus();
        self.frames(2);
        assert!(self.writes());
    }

    fn writes(&self) -> bool {
        self.holds(self.view.field_id())
    }

    fn holds(&self, id: Id) -> bool {
        self.ctx.memory(|memory| memory.has_focus(id))
    }

    fn focused_name(&self) -> String {
        let focus = self.focus;
        let control = self.controls.iter().find(|known| Some(known.id) == focus);
        control.map_or(String::new(), |control| control.name.clone())
    }

    fn wheel(&mut self, at: Pos2, points: f32) {
        self.frame(vec![
            egui::Event::PointerMoved(at),
            egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, points),
                modifiers: Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
            },
        ]);
        self.frames(20);
    }

    /// The actions that reached the agent since the start.
    fn taken(&self) -> Vec<Action> {
        self.agent.taken()
    }

    /// The same while the keyboard is in the field, whose cursor blinks.
    #[track_caller]
    fn assert_idle_beside_the_cursor(&mut self) {
        let field = self.view.field_id();
        let held = self.holds(field);
        self.ctx.memory_mut(|memory| memory.surrender_focus(field));
        self.assert_idle();
        if held {
            self.ctx.memory_mut(|memory| memory.request_focus(field));
            self.frames(2);
        }
    }

    /// Whether the view leaves the window alone.
    #[track_caller]
    fn assert_idle(&mut self) {
        self.settle();
        // Hover effects of the frames before may still end.
        self.frames(60);
        assert_eq!(self.delay, Duration::MAX, "no frame is asked for");
    }
}

fn open() -> Open {
    Open {
        program: PathBuf::from("agent"),
        arguments: Vec::new(),
        folder: PathBuf::from(FOLDER),
        environment: Vec::new(),
        conversation: None,
        branch: None,
        options: Vec::new(),
    }
}

fn capabilities() -> Capabilities {
    Capabilities {
        images: Some(ImageLimits {
            bytes: 5 * 1024 * 1024,
            per_prompt: 4,
            media_types: &["image/png", "image/jpeg"],
        }),
        prompt_during_answer: true,
        own: made_chat::OwnFunctions::default(),
    }
}

fn user(id: &str, text: &str) -> Item {
    let message = UserMessage {
        text: text.into(),
        ..UserMessage::default()
    };
    Item::new(id, ItemKind::User(message), ItemState::Done)
}

fn answer(id: &str, text: &str, state: ItemState) -> Item {
    let answer = AnswerText {
        text: text.into(),
        images: Vec::new(),
    };
    Item::new(id, ItemKind::Answer(answer), state)
}

fn thinking(id: &str, text: &str, state: ItemState) -> Item {
    let thinking = Thinking { text: text.into() };
    Item::new(id, ItemKind::Thinking(thinking), state)
}

fn call(id: &str, tool: Tool, state: ItemState) -> Item {
    Item::new(id, ItemKind::Tool(Box::new(tool)), state)
}

fn command(text: &str) -> Tool {
    Tool::new(ToolUse::Command {
        command: text.into(),
        directory: None,
    })
}

fn edit(path: &str, before: &str, after: &str) -> Tool {
    let mut tool = Tool::new(ToolUse::Edit(vec![path.into()]));
    tool.changes = vec![FileChange {
        path: path.into(),
        kind: FileChangeKind::Modified,
        diff: Diff::Texts {
            before: before.into(),
            after: after.into(),
        },
    }];
    tool
}

fn notice(id: &str, kind: NoticeKind, text: &str) -> Item {
    let notice = Notice {
        kind,
        text: text.into(),
    };
    Item::new(id, ItemKind::Notice(notice), ItemState::Done)
}

fn plan(id: &str) -> Item {
    let step = |text: &str, state| PlanStep {
        text: text.into(),
        state,
    };
    let plan = Plan {
        text: "".into(),
        steps: vec![
            step("Read the tests that fail", StepState::Done),
            step("Move the parser out of the view", StepState::Running),
            step("Write a test for empty input", StepState::Open),
            step("Rename the module", StepState::Dropped),
        ],
    };
    Item::new(id, ItemKind::Plan(plan), ItemState::Done)
}

fn unknown(id: &str, name: &str) -> Item {
    let unknown = Unknown { name: name.into() };
    Item::new(id, ItemKind::Unknown(unknown), ItemState::Done)
}

/// A small picture with a gradient.
fn picture(width: u32, height: u32) -> Image {
    let mut pixels = image::RgbImage::new(width, height);
    for (x, y, pixel) in pixels.enumerate_pixels_mut() {
        let shade = |at: u32, of: u32| (at * 255 / of.max(1)) as u8;
        *pixel = image::Rgb([shade(x, width), shade(y, height), 140]);
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    pixels
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    Image {
        source: ImageSource::Data {
            media_type: "image/png".into(),
            bytes: bytes.into_inner().into(),
        },
        name: Some("screen.png".into()),
    }
}

const ANSWER: &str =
    "The parser fails because the **last block** is read twice. Two changes fix it:

1. `Parser::finish` returns early when nothing is open.
2. The view keeps the range of the block, not a copy of its text.

```rust
fn finish(&mut self) -> Option<Block> {
    let open = self.open.take()?;
    Some(Block { range: open.start..self.at })
}
```

| Test | Before | After |
|---|---:|---:|
| empty input | fails | passes |
| one block | 14 ms | 3 ms |

See [the parser](src/parser.rs#L42) for the rest.";

#[test]
fn a_task_that_is_open_is_not_opened_again() {
    let mut bench = Bench::with(vec![user("u1", "go")]);
    let mut intents = Vec::new();
    for task in ["one", "one", "two", "two", "one"] {
        bench.view.open_task(task.into(), &mut intents);
    }
    let opened: Vec<_> = bench
        .view
        .tasks
        .iter()
        .map(|open| open.id.as_str())
        .collect();
    assert_eq!(opened, ["one"]);
    // Each was opened once, and "two" was left on the way back.
    assert_eq!(intents.len(), 3);
}
