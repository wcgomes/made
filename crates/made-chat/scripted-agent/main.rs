//! Stands in for the program of an agent: a test decides what it says.
//!
//! It connects to the test and passes on every line of its input. A line from
//! the test goes to the output as it is, unless it begins with `!`.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::time::Duration;

const PORT: &str = "MADE_TEST_PORT";
const CHILD: &str = "MADE_TEST_CHILD";

fn main() {
    if std::env::var_os(CHILD).is_some() {
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    let port: u16 = std::env::var(PORT).unwrap().parse().unwrap();
    let mut test = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let start = serde_json::json!({
        "arguments": std::env::args().skip(1).collect::<Vec<_>>(),
        "folder": std::env::current_dir().unwrap(),
        "checkpoints": std::env::var("CLAUDE_CODE_ENABLE_SDK_FILE_CHECKPOINTING").ok(),
    });
    writeln!(test, "{start}").unwrap();

    let mut input = test.try_clone().unwrap();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            writeln!(input, "{}", line.unwrap()).unwrap();
        }
        writeln!(input, "\"end of input\"").unwrap();
    });

    let orders = BufReader::new(test.try_clone().unwrap());
    for line in orders.lines() {
        let Ok(line) = line else { return };
        let Some(order) = line.strip_prefix('!') else {
            let mut output = std::io::stdout().lock();
            writeln!(output, "{line}").unwrap();
            output.flush().unwrap();
            continue;
        };
        match order.split_once(' ').unwrap_or((order, "")) {
            ("exit", code) => std::process::exit(code.parse().unwrap()),
            ("errors", text) => eprintln!("{text}"),
            ("child", _) => {
                let mut child = Command::new(std::env::current_exe().unwrap());
                child
                    .env(CHILD, "1")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let pid = child.spawn().unwrap().id();
                writeln!(test, "{pid}").unwrap();
            }
            _ => panic!("unknown order"),
        }
    }
}
