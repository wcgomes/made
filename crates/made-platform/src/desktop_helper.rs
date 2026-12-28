//! The `made-desktop` helper, which an agent runs to operate the applications
//! on the user's screen.
//!
//! What it does with a command is in [`crate::agent_helper`]. Here is what is
//! said about the desktop, which commands need no switch, and which are refused
//! however they are given. Those are refused before any Made is asked, so that
//! the switch makes no difference.
//!
//! The command line is read as `agent-desktop` reads it (clap, without
//! abbreviations). Where the tool would report a mistake, it does not matter
//! what is understood here.
use crate::agent_helper::{refused, try_again, Helper, Need, Stop, Texts};
use crate::browser_endpoint::{application_name, Tool};
use crate::desktop_access::own_process_trusted;
use serde_json::{Map, Value};
use std::ffi::OsString;

pub use crate::agent_helper::{AGENT_FILE, CLAIM_LIMIT, EXIT_REFUSED, EXIT_TRY_AGAIN};

const NO_MADE: &str = "This session has no desktop control, which needs a running Made that shows \
    this conversation in a tab: use another tool, or tell the user.";
const UNKNOWN: &str = "This session has no desktop control because no open Made tab is known to \
    show its conversation: ask the user to show it in a Made tab or, if it is already there, to \
    send another message, then run the command again.";
const UNNAMED: &str = "This session has no desktop control because the agent does not say which \
    conversation the command belongs to: ask the user to start the agent in a Made tab.";
// The tool itself takes a sandbox for a missing permission. This must not.
const SANDBOX: &str = "The sandbox blocked the connection to Made, which this command needs: ask \
    the user to approve running this command outside the sandbox or, if your settings do not let \
    you ask, to allow it in the agent's settings for this folder.";
const OTHER_VERSION: &str = "The made-desktop skill does not match the running Made and must be \
    updated: ask the user to restart Made and then this session.";
const INCOMPLETE: &str = "The made-desktop skill is incomplete: ask the user to restart Made, \
    which installs it again.";
const NO_CLI: &str = "Made's desktop command could not be started: ask the user to restart Made.";
const ABSENT: &str =
    "This installation of Made lacks its desktop command: ask the user to install \
    Made again.";
const NO_ANSWER: &str = "Made did not answer: run this command again, and tell the user if it \
    keeps failing.";
const NOT_TRUSTED: &str = "Made has the permission to control applications but the system refuses \
    it to this command, because the agent's background process was started outside Made: ask the \
    user to end that process and to start the agent again from a Made tab.";

const NO_SANDBOXES: &str = "Made does not offer the sandboxes of this tool: work with the \
    applications on this computer, or tell the user.";
const NO_SERVER: &str = "Made does not offer the MCP server of this tool: run its commands one by \
    one instead.";
const NO_SESSIONS: &str = "Made already chose the session of this conversation: run the command \
    without choosing, starting or ending one, and put `--` before a text that is only the word \
    `--session`.";
const NO_OVERLAY: &str = "Made does not offer the cursor overlay of this tool: run the command \
    without it.";
const NO_TRACE: &str = "Made records no trace, because it would keep what applications show: run \
    the command without it, and put `--` before a text that is only the name of that option.";
const NO_PROMPTS: &str = "Only the user opens Made's requests for permission: ask them to click \
    Agent Desktop at the top right of the tab or, when an image of the screen lacks its permission, to \
    allow Made under Screen Recording in the system's settings.";
const NO_DEBUGGING: &str =
    "Made does not launch an application with a debugging port, because any \
    program could control the application through it: launch it without one.";
const BAD_BATCH: &str = "Made cannot check this batch: give it as a JSON array of objects, each \
    with a `command` and, if it needs any, an object `args`.";
const BAD_OPTION: &str = "Made does not know an option before the command: write the command \
    first and its options after it.";

const DESKTOP: Helper = Helper {
    tool: Tool::Desktop,
    texts: Texts {
        no_made: NO_MADE,
        unknown: UNKNOWN,
        unnamed: UNNAMED,
        sandbox: SANDBOX,
        other_version: OTHER_VERSION,
        incomplete: INCOMPLETE,
        no_cli: NO_CLI,
        not_ready: NO_ANSWER,
        absent: || refused(ABSENT),
        no_answer: NO_ANSWER,
    },
    // An application that it launches gets what the agent's shell has.
    removed: PORT_VARIABLES,
    rules,
    allowed: || trusted(own_process_trusted()),
    #[cfg(windows)]
    run: |_, _, command| crate::agent_helper::run_to_end(command),
};

