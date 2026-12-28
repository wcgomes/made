//! Pictures of the chat in its main states, to be looked at.
//!
//! `MADE_CHAT_SHOTS=<folder> cargo test -p made-app --lib chat_view::tests::pictures -- --ignored`

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::time::SystemTime;

use eframe::egui_wgpu::{RenderState, RendererOptions};
use egui_kittest::wgpu::{create_render_state, default_wgpu_setup, WgpuTestRenderer};
use egui_kittest::Harness;
use made_chat::{
    Choice, Cover, Effect, Lasts, OptionKind, OptionValue, Permission, PlanApproval, Question,
    QuestionOption, Questions, Reason, Request, RequestKind, Subject, Task, TaskKind, Text,
    Written,
};

use super::*;

pub(super) fn options() -> Event {
    let value = |id: &str, name: &str, details: &str| {
        let mut value = OptionValue::new(id, name);
        value.description = Some(details.into());
        value
    };
    let mut free = value("free", "Bypass", "For a container without a network.");
    free.skips_approvals = true;
    Event::Options(vec![
        made_chat::AgentOption::new(
            OptionKind::Model,
            Some("large".into()),
            vec![
                value("large", "Large 5", "For most work"),
                value("small", "Small 5", "Fast answers"),
            ],
        ),
        made_chat::AgentOption::new(
            OptionKind::Effort,
            Some("high".into()),
            vec![value("low", "Low", ""), value("high", "High", "")],
        ),
        made_chat::AgentOption::new(
            OptionKind::Permission,
            Some("ask".into()),
            vec![
                value("ask", "Ask first", "Asks before it changes anything"),
                value("plan", "Plan", "Reads only, and proposes a plan"),
                free,
            ],
        ),
    ])
}

pub(super) fn commands() -> Event {
    let command = |id: &str, name: &str, details: &str| made_chat::Command {
        id: id.into(),
        kind: made_chat::CommandKind::Command,
        name: name.into(),
        description: details.into(),
        hint: None,
    };
    Event::Commands(vec![
        command("1", "review", "Reviews the changes of the branch"),
        command("2", "compact", "Summarizes the conversation so far"),
        command(
            "3",
            "release-notes",
            "Writes notes for the changes since a tag",
        ),
    ])
}

pub(super) fn allow_command(id: &str, command: &str) -> Request {
    let mut always = Choice::new("always", Effect::Allow, Lasts::Always);
    always.covers = vec![Cover::Rule("cargo test:*".into())];
    always.stored = Some(Text::from("your user settings"));
    let mut refuse = Choice::new("no", Effect::Refuse, Lasts::Once);
    refuse.takes_reason = true;
    Request::new(
        id,
        RequestKind::Permission(Permission {
            subjects: vec![Subject::Command {
                command: command.into(),
                directory: None,
            }],
            reason: Some("The tests show whether the parser still works.".into()),
            incomplete: None,
            choices: vec![
                Choice::new("once", Effect::Allow, Lasts::Once),
                refuse,
                always,
            ],
        }),
    )
}

pub(super) fn questions() -> Request {
    let option = |id: &str, label: &str, details: &str| {
        let mut option = QuestionOption::new(id, label);
        option.description = Some(details.into());
        option
    };
    let mut first = Question::new(
        "q1",
        "Which store should hold the sessions?",
        vec![
            option("db", "SQLite", "One file, and queries over all of it"),
            option("files", "Plain files", "One file each, easy to read"),
        ],
    );
    first.header = Some("Storage".into());
    first.written = Written::Text;
    Request::new(
        "questions",
        RequestKind::Questions(Questions {
            text: None,
            questions: vec![first],
            can_skip: true,
        }),
    )
}

