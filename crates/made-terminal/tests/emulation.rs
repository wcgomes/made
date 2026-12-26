//! Terminal core behavior tests: truecolor, alternate screen, scrollback,
//! title, OSC 7 cwd, Unicode width, damage, resize, selection/copy, and OSC 52.

use made_platform::{Clipboard, InMemoryClipboard};
use made_terminal::{CellSnapshot, QueriedColor, TerminalColor, TerminalCore, TerminalSize};

fn terminal(rows: usize, cols: usize) -> TerminalCore {
    TerminalCore::with_size(TerminalSize { rows, cols }, 200)
}

fn cell(snapshot: &made_terminal::TerminalSnapshot, row: usize, col: usize) -> &CellSnapshot {
    snapshot
        .cell(row, col)
        .unwrap_or_else(|| panic!("missing cell {row},{col}"))
}

#[test]
fn truecolor_sgr_reaches_the_snapshot() {
    let mut core = terminal(4, 20);
    core.feed(b"\x1b[38;2;10;20;30m\x1b[48;2;40;50;60mX");
    let snapshot = core.snapshot();
    let first = cell(&snapshot, 0, 0);
    assert_eq!(first.ch, 'X');
    assert_eq!(first.fg, TerminalColor::Rgb(10, 20, 30));
    assert_eq!(first.bg, TerminalColor::Rgb(40, 50, 60));

    core.feed(b"\x1b[0m");
    core.feed(b"\x1b[31mR\x1b[0m");
    assert_eq!(
        cell(&core.snapshot(), 0, 1).fg,
        TerminalColor::Indexed(1),
        "basic ANSI colors map to palette indices"
    );
}

#[test]
fn alternate_screen_switches_and_restores_primary_content() {
    let mut core = terminal(4, 20);
    core.feed(b"primary");
    assert_eq!(core.snapshot().text(), "primary");
    assert!(!core.snapshot().alternate_screen);

    core.feed(b"\x1b[?1049h\x1b[H");
    assert!(core.snapshot().alternate_screen);
    core.feed(b"alternate");
    assert_eq!(core.snapshot().text(), "alternate");
    assert!(core.alternate_screen());

    core.feed(b"\x1b[?1049l");
    assert!(!core.snapshot().alternate_screen);
    assert_eq!(core.snapshot().text(), "primary");
}

#[test]
fn scrollback_is_a_bounded_ring_and_keeps_the_newest_lines() {
    let mut core = TerminalCore::with_size(TerminalSize { rows: 3, cols: 24 }, 8);
    for index in 0..30 {
        core.feed(format!("line{index}\r\n").as_bytes());
    }
    assert_eq!(core.history_len(), 8);
    assert_eq!(core.scrollback_len(), 8);
    assert_eq!(core.scrollback_limit(), 8);
    let history = core.history(4);
    assert_eq!(history.len(), 4);
    let newest = history.last().expect("history line");
    assert!(
        newest.text.contains("line2"),
        "newest history line should be from the end of the stream: {:?}",
        newest.text
    );
}

#[test]
fn osc_2_and_osc_0_set_the_title() {
    let mut core = terminal(4, 20);
    core.feed(b"\x1b]2;Made Title\x07");
    assert_eq!(core.title().as_deref(), Some("Made Title"));

    core.feed(b"\x1b]0;Other Title\x1b\\");
    assert_eq!(core.title().as_deref(), Some("Other Title"));
    assert_eq!(core.snapshot().title.as_deref(), Some("Other Title"));
}

#[test]
fn osc_7_tracks_cwd_across_split_feeds_with_percent_decoding() {
    let mut core = terminal(4, 20);
    let path = std::env::temp_dir().join("made workspace");
    let uri_path = encoded_test_uri_path(&path);
    core.feed(b"\x1b]7;file://local");
    assert_eq!(core.cwd(), None);
    core.feed(format!("host{uri_path}\x1b\\").as_bytes());

    assert_eq!(core.cwd(), Some(path.as_path()));
    assert_eq!(core.snapshot().cwd, Some(path));

    let next = std::env::temp_dir().join("project");
    core.feed(format!("\x1b]7;file://{}\x07", encoded_test_uri_path(&next)).as_bytes());
    assert_eq!(core.cwd(), Some(next.as_path()));
}

#[test]
fn a_folder_changed_while_a_command_runs_counts_once_it_stays() {
    use made_platform::shell_integration::CWD_SETTLE;
    let mut core = terminal(4, 20);
    let path = |name: &str| std::env::temp_dir().join(name);
    let report = |mark: &str, name: &str| {
        format!(
            "\x1b]7;{mark}file://{}\x07",
            encoded_test_uri_path(&path(name))
        )
        .into_bytes()
    };
    let start = std::time::Instant::now();
    core.feed_at(&report("", "home"), start);
    core.feed_at(&report("+", "through"), start);
    assert_eq!(core.cwd(), Some(path("home").as_path()));
    core.settle_cwd(start);
    assert_eq!(core.cwd(), Some(path("home").as_path()), "not yet");
    // The prompt is back in the first folder.
    core.feed_at(&report("", "home"), start);
    core.settle_cwd(start + CWD_SETTLE);
    assert_eq!(core.cwd(), Some(path("home").as_path()));

    let prompts = core.cwd_report_count();
    core.feed_at(&report("+", "stays"), start);
    assert_eq!(core.cwd_settles_at(), Some(start + CWD_SETTLE));
    core.settle_cwd(start + CWD_SETTLE);
    assert_eq!(core.cwd(), Some(path("stays").as_path()));
    assert_eq!(core.cwd_settles_at(), None);
    assert_eq!(core.cwd_report_count(), prompts, "no prompt came back");
}

#[test]
fn unicode_and_emoji_use_emulator_widths() {
    let mut core = terminal(4, 20);
    core.feed("中文😀a".as_bytes());
    let snapshot = core.snapshot();

    assert_eq!(cell(&snapshot, 0, 0).ch, '中');
    assert!(cell(&snapshot, 0, 0).wide);
    assert!(cell(&snapshot, 0, 1).wide_spacer);
    assert_eq!(cell(&snapshot, 0, 2).ch, '文');
    assert_eq!(cell(&snapshot, 0, 4).ch, '😀');
    assert!(cell(&snapshot, 0, 4).wide);
    assert!(cell(&snapshot, 0, 5).wide_spacer);
    assert_eq!(cell(&snapshot, 0, 6).ch, 'a');
    assert_eq!(snapshot.cursor.col, 7);
}

#[test]
fn resize_reflows_the_grid_and_bumps_damage() {
    let mut core = terminal(4, 20);
    core.feed(b"resize me");
    let before = core.version();
    core.resize(6, 30);
    let snapshot = core.snapshot();
    assert_eq!(snapshot.size, TerminalSize { rows: 6, cols: 30 });
    assert_eq!(snapshot.text(), "resize me");
    assert!(core.version() > before);
    assert!(core.take_damage().full, "resize must force a full redraw");
}

#[test]
fn damage_and_version_track_terminal_changes() {
    let mut core = terminal(4, 20);
    let initial = core.take_damage();
    assert!(initial.full, "initial state is fully damaged");

    let before = core.version();
    core.feed(b"hello");
    assert!(core.version() > before);
    let damage = core.take_damage();
    assert!(!damage.is_empty(), "content change must produce damage");
    assert!(core.take_damage().is_empty(), "take_damage clears state");

    core.scroll(-1);
    assert!(!core.take_damage().is_empty());
}