/// The whole program. Returns its exit code, unless the CLI took its place.
#[must_use]
pub fn run() -> i32 {
    DESKTOP.run()
}

/// Made only allows a command when the system trusts Made itself. The system
/// can still judge this process by another program that started the agent.
fn trusted(own_process: bool) -> Result<(), Stop> {
    if own_process {
        Ok(())
    } else {
        Err(try_again(NOT_TRUSTED))
    }
}

/// Variables that can make an application open a debugging port.
const PORT_VARIABLES: &[&str] = &[
    "QTWEBENGINE_REMOTE_DEBUGGING",
    "QTWEBENGINE_CHROMIUM_FLAGS",
    "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
    "NODE_OPTIONS",
    "JAVA_TOOL_OPTIONS",
    "JDK_JAVA_OPTIONS",
    "_JAVA_OPTIONS",
];

/// Commands that are refused as a whole.
const REFUSED_COMMANDS: &[(&str, &str)] = &[
    ("sandbox", NO_SANDBOXES),
    ("mcp", NO_SERVER),
    ("session", NO_SESSIONS),
    ("cursor-overlay", NO_OVERLAY),
];
/// Options that are refused with every command.
const REFUSED_OPTIONS: &[(&str, &str)] = &[
    ("--session", NO_SESSIONS),
    ("--trace", NO_TRACE),
    ("--trace-strict", NO_TRACE),
];
/// The other options that can stand before the command.
const WITH_VALUE: &[&str] = &[
    "--screenshot",
    "--agent-id",
    "-w",
    "--wait-for",
    "--wait-for-gone",
    "--wait-timeout",
];
const WITHOUT_VALUE: &[&str] = &["-v", "--verbose", "--debug", "--headed"];
const HELP: &[&str] = &["-h", "--help"];
const VERSION: &[&str] = &["-V", "--version"];
/// Commands that only tell about the tool.
const ABOUT: &[&str] = &["skills", "version", "help"];