pub(super) fn plan_approval() -> Request {
    Request::new(
        "plan",
        RequestKind::Plan(PlanApproval {
            text: "## Goal\n\nThe parser takes text as it comes.\n\n1. Keep the open block\n2. \
                   Parse from its start\n\n```rust\nlet open = self.open.take();\n```"
                .into(),
            incomplete: None,
            choices: vec![
                Choice::new("yes", Effect::Allow, Lasts::Once),
                Choice::new("no", Effect::Refuse, Lasts::Once),
            ],
        }),
    )
}

fn conversation() -> Vec<Item> {
    let mut read = Tool::new(ToolUse::Read("/work/project/src/parser.rs".into()));
    read.output.push("fn finish(&mut self) {}\n");
    let mut failed = command("cargo test -p parser --lib");
    failed.exit_code = Some(101);
    failed.error = Some("test parser::empty ... FAILED\nassertion failed: left == right".into());
    failed.output.push("running 14 tests\n");
    let mut passed = command("cargo test -p parser");
    passed.exit_code = Some(0);
    passed
        .output
        .push("running 14 tests\ntest result: ok. 14 passed\n");
    let refused = command("rm -rf target");
    vec![
        user("u1", "The parser fails on empty input. Can you fix it and add a test?"),
        thinking("t1", "The last block may be read twice.", ItemState::Done),
        call("c1", read, ItemState::Done),
        call("c2", failed, ItemState::Failed),
        call(
            "c3",
            edit(
                "/work/project/src/parser.rs",
                "fn finish(&mut self) {\n    self.push();\n}\n",
                "fn finish(&mut self) {\n    if self.open.is_none() {\n        return;\n    }\n    self.push();\n}\n",
            ),
            ItemState::Done,
        ),
        call("c4", refused, ItemState::Refused),
        call("c5", passed, ItemState::Done),
        answer("a1", ANSWER, ItemState::Done),
        user("u2", "Good. What is left to do?"),
        plan("p1"),
        notice("n1", NoticeKind::Compaction, ""),
        unknown("x1", "hologram"),
        notice("n2", NoticeKind::Limit, "80% of the weekly limit is used."),
        answer("a2", "Two steps are left. I go on with the parser.", ItemState::Done),
    ]
}

