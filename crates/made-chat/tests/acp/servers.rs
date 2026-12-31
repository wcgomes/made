//! The MCP servers, and the times of a stored conversation. Grok Build is
//! asked in the conversation. Antigravity has commands of its program for it,
//! which are started beside the conversation.

use std::time::SystemTime;

use super::*;

/// A program that the connection started beside the conversation.
struct Beside {
    says: TcpStream,
    hears: BufReader<TcpStream>,
    start: Value,
}

impl Beside {
    fn arguments(&self) -> Vec<&str> {
        let arguments = self.start["arguments"].as_array().unwrap();
        arguments.iter().map(|one| one.as_str().unwrap()).collect()
    }

    /// Writes `text` and ends.
    fn ends(mut self, text: &str, code: i32) {
        let said = writeln!(self.says, "{}\n!exit {code}", text.trim_end());
        // One that says more than 256 KiB is ended while it still reads this.
        assert!(said.is_ok() || text.len() > 256 * 1024, "{said:?}");
        // Hanging up before it has read all of this could take the rest away
        // from it.
        self.wait_for_end();
    }

    /// Waits until it was ended by the connection.
    fn wait_for_end(mut self) {
        let mut rest = String::new();
        while self.hears.read_line(&mut rest).is_ok_and(|read| read > 0) {}
    }
}

