//! In a process of its own: it takes over every orphan below it, as the
//! supervisor of a tab does.
#![cfg(target_os = "linux")]

use std::time::{Duration, Instant};

use made_remote::{
    browser_host::{BrowserHost, Places},
    browser_link::{carry, HostLink, PanelLink, ToHost, ToPanel},
};
use sha2::{Digest as _, Sha256};

/// Stands in for the browser command: `open` starts a process that outlives it
/// and has one of its own, as `agent-browser` and Chrome do.
const STAND_IN: &str = r#"#!/bin/sh
dir="$AGENT_BROWSER_SOCKET_DIR"
case "$1" in
  open) sh -c 'sleep 600 & wait' "$dir/profile" >/dev/null 2>&1 &
    echo $! > "$dir/b.pid" ;;
  close) kill "$(cat "$dir/b.pid")" ;;
esac
"#;

/// The processes below this one, dead ones included.
fn children() -> Vec<String> {
    let own = std::process::id().to_string();
    let processes = std::fs::read_dir("/proc").unwrap().flatten();
    processes
        .filter_map(|entry| std::fs::read_to_string(entry.path().join("stat")).ok())
        .filter(|stat| {
            let rest = stat.rfind(')').map(|end| &stat[end + 1..]);
            rest.and_then(|rest| rest.split_whitespace().nth(1)) == Some(&own)
        })
        .collect()
}

#[test]
fn a_browser_leaves_no_process_behind_dead_or_alive() {
    made_platform::orphans::collect_orphans();
    let temp = tempfile::Builder::new().tempdir_in("/tmp").unwrap();
    let places = Places {
        data: temp.path().join("data"),
        run: temp.path().join("run"),
        former_run: temp.path().join("former"),
        chrome: || Some("/chrome".into()),
        home: temp.path().join("home"),
    };
    let host = BrowserHost::start(places, None).unwrap();
    let (panel, link) = (PanelLink::new(|| {}), HostLink::new(|| {}));
    host.attach(link.clone());
    carry(panel.clone(), link);
    let digest = Sha256::digest(STAND_IN.as_bytes());
    let sha256: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    panel.send(&ToHost::Hello {
        density: 1.0,
        offered: sha256.clone(),
        shown: Vec::new(),
        nameless: None,
    });
    let size = STAND_IN.len() as u64;
    panel.send(&ToHost::Store { size, sha256 });
    panel.send_data(&ToHost::StorePart, &[STAND_IN.as_bytes()]);
    panel.send(&ToHost::Create {
        browser: 1,
        key: None,
    });
    panel.send(&ToHost::Run {
        call: 1,
        browser: 1,
        args: vec!["open".to_owned()],
    });
    loop {
        let (message, _) = panel.receive_timeout(Duration::from_secs(10)).unwrap();
        if let ToPanel::Ran { code, .. } = message {
            assert_eq!(code, Some(0));
            break;
        }
    }
    assert!(!children().is_empty());

    drop(host);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        made_platform::orphans::collect_dead_children();
        let left = children();
        if left.is_empty() {
            break;
        }
        assert!(Instant::now() < deadline, "left: {left:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
}