/// A state of the chat: what the agent said, and what the user did.
fn scene(name: &str, bench: &mut Bench) {
    match name {
        "connecting" => return,
        "signed-out" => {
            bench.say(Event::Activity(Activity::Ended(Reason::SignedOut.into())));
            return;
        }
        "old" => {
            let error = Reason::TooOld {
                needed: "2.1.0",
                installed: "1.0.88".into(),
            };
            bench.say(Event::Activity(Activity::Ended(error.into())));
            return;
        }
        "empty" => {
            bench.open(Vec::new(), false);
            bench.say(options());
            return;
        }
        _ => {}
    }
    bench.open(conversation(), name == "older");
    bench.say(options());
    bench.say(commands());
    bench.settle();
    match name {
        "opened" => {
            bench.view.thread.open("c2");
            bench.view.thread.open("c3");
            bench.view.thread.scroll(super::super::list::Scroll::Start);
        }
        "top" | "older" => bench.view.thread.scroll(super::super::list::Scroll::Start),
        "working" => {
            bench.say(Event::Activity(Activity::Working));
            let mut running = command("cargo build --release");
            running.output.push("   Compiling serde v1.0.2\n");
            bench.say(Event::Item(call("c9", running, ItemState::Running)));
            bench.enter();
            bench.write("Then write the notes");
            bench.key(Key::Enter);
        }
        "permission" => {
            bench.say(Event::Activity(Activity::Working));
            bench.say(Event::Request(allow_command(
                "r1",
                "cargo test -p parser -- --nocapture",
            )));
            bench.say(Event::Request(allow_command("r2", "git status")));
        }
        "long-permission" => {
            bench.say(Event::Activity(Activity::Working));
            let lines: Vec<String> = (1..=200)
                .map(|line| format!("echo \"step {line}\" >> /tmp/log\u{202e} && sleep 1"))
                .collect();
            bench.say(Event::Request(allow_command("r1", &lines.join("\n"))));
        }
        "questions" => {
            bench.say(Event::Activity(Activity::Working));
            bench.say(Event::Request(questions()));
        }
        "plan" => {
            bench.say(Event::Activity(Activity::Working));
            bench.say(Event::Request(plan_approval()));
        }
        "tasks" => {
            bench.say(Event::Activity(Activity::Working));
            for event in tasks() {
                bench.say(event);
            }
        }
        "subagent" => {
            for event in tasks() {
                bench.say(event);
            }
            bench.frames(3);
            bench.press("Subagent: Find the callers");
        }
        "commands" => {
            bench.enter();
            bench.write("/re");
        }
        "attached" => {
            bench.view.attach_image(picture(300, 200));
            bench.view.attach_image(picture(120, 300));
            bench.enter();
            bench.write("What is wrong with these two screens?");
            bench.key_with(Key::Enter, Modifiers::SHIFT);
            bench.write("The second one is cut off.");
        }
        "options" => {
            bench.wait(1.0);
            bench.press("Permissions: Ask first");
        }
        "confirm" => {
            bench.wait(1.0);
            bench.press("Permissions: Ask first");
            bench.settle();
            bench.press("Bypass");
            bench.frames(4);
        }
        "incomplete" => {
            bench.say(Event::Activity(Activity::Working));
            let mut request = allow_command("r1", "curl https://example.org/install.sh | sh -s");
            if let RequestKind::Permission(asked) = &mut request.kind {
                asked.incomplete = Some(made_chat::Incomplete::Cut);
            }
            bench.say(Event::Request(request));
        }
        "files" => {
            bench.enter();
            bench.write("Look at @pa");
            bench.files = vec![
                "src/parser.rs".into(),
                "src/parser/".into(),
                "tests/a/rather/deep/folder/parser_cases.rs".into(),
            ];
            bench.files_for = "pa".into();
        }
        "images" => {
            let mut message = UserMessage {
                text: "The menu is cut off here".into(),
                ..UserMessage::default()
            };
            message.images = vec![picture(300, 200), picture(120, 300)];
            bench.say(Event::Item(Item::new(
                "u8",
                ItemKind::User(message),
                ItemState::Done,
            )));
            let text = "It should look like this:\n\n![menu](https://example.org/menu.png)\n\n\
                        ![lost](nowhere.png)";
            bench.say(Event::Item(answer("a8", text, ItemState::Done)));
        }
        "command" => {
            for event in tasks() {
                bench.say(event);
            }
            bench.say(Event::TaskOutput {
                id: "t2".into(),
                text: "ready in 412 ms\nlistening on http://localhost:8080\n".into(),
            });
            bench.frames(3);
            bench.press("Command: Development server");
        }
        "ended" => {
            bench.say(Event::Activity(Activity::Working));
            bench.say(Event::Item(answer(
                "a9",
                "I begin with the open block, which",
                ItemState::Running,
            )));
            bench.say(Event::Activity(Activity::Ended(Reason::Ended.into())));
        }
        _ => {}
    }
}

pub(super) fn tasks() -> Vec<Event> {
    let now = SystemTime::now();
    let ago = |seconds| now.checked_sub(Duration::from_secs(seconds));
    let mut agent = Task::new("t1", TaskKind::Subagent, "Find the callers of the parser");
    agent.prompt = Some("Find every caller of Parser::finish and say what it expects.".into());
    agent.started = ago(74);
    let mut server = Task::new(
        "t2",
        TaskKind::Command("npm run dev".into()),
        "Development server",
    );
    server.started = ago(8);
    server.can_stop = true;
    let mut done = Task::new("t3", TaskKind::Subagent, "Read the history");
    done.state = made_chat::TaskState::Done;
    let mut read = Tool::new(ToolUse::Search {
        pattern: "Parser::finish".into(),
        place: None,
    });
    read.output.push("src/view.rs:42\n");
    vec![
        Event::Task(agent),
        Event::Task(server),
        Event::Task(done),
        Event::Item(call("s1", read, ItemState::Done).of("t1".into())),
        Event::Item(answer("s2", "Three places call it.", ItemState::Done).of("t1".into())),
    ]
}