impl Chat {
    fn beside(&mut self) -> Beside {
        let listener = self.listener.as_ref().expect("a listener");
        listener.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + LIMIT;
        let says = loop {
            match listener.accept() {
                Ok((says, _)) => break says,
                Err(_) => assert!(Instant::now() < deadline, "no program was started"),
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        says.set_nonblocking(false).unwrap();
        says.set_read_timeout(Some(LIMIT)).unwrap();
        let mut hears = BufReader::new(says.try_clone().unwrap());
        let mut start = String::new();
        hears.read_line(&mut start).unwrap();
        Beside {
            says,
            hears,
            start: serde_json::from_str(&start).unwrap(),
        }
    }

    fn grok_inspect(&mut self, sources: Value) {
        let help = self.beside();
        assert_eq!(help.arguments(), ["--help"]);
        help.ends(
            "Commands:\n  inspect  Show configuration\n  usage  Show plan usage",
            0,
        );
        let inspect = self.beside();
        assert_eq!(inspect.arguments(), ["inspect", "--json"]);
        inspect.ends(
            &json!({"configSources": {"layers": sources}}).to_string(),
            0,
        );
    }

    /// Open, before anything about servers was answered.
    fn with_programs() -> Self {
        let mut chat = Self::start_listening(Antigravity, |_| {});
        let asked = chat.greet();
        chat.opened(&asked);
        chat
    }

    fn asked_servers(&mut self) -> Value {
        while self.servers.is_none() {
            let message = self.hear_all();
            assert_eq!(message["method"], "_x.ai/mcp/list", "{message}");
            self.servers = Some(message);
        }
        self.servers.take().unwrap()
    }

    fn tell_servers(&mut self, servers: Value) {
        let asked = self.asked_servers();
        assert_eq!(asked["params"], json!({ "sessionId": ID }));
        self.respond(&asked, json!({ "result": { "servers": servers } }));
    }

    fn server(&self, name: &str) -> &Server {
        let list = &self.conversation.servers().expect("a list").list;
        let is_it = |server: &&Server| server.name.as_str() == name;
        list.iter().find(is_it).expect("a known server")
    }

    /// Asks for the switch.
    fn flip(&mut self, name: &str, on: bool) {
        let action = self.conversation.switch_server(&name.into(), on);
        self.act(action.expect("may be switched"));
        assert!(self.server(name).is_changing());
    }

    fn changed(&mut self, name: &str) {
        let name = name.to_owned();
        self.until(|chat| {
            let list = &chat.servers().unwrap().list;
            let is_it = |server: &&Server| server.name.as_str() == name;
            !list.iter().find(is_it).unwrap().is_changing()
        });
    }

    fn states(&self) -> Vec<(&str, ServerState)> {
        let list = &self.conversation.servers().expect("a list").list;
        list.iter()
            .map(|server| (server.name.as_str(), server.state))
            .collect()
    }
}

fn session(name: &str, enabled: bool, status: &str) -> Value {
    json!({
        "name": name, "command": "MARKER-command", "env": { "KEY": "MARKER-key" },
        "session": { "enabled": enabled, "status": status, "tools": [{ "name": "x" }] },
    })
}

fn switches(chat: &Chat) {
    let kept = Kept::Everywhere;
    let servers = chat.conversation.servers().unwrap();
    assert_eq!(servers.switch, Some(Switch { kept }));
    assert!(servers.list.iter().all(|server| !server.can_reconnect));
}

// --- Grok Build --------------------------------------------------------------

#[test]
fn grok_tells_its_servers_after_the_opening() {
    let mut chat = Chat::new(Grok);
    assert!(
        chat.conversation.servers().is_none(),
        "nothing waits for it"
    );
    chat.tell_servers(json!([
        session("works", true, "ready"),
        session("starts", true, "initializing"),
        session("closed", true, "needsauth"),
        session("unset", true, "setuprequired"),
        session("broken", true, "unavailable"),
        session("off", false, "ready"),
        session("new", true, "hologram"),
        { "name": "silent", "session": { "enabled": true } },
        { "session": { "enabled": true } },
        7,
    ]));
    chat.until(|chat| chat.servers().is_some());
    assert_eq!(
        chat.states(),
        [
            ("works", ServerState::Connected),
            ("starts", ServerState::Connecting),
            ("closed", ServerState::NeedsSignIn),
            ("unset", ServerState::NeedsSignIn),
            ("broken", ServerState::Failed),
            ("off", ServerState::Off),
            ("new", ServerState::On),
            ("silent", ServerState::On),
        ]
    );
    switches(&chat);
    assert_eq!(chat.server("works").tools, Some(1));
    assert_eq!(chat.server("off").tools, None);
    assert!(!chat.server("off").after_reopening);
    let debug = format!("{:?}", chat.seen);
    for content in ["MARKER", "works"] {
        assert!(!debug.contains(content), "{content}");
    }
}

#[test]
fn grok_says_when_one_changed() {
    let mut chat = Chat::new(Grok);
    chat.tell_servers(json!([session("a", true, "initializing")]));
    chat.until(|chat| chat.servers().is_some());
    let says = |chat: &mut Chat, session: &str, detail: &str| {
        chat.say(json!({
            "jsonrpc": "2.0", "method": "_x.ai/mcp/server_status",
            "params": { "sessionId": session, "name": "a", "status": "unavailable",
                "reason": "startup", "detail": detail },
        }));
    };
    says(&mut chat, "another", "Other");
    says(&mut chat, ID, "Connection closed");
    chat.say(json!({ "jsonrpc": "2.0", "method": "_x.ai/mcp_initialized",
        "params": { "sessionId": ID } }));
    chat.tell_servers(json!([session("a", true, "unavailable")]));
    chat.until(|chat| chat.servers().unwrap().list[0].state == ServerState::Failed);
    let error = chat.server("a").error.as_ref().unwrap();
    assert_eq!(error.as_str(), "Connection closed");
    chat.ask("Go");
    assert!(chat.servers.is_none(), "one question for all of it");
    let list = chat.conversation.list_servers().unwrap();
    chat.act(list);
    chat.tell_servers(json!([]));
    chat.until(|chat| chat.servers().unwrap().list.is_empty());
}

#[test]
fn grok_is_not_asked_before_the_conversation_is_open() {
    let (mut chat, asked) = Chat::loading(Grok);
    chat.say(json!({ "jsonrpc": "2.0", "method": "_x.ai/mcp_initialized",
        "params": { "sessionId": ID } }));
    // Its answer comes after all that was asked before.
    chat.say(json!({ "jsonrpc": "2.0", "id": 0, "method": "fs/read_text_file", "params": {} }));
    assert_eq!(chat.hear()["id"], 0);
    chat.say(json!({ "jsonrpc": "2.0", "id": 1, "method": "fs/read_text_file", "params": {} }));
    assert_eq!(chat.hear()["id"], 1);
    assert!(chat.servers.is_none());
    chat.opened(&asked);
    chat.tell_servers(json!([]));
    chat.until(|chat| chat.servers().is_some());
}

#[test]
fn a_server_of_grok_is_turned_off_and_on() {
    let mut chat = Chat::new(Grok);
    chat.tell_servers(json!([session("a", true, "ready")]));
    chat.until(|chat| chat.servers().is_some());
    chat.flip("a", false);
    let asked = chat.hear();
    assert_eq!(asked["method"], "_x.ai/mcp/toggle");
    assert_eq!(
        asked["params"],
        json!({ "session_id": ID, "server_name": "a", "enabled": false })
    );
    chat.respond(&asked, json!({ "result": { "ok": true } }));
    // It took it for the next time only.
    chat.tell_servers(json!([session("a", true, "ready")]));
    chat.changed("a");
    assert_eq!(chat.states(), [("a", ServerState::Off)]);
    assert!(chat.server("a").after_reopening);

    chat.flip("a", true);
    let asked = chat.hear();
    assert_eq!(asked["params"]["enabled"], true);
    chat.respond(&asked, json!({ "result": { "ok": true } }));
    chat.tell_servers(json!([session("a", true, "initializing")]));
    chat.changed("a");
    assert_eq!(chat.states(), [("a", ServerState::Connecting)]);
    assert!(!chat.server("a").after_reopening);

    chat.flip("a", false);
    let asked = chat.hear();
    let data = "server 'a' not found in config";
    chat.respond_error(
        &asked,
        json!({ "code": -32602, "message": "Invalid params", "data": data }),
    );
    chat.changed("a");
    let error = chat.server("a").refused().expect("why");
    assert_eq!(*error.reason(), Reason::Refused);
    assert!(error.detail().unwrap().contains(data));
    // The list tells the truth, and as nothing changed the reason stays.
    chat.tell_servers(json!([session("a", true, "initializing")]));
    chat.settle();
    assert_eq!(chat.states(), [("a", ServerState::Connecting)]);
    assert!(chat.server("a").refused().is_some());
}

#[test]
fn another_server_of_grok_stays_connected() {
    let mut chat = Chat::new(Grok);
    chat.tell_servers(json!([
        session("a", true, "ready"),
        session("b", true, "ready")
    ]));
    chat.until(|chat| chat.servers().is_some());
    chat.flip("a", false);
    let asked = chat.hear();
    chat.respond(&asked, json!({ "result": { "ok": true } }));
    chat.tell_servers(json!([
        session("a", false, "ready"),
        session("b", true, "ready")
    ]));
    chat.changed("a");
    assert_eq!(
        chat.states(),
        [("a", ServerState::Off), ("b", ServerState::Connected)]
    );
    assert!(!chat.server("a").after_reopening);
    assert_eq!(chat.conversation.servers().unwrap().ready(), 1);
}

#[test]
fn a_server_is_told_while_messages_are_taken_back() {
    let mut chat = Chat::new(Grok);
    chat.tell_servers(json!([session("a", true, "ready")]));
    chat.until(|chat| chat.servers().is_some());
    chat.flip("a", false);
    let toggle = chat.hear();
    let points =
        json!({ "result": { "rewind_points": [{ "prompt_index": 0, "prompt_preview": "One" }] } });
    let list = chat.conversation.list_points().unwrap();
    chat.act(list);
    let asked = chat.hear();
    chat.respond(&asked, points.clone());
    chat.until(|chat| matches!(chat.points(), Asked::Here(_)));
    let point = match chat.conversation.points() {
        Asked::Here(points) => points.points[0].id.clone(),
        other => panic!("{other:?}"),
    };
    let back = chat.conversation.take_back(&point, Scope::Conversation);
    chat.act(back.unwrap());
    let asked = chat.hear();
    chat.respond(&asked, points);
    let asked = chat.hear();
    chat.respond(&asked, json!({ "result": { "success": true } }));
    let reads = chat.hear();
    assert_eq!(reads["method"], "session/load");
    chat.respond_error(&toggle, json!({ "code": -32602, "message": "No" }));
    chat.changed("a");
    assert!(chat.server("a").refused().is_some());
}

#[test]
fn without_a_list_the_conversation_with_grok_goes_on() {
    for answer in [
        None,
        Some(json!({})),
        Some(json!({ "result": { "servers": { "a": 1 } } })),
        Some(json!({ "result": { "servers": [], "filler": "x".repeat(9 << 20) } })),
    ] {
        let mut chat = Chat::new(Grok);
        let asked = chat.asked_servers();
        match answer {
            None => chat.respond_error(
                &asked,
                json!({ "code": -32601, "message": "Method not found" }),
            ),
            Some(answer) => chat.respond(&asked, answer),
        }
        chat.settle();
        assert!(chat.conversation.servers().is_none());
        let asked = chat.ask("Go");
        chat.finish(&asked, "end_turn");
        chat.idle(Outcome::Completed);
        chat.act(Action::ListServers);
        chat.tell_servers(json!([session("late", true, "ready")]));
        chat.until(|chat| chat.servers().is_some());
    }
}

// --- Antigravity ---------------------------------------------------------------

const TABLE: &str = "\
NAME          TYPE   STATUS    COMMAND/URL
probe-ok      stdio  enabled   python3 MARKER-command --key MARKER-key
with a blank  http   disabled  https://MARKER-address
";

#[test]
fn antigravity_tells_its_servers_with_a_command() {
    let mut chat = Chat::with_programs();
    assert!(
        chat.conversation.servers().is_none(),
        "nothing waits for it"
    );
    let list = chat.beside();
    assert_eq!(list.arguments(), ["mcp", "list"]);
    assert_eq!(list.start["folder"], chat.start["folder"]);
    list.ends(TABLE, 0);
    chat.until(|chat| chat.servers().is_some());
    assert_eq!(
        chat.states(),
        [
            ("probe-ok", ServerState::On),
            ("with a blank", ServerState::Off)
        ]
    );
    switches(&chat);
    let servers = &chat.conversation.servers().unwrap().list;
    assert!(servers.iter().all(|server| !server.after_reopening));
    assert!(!format!("{:?} {:?}", chat.seen, chat.conversation).contains("MARKER"));

    let ask = chat.conversation.list_servers().unwrap();
    chat.act(ask);
    chat.beside().ends("No MCP servers configured.", 0);
    chat.until(|chat| chat.servers().unwrap().list.is_empty());
}

#[test]
fn a_server_of_antigravity_changes_when_it_opens_again() {
    let mut chat = Chat::with_programs();
    chat.beside().ends(TABLE, 0);
    chat.until(|chat| chat.servers().is_some());
    for (on, state) in [(false, ServerState::Off), (true, ServerState::On)] {
        chat.flip("probe-ok", on);
        let program = chat.beside();
        let verb = if on { "enable" } else { "disable" };
        assert_eq!(program.arguments(), ["mcp", verb, "probe-ok"]);
        assert_eq!(program.start["folder"], chat.start["folder"]);
        program.ends("Done.", 0);
        let table = match on {
            true => TABLE.to_owned(),
            false => TABLE.replace("enabled ", "disabled"),
        };
        chat.beside().ends(&table, 0);
        chat.changed("probe-ok");
        assert_eq!(chat.server("probe-ok").state, state);
        // As it was at the opening nothing is left to do.
        assert_eq!(chat.server("probe-ok").after_reopening, !on);
        assert!(!chat.server("with a blank").after_reopening);
    }

    chat.flip("with a blank", true);
    let mut program = chat.beside();
    assert_eq!(program.arguments(), ["mcp", "enable", "with a blank"]);
    writeln!(program.says, "!errors server not found").unwrap();
    program.ends("", 1);
    chat.changed("with a blank");
    let error = chat.server("with a blank").refused().expect("why");
    assert_eq!(*error.reason(), Reason::Refused);
    assert_eq!(error.detail().unwrap().as_str(), "server not found");
    chat.beside().ends(TABLE, 0);
    chat.settle();
    assert_eq!(chat.server("with a blank").state, ServerState::Off);
}

#[test]
fn changes_of_antigravity_run_one_after_the_other_and_the_list_decides() {
    let mut chat = Chat::with_programs();
    let both = TABLE.replace("disabled", "enabled ");
    chat.beside().ends(&both, 0);
    chat.until(|chat| chat.servers().is_some());
    chat.flip("probe-ok", false);
    let first = chat.beside();
    chat.flip("with a blank", false);
    std::thread::sleep(Duration::from_millis(50));
    let listener = chat.listener.as_ref().unwrap();
    assert!(listener.accept().is_err(), "the first is not done");
    first.ends("Done.", 0);
    let second = chat.beside();
    assert_eq!(second.arguments(), ["mcp", "disable", "with a blank"]);
    second.ends("Done.", 0);
    // The first change is not in the settings.
    let list = chat.beside();
    assert_eq!(list.arguments(), ["mcp", "list"]);
    list.ends(TABLE, 0);
    chat.changed("probe-ok");
    chat.changed("with a blank");
    assert!(chat.server("probe-ok").is_on());
    assert!(!chat.server("probe-ok").after_reopening);
    assert!(chat.server("probe-ok").refused().is_some());
    assert_eq!(chat.server("with a blank").state, ServerState::Off);
    assert!(chat.server("with a blank").refused().is_none());
}

#[test]
fn a_change_that_hangs_ends_soon_after_the_conversation() {
    let mut chat = Chat::with_programs();
    chat.beside().ends(TABLE, 0);
    chat.until(|chat| chat.servers().is_some());
    chat.flip("probe-ok", false);
    let change = chat.beside();
    let begun = Instant::now();
    drop(chat);
    change.wait_for_end();
    assert!(begun.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_name_that_looks_like_an_option_is_not_passed_on() {
    let mut chat = Chat::with_programs();
    chat.beside()
        .ends(&TABLE.replace("probe-ok", "--reset "), 0);
    chat.until(|chat| chat.servers().is_some());
    chat.flip("--reset", false);
    chat.changed("--reset");
    let error = chat.server("--reset").refused().expect("why");
    assert_eq!(*error.reason(), Reason::Refused);
}

#[test]
fn without_a_table_the_conversation_with_antigravity_goes_on() {
    let odd = TABLE.replace("disabled", "sleeping");
    let long = format!("{TABLE}{}", "x".repeat(1 << 20));
    for (text, code) in [
        ("Unknown command", 2),
        (TABLE, 1),
        ("", 0),
        ("Servers: probe-ok", 0),
        (&*odd, 0),
        (&*long, 0),
    ] {
        let mut chat = Chat::with_programs();
        chat.beside().ends(text, code);
        chat.act(Action::ListServers);
        // The next one comes when the first was understood, or was not.
        let next = chat.beside();
        assert!(chat.conversation.servers().is_none());
        chat.settle();
        assert!(chat.conversation.servers().is_none(), "{code}");
        let asked = chat.ask("Go");
        chat.finish(&asked, "end_turn");
        chat.idle(Outcome::Completed);
        next.ends(TABLE, 0);
        chat.until(|chat| chat.servers().is_some());
    }
}

#[test]
fn closing_ends_a_command_that_only_looks() {
    let mut chat = Chat::with_programs();
    let list = chat.beside();
    chat.order("exit 0");
    chat.over();
    list.wait_for_end();

    let mut chat = Chat::with_programs();
    let list = chat.beside();
    let connection = chat.connection.take().unwrap();
    let began = Instant::now();
    connection.close(Duration::from_millis(500));
    list.wait_for_end();
    assert!(began.elapsed() < LIMIT / 4);
}

// --- Both ------------------------------------------------------------------------

#[test]
fn their_own_command_shows_the_servers_once() {
    for (agent, names) in [(Grok, &["mcps", "connectors"][..]), (Antigravity, &["mcp"])] {
        let mut chat = Chat::new(agent);
        let command = |name: &str| json!({ "name": name, "description": "" });
        let mut commands: Vec<_> = names.iter().map(|name| command(name)).collect();
        commands.push(command("compact"));
        chat.update(
            "available_commands_update",
            json!({ "availableCommands": commands }),
        );
        chat.until(|chat| !chat.commands().is_empty());
        assert_eq!(chat.conversation.commands().len(), 1);
        for name in names {
            let own = Typed::Own {
                function: Function::Servers,
                name: None,
            };
            assert_eq!(chat.conversation.typed(&format!("/{name}")), own);
        }
    }
    // Also in a version that cannot branch.
    let mut chat = Chat::start(Antigravity, |_| {});
    let asked = chat.hear();
    chat.respond(
        &asked,
        json!({ "protocolVersion": 1, "agentInfo": { "version": "1.6.4" } }),
    );
    let asked = chat.hear();
    chat.opened(&asked);
    let own = &chat.conversation.capabilities().own;
    assert_eq!(own.commands.len(), 1);
    assert_eq!(own.commands[0].function, Function::Servers);
}

#[test]
fn a_history_says_when_things_were_said_and_done() {
    let at = |ms: u64| Some(SystemTime::UNIX_EPOCH + Duration::from_millis(ms));
    for agent in BOTH {
        let (mut chat, asked) = Chat::loading(agent);
        let says = |chat: &mut Chat, ms: Value, kind: &str, more: Value| {
            chat.update_in(ID, kind, more, json!({ "agentTimestampMs": ms }));
        };
        let text = |text: &str| json!({ "content": { "type": "text", "text": text } });
        says(&mut chat, json!(1000), "user_message_chunk", text("On"));
        says(&mut chat, json!(1001), "user_message_chunk", text("e"));
        says(&mut chat, json!(2000), "agent_message_chunk", text("So "));
        says(&mut chat, json!(2500), "agent_message_chunk", text("it is"));
        says(
            &mut chat,
            json!(3000),
            "tool_call",
            command(agent, "c1", "ls"),
        );
        let done = output(agent, "c1", "completed", "a\n", 0);
        says(&mut chat, json!(4000), "tool_call_update", done);
        let open = command(agent, "c2", "sleep 9");
        says(&mut chat, json!(5000), "tool_call", open);
        says(
            &mut chat,
            json!("soon"),
            "agent_message_chunk",
            text("When"),
        );
        says(&mut chat, json!(6000), "user_message_chunk", text("Two"));
        says(&mut chat, json!(7000), "agent_message_chunk", text("End"));
        chat.opened(&asked);
        let times: Vec<_> = chat.items().iter().map(|item| item.at).collect();
        let told = [at(1000), at(2500), at(4000), None, None, at(6000), at(7000)];
        match agent {
            Grok => assert_eq!(times, told),
            // It does not say when anything was.
            Antigravity => assert_eq!(times, [None; 7]),
        }
    }
}

#[test]
fn provider_usage_arrives_beside_acp_and_clears_on_model_change() {
    for (agent, model, usage, expected) in [
        (
            Grok,
            "grok-4.7",
            json!({
                "status":"ok", "period":"weekly","usedPercent":41.0,"plan":"SuperGrok",
                "resetsAt":"2026-12-26T03:09:02Z","raw":"SENSITIVE_USAGE_MARKER"
            }),
            59.0,
        ),
        (
            Antigravity,
            "gemini-4-neon",
            json!({
                "status":"SUCCESS", "response":"SENSITIVE_USAGE_MARKER",
                "command":{"name":"usage","data":{"groups":[{"buckets":[
                    {"id":"gemini-weekly","window":"weekly","remaining_fraction":0.75},
                    {"id":"3p-weekly","window":"weekly","remaining_fraction":0.25}
                ]}]}}
            }),
            75.0,
        ),
    ] {
        let mut chat = Chat::start_listening(agent, |_| {});
        let asked = chat.greet_as(match agent {
            Grok => "1.0.116",
            Antigravity => "1.6.5",
        });
        chat.respond(
            &asked,
            json!({"sessionId":ID,"configOptions":options(agent, model, "low", "default")}),
        );
        chat.idle(Outcome::None);

        if agent == Grok {
            chat.grok_inspect(json!([]));
            let asked = chat.hear();
            assert_eq!(asked["method"], "_x.ai/billing");
            chat.respond_error(&asked, json!({"code": -32601, "message": "Unsupported"}));
        }
        let expected_args: &[&str] = match agent {
            Grok => &["--no-leader", "usage", "--json"],
            Antigravity => &["usage", "--json"],
        };
        let program = chat.beside();
        let program = if program.arguments() == expected_args {
            program
        } else {
            let usage = chat.beside();
            program.ends("[]", 0);
            usage
        };
        assert_eq!(program.arguments(), expected_args);

        // The agent can report other events while the usage command waits.
        chat.update("session_info_update", json!({"title":"Still responsive"}));
        chat.until(|chat| {
            chat.title()
                .is_some_and(|title| title.as_str() == "Still responsive")
        });
        assert!(chat.conversation.provider_usage().is_none());

        program.ends(&usage.to_string(), 0);
        chat.until(|chat| chat.provider_usage().is_some());
        let snapshot = chat.conversation.provider_usage().unwrap();
        assert_eq!(snapshot.windows[0].remaining_percent, Some(expected));
        assert!(!serde_json::to_string(snapshot)
            .unwrap()
            .contains("SENSITIVE_USAGE_MARKER"));

        chat.update(
            "config_option_update",
            json!({"configOptions":options(agent, "unrelated", "low", "default")}),
        );
        chat.until(|chat| chat.provider_usage().is_none());
    }
}

#[test]
fn antigravity_is_not_asked_for_usage_while_that_would_disturb_it() {
    let mut chat = Chat::start_listening(Antigravity, |_| {});
    let asked = chat.greet_as("1.6.4");
    chat.respond(
        &asked,
        json!({"sessionId":ID,"configOptions":options(Antigravity, "gemini-4-neon", "low", "default")}),
    );
    chat.idle(Outcome::None);
    let program = chat.beside();
    assert_eq!(program.arguments(), ["mcp", "list"]);
    program.ends("[]", 0);
    std::thread::sleep(Duration::from_millis(500));
    let another = chat.listener.as_ref().unwrap().accept();
    assert!(another.is_err(), "a second program was started");
}

#[test]
fn grok_reads_included_quota_and_available_credits_from_the_chat_connection() {
    let mut chat = Chat::start_listening(Grok, |_| {});
    let asked = chat.greet();
    chat.respond(
        &asked,
        json!({"sessionId":ID,"configOptions":options(Grok, "grok-4.7", "low", "default")}),
    );
    chat.idle(Outcome::None);
    chat.grok_inspect(json!([]));
    let billing = chat.hear();
    assert_eq!(billing["method"], "_x.ai/billing");
    chat.update("session_info_update", json!({"title":"Still responsive"}));
    chat.until(|chat| {
        chat.title()
            .is_some_and(|title| title.as_str() == "Still responsive")
    });
    chat.respond(
        &billing,
        json!({
            "config": {
                "creditUsagePercent":100.0,
                "currentPeriod":{"type":"USAGE_PERIOD_TYPE_WEEKLY","end":"2026-12-26T03:09:02Z"},
                "prepaidBalance":{"val":"1250"},
                "onDemandUsed":{"val":150},
                "raw":"SENSITIVE_USAGE_MARKER"
            },
            "subscription_tier":"SuperGrok Plus"
        }),
    );
    chat.until(|chat| chat.provider_usage().is_some());
    let usage = chat.conversation.provider_usage().unwrap();
    assert_eq!(usage.plan.as_deref(), Some("SuperGrok Plus"));
    assert_eq!(usage.windows[0].remaining_percent, Some(0.0));
    assert!(usage.windows[0].resets_at.is_some());
    assert_eq!(usage.balance.as_ref().unwrap().amount, "12.50");
    assert!(usage.billing.is_none());
    assert!(usage.triggered_windows.is_empty());
    assert!(!serde_json::to_string(usage)
        .unwrap()
        .contains("SENSITIVE_USAGE_MARKER"));
}

#[test]
fn grok_drops_a_billing_reply_after_leaving_the_model_scope() {
    let mut chat = Chat::start_listening(Grok, |_| {});
    let asked = chat.greet();
    chat.respond(
        &asked,
        json!({"sessionId":ID,"configOptions":options(Grok, "grok-4.7", "low", "default")}),
    );
    chat.idle(Outcome::None);
    chat.grok_inspect(json!([]));
    let billing = chat.hear();
    assert_eq!(billing["method"], "_x.ai/billing");
    chat.update(
        "config_option_update",
        json!({"configOptions":options(Grok, "unrelated", "low", "default")}),
    );
    chat.respond(&billing, json!({"config": {"creditUsagePercent":30}}));
    chat.update("session_info_update", json!({"title":"Reply processed"}));
    chat.until(|chat| {
        chat.title()
            .is_some_and(|title| title.as_str() == "Reply processed")
    });
    assert!(chat.conversation.provider_usage().is_none());
}