#[test]
fn selection_extracts_text_and_copies_to_clipboard() {
    let mut core = terminal(4, 30);
    core.feed(b"hello world\r\nsecond line");

    core.select_start(0, 0);
    core.select_update(0, 4);
    assert!(core.has_selection());
    assert_eq!(core.selection_text().as_deref(), Some("hello"));

    let mut clipboard = InMemoryClipboard::new();
    assert!(core.copy_selection(&mut clipboard).expect("copy selection"));
    assert_eq!(clipboard.get_text().expect("clipboard"), "hello");

    core.select_start(0, 6);
    core.select_update(1, 5);
    assert_eq!(
        core.selection_text().as_deref(),
        Some("world\nsecond"),
        "multi-line selection includes wrapped rows"
    );

    core.clear_selection();
    assert!(!core.has_selection());
    assert_eq!(core.selection_text(), None);
}

#[test]
fn scrollback_scrolling_changes_the_viewport_and_selection_uses_viewport_rows() {
    let mut core = TerminalCore::with_size(TerminalSize { rows: 3, cols: 20 }, 20);
    for index in 0..12 {
        core.feed(format!("row{index}\r\n").as_bytes());
    }
    assert_eq!(core.display_offset(), 0);
    core.scroll(5);
    assert_eq!(core.display_offset(), 5);
    let snapshot = core.snapshot();
    assert_eq!(snapshot.display_offset, 5);

    core.select_start(0, 0);
    core.select_update(0, 3);
    assert!(core.selection_text().is_some());

    core.scroll_to_bottom();
    assert_eq!(core.display_offset(), 0);
}

#[test]
fn bell_and_replies_are_surfaced_without_ui_state() {
    let mut core = terminal(4, 20);
    core.feed(b"\x07");
    assert!(core.take_bell());
    assert!(!core.take_bell());

    // Device status report (DSR 5) makes the emulator request a reply.
    core.feed(b"\x1b[5n");
    assert!(!core.take_replies(|_| [0, 0, 0]).is_empty());
}

#[test]
fn color_queries_encode_the_rgb_the_caller_supplies() {
    let mut core = terminal(4, 20);
    core.feed(b"\x1b]10;?\x07\x1b]11;?\x07\x1b]12;?\x1b\\\x1b]4;8;?\x07");
    let replies = String::from_utf8(core.take_replies(|query| match query {
        QueriedColor::Foreground => [1, 2, 3],
        QueriedColor::Background => [4, 5, 6],
        QueriedColor::Cursor => [7, 8, 9],
        QueriedColor::Indexed(8) => [10, 11, 12],
        QueriedColor::Indexed(_) => [0, 0, 0],
    }))
    .expect("reply bytes");
    assert_eq!(
        replies,
        "\u{1b}]10;rgb:0101/0202/0303\u{7}\
         \u{1b}]11;rgb:0404/0505/0606\u{7}\
         \u{1b}]12;rgb:0707/0808/0909\u{1b}\\\
         \u{1b}]4;8;rgb:0a0a/0b0b/0c0c\u{7}"
    );
    assert!(core.take_replies(|_| [0, 0, 0]).is_empty());
}

#[test]
fn debug_output_omits_screen_and_title_content() {
    let mut core = terminal(4, 40);
    core.feed(b"secret-screen-text");
    core.feed(b"\x1b]2;secret-title\x07");

    let snapshot = core.snapshot();
    let debug = format!("{snapshot:?}");
    assert!(
        !debug.contains("secret-screen-text"),
        "snapshot Debug must not print terminal content: {debug}"
    );
    assert!(
        !debug.contains("secret-title"),
        "snapshot Debug must not print the window title: {debug}"
    );
    assert!(debug.contains("cell_count"));
    assert!(debug.contains("title_len"));

    let line = core.line_at(0).expect("first row");
    let line_debug = format!("{line:?}");
    assert!(!line_debug.contains("secret-screen-text"));
    assert!(line_debug.contains("cell_count"));
}
#[test]
fn osc7_rejects_remote_malformed_and_nonlocal_paths() {
    for uri in [
        "file://remote.example/tmp",
        "file://user@localhost/tmp",
        "file://localhost:22/tmp",
        "file:///tmp/%00evil",
        "file:///tmp/%FF",
        "file:///tmp/%xy",
        "file:///tmp/raw space",
        "file:///tmp/a?query",
        "file:///tmp/a#fragment",
        "file:relative",
        "file:////server/share",
        "file:///C:relative",
        "file:///tmp/%5Cserver",
        "file:///tmp/<malformed>",
        "file:///tmp/{malformed}",
    ] {
        let mut core = made_terminal::TerminalCore::new();
        core.feed(format!("\x1b]7;{uri}\x07").as_bytes());
        assert!(core.cwd().is_none(), "accepted {uri}");
    }
}

#[test]
fn osc7_bounded_reports_and_titles_never_set_cwd() {
    let mut core = made_terminal::TerminalCore::new();
    core.feed(b"\x1b]2;/tmp/title-is-not-cwd\x07");
    core.feed(format!("\x1b]7;file:///{}\x07", "a".repeat(65536)).as_bytes());
    assert!(core.cwd().is_none());
    let path = std::env::temp_dir().join("a é");
    core.feed(
        format!(
            "\x1b]7;file://localhost{}\x1b\\",
            encoded_test_uri_path(&path)
        )
        .as_bytes(),
    );
    assert_eq!(core.cwd(), Some(path.as_path()));
}

fn encoded_test_uri_path(path: &std::path::Path) -> String {
    let normalized = path.to_str().unwrap().replace('\\', "/");
    let mut result = if normalized.starts_with('/') {
        String::new()
    } else {
        "/".into()
    };
    for byte in normalized.bytes() {
        if byte.is_ascii_alphanumeric() || b"/:-._~".contains(&byte) {
            result.push(char::from(byte));
        } else {
            use std::fmt::Write;
            write!(result, "%{byte:02X}").unwrap();
        }
    }
    result
}

mod protocol {
    use super::terminal;
    use made_terminal::{ProtocolApp, ProtocolEvent, ProtocolState, TerminalCore};

    const PROBE_REPLY: &[u8] = b"\x1b]7501;?\x07";

    fn replies(core: &mut TerminalCore) -> Vec<u8> {
        core.take_replies(|_| [0, 0, 0])
    }

    fn events(input: &[u8]) -> Vec<ProtocolEvent> {
        let mut core = terminal(4, 40);
        core.feed(input);
        core.take_protocol_events()
    }

    fn status(state: ProtocolState) -> ProtocolEvent {
        ProtocolEvent::Status {
            app: ProtocolApp::ClaudeCode,
            state,
            title: None,
        }
    }

    fn agy_status(state: ProtocolState, title: Option<&str>) -> ProtocolEvent {
        ProtocolEvent::Status {
            app: ProtocolApp::Antigravity,
            state,
            title: title.map(str::to_owned),
        }
    }

    fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
        haystack.windows(needle.len()).position(|w| w == needle)
    }

    #[test]
    fn probe_is_answered_with_exactly_the_capability_reply() {
        for probe in [&b"\x1b]7501;?\x07"[..], &b"\x1b]7501;?\x1b\\"[..]] {
            let mut core = terminal(4, 40);
            core.feed(probe);
            assert_eq!(replies(&mut core), PROBE_REPLY);
            assert!(replies(&mut core).is_empty());
            assert_eq!(core.take_protocol_events(), vec![ProtocolEvent::Probe]);
        }
    }

    #[test]
    fn probe_split_across_chunks_is_answered_once() {
        let mut core = terminal(4, 40);
        core.feed(b"\x1b]75");
        core.feed(b"01;?");
        assert!(replies(&mut core).is_empty());
        core.feed(b"\x07");
        assert_eq!(replies(&mut core), PROBE_REPLY);
    }

    #[test]
    fn probe_reply_precedes_a_device_attributes_reply_in_the_same_chunk() {
        let mut core = terminal(4, 40);
        core.feed(b"\x1b]7501;?\x07\x1b[>0q\x1b[c");
        let out = replies(&mut core);
        let da1 = find(&out, b"\x1b[?").expect("device attributes reply");
        assert_eq!(find(&out, PROBE_REPLY), Some(0), "{out:?}");
        assert!(da1 >= PROBE_REPLY.len(), "{out:?}");
        assert_eq!(
            out.windows(PROBE_REPLY.len())
                .filter(|w| *w == PROBE_REPLY)
                .count(),
            1
        );
    }

    #[test]
    fn replies_keep_stream_order_around_the_probe() {
        let mut core = terminal(4, 40);
        core.feed(b"\x1b[c\x1b]7501;?\x1b\\\x1b[c");
        let out = replies(&mut core);
        let probe = find(&out, PROBE_REPLY).expect("probe reply");
        assert!(
            find(&out[..probe], b"\x1b[?").is_some(),
            "first DA1 before probe"
        );
        assert!(
            find(&out[probe + PROBE_REPLY.len()..], b"\x1b[?").is_some(),
            "second DA1 after probe"
        );
    }

    #[test]
    fn xtversion_is_unanswered() {
        let mut core = terminal(4, 40);
        core.feed(b"\x1b[>0q");
        assert!(replies(&mut core).is_empty());
    }

    #[test]
    fn session_level_states_map_to_events() {
        let cases = [
            ("idle", ProtocolState::Idle),
            ("working", ProtocolState::Working),
            ("done", ProtocolState::Done),
            ("blocked", ProtocolState::Blocked),
            ("error", ProtocolState::Error),
        ];
        for (name, state) in cases {
            let bel = format!("\x1b]7501;state={name}:app=claude-code\x07");
            let st = format!("\x1b]7501;app=claude-code:state={name}\x1b\\");
            assert_eq!(events(bel.as_bytes()), vec![status(state)], "{name} BEL");
            assert_eq!(events(st.as_bytes()), vec![status(state)], "{name} ST");
        }
    }

    #[test]
    fn clear_events_distinguish_app_scoped_from_bare() {
        assert_eq!(
            events(b"\x1b]7501;state=clear:app=claude-code\x07"),
            vec![ProtocolEvent::Clear {
                app: Some(ProtocolApp::ClaudeCode)
            }]
        );
        assert_eq!(
            events(b"\x1b]7501;state=clear:app=antigravity\x07"),
            vec![ProtocolEvent::Clear {
                app: Some(ProtocolApp::Antigravity)
            }]
        );
        assert_eq!(
            events(b"\x1b]7501;state=clear\x07"),
            vec![ProtocolEvent::Clear { app: None }]
        );
    }

    #[test]
    fn antigravity_states_title_and_msg_handling() {
        // Real capture from agy 1.6.1.
        assert_eq!(
            events(b"\x1b]7501;state=blocked:kind=auth:app=antigravity:msg=U2lnbiBpbiByZXF1aXJlZA==\x07"),
            vec![agy_status(ProtocolState::Blocked, None)]
        );
        assert_eq!(
            events(
                b"\x1b]7501;state=working:app=antigravity:title=UmVwbHlpbmcgV2l0aCBPbmx5IE9r\x07"
            ),
            vec![agy_status(
                ProtocolState::Working,
                Some("Replying With Only Ok")
            )]
        );
        assert_eq!(
            events(b"\x1b]7501;state=done:app=antigravity:title=UmVwbHlpbmcgV2l0aCBPbmx5IE9r:msg=b2s=\x07"),
            vec![agy_status(
                ProtocolState::Done,
                Some("Replying With Only Ok")
            )]
        );
        // Invalid Base64 title drops title without dropping state.
        assert_eq!(
            events(b"\x1b]7501;state=working:app=antigravity:title=!!!\x07"),
            vec![agy_status(ProtocolState::Working, None)]
        );
        // Claude Code continues to ignore title.
        assert_eq!(
            events(
                b"\x1b]7501;state=working:app=claude-code:title=UmVwbHlpbmcgV2l0aCBPbmx5IE9r\x07"
            ),
            vec![status(ProtocolState::Working)]
        );
        // Sub-task rows with id= are ignored for antigravity too.
        assert!(events(b"\x1b]7501;state=working:app=antigravity:id=s1:title=YWJj\x07").is_empty());
    }

    #[test]
    fn antigravity_title_is_sanitized_and_bounded_to_120_chars() {
        fn b64(bytes: &[u8]) -> String {
            const ALPHA: &[u8; 64] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut out = String::new();
            for chunk in bytes.chunks(3) {
                let b0 = chunk[0];
                let b1 = *chunk.get(1).unwrap_or(&0);
                let b2 = *chunk.get(2).unwrap_or(&0);
                out.push(ALPHA[(b0 >> 2) as usize] as char);
                out.push(ALPHA[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
                if chunk.len() > 1 {
                    out.push(ALPHA[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
                } else {
                    out.push('=');
                }
                if chunk.len() > 2 {
                    out.push(ALPHA[(b2 & 0x3f) as usize] as char);
                } else {
                    out.push('=');
                }
            }
            out
        }
        let dirty = format!("Hi\n\u{202E}there\t{}", "é".repeat(150));
        let seq = format!(
            "\x1b]7501;state=idle:app=antigravity:title={}\x07",
            b64(dirty.as_bytes())
        );
        let got = events(seq.as_bytes());
        assert_eq!(got.len(), 1);
        match &got[0] {
            ProtocolEvent::Status {
                app: ProtocolApp::Antigravity,
                state: ProtocolState::Idle,
                title: Some(title),
            } => {
                assert!(
                    !title.contains('\n') && !title.contains('\t') && !title.contains('\u{202E}')
                );
                assert_eq!(title.chars().count(), 120);
                assert!(title.starts_with("Hi there "));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn id_rows_produce_no_event() {
        assert!(events(b"\x1b]7501;state=working:app=claude-code:id=7:title=YWJj\x07").is_empty());
        assert!(events(b"\x1b]7501;state=clear:id=7\x07").is_empty());
        assert!(events(b"\x1b]7501;state=clear:app=claude-code:id=7\x07").is_empty());
        assert!(events(b"\x1b]7501;state=working:app=claude-code:id=\x07").is_empty());
    }

    #[test]
    fn invalid_emissions_produce_no_event() {
        let cases: [&[u8]; 12] = [
            b"\x1b]7501;state=sleeping:app=claude-code\x07",
            b"\x1b]7501;state=working\x07",
            b"\x1b]7501;state=working:app=\x07",
            b"\x1b]7501;state=clear:app=\x07",
            b"\x1b]7501;app=claude-code\x07",
            b"\x1b]7501;state=working:app=claude-code:oops\x07",
            b"\x1b]7501;state=working:app=claude-code:=x\x07",
            b"\x1b]7501;state=working:app=claude-code:\x07",
            b"\x1b]7501;state=Working:app=claude-code\x07",
            b"\x1b]7501;\x07",
            b"\x1b]7501;??\x07",
            b"\x1b]7501\x07",
        ];
        for case in cases {
            assert!(
                events(case).is_empty(),
                "{:?}",
                String::from_utf8_lossy(case)
            );
        }
    }

    #[test]
    fn unknown_fields_are_ignored_on_a_valid_emission() {
        assert_eq!(
            events(b"\x1b]7501;state=working:app=claude-code:future=1:progress=50\x07"),
            vec![status(ProtocolState::Working)]
        );
    }

    #[test]
    fn oversized_emissions_are_ignored() {
        let long = format!(
            "\x1b]7501;state=working:app=claude-code:msg={}\x07",
            "A".repeat(4100)
        );
        assert!(events(long.as_bytes()).is_empty());
        let huge = format!(
            "\x1b]7501;state=working:app=claude-code:msg={}\x07",
            "A".repeat(20_000)
        );
        assert!(events(huge.as_bytes()).is_empty());
        let mut core = terminal(4, 40);
        core.feed(huge.as_bytes());
        core.feed(b"\x1b]7501;state=idle:app=claude-code\x07");
        assert_eq!(
            core.take_protocol_events(),
            vec![status(ProtocolState::Idle)]
        );
        let ok = format!(
            "\x1b]7501;state=working:app=claude-code:msg={}\x07",
            "A".repeat(3900)
        );
        assert_eq!(events(ok.as_bytes()), vec![status(ProtocolState::Working)]);
    }

    #[test]
    fn other_apps_change_nothing() {
        assert!(events(b"\x1b]7501;state=working:app=opencode\x07").is_empty());
        assert!(events(b"\x1b]7501;state=blocked:app=grok\x07").is_empty());
        assert!(events(b"\x1b]7501;state=clear:app=opencode\x07").is_empty());
    }

    #[test]
    fn sequences_leave_the_screen_cursor_and_title_untouched() {
        let mut core = terminal(4, 40);
        core.feed(b"\x1b]0;my title\x07hi");
        let before = core.snapshot();
        core.feed(b"\x1b]7501;?\x07");
        core.feed(b"\x1b]7501;state=blocked:app=claude-code:kind=permission:msg=c2VjcmV0\x1b\\");
        core.feed(b"\x1b]7501;state=clear\x07");
        let after = core.snapshot();
        assert_eq!(after.text(), "hi");
        assert_eq!(after.cursor, before.cursor);
        assert_eq!(core.title().as_deref(), Some("my title"));
        assert_eq!(core.history_len(), 0);
    }

    #[test]
    fn events_never_expose_the_msg_value() {
        let mut core = terminal(4, 40);
        core.feed(b"\x1b]7501;state=blocked:app=claude-code:kind=permission:msg=SECRETMSG\x07");
        let events = core.take_protocol_events();
        assert_eq!(events, vec![status(ProtocolState::Blocked)]);
        assert!(!format!("{events:?}").contains("SECRETMSG"));
        assert!(core.take_protocol_events().is_empty());
    }

    #[test]
    fn replay_of_the_claude_code_2_1_319_capture() {
        let capture: &[&[u8]] = &[
            b"\x1b[>0q\x1b]7501;?\x07\x1b[c",
            b"\x1b]7501;state=idle:app=claude-code\x07",
            b"\x1b]7501;state=working:app=claude-code\x07",
            b"\x1b]7501;state=blocked:app=claude-code:kind=permission:msg=YXBwcm92ZSBCYXNoOiB0b3VjaCB4\x07",
            b"\x1b]7501;state=working:app=claude-code\x07",
            b"\x1b]7501;state=working:app=claude-code:id=a1:title=dGFzaw==\x07",
            b"\x1b]7501;state=clear:id=a1\x07",
            b"\x1b]7501;state=idle:app=claude-code\x07",
            b"\x1b]7501;state=working:app=claude-code\x07\x1b]7501;state=clear\x07",
            b"\x1b]7501;state=clear\x07\x1b]7501;state=clear\x07\x1b]0;\x07",
        ];
        let mut core = terminal(4, 40);
        let mut all = Vec::new();
        let mut out = Vec::new();
        for chunk in capture {
            core.feed(chunk);
            all.extend(core.take_protocol_events());
            out.extend(replies(&mut core));
        }
        assert_eq!(
            all,
            vec![
                ProtocolEvent::Probe,
                status(ProtocolState::Idle),
                status(ProtocolState::Working),
                status(ProtocolState::Blocked),
                status(ProtocolState::Working),
                status(ProtocolState::Idle),
                status(ProtocolState::Working),
                ProtocolEvent::Clear { app: None },
                ProtocolEvent::Clear { app: None },
                ProtocolEvent::Clear { app: None },
            ]
        );
        assert_eq!(find(&out, PROBE_REPLY), Some(0));
        assert_eq!(core.snapshot().text(), "");
    }

    #[test]
    fn a_prompt_and_a_status_in_one_read_keep_their_order() {
        let prompt = "\x1b]7;file:///C:/tmp\x07";
        let working = "\x1b]7501;state=working:app=claude-code\x07";
        let mut core = terminal(4, 40);
        core.feed(format!("{prompt}$ claude\r\n{working}").as_bytes());
        assert_eq!(
            core.take_protocol_events(),
            vec![ProtocolEvent::Prompt, status(ProtocolState::Working)]
        );
        core.feed(format!("{working}{prompt}").as_bytes());
        assert_eq!(
            core.take_protocol_events(),
            vec![status(ProtocolState::Working), ProtocolEvent::Prompt]
        );
    }
}

mod protocol_rate_limit {
    use super::terminal;
    use made_terminal::ProtocolEvent;
    use std::time::{Duration, Instant};

    const PROBE: &[u8] = b"\x1b]7501;?\x07";

    #[test]
    fn echoed_probe_reply_is_not_answered_again() {
        let mut core = terminal(4, 40);
        let t0 = Instant::now();
        core.feed_at(PROBE, t0);
        let mut total = core.take_replies(|_| [0, 0, 0]);
        for step in 1..=200u32 {
            // A tty with ECHO on echoes the reply back as output.
            core.feed_at(PROBE, t0 + Duration::from_millis(4) * step);
            total.extend(core.take_replies(|_| [0, 0, 0]));
        }
        assert_eq!(total, PROBE);
        assert_eq!(core.take_protocol_events(), vec![ProtocolEvent::Probe]);
    }

    #[test]
    fn probe_after_the_window_is_answered_again() {
        let mut core = terminal(4, 40);
        let t0 = Instant::now();
        core.feed_at(PROBE, t0);
        core.take_replies(|_| [0, 0, 0]);
        core.feed_at(PROBE, t0 + Duration::from_millis(999));
        assert!(core.take_replies(|_| [0, 0, 0]).is_empty());
        core.feed_at(PROBE, t0 + Duration::from_secs(1));
        assert_eq!(core.take_replies(|_| [0, 0, 0]), PROBE);
    }

    #[test]
    fn probe_directly_after_an_unterminated_osc_is_answered() {
        let mut core = terminal(4, 40);
        core.feed(b"\x1b]0;half a title\x1b]7501;?\x07");
        assert_eq!(core.take_replies(|_| [0, 0, 0]), PROBE);
    }
}

#[test]
#[cfg(windows)]
fn osc7_accepts_raw_cmd_prompt_paths_with_spaces_and_non_ascii() {
    for (raw, expected) in [
        (r"C:\Users\wylle", "C:/Users/wylle"),
        (
            r"C:\Users\wylle\Configurações Locais",
            "C:/Users/wylle/Configurações Locais",
        ),
        (r"D:\", "D:/"),
    ] {
        let mut core = made_terminal::TerminalCore::new();
        core.feed(format!("\x1b]7;file://localhost/{raw}\x1b\\").as_bytes());
        assert_eq!(core.cwd(), Some(std::path::Path::new(expected)), "{raw}");
    }
    for raw in [r"C:\file:stream", r"C:\bad?name", r"\\server\share"] {
        let mut core = made_terminal::TerminalCore::new();
        core.feed(format!("\x1b]7;file://localhost/{raw}\x1b\\").as_bytes());
        assert!(core.cwd().is_none(), "{raw}");
    }
}

#[test]
#[cfg(windows)]
fn osc7_accepts_powershell_uri_for_windows_paths() {
    let mut core = made_terminal::TerminalCore::new();
    core.feed(b"\x1b]7;file:///C:/Users/wylle/Configura%C3%A7%C3%B5es%20Locais\x07");
    assert_eq!(
        core.cwd(),
        Some(std::path::Path::new("C:/Users/wylle/Configurações Locais"))
    );
}

#[test]
#[cfg(not(windows))]
fn osc7_ignores_raw_cmd_prompt_form_off_windows() {
    let mut core = made_terminal::TerminalCore::new();
    core.feed("\x1b]7;file://localhost/C:\\Users\\a b\x1b\\".as_bytes());
    assert!(core.cwd().is_none());
}

mod osc52 {
    use super::terminal;

    /// Standard padded base64, enough for test payloads.
    fn base64(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
        for chunk in bytes.chunks(3) {
            let b = [
                chunk[0],
                *chunk.get(1).unwrap_or(&0),
                *chunk.get(2).unwrap_or(&0),
            ];
            let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
                if i <= chunk.len() {
                    out.push(char::from(TABLE[((n >> shift) & 63) as usize]));
                } else {
                    out.push('=');
                }
            }
        }
        out
    }

    fn store(selector: &str, text: &[u8], terminator: &str) -> Vec<u8> {
        format!("\x1b]52;{selector};{}{terminator}", base64(text)).into_bytes()
    }

    #[test]
    fn clipboard_store_with_bel_reaches_take_once() {
        let mut core = terminal(4, 20);
        core.feed(&store("c", "copied é".as_bytes(), "\x07"));
        assert_eq!(core.take_clipboard_store().as_deref(), Some("copied é"));
        assert_eq!(core.take_clipboard_store(), None);
    }

    #[test]
    fn clipboard_store_with_st_reaches_take_once() {
        let mut core = terminal(4, 20);
        core.feed(&store("c", b"st text", "\x1b\\"));
        assert_eq!(core.take_clipboard_store().as_deref(), Some("st text"));
        assert_eq!(core.take_clipboard_store(), None);
    }

    #[test]
    fn empty_selector_defaults_to_the_clipboard() {
        let mut core = terminal(4, 20);
        core.feed(&store("", b"default", "\x07"));
        assert_eq!(core.take_clipboard_store().as_deref(), Some("default"));
    }

    #[test]
    fn clipboard_store_split_across_feeds_is_taken_once() {
        let mut core = terminal(4, 20);
        let bytes = store("c", b"split payload", "\x1b\\");
        for chunk in bytes.chunks(3) {
            core.feed(chunk);
        }
        assert_eq!(
            core.take_clipboard_store().as_deref(),
            Some("split payload")
        );
        assert_eq!(core.take_clipboard_store(), None);
    }

    #[test]
    fn latest_clipboard_store_wins() {
        let mut core = terminal(4, 20);
        core.feed(&store("c", b"first", "\x07"));
        core.feed(&store("c", b"second", "\x07"));
        assert_eq!(core.take_clipboard_store().as_deref(), Some("second"));
        assert_eq!(core.take_clipboard_store(), None);
    }

    #[test]
    fn clipboard_query_is_refused_without_a_reply() {
        let mut core = terminal(4, 20);
        core.feed(b"\x1b]52;c;?\x07");
        core.feed(b"\x1b]52;c;?\x1b\\");
        assert_eq!(core.take_clipboard_store(), None);
        assert!(core.take_replies(|_| [0, 0, 0]).is_empty());
    }

    #[test]
    fn primary_and_selection_stores_are_ignored() {
        let mut core = terminal(4, 20);
        core.feed(&store("p", b"primary", "\x07"));
        core.feed(&store("s", b"selection", "\x07"));
        assert_eq!(core.take_clipboard_store(), None);
    }

    #[test]
    fn invalid_base64_and_invalid_utf8_are_ignored() {
        let mut core = terminal(4, 20);
        core.feed(b"\x1b]52;c;!!not-base64!!\x07");
        assert_eq!(core.take_clipboard_store(), None);
        core.feed(&store("c", &[0xff, 0xfe, 0x80], "\x07"));
        assert_eq!(core.take_clipboard_store(), None);
    }

    #[test]
    fn clipboard_store_is_capped_at_one_mebibyte() {
        const CAP: usize = made_terminal::PASTE_BYTE_LIMIT;
        let mut core = terminal(4, 20);
        core.feed(&store("c", &vec![b'a'; CAP + 1], "\x07"));
        assert_eq!(core.take_clipboard_store(), None);

        core.feed(&store("c", &vec![b'b'; CAP], "\x07"));
        assert_eq!(
            core.take_clipboard_store().map(|text| text.len()),
            Some(CAP)
        );
    }
}

// Incremental snapshot: `update_snapshot` must give what `snapshot` gives.

/// Everything in a snapshot except the row ids and hashes, which only the
/// incremental path fills in.
fn assert_same_content(
    updated: &made_terminal::TerminalSnapshot,
    full: &made_terminal::TerminalSnapshot,
    context: &str,
) {
    assert_eq!(updated.size, full.size, "{context}: size");
    assert_eq!(updated.cursor, full.cursor, "{context}: cursor");
    assert_eq!(
        updated.alternate_screen, full.alternate_screen,
        "{context}: alternate screen"
    );
    assert_eq!(updated.title, full.title, "{context}: title");
    assert_eq!(updated.cwd, full.cwd, "{context}: cwd");
    assert_eq!(
        updated.display_offset, full.display_offset,
        "{context}: display offset"
    );
    assert_eq!(updated.version, full.version, "{context}: version");
    assert_eq!(updated.cells.len(), full.cells.len(), "{context}: cells");
    for (index, (a, b)) in updated.cells.iter().zip(&full.cells).enumerate() {
        assert_eq!(
            a,
            b,
            "{context}: cell {},{}",
            index / full.size.cols,
            index % full.size.cols
        );
    }
    assert_eq!(updated.row_ids.len(), full.size.rows, "{context}: row ids");
    assert_eq!(
        updated.row_hashes.len(),
        full.size.rows,
        "{context}: row hashes"
    );
}

/// Update `kept` and check it against a fresh `snapshot()`.
fn update_and_compare(
    core: &mut TerminalCore,
    kept: &mut made_terminal::TerminalSnapshot,
    context: &str,
) {
    core.update_snapshot(kept);
    assert_same_content(kept, &core.snapshot(), context);
}

/// A numbered screen: row `n` reads `line n`, so every row is distinct.
fn numbered_screen(rows: usize, cols: usize) -> TerminalCore {
    let mut core = terminal(rows, cols);
    for n in 0..rows {
        if n > 0 {
            core.feed(b"\r\n");
        }
        core.feed(format!("line {n}").as_bytes());
    }
    core
}

/// A small deterministic generator, so the random output is reproducible.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

fn random_output(rng: &mut Lcg) -> Vec<u8> {
    const WORDS: [&str; 8] = [
        "alpha",
        "beta",
        "gamma",
        "日本語",
        "e\u{301}",
        "😀",
        "tab\tbed",
        "    ",
    ];
    const ERASES: [&[u8]; 4] = [b"\x1b[K", b"\x1b[1K", b"\x1b[2K", b"\x1b[J"];
    const MODES: [&[u8]; 4] = [b"\x1b[?1049h", b"\x1b[?1049l", b"\x1b[?25l", b"\x1b[?25h"];
    let mut out = Vec::new();
    for _ in 0..1 + rng.below(6) {
        match rng.below(16) {
            0..=4 => out.extend_from_slice(WORDS[rng.below(8) as usize].as_bytes()),
            5 | 6 => out.extend_from_slice(b"\r\n"),
            7 => out.extend_from_slice(format!("\x1b[{}m", rng.below(108)).as_bytes()),
            8 => out.extend_from_slice(
                format!(
                    "\x1b[38;2;{};{};{}m",
                    rng.below(256),
                    rng.below(256),
                    rng.below(256)
                )
                .as_bytes(),
            ),
            9 => out.extend_from_slice(
                format!("\x1b[{};{}H", 1 + rng.below(30), 1 + rng.below(90)).as_bytes(),
            ),
            10 => out.extend_from_slice(ERASES[rng.below(4) as usize]),
            11 => out.extend_from_slice(
                format!(
                    "\x1b[{}{}",
                    1 + rng.below(4),
                    ["L", "M", "S", "T"][rng.below(4) as usize]
                )
                .as_bytes(),
            ),
            12 => out.extend_from_slice(
                format!("\x1b[{};{}r", 1 + rng.below(5), 8 + rng.below(12)).as_bytes(),
            ),
            13 => out.extend_from_slice(b"\x1b[r"),
            14 => out.extend_from_slice(MODES[rng.below(4) as usize]),
            _ => out.extend_from_slice(b"\x1b[0m"),
        }
    }
    out
}

#[test]
fn an_updated_snapshot_equals_a_fresh_one_after_random_output() {
    for seed in 1..=12u64 {
        let mut rng = Lcg(seed);
        let mut core = terminal(24, 80);
        let mut kept = core.snapshot();
        for step in 0..400 {
            match rng.below(40) {
                0 => core.scroll(rng.below(7) as i32 - 3),
                1 => core.scroll_to_bottom(),
                2 => {
                    let rows = 1 + rng.below(30) as usize;
                    let cols = 8 + rng.below(100) as usize;
                    core.resize(rows, cols);
                }
                _ => core.feed(&random_output(&mut rng)),
            }
            // Output while scrolled back can leave alacritty 0.26 with a
            // display offset past its history, which makes `snapshot()`
            // itself panic; the test returns to the live screen then.
            if core.display_offset() > core.history_len() {
                core.scroll_to_bottom();
            }
            update_and_compare(&mut core, &mut kept, &format!("seed {seed} step {step}"));
            // The pane takes damage after every frame; skipping some frames
            // checks that damage accumulates across updates too.
            if rng.below(4) != 0 {
                core.take_damage();
            }
        }
    }
}

#[test]
fn an_updated_snapshot_follows_scrolls_and_scrollback_offsets() {
    let mut core = terminal(6, 20);
    let mut kept = core.snapshot();
    for n in 0..30 {
        core.feed(format!("row {n}\r\n").as_bytes());
        update_and_compare(&mut core, &mut kept, &format!("output {n}"));
        core.take_damage();
    }
    for delta in [3, 5, -2, 40, -100] {
        core.scroll(delta);
        update_and_compare(&mut core, &mut kept, &format!("scroll {delta}"));
        core.take_damage();
    }
    core.scroll(4);
    core.update_snapshot(&mut kept);
    core.take_damage();
    // Output while scrolled back moves the viewport's anchor with it.
    core.feed(b"more output\r\nand more\r\n");
    update_and_compare(&mut core, &mut kept, "output while scrolled back");
    core.take_damage();
    core.scroll_to_bottom();
    update_and_compare(&mut core, &mut kept, "back to the bottom");
}

#[test]
fn an_updated_snapshot_follows_resizes() {
    let mut core = numbered_screen(10, 30);
    let mut kept = core.snapshot();
    for (rows, cols) in [(6, 30), (6, 12), (14, 40), (14, 40), (1, 2), (10, 30)] {
        core.resize(rows, cols);
        update_and_compare(&mut core, &mut kept, &format!("resize {rows}x{cols}"));
        core.take_damage();
        core.feed(b"after");
        update_and_compare(&mut core, &mut kept, &format!("output after {rows}x{cols}"));
        core.take_damage();
    }
}

#[test]
fn an_updated_snapshot_follows_the_alternate_screen() {
    let mut core = numbered_screen(8, 24);
    let mut kept = core.snapshot();
    core.update_snapshot(&mut kept);
    core.take_damage();

    core.feed(b"\x1b[?1049hfull screen app\x1b[3;1Hmiddle");
    update_and_compare(&mut core, &mut kept, "enter");
    assert!(kept.alternate_screen);
    core.take_damage();

    core.feed(b"\x1b[5;1Hmore");
    update_and_compare(&mut core, &mut kept, "output on the alternate screen");
    core.take_damage();

    core.feed(b"\x1b[?1049l");
    update_and_compare(&mut core, &mut kept, "exit");
    assert!(!kept.alternate_screen);
    assert_eq!(kept.row_text(7), "line 7");
}

#[test]
fn the_first_update_converts_an_empty_kept_snapshot_in_full() {
    let mut core = numbered_screen(10, 30);
    let mut kept = made_terminal::TerminalSnapshot::default();
    let before = core.converted_rows();
    core.update_snapshot(&mut kept);
    assert_same_content(&kept, &core.snapshot(), "first update");
    assert_eq!(core.converted_rows() - before, 10);
    assert!(kept.row_ids.iter().all(|&id| id != 0));

    // A kept snapshot of another size is converted in full as well.
    let mut other = numbered_screen(5, 12).snapshot();
    let before = core.converted_rows();
    core.update_snapshot(&mut other);
    assert_same_content(&other, &core.snapshot(), "size mismatch");
    assert_eq!(core.converted_rows() - before, 10);
}

#[test]
fn an_update_does_not_consume_damage_and_a_repeat_update_is_unchanged() {
    let mut core = numbered_screen(10, 30);
    let mut kept = made_terminal::TerminalSnapshot::default();
    core.update_snapshot(&mut kept);
    core.feed(b"\x1b[3;1Hchanged");
    update_and_compare(&mut core, &mut kept, "after output");

    let pending = core.take_damage();
    assert!(
        !pending.is_empty(),
        "update_snapshot left the damage for the caller"
    );

    // Update, take damage, no output, update.
    let kept_before = kept.clone();
    let converted = core.converted_rows();
    update_and_compare(&mut core, &mut kept, "no output");
    assert_eq!(kept, kept_before);
    assert_eq!(core.converted_rows(), converted);
}

#[test]
fn a_damaged_but_unchanged_row_keeps_its_row_id() {
    let mut core = numbered_screen(10, 30);
    let mut kept = made_terminal::TerminalSnapshot::default();
    core.update_snapshot(&mut kept);
    core.take_damage();
    let ids = kept.row_ids.clone();

    // The cursor sits on row 9. Moving it to row 2 damages both rows
    // without changing a cell.
    core.feed(b"\x1b[3;1H");
    let converted = core.converted_rows();
    core.update_snapshot(&mut kept);
    assert_eq!(
        core.converted_rows(),
        converted,
        "the rows' raw hashes are unchanged, so they are not converted"
    );
    assert_eq!(kept.row_ids, ids);

    // A changed row gets a new id and leaves the others alone.
    core.take_damage();
    core.feed(b"edit");
    core.update_snapshot(&mut kept);
    assert_ne!(kept.row_ids[2], ids[2]);
    for row in (0..10).filter(|&row| row != 2) {
        assert_eq!(kept.row_ids[row], ids[row], "row {row}");
    }
}

#[test]
fn a_scrolled_row_keeps_its_row_id_and_is_not_converted_again() {
    let mut core = numbered_screen(10, 30);
    let mut kept = made_terminal::TerminalSnapshot::default();
    core.update_snapshot(&mut kept);
    core.take_damage();
    let ids = kept.row_ids.clone();

    // One new line at the bottom scrolls every row up by one.
    core.feed(b"\r\nline 10");
    let converted = core.converted_rows();
    core.update_snapshot(&mut kept);
    assert_same_content(&kept, &core.snapshot(), "scrolled");
    assert_eq!(
        core.converted_rows() - converted,
        1,
        "only the new bottom row is converted"
    );
    assert_eq!(&kept.row_ids[..9], &ids[1..], "rows keep their ids");
    assert!(!ids.contains(&kept.row_ids[9]));
    assert_eq!(kept.row_text(8), "line 9");
    assert_eq!(kept.row_text(9), "line 10");

    // Scrolling the viewport through history moves rows as well.
    core.take_damage();
    let ids = kept.row_ids.clone();
    core.scroll(1);
    let converted = core.converted_rows();
    core.update_snapshot(&mut kept);
    assert_same_content(&kept, &core.snapshot(), "scrolled back one line");
    assert_eq!(core.converted_rows() - converted, 1);
    assert_eq!(&kept.row_ids[1..], &ids[..9]);
}

#[test]
fn undamaged_rows_are_not_converted() {
    let mut core = terminal(8, 20);
    core.feed(b"top");
    let mut kept = made_terminal::TerminalSnapshot::default();
    core.update_snapshot(&mut kept);
    core.take_damage();

    // No output and no damage: nothing is converted.
    let converted = core.converted_rows();
    core.update_snapshot(&mut kept);
    assert_eq!(core.converted_rows(), converted);

    // Output on one row converts that row and the row the cursor left.
    core.feed(b"\x1b[5;1Hmid");
    core.update_snapshot(&mut kept);
    assert!(core.converted_rows() - converted <= 2);
    assert_same_content(&kept, &core.snapshot(), "partial damage");
}

#[test]
fn a_fresh_snapshot_has_zeroed_row_ids_and_hashes() {
    let core = numbered_screen(6, 10);
    let snapshot = core.snapshot();
    assert_eq!(snapshot.row_ids, vec![0; 6]);
    assert_eq!(snapshot.row_hashes, vec![0; 6]);
}

#[test]
fn an_updated_snapshot_follows_a_leading_spacer_cleared_on_the_row_above() {
    // The wide character does not fit in the last column, so a leading
    // spacer fills it and the character wraps to the next row.
    let mut core = terminal(4, 5);
    core.feed("abcd日".as_bytes());
    let mut kept = made_terminal::TerminalSnapshot::default();
    update_and_compare(&mut core, &mut kept, "wrapped wide character");
    assert!(kept.cell(0, 4).unwrap().wide_spacer);
    core.take_damage();

    // Overwriting the character removes the spacer on the row above, which
    // the terminal does not report as damage.
    core.feed(b"\x1b[2;1Hx");
    update_and_compare(&mut core, &mut kept, "spacer cleared");
    assert!(!kept.cell(0, 4).unwrap().wide_spacer);
}

/// Rewrite rows from `first` (1-based) on in place with cursor positioning,
/// as TUIs do, to the texts in `lines`.
fn redraw_in_place(core: &mut TerminalCore, first: usize, lines: &[String]) {
    let mut out = String::new();
    for (index, line) in lines.iter().enumerate() {
        out.push_str(&format!("\x1b[{};1H{line}\x1b[K", first + index));
    }
    core.feed(out.as_bytes());
}

#[test]
fn content_redrawn_in_place_one_row_higher_moves_instead_of_converting() {
    let mut core = numbered_screen(10, 30);
    let mut kept = made_terminal::TerminalSnapshot::default();
    core.update_snapshot(&mut kept);
    core.take_damage();
    let ids = kept.row_ids.clone();

    // Every row is rewritten with the text of the row below it, and the last
    // one with a new line: partial damage on all ten rows.
    let lines: Vec<String> = (1..=10).map(|n| format!("line {n}")).collect();
    redraw_in_place(&mut core, 1, &lines);
    let converted = core.converted_rows();
    core.update_snapshot(&mut kept);
    let damage = core.take_damage();
    assert!(!damage.full, "an in-place redraw is partial damage");
    assert_eq!(damage.lines.len(), 10, "every row is damaged");
    assert_same_content(&kept, &core.snapshot(), "redrawn in place");
    assert_eq!(
        core.converted_rows() - converted,
        1,
        "only the new bottom row is converted"
    );
    assert_eq!(&kept.row_ids[..9], &ids[1..], "moved rows keep their ids");
    assert!(!ids.contains(&kept.row_ids[9]));
    assert_eq!(kept.row_text(0), "line 1");
    assert_eq!(kept.row_text(9), "line 10");

    // Again.
    let ids = kept.row_ids.clone();
    let lines: Vec<String> = (2..=11).map(|n| format!("line {n}")).collect();
    redraw_in_place(&mut core, 1, &lines);
    let converted = core.converted_rows();
    core.update_snapshot(&mut kept);
    core.take_damage();
    assert_same_content(&kept, &core.snapshot(), "redrawn in place again");
    assert_eq!(core.converted_rows() - converted, 1);
    assert_eq!(&kept.row_ids[..9], &ids[1..]);
}

#[test]
fn rows_swapped_by_an_in_place_redraw_keep_their_ids() {
    let mut core = numbered_screen(6, 20);
    let mut kept = made_terminal::TerminalSnapshot::default();
    core.update_snapshot(&mut kept);
    core.take_damage();
    let ids = kept.row_ids.clone();

    // Rows 1 and 2 trade places: a source row is itself overwritten.
    redraw_in_place(&mut core, 2, &["line 2".to_string(), "line 1".to_string()]);
    let converted = core.converted_rows();
    core.update_snapshot(&mut kept);
    assert_same_content(&kept, &core.snapshot(), "swapped");
    assert_eq!(core.converted_rows(), converted, "nothing is converted");
    assert_eq!(kept.row_ids[1], ids[2]);
    assert_eq!(kept.row_ids[2], ids[1]);
    assert_eq!(kept.row_text(1), "line 2");
    assert_eq!(kept.row_text(2), "line 1");
}

#[test]
fn a_row_redrawn_blank_takes_the_id_of_a_blank_row() {
    let mut core = numbered_screen(6, 20);
    core.feed(b"\x1b[3;1H\x1b[K");
    let mut kept = made_terminal::TerminalSnapshot::default();
    core.update_snapshot(&mut kept);
    core.take_damage();
    let ids = kept.row_ids.clone();

    // Row 5 is erased too: its content equals row 3's.
    redraw_in_place(&mut core, 5, &[String::new()]);
    let converted = core.converted_rows();
    core.update_snapshot(&mut kept);
    assert_same_content(&kept, &core.snapshot(), "erased");
    assert_eq!(core.converted_rows(), converted);
    assert_eq!(kept.row_ids[4], ids[2]);
    assert_eq!(kept.row_ids[2], ids[2]);
}

/// Lines scrolled out of a region below the top go nowhere, so the view of a
/// terminal scrolled back to its oldest line must not move past history.
#[test]
fn scrolling_a_region_below_the_top_while_viewing_the_oldest_line_keeps_the_view_in_history() {
    for scroll_region in [
        &b"\x1b[3H\x1b[2M"[..],
        b"\x1b[2;10r\x1b[10H\n\n\n\x1b[r",
        b"\x1b[2;10r\x1b[3S\x1b[r",
    ] {
        let mut core = terminal(10, 20);
        for line in 0..30 {
            core.feed(format!("line {line}\r\n").as_bytes());
        }
        core.scroll(1000);
        let oldest = core.display_offset();
        assert_eq!(oldest, core.history_len());

        core.feed(scroll_region);

        assert!(core.display_offset() <= core.history_len());
        let snapshot = core.snapshot();
        let mut kept = core.snapshot();
        core.update_snapshot(&mut kept);
        assert_eq!(kept.text(), snapshot.text());
    }
}

/// An OSC 8 hyperlink is kept per cell with its id and URI, in viewport
/// coordinates, also while the view is scrolled back.
#[test]
fn osc8_hyperlinks_are_read_per_cell() {
    let mut core = terminal(4, 20);
    core.feed(b"a \x1b]8;id=x;https://example.com/a\x1b\\link\x1b]8;;\x1b\\ b");
    assert_eq!(core.hyperlink_at(0, 0), None);
    let (id, uri) = core.hyperlink_at(0, 2).expect("first link cell");
    assert_eq!(id, "x");
    assert_eq!(uri, "https://example.com/a");
    assert_eq!(
        core.hyperlink_at(0, 5).map(|link| link.1).as_deref(),
        Some("https://example.com/a")
    );
    assert_eq!(core.hyperlink_at(0, 7), None);
    assert_eq!(core.hyperlink_at(9, 0), None);

    for _ in 0..6 {
        core.feed(b"\r\n");
    }
    assert_eq!(core.hyperlink_at(0, 2), None);
    core.scroll(3);
    assert_eq!(core.display_offset(), 3);
    assert!(
        core.hyperlink_at(0, 2).is_some(),
        "scrolled back, the link is on row 0 again"
    );
}

mod codex_resume {
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    use base64::{engine::general_purpose::STANDARD, Engine};
    use made_terminal::{ResumeReport, ResumeToken, TerminalCore};
    use sha2::{Digest, Sha256};

    const SESSION_A: &str = "0199efd9-55cf-71dc-bdff-ad21e58cf974";
    const SESSION_B: &str = "0199efd9-55cf-71dc-bdff-ad21e58cf975";

    fn now() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs()
    }

    fn report(token: &ResumeToken, body: &str, terminator: &str) -> Vec<u8> {
        let mac = Sha256::new()
            .chain_update(body)
            .chain_update(b":")
            .chain_update(token.as_env_value())
            .finalize();
        format!("\x1b]7577;{body}:mac={mac:x}{terminator}").into_bytes()
    }

    fn set_body(pid: u32, time: u64, id: &str, cwd: &Path) -> String {
        let exe = std::env::temp_dir().join("codex-aarch64-apple-darwin");
        let argv = [exe.to_str().unwrap(), "resume", id]
            .map(|arg| STANDARD.encode(arg))
            .join(",");
        let cwd = STANDARD.encode(cwd.to_str().unwrap());
        format!("pid={pid}:time={time}:argv={argv}:cwd={cwd}")
    }

    #[test]
    fn reports_saved_session_switches_in_order_without_updating_shell_cwd() {
        let mut core = TerminalCore::new();
        let token = ResumeToken::generate().unwrap();
        core.set_resume_token(Some(token.clone()));
        let first = std::env::temp_dir().join("repo a");
        let second = std::env::temp_dir().join("repo b");
        let time = now();
        for chunk in report(&token, &set_body(123, time, SESSION_A, &first), "\x1b\\").chunks(2) {
            core.feed(chunk);
        }
        let mut switches = report(&token, &set_body(123, time, SESSION_B, &second), "\x07");
        switches.extend(report(
            &token,
            &set_body(123, time, SESSION_A, &first),
            "\x1b\\",
        ));
        core.feed(&switches);

        let set = |session_id: &str, cwd: PathBuf| ResumeReport::Set {
            pid: 123,
            session_id: session_id.into(),
            cwd: Some(cwd),
        };
        assert_eq!(
            core.take_resume_reports(),
            vec![
                set(SESSION_A, first.clone()),
                set(SESSION_B, second),
                set(SESSION_A, first)
            ]
        );
        assert!(core.cwd().is_none());
        assert!(core.take_resume_reports().is_empty());
    }

    #[test]
    fn only_current_pane_and_fresh_ordered_reports_can_supply_metadata() {
        let mut core = TerminalCore::new();
        let token = ResumeToken::generate().unwrap();
        let foreign = ResumeToken::generate().unwrap();
        let cwd = std::env::temp_dir();
        let time = now();
        let current = set_body(123, time, SESSION_A, &cwd);
        core.feed(&report(&token, &current, "\x07"));
        assert!(core.take_resume_reports().is_empty());
        core.set_resume_token(Some(token.clone()));
        core.feed(&report(&foreign, &current, "\x07"));
        core.feed(&report(
            &token,
            &set_body(123, time - 120, SESSION_A, &cwd),
            "\x07",
        ));
        core.feed(&report(
            &token,
            &set_body(123, time + 120, SESSION_A, &cwd),
            "\x07",
        ));
        assert!(core.take_resume_reports().is_empty());

        core.feed(&report(&token, &current, "\x07"));
        assert_eq!(core.take_resume_reports().len(), 1);
        core.feed(&report(
            &token,
            &set_body(123, time - 1, SESSION_B, &cwd),
            "\x07",
        ));
        assert!(core.take_resume_reports().is_empty());
        core.feed(&report(
            &token,
            &format!("clear=1:time={time}:pid=123"),
            "\x1b\\",
        ));
        assert_eq!(
            core.take_resume_reports(),
            vec![ResumeReport::Clear { pid: 123 }]
        );

        core.set_resume_token(Some(foreign));
        core.feed(&report(&token, &current, "\x07"));
        assert!(core.take_resume_reports().is_empty());
        assert!(!format!("{token:?}").contains(token.as_env_value()));
    }

    #[test]
    fn rejects_oversize_malformed_and_unrelated_reports() {
        let mut core = TerminalCore::new();
        let token = ResumeToken::generate().unwrap();
        core.set_resume_token(Some(token.clone()));
        let time = now();
        let valid = set_body(123, time, SESSION_A, &std::env::temp_dir());
        let long = "a".repeat(2048);
        let other = STANDARD.encode(std::env::temp_dir().join("grok").to_str().unwrap());
        let resume = STANDARD.encode("resume");
        let id = STANDARD.encode(SESSION_A);
        let invalid = [
            format!("{valid}:extension={long}"),
            format!("{valid}:pid=123"),
            format!("{valid}:clear=1"),
            format!("{valid}:need=extension"),
            format!("{valid}:unknown=bad!"),
            format!("pid=123:time={time}:argv={other},{resume},{id}"),
            set_body(123, time, "not-a-uuid", &std::env::temp_dir()),
            set_body(123, time, SESSION_A, Path::new("relative")),
        ];
        for body in invalid {
            core.feed(&report(&token, &body, "\x07"));
            assert!(core.take_resume_reports().is_empty());
        }
        core.feed(&report(&token, &valid, "\x07"));
        assert_eq!(core.take_resume_reports().len(), 1);
    }
}