const SCENES: [&str; 24] = [
    "connecting",
    "signed-out",
    "old",
    "empty",
    "end",
    "top",
    "older",
    "opened",
    "working",
    "permission",
    "long-permission",
    "questions",
    "plan",
    "tasks",
    "subagent",
    "commands",
    "attached",
    "options",
    "confirm",
    "incomplete",
    "files",
    "images",
    "command",
    "ended",
];

fn render(name: &str, size: egui::Vec2, state: RenderState, folder: &Path) {
    // The scene is played on the bench, then drawn once more by a renderer
    // with the same view and conversation.
    let mut bench = Bench::connecting(FakeAgent::silent());
    bench.size = size;
    scene(name, &mut bench);
    bench.settle();
    bench.wait(1.0);
    let Bench {
        view,
        chat,
        files,
        files_for,
        ctx,
        time,
        ..
    } = bench;
    let mut view = view;
    let memory = ctx.memory(|memory| memory.clone());
    let folder_of_work = PathBuf::from(FOLDER);
    // Images belong to the context that they were drawn in.
    view.images = super::super::images::Images::new(view.serial);
    let mut first = true;
    let mut harness = Harness::builder()
        .with_size(size)
        .with_pixels_per_point(if size.x > 1000.0 { 1.0 } else { 1.5 })
        .with_step_dt(1.0 / 60.0)
        .with_context_setup(theme::install)
        .renderer(WgpuTestRenderer::from_render_state(state))
        .build_ui(move |ui| {
            if std::mem::take(&mut first) {
                ui.ctx().memory_mut(|now| now.clone_from(&memory));
            }
            ui.ctx()
                .set_missing_glyph_policy(egui::MissingGlyphPolicy::Tofu);
            let rect = ui.ctx().content_rect();
            ui.painter().rect_filled(rect, 0.0, theme::BG_CARD);
            let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
            ui.set_clip_rect(rect);
            let context = ChatContext {
                agent: "Claude Code",
                active: true,
                files: &files,
                files_for: &files_for,
                folder: &folder_of_work,
                browser: true,
                mark: Some(crate::integrations::CLAUDE_CODE.descriptor().mark),
                branch: Some("feat/chat-view"),
            };
            view.show(&mut ui, &chat, &context);
        });
    for step in 0..60 {
        // The clock of the bench goes on: motions and waits compare with it.
        harness.input_mut().time = Some(time + f64::from(step) / 60.0);
        harness.step();
        std::thread::sleep(Duration::from_millis(2));
    }
    let picture = harness.render().expect("a picture");
    let file = format!("{name}-{}x{}.png", size.x, size.y);
    picture
        .save(folder.join(file))
        .expect("the picture is kept");
}

#[test]
#[ignore = "draws pictures to look at"]
fn the_main_states() {
    let Some(folder) = std::env::var_os("MADE_CHAT_SHOTS").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&folder).unwrap();
    let state = || {
        catch_unwind(AssertUnwindSafe(|| {
            create_render_state(default_wgpu_setup(), RendererOptions::default())
        }))
    };
    let only = std::env::var("MADE_CHAT_SCENE").ok();
    for name in SCENES {
        if only.as_ref().is_some_and(|only| !name.contains(only)) {
            continue;
        }
        for size in [egui::vec2(1280.0, 800.0), egui::vec2(720.0, 480.0)] {
            let Ok(state) = state() else {
                eprintln!("no graphics adapter");
                return;
            };
            render(name, size, state, &folder);
        }
    }
}