fn reason(refused: &[(&str, &'static str)], name: &str) -> Option<&'static str> {
    refused.iter().find(|(it, _)| *it == name).map(|it| it.1)
}

/// `--name` and `value` of `--name=value`.
fn split_option(word: &str) -> (&str, Option<&str>) {
    match word.split_once('=') {
        Some((name, value)) => (name, Some(value)),
        None => (word, None),
    }
}

fn is_option(word: &str) -> bool {
    word.starts_with('-') && word != "-"
}

fn not_refused_option(word: &str) -> Result<(), Stop> {
    match reason(REFUSED_OPTIONS, split_option(word).0) {
        Some(reason) => Err(refused(reason)),
        None => Ok(()),
    }
}

fn rules(arguments: &[OsString]) -> Result<Need, Stop> {
    let arguments: Vec<_> = arguments.iter().map(|it| it.to_string_lossy()).collect();
    let arguments: Vec<&str> = arguments.iter().map(|it| &**it).collect();
    let mut place = 0;
    let mut tells = false;
    while let Some(word) = arguments.get(place).filter(|word| is_option(word)) {
        not_refused_option(word)?;
        let (name, value) = split_option(word);
        if WITH_VALUE.contains(&name) && value.is_none() {
            // The value: the tool takes none that is an option itself.
            place += 1;
            arguments
                .get(place)
                .map_or(Ok(()), |it| not_refused_option(it))?;
        } else if HELP.contains(word) || VERSION.contains(word) {
            tells = true;
        } else if !(WITH_VALUE.contains(&name)
            || WITHOUT_VALUE.contains(word)
            || word.starts_with("-w"))
        {
            return Err(refused(BAD_OPTION));
        }
        place += 1;
    }
    let Some((command, rest)) = arguments.get(place..).and_then(<[_]>::split_first) else {
        return Ok(Need::Cli);
    };
    if let Some(reason) = reason(REFUSED_COMMANDS, command) {
        return Err(refused(reason));
    }
    let application = check(command, rest)?;
    if tells || ABOUT.contains(command) || asks_for_help(&arguments[place..]) {
        return Ok(Need::Cli);
    }
    Ok(Need::Conversation {
        application: application.and_then(|name| application_name(&name).map(str::to_owned)),
    })
}

/// Whether the tool answers with its help. After an option of the commands that
/// take any word it can be a value or text, and after `--` it is text. `--version` is not looked for:
/// after a command the tool does not know it, and `type` would type it.
fn asks_for_help(from_command: &[&str]) -> bool {
    let any_word = ["launch", "type", "set-value"].contains(&from_command[0]);
    from_command
        .windows(2)
        .take_while(|pair| pair[1] != "--")
        .any(|pair| HELP.contains(&pair[1]) && !(any_word && pair[0].starts_with('-')))
}

/// Refuses what must not run, and returns the application that is named.
fn check(command: &str, rest: &[&str]) -> Result<Option<String>, Stop> {
    let mut named = None;
    let mut texts = Vec::new();
    let mut words = rest.iter().copied().peekable();
    while let Some(word) = words.next() {
        if command == "launch" && word == "--arg" {
            // The only option that takes any word at all, `--` included.
            if words.next().is_some_and(opens_a_port) {
                return Err(refused(NO_DEBUGGING));
            }
            continue;
        }
        if word == "--" {
            texts.extend(words);
            break;
        }
        if !is_option(word) {
            texts.push(word);
            continue;
        }
        not_refused_option(word)?;
        let (name, mut value) = split_option(word);
        if value.is_none() && takes_value(command, name) {
            value = words.next_if(|next| !is_option(next));
        }
        match (command, name) {
            ("permissions", "--request" | "--guide") => return Err(refused(NO_PROMPTS)),
            ("launch", "--cdp") => return Err(refused(NO_DEBUGGING)),
            ("launch", "--arg") if value.is_some_and(opens_a_port) => {
                return Err(refused(NO_DEBUGGING));
            }
            ("launch", "--env") if value.is_some_and(sets_a_port) => {
                return Err(refused(NO_DEBUGGING));
            }
            // What they type can look like this option.
            ("type" | "set-value", _) => {}
            (_, "--app") => named = value,
            _ => {}
        }
    }
    match command {
        "batch" => {
            let mut last = None;
            for text in texts {
                last = check_batch(text)?.or(last);
            }
            Ok(last)
        }
        "launch" | "close-app" | "minimize" | "maximize" | "restore" => {
            Ok(named.or(texts.first().copied()).map(str::to_owned))
        }
        _ => Ok(named.map(str::to_owned)),
    }
}

/// Whether the word after `name` is its value. Only for the commands whose
/// other words matter here.
fn takes_value(command: &str, name: &str) -> bool {
    WITH_VALUE.contains(&name)
        || name == "--app"
        || match command {
            "launch" => ["--env", "--cwd", "--timeout"].contains(&name),
            "close-app" | "minimize" | "maximize" | "restore" => name == "--window-id",
            "batch" => name == "--timeout-ms",
            _ => false,
        }
}

/// Whether an application that gets this argument opens a debugging port:
/// Chromium and what is made with it, Node.js and Java.
fn opens_a_port(argument: &str) -> bool {
    let argument = argument.trim().to_lowercase();
    let name = argument.trim_start_matches(['-', '/']);
    ["remote-debugging-", "inspect", "agentlib:jdwp", "xrunjdwp"]
        .iter()
        .any(|it| name.starts_with(it))
}

/// Whether `NAME=VALUE` makes an application open a debugging port.
fn sets_a_port(variable: &str) -> bool {
    let (name, value) = variable.split_once('=').unwrap_or((variable, ""));
    let name = name.trim().to_uppercase();
    // Node.js and Java take quotes and backslashes out themselves.
    let value = value.to_lowercase().replace(['"', '\'', '\\'], "");
    let opens = ["remote-debugging-", "inspect", "jdwp"];
    name == "QTWEBENGINE_REMOTE_DEBUGGING"
        || PORT_VARIABLES.contains(&name.as_str()) && opens.iter().any(|it| value.contains(it))
}

/// The same rules for every step of a batch. Returns the last application that
/// one names.
fn check_batch(json: &str) -> Result<Option<String>, Stop> {
    let bad = || refused(BAD_BATCH);
    let steps: Vec<Map<String, Value>> = serde_json::from_str(json).map_err(|_| bad())?;
    let mut named = None;
    for step in &steps {
        let command = step
            .get("command")
            .and_then(Value::as_str)
            .ok_or_else(bad)?;
        if let Some(reason) = reason(REFUSED_COMMANDS, command) {
            return Err(refused(reason));
        }
        if is_set(step.get("session")) {
            return Err(refused(NO_SESSIONS));
        }
        let args = match step.get("args") {
            None | Some(Value::Null) => continue,
            Some(Value::Object(args)) => args,
            // The tool also takes a list of values without their names.
            Some(_) => return Err(bad()),
        };
        let any = |name: &str, test: fn(&str) -> bool| {
            let list = args.get(name).and_then(Value::as_array);
            list.is_some_and(|list| list.iter().filter_map(Value::as_str).any(test))
        };
        match command {
            "permissions" if is_set(args.get("request")) || is_set(args.get("guide")) => {
                return Err(refused(NO_PROMPTS));
            }
            "launch"
                if is_set(args.get("cdp"))
                    || any("args", opens_a_port)
                    || any("env", sets_a_port) =>
            {
                return Err(refused(NO_DEBUGGING));
            }
            _ => {}
        }
        if let Some(name) = args.get("app").and_then(Value::as_str) {
            named = Some(name.to_owned());
        }
    }
    Ok(named)
}

fn is_set(value: Option<&Value>) -> bool {
    !matches!(value, None | Some(Value::Null | Value::Bool(false)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_helper::{Launch, Limits};
    use crate::browser_endpoint::{Answer, Claim, Endpoint, Incoming, Request};
    use std::{
        path::Path,
        thread,
        time::{Duration, Instant},
    };

    fn read(words: &[&str]) -> Result<Need, Stop> {
        let arguments: Vec<OsString> = words.iter().map(OsString::from).collect();
        rules(&arguments)
    }

    /// The words of `line`, split at spaces.
    fn line(line: &str) -> Result<Need, Stop> {
        read(&line.split_whitespace().collect::<Vec<_>>())
    }

    fn batch(json: &str) -> Result<Need, Stop> {
        read(&["batch", json])
    }

    fn asks(application: Option<&str>) -> Result<Need, Stop> {
        Ok(Need::Conversation {
            application: application.map(str::to_owned),
        })
    }

    #[test]
    fn only_what_tells_about_the_tool_needs_no_switch() {
        for it in [
            "",
            "help",
            "help snapshot",
            "version",
            "--help",
            "-h",
            "--version",
            "-V",
            "-v --help",
            "skills",
            "skills get desktop",
            "--headed skills get platform --full",
            "--wait-for x version",
            "snapshot --help",
            "launch App -h",
            "launch --arg x -h",
            "snapshot -i --help",
            "click --headed -h",
            "type @s1:e2 --help",
        ] {
            assert_eq!(line(it), Ok(Need::Cli), "{it}");
        }
        for it in [
            "status",
            "permissions",
            "list-apps",
            "trace show",
            "type @s1:e2 help",
            // The tool types these.
            "type @s1:e2 -- --help",
            "type @s1:e2 --version",
            "type @s1:e2 -V",
            // The tool takes this as the option's value.
            "launch --arg --help App",
        ] {
            assert!(
                matches!(line(it), Ok(Need::Conversation { .. })),
                "{it}: {:?}",
                line(it)
            );
        }
    }

    #[test]
    fn commands_outside_the_scope_are_refused_wherever_they_stand() {
        for (command, reason) in REFUSED_COMMANDS {
            for before in [
                "",
                "-v",
                "--verbose --headed",
                "--screenshot x.html --debug",
                "--screenshot=x.html",
                "--agent-id version",
                "-w version",
                "-wversion",
                "-w=version",
                "--wait-for skills --wait-timeout 5",
                "--wait-for-gone=skills",
                // Help comes after the refusals.
                "--help",
                "-V",
            ] {
                for after in ["", "start", "--help", "-h"] {
                    let it = format!("{before} {command} {after}");
                    assert_eq!(line(&it), Err(refused(reason)), "{it}");
                }
            }
            let step = format!(r#"[{{"command":"version"}},{{"command":"{command}"}}]"#);
            assert_eq!(batch(&step), Err(refused(reason)));
            // As a value or a text it is only a word.
            assert_eq!(
                line(&format!("--agent-id {command} version")),
                Ok(Need::Cli)
            );
            assert_eq!(line(&format!("type @s1:e2 {command}")), asks(None));
        }
        for it in [
            "--unknown sandbox",
            "-- sandbox",
            "-vw x sandbox",
            "--verbose=1 x",
        ] {
            assert_eq!(line(it), Err(refused(BAD_OPTION)), "{it}");
        }
    }

    #[test]
    fn sessions_and_traces_are_refused_in_every_spelling() {
        for (option, reason) in REFUSED_OPTIONS {
            for it in [
                format!("{option} x snapshot"),
                format!("{option}=x snapshot"),
                format!("--wait-for {option} snapshot"),
                format!("snapshot {option} x"),
                format!("snapshot {option}=x"),
                format!("snapshot --headed {option} x"),
                format!("skills get desktop {option} x"),
                format!("snapshot --help {option}"),
                format!("type @s1:e2 {option}"),
                format!("launch App {option} x"),
                format!("launch App --env {option} x"),
                // The first word after `--arg` is its value, whatever it is.
                format!("launch App --arg --arg {option} x"),
                format!("launch App --arg -- {option} x"),
                format!("launch App --arg x {option} x"),
                format!("click --arg {option} x"),
            ] {
                assert_eq!(line(&it), Err(refused(reason)), "{it}");
            }
            assert_eq!(line(&format!("type @s1:e2 -- {option}")), asks(None));
            assert_eq!(line(&format!("type @s1:e2 {option}s")), asks(None));
            let to_it = format!("launch App --arg {option} --arg={option}=x");
            assert_eq!(line(&to_it), asks(Some("App")));
        }
        let step = r#"[{"command":"snapshot","session":"other"}]"#;
        assert_eq!(batch(step), Err(refused(NO_SESSIONS)));
        let step = r#"[{"command":"snapshot","session":null}]"#;
        assert_eq!(batch(step), asks(None));
    }

    /// AD-04, `Image without its permission`: what an agent reads that follows
    /// the tool's own advice.
    #[test]
    fn a_permission_prompt_names_the_control_and_the_permission_for_images() {
        let refusal = Err(refused(NO_PROMPTS));
        for it in [
            "permissions --request",
            "permissions --guide",
            "permissions --headed --guide",
            "--headed permissions --request --help",
        ] {
            assert_eq!(line(it), refusal, "{it}");
        }
        for args in [
            r#"{"request":true}"#,
            r#"{"guide":true}"#,
            r#"{"request":false,"guide":1}"#,
        ] {
            let step = format!(r#"[{{"command":"permissions","args":{args}}}]"#);
            assert_eq!(batch(&step), refusal, "{args}");
        }
        assert!(NO_PROMPTS.contains("Agent Desktop at the top right of the tab"));
        assert!(NO_PROMPTS.contains("Screen Recording"));
        assert_eq!(line("permissions"), asks(None));
        let step = r#"[{"command":"permissions","args":{"request":false}}]"#;
        assert_eq!(batch(step), asks(None));
    }

    const DEBUGGING_ARGUMENTS: &[&str] = &[
        "-agentlib:jdwp=transport=dt_socket,server=y",
        "--remote-debugging-port=9222",
        "--Remote-Debugging-Pipe",
        "-remote-debugging-address=0.0.0.0",
        "/remote-debugging-port=9222",
        "remote-debugging-port=9222",
        " --remote-debugging-port=9222",
        "--inspect",
        "--inspect-brk=0.0.0.0:9229",
    ];
    const DEBUGGING_VARIABLES: &[&str] = &[
        "NODE_OPTIONS=--max-old-space-size=99 --INSPECT",
        "node_options=--inspect-brk",
        r#"NODE_OPTIONS="--ins\pect""#,
        "JAVA_TOOL_OPTIONS=-agentlib:jdwp=transport=dt_socket,server=y",
        "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=1",
        "QTWEBENGINE_CHROMIUM_FLAGS=--remote-debugging-port=1",
        "QtWebEngine_Remote_Debugging=9222",
        "QTWEBENGINE_REMOTE_DEBUGGING",
    ];

    #[test]
    fn no_launch_opens_a_debugging_port() {
        let refusal = Err(refused(NO_DEBUGGING));
        for it in [
            "launch App --cdp",
            "launch --cdp 1 App",
            "launch App --cdp=1",
        ] {
            assert_eq!(line(it), refusal, "{it}");
        }
        for (option, values) in [
            ("--arg", DEBUGGING_ARGUMENTS),
            ("--env", DEBUGGING_VARIABLES),
        ] {
            for value in values {
                let attached = format!("{option}={value}");
                assert_eq!(read(&["launch", "App", &attached]), refusal, "{attached}");
                let separate = ["-v", "launch", option, value, "App", "--help"];
                assert_eq!(read(&separate), refusal, "{separate:?}");
            }
        }
        for it in [
            "launch App --arg --user-data-dir=/x/inspect --arg notes.txt",
            "launch App --env NODE_OPTIONS=--max-old-space-size=99",
            "launch App --env PATH=/inspect",
            "launch App -- --cdp",
        ] {
            assert_eq!(line(it), asks(Some("App")), "{it}");
        }
    }

    /// AD-06, `Debugging port in a batch`. That nothing of it runs is shown
    /// with the program itself in `tests/desktop_helper.rs`.
    #[test]
    fn a_debugging_port_in_one_step_refuses_the_batch() {
        let launch = |args: Value| {
            let steps = serde_json::json!([
                {"command": "snapshot", "args": {"app": "Notes"}},
                {"command": "launch", "args": args},
                {"command": "version"},
            ]);
            batch(&steps.to_string())
        };
        let refusal = Err(refused(NO_DEBUGGING));
        assert_eq!(launch(serde_json::json!({"app": "App", "cdp": 0})), refusal);
        for argument in DEBUGGING_ARGUMENTS {
            let args = serde_json::json!({"app": "App", "args": ["x", argument]});
            assert_eq!(launch(args), refusal, "{argument}");
        }
        for variable in DEBUGGING_VARIABLES {
            let args = serde_json::json!({"app": "App", "env": [variable]});
            assert_eq!(launch(args), refusal, "{variable}");
        }
        // Escapes are read before anything is compared.
        let hidden = r#"[{"command":"la\u0075nch","args":{"app":"A","c\u0064p":0}}]"#;
        assert_eq!(batch(hidden), refusal);
        let args = serde_json::json!({"app": "App", "cdp": null, "args": ["x"], "env": ["A=b"]});
        assert_eq!(launch(args), asks(Some("App")));
    }

    #[test]
    fn a_batch_that_cannot_be_checked_is_refused() {
        for json in [
            "",
            "x",
            "{}",
            "null",
            "[[]]",
            r#"["snapshot"]"#,
            r#"[["permissions",null,[true]]]"#,
            r#"[{}]"#,
            r#"[{"command":1}]"#,
            r#"[{"command":"permissions","args":[true]}]"#,
            r#"[{"command":"permissions","args":"request"}]"#,
            r#"[{"command":"version"}"#,
            r#"[{"command":"version"}] x"#,
        ] {
            assert_eq!(batch(json), Err(refused(BAD_BATCH)), "{json}");
        }
        assert_eq!(batch("[]"), asks(None));
        let bad = r#"[{"command":"session"}]"#;
        for words in [
            &["batch", "--stop-on-error", bad][..],
            &["batch", "--timeout-ms", "5", bad],
            &["batch", "--timeout-ms=5", "--headed", bad],
            &["--headed", "batch", "-w", "x", bad, "--stop-on-error"],
            &["batch", "--", bad],
            &["batch", "[]", bad],
        ] {
            assert_eq!(read(words), Err(refused(NO_SESSIONS)), "{words:?}");
        }
        // The value of an option is no batch.
        assert_eq!(read(&["batch", "--timeout-ms", "5", "[]"]), asks(None));
        assert_eq!(line("batch --help"), Ok(Need::Cli));
    }

    #[test]
    fn made_hears_only_the_name_of_the_application() {
        for (it, application) in [
            ("snapshot -i --app TextEdit", Some("TextEdit")),
            ("snapshot --app=TextEdit -i", Some("TextEdit")),
            ("find --app Notes --name Save", Some("Notes")),
            ("launch TextEdit", Some("TextEdit")),
            (
                "launch --timeout 5 --cwd /x --env A=b --arg y TextEdit",
                Some("TextEdit"),
            ),
            ("launch --arg y --app TextEdit", Some("TextEdit")),
            ("launch -w x -- TextEdit", Some("TextEdit")),
            ("close-app --window-id 7 TextEdit --force", Some("TextEdit")),
            ("minimize TextEdit", Some("TextEdit")),
            ("minimize --window-id 7", None),
            ("snapshot -i --window-id 7", None),
            ("click @s1:e2", None),
            ("snapshot --app", None),
            // Texts that only look like it.
            ("type @s1:e2 --app=secret", None),
            ("set-value @s1:e2 --app secret", None),
            ("type @s1:e2 -- --app secret", None),
        ] {
            assert_eq!(line(it), asks(application), "{it}");
        }
        assert_eq!(read(&["launch", "a\nb"]), asks(None));
        assert_eq!(read(&["launch", &"x".repeat(129)]), asks(None));
        let steps = r#"[{"command":"launch","args":{"app":"Notes"}},
            {"command":"snapshot","args":{"app":"TextEdit"}},
            {"command":"type","args":{"ref_id":"@s1:e2","text":"--app secret"}}]"#;
        assert_eq!(batch(steps), asks(Some("TextEdit")));
    }

    fn ask(helper: &Helper, answer: Answer) -> (Result<Launch, Stop>, Request) {
        let data = tempfile::tempdir().unwrap();
        let endpoint = Endpoint::publish(data.path(), Tool::Desktop, Path::new("/cli")).unwrap();
        let request = Request {
            agent: "codex".to_owned(),
            conversation: "a-1".to_owned(),
            application: Some("TextEdit".to_owned()),
            ancestors: vec![7],
        };
        let patient = Limits {
            claim: Duration::from_secs(60),
            others: Duration::from_secs(20),
            total: Duration::from_secs(60),
        };
        thread::scope(|scope| {
            let asked = scope.spawn(|| helper.ask(data.path(), &request, Instant::now(), &patient));
            let Some(Incoming::Claim(_, reply)) = endpoint.next() else {
                panic!("a claim comes first");
            };
            reply.send(Claim::InUse);
            let Some(Incoming::Command(heard, reply)) = endpoint.next() else {
                panic!("then the command");
            };
            reply.send(answer);
            (asked.join().unwrap(), heard)
        })
    }

    /// AD-04, `Agent's process from another terminal`.
    #[test]
    fn an_agent_started_outside_made_is_told_to_start_it_from_made() {
        let run = Answer::Run {
            cli: "/cli".into(),
            env: Vec::new(),
        };
        let judged = |allowed| Helper { allowed, ..DESKTOP };
        let (launch, heard) = ask(&judged(|| trusted(true)), run.clone());
        assert_eq!(launch.unwrap().cli, Path::new("/cli"));
        assert_eq!(heard.application.as_deref(), Some("TextEdit"));
        let outside = judged(|| trusted(false));
        assert_eq!(ask(&outside, run).0, Err(try_again(NOT_TRUSTED)));
        assert!(NOT_TRUSTED.contains("start the agent again from a Made tab"));
        // Made's own answer comes first: then the permission is not the matter.
        let off = Answer::NotReady("It is off.".to_owned());
        assert_eq!(ask(&outside, off).0, Err(try_again("It is off.")));
    }

    #[test]
    fn every_message_is_one_sentence_and_the_sandbox_is_no_permission() {
        for message in [
            NO_MADE,
            UNKNOWN,
            UNNAMED,
            SANDBOX,
            OTHER_VERSION,
            INCOMPLETE,
            NO_CLI,
            ABSENT,
            NO_ANSWER,
            NOT_TRUSTED,
            NO_SANDBOXES,
            NO_SERVER,
            NO_SESSIONS,
            NO_OVERLAY,
            NO_TRACE,
            NO_PROMPTS,
            NO_DEBUGGING,
            BAD_BATCH,
            BAD_OPTION,
        ] {
            assert!(message.ends_with('.'), "{message}");
            assert_eq!(message.matches('.').count(), 1, "{message}");
            assert!(!message.contains("  ") && !message.contains('\n'));
        }
        assert!(SANDBOX.contains("sandbox"));
        assert!(!SANDBOX.to_lowercase().contains("permission"));
    }
}
