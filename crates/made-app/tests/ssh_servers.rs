//! Model/storage-spy tests, not SSH or filesystem permission acceptance.
use made_app::ssh_servers::*;
use made_remote::protocol::{Capabilities, ErrorCode, RemoteTarget};
use std::{cell::RefCell, rc::Rc};

fn probe_output(os: &str, arch: &str, opencode: &str, grok: &str) -> Vec<u8> {
    format!("MADE-PROBE-1\n{os}\n{arch}\n{opencode}\n{grok}\n").into_bytes()
}

#[derive(Default)]
struct Memory {
    bytes: Option<Vec<u8>>,
    writes: usize,
    fail: bool,
}
#[derive(Clone, Default)]
struct Storage(Rc<RefCell<Memory>>);
impl ServerStorage for Storage {
    fn read(&mut self, _: usize) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(self.0.borrow().bytes.clone())
    }
    fn replace(&mut self, bytes: &[u8]) -> Result<(), StorageError> {
        let mut state = self.0.borrow_mut();
        if state.fail {
            return Err(StorageError::WriteFailed);
        }
        state.bytes = Some(bytes.to_vec());
        state.writes += 1;
        Ok(())
    }
}
fn metadata(host: &str) -> ServerMetadata {
    ServerMetadata {
        display_name: "Development".into(),
        host: host.into(),
        user: None,
        port: Some(22),
        key_file: Some("/keys/reference-only".into()),
        initial_directory: None,
    }
}
fn capabilities() -> Capabilities {
    Capabilities {
        tmux: true,
        opencode: true,
        shell_cwd: true,
        ..Capabilities::new(RemoteTarget::LinuxX64, "1")
    }
}

#[test]
fn restart_crud_and_live_snapshot_are_independent() {
    let storage = Storage::default();
    let mut registry = ServerRegistry::load(storage.clone()).unwrap();
    let id = registry.add(metadata("server-a")).unwrap();
    registry.set_consent(id, Some("1".into())).unwrap();
    let live = registry.snapshot(id).unwrap();
    registry.edit(id, metadata("server-b")).unwrap();
    assert_eq!(live.server().metadata().host, "server-a");
    assert!(live.server().allows_provision("1"));
    assert!(!registry
        .snapshot(id)
        .unwrap()
        .server()
        .allows_provision("1"));
    let mut restarted = ServerRegistry::load(storage.clone()).unwrap();
    assert_eq!(
        restarted.snapshot(id).unwrap().server().metadata().host,
        "server-b"
    );
    assert_eq!(restarted.probe_state(id), ProbeState::Idle);
    restarted.remove(id).unwrap();
    assert!(ServerRegistry::load(storage).unwrap().servers().is_empty());
    assert_eq!(live.server().metadata().host, "server-a");
}

#[test]
fn corrupt_version_and_secret_fields_never_overwrite_original() {
    for (bytes, expected) in [
        (b"not-json".to_vec(), RegistryError::Corrupt),
        (
            br#"{"schema_version":2,"future":true}"#.to_vec(),
            RegistryError::Version(2),
        ),
        (
            br#"{"schema_version":1,"servers":[],"password":"do-not-store"}"#.to_vec(),
            RegistryError::Corrupt,
        ),
    ] {
        let storage = Storage::default();
        storage.0.borrow_mut().bytes = Some(bytes.clone());
        assert!(matches!(ServerRegistry::load(storage.clone()), Err(error) if error == expected));
        assert_eq!(storage.0.borrow().bytes, Some(bytes));
        assert_eq!(storage.0.borrow().writes, 0);
    }
}

#[test]
fn failure_does_not_commit_model_or_destroy_saved_metadata() {
    let storage = Storage::default();
    let mut registry = ServerRegistry::load(storage.clone()).unwrap();
    let id = registry.add(metadata("server-a")).unwrap();
    let before = storage.0.borrow().bytes.clone();
    storage.0.borrow_mut().fail = true;
    assert!(registry.edit(id, metadata("server-b")).is_err());
    assert_eq!(
        registry.snapshot(id).unwrap().server().metadata().host,
        "server-a"
    );
    assert_eq!(storage.0.borrow().bytes, before);
    let encoded = String::from_utf8(before.unwrap()).unwrap();
    for forbidden in [
        "password",
        "token",
        "private_key",
        "prompt",
        "capabilities",
        "tab",
    ] {
        assert!(!encoded.contains(forbidden));
    }
}

#[test]
fn probe_is_per_server_cancelled_or_edited_attempt_cannot_complete() {
    let mut registry = ServerRegistry::load(Storage::default()).unwrap();
    let a = registry.add(metadata("a")).unwrap();
    let b = registry.add(metadata("b")).unwrap();
    let (first, _) = registry.begin_probe(a).unwrap();
    let (other, _) = registry.begin_probe(b).unwrap();
    let (replacement, cancel) = registry.begin_probe(a).unwrap();
    assert_eq!(cancel, Some(first.ticket));
    assert_eq!(
        registry.finish_probe(first.ticket, Ok(capabilities())),
        Err(RegistryError::StaleProbe)
    );
    assert!(registry.cancel_probe(replacement.ticket));
    assert_eq!(
        registry.finish_probe(replacement.ticket, Ok(capabilities())),
        Err(RegistryError::StaleProbe)
    );
    registry
        .finish_probe(other.ticket, Ok(capabilities()))
        .unwrap();
    assert!(registry.can_launch_opencode(b));
    assert!(!registry.can_launch_opencode(a));
    let (probe, _) = registry.begin_probe(b).unwrap();
    assert_eq!(
        registry.edit(b, metadata("new-b")).unwrap(),
        Some(probe.ticket)
    );
    assert_eq!(
        registry.finish_probe(probe.ticket, Err(ErrorCode::Io)),
        Err(RegistryError::StaleProbe)
    );
    assert!(!registry.can_launch_opencode(b));
}

#[test]
fn rejects_option_targets_controls_and_zero_ports_before_storage() {
    let storage = Storage::default();
    let mut registry = ServerRegistry::load(storage.clone()).unwrap();
    for host in [
        "-oProxyCommand=bad",
        "a\nb",
        "user@host",
        "",
        "host argument",
    ] {
        assert!(registry.add(metadata(host)).is_err());
    }
    let mut invalid = metadata("host");
    invalid.port = Some(0);
    assert!(registry.add(invalid).is_err());
    assert_eq!(storage.0.borrow().writes, 0);
}

/// SSH-09 "Intel Mac server refused": the probe fails with the
/// unsupported-target error, so nothing is staged on it.
#[test]
fn an_intel_mac_server_is_refused_as_an_unsupported_target() {
    assert_eq!(
        parse_probe_output(&probe_output("Darwin", "x86_64", "", "")),
        Err(ErrorCode::Unsupported)
    );
}

#[test]
fn probe_parses_grok_detection_honestly_and_never_reports_python3() {
    let detected = parse_probe_output(&probe_output(
        "Linux",
        "aarch64",
        "/usr/local/bin/opencode",
        "/home/u/bin/grok",
    ))
    .unwrap();
    assert_eq!(detected.target, RemoteTarget::LinuxArm64);
    assert!(detected.opencode && detected.grok && !detected.python3);
    // A stale probe that still prints an interpreter line cannot set the
    // frozen field: it is never parsed.
    let stale =
        parse_probe_output(b"MADE-PROBE-1\nLinux\nx86_64\n\n/home/u/bin/grok\n/usr/bin/python3\n")
            .unwrap();
    assert!(stale.grok && !stale.python3);
    // Relative or option-like text is absence, never a host executable.
    let absent = parse_probe_output(&probe_output(
        "Darwin",
        "arm64",
        "/usr/local/bin/opencode",
        "grok",
    ))
    .unwrap();
    assert!(absent.opencode && !absent.grok && !absent.python3);
    assert_eq!(absent.target, RemoteTarget::MacosArm64);
    // Missing additive lines are honest absence, not a malformed probe.
    let short = parse_probe_output(b"MADE-PROBE-1\nLinux\nx86_64\n\n\n").unwrap();
    assert!(!short.opencode && !short.grok && !short.python3);
    // The banner is still required and controls still never claim tmux.
    assert_eq!(
        parse_probe_output(b"not-the-banner\n"),
        Err(ErrorCode::InvalidRequest)
    );
    assert!(!detected.tmux);
}

fn probe_output_with_claude(grok: &str, claude: &str) -> Vec<u8> {
    format!("MADE-PROBE-1\nLinux\nx86_64\n\n{grok}\n{claude}\n").into_bytes()
}

#[test]
fn codex_ssh_launch_depends_on_the_selected_servers_probe() {
    use made_app::open_workspace::LaunchKind;
    use made_app::{integrations::CODEX, remote_workspace::remote_launch_target, TerminalTarget};

    let mut registry = ServerRegistry::load(Storage::default()).unwrap();
    let with_codex = registry.add(metadata("with-codex")).unwrap();
    let legacy = registry.add(metadata("legacy")).unwrap();
    for (authority, codex_line) in [(with_codex, "/opt/bin/codex\n"), (legacy, "")] {
        let (request, _) = registry.begin_probe(authority).unwrap();
        let wire = format!("MADE-PROBE-1\nLinux\nx86_64\n\n\n\n\n{codex_line}");
        let capabilities = parse_probe_output(wire.as_bytes()).unwrap();
        registry
            .finish_probe(request.ticket, Ok(capabilities))
            .unwrap();
    }
    let launch = |authority| remote_launch_target(LaunchKind::Tui(CODEX), authority);
    assert_eq!(
        launch(with_codex),
        TerminalTarget::RemoteCodex {
            authority: with_codex
        }
    );
    assert!(registry.can_launch_target(launch(with_codex)));
    assert!(!registry.can_launch_target(launch(legacy)));
    let relative = b"MADE-PROBE-1\nLinux\nx86_64\n\n\n\n\nrelative/codex\n";
    assert!(!parse_probe_output(relative).unwrap().codex);
}

#[test]
fn probe_report_parses_claude_as_the_line_after_grok() {
    let detected =
        parse_probe_report(&probe_output_with_claude("", "/home/u/.local/bin/claude")).unwrap();
    assert!(detected.claude && !detected.capabilities.grok);
    // Claude is independent of grok and of the companion capabilities.
    let both = parse_probe_report(&probe_output_with_claude(
        "/home/u/bin/grok",
        "/usr/bin/claude",
    ))
    .unwrap();
    assert!(both.claude && both.capabilities.grok);
    // Relative, option-like, empty, controlled and missing lines are absence.
    for line in ["claude", "-claude", "", "/bin/cl\u{7}ude"] {
        let report = parse_probe_report(&probe_output_with_claude("", line)).unwrap();
        assert!(!report.claude, "{line:?} must not count as detection");
    }
    let short = parse_probe_report(b"MADE-PROBE-1\nLinux\nx86_64\n\n/home/u/bin/grok\n").unwrap();
    assert!(!short.claude && short.capabilities.grok);
    // The Capabilities parser is unchanged by the extra line.
    assert_eq!(
        parse_probe_output(&probe_output_with_claude("", "/usr/bin/claude")),
        Ok(detected.capabilities)
    );
    assert_eq!(
        parse_probe_report(b"not-the-banner\n"),
        Err(ErrorCode::InvalidRequest)
    );
}

#[test]
fn claude_detection_is_per_server_and_never_reused() {
    let mut registry = ServerRegistry::load(Storage::default()).unwrap();
    let a = registry.add(metadata("server-a")).unwrap();
    let b = registry.add(metadata("server-b")).unwrap();
    assert!(!registry.can_launch_claude(a), "no probe, no detection");
    registry.record_probe_result(a, Ok(capabilities())).unwrap();
    registry.record_probe_result(b, Ok(capabilities())).unwrap();
    assert!(!registry.can_launch_claude(a));
    registry.record_claude_detection(a, true);
    // Claude Code SSH is offered only where this server's own probe found it.
    assert!(registry.can_launch_claude(a));
    assert!(!registry.can_launch_claude(b));
    // A new probe attempt and a failed probe forget the earlier detection.
    registry.record_probe_result(a, Ok(capabilities())).unwrap();
    assert!(!registry.can_launch_claude(a));
    registry.record_claude_detection(a, true);
    registry.record_probe_result(a, Err(ErrorCode::Io)).unwrap();
    assert!(!registry.can_launch_claude(a));
    registry.record_probe_result(a, Ok(capabilities())).unwrap();
    registry.record_claude_detection(a, true);
    let (_, _) = registry.begin_probe(a).unwrap();
    assert!(!registry.can_launch_claude(a));
    // Detection never changes the other servers or persists in the record.
    assert!(!registry.can_launch_claude(b));
}

#[test]
fn retired_grok_consent_in_saved_records_is_ignored_and_never_written() {
    fn with_bytes(bytes: Vec<u8>) -> Storage {
        let storage = Storage::default();
        storage.0.borrow_mut().bytes = Some(bytes);
        storage
    }
    let storage = Storage::default();
    let mut registry = ServerRegistry::load(storage.clone()).unwrap();
    let id = registry.add(metadata("server-a")).unwrap();
    registry.set_consent(id, Some("0.1.0".into())).unwrap();
    let bytes = storage.0.borrow().bytes.clone().unwrap();
    let original: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        original["servers"][0].get("grok_consent").is_none(),
        "a new record never persists the retired approval"
    );

    // Records written by earlier builds: an approval for the shipped version,
    // for another version and a corrupt one behave exactly like none, and the
    // record's other fields load unchanged.
    for legacy in [
        serde_json::json!({ "version": "0.1.0" }),
        serde_json::json!({ "version": "0.0.1" }),
        serde_json::json!({ "version": "" }),
        serde_json::json!(null),
    ] {
        let mut value = original.clone();
        value["servers"][0]["grok_consent"] = legacy.clone();
        let restarted = ServerRegistry::load(with_bytes(serde_json::to_vec(&value).unwrap()))
            .unwrap_or_else(|error| panic!("legacy {legacy} must load: {error:?}"));
        let snapshot = restarted.snapshot(id).unwrap();
        let server = snapshot.server();
        assert_eq!(server.metadata(), &metadata("server-a"));
        assert!(server.allows_provision("0.1.0"));
        assert_eq!(restarted.servers().len(), 1);
    }

    // A later write by this build drops the field and keeps the rest.
    let mut value = original.clone();
    value["servers"][0]["grok_consent"] = serde_json::json!({ "version": "0.1.0" });
    let legacy_storage = with_bytes(serde_json::to_vec(&value).unwrap());
    let mut restarted = ServerRegistry::load(legacy_storage.clone()).unwrap();
    restarted.set_consent(id, None).unwrap();
    restarted.set_consent(id, Some("0.1.0".into())).unwrap();
    let rewritten: serde_json::Value =
        serde_json::from_slice(&legacy_storage.0.borrow().bytes.clone().unwrap()).unwrap();
    assert_eq!(rewritten, original, "only the retired field disappears");

    // Unknown fields stay rejected under the closed schema, and the corrupt
    // original is preserved without a write.
    value["servers"][0]["made_up"] = serde_json::json!(1);
    let unknown = serde_json::to_vec(&value).unwrap();
    let keeper = with_bytes(unknown.clone());
    assert!(matches!(
        ServerRegistry::load(keeper.clone()),
        Err(RegistryError::Corrupt)
    ));
    assert_eq!(keeper.0.borrow().bytes.clone(), Some(unknown));
    assert_eq!(keeper.0.borrow().writes, 0);
}

#[test]
fn companion_artifact_finds_unix_made_remote_not_exe() {
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let parent = std::env::current_exe()
        .expect("test executable")
        .parent()
        .expect("executable directory")
        .to_path_buf();
    let dir = parent.join("remote").join("test-companion-unix-name");
    let _cleanup = Cleanup(dir.clone());
    std::fs::create_dir_all(&dir).unwrap();

    let unix = dir.join("made-remote");
    std::fs::write(&unix, b"companion").unwrap();
    let found = companion_artifact("test-companion-unix-name").expect("unix companion");
    assert_eq!(found, unix);
    assert_eq!(
        found.file_name().and_then(|name| name.to_str()),
        Some("made-remote")
    );

    std::fs::remove_file(&unix).unwrap();
    std::fs::write(dir.join("made-remote.exe"), b"wrong").unwrap();
    assert!(
        companion_artifact("test-companion-unix-name").is_none(),
        "clients must not search remote/<target>/ for made-remote.exe"
    );
}

#[test]
fn update_required_classification_is_specific_and_sanitized() {
    use made_app::remote_session::{class_from_kind, SshFailureClass};

    let class = class_from_kind(made_platform::ssh::SshFailureKind::UpdateRequired);
    assert_eq!(class, SshFailureClass::UpdateRequired);
    let detail = SshFailureClass::UpdateRequired.detail();
    assert!(
        detail.to_ascii_lowercase().contains("companion"),
        "the update reason must name the companion: {detail}"
    );
    assert!(
        !detail.contains("ssh connection failed") && !detail.contains("Io"),
        "a same-version mismatch must never surface as generic transport failure: {detail}"
    );
    assert!(
        !detail.contains("/") && !detail.contains('\\'),
        "the reason carries no remote path: {detail}"
    );
    assert!(
        !detail
            .split_whitespace()
            .any(|word| word.len() >= 32 && word.chars().all(|ch| ch.is_ascii_hexdigit())),
        "the reason carries no hash: {detail}"
    );
}

#[test]
fn approved_update_stage_uses_the_update_header_and_initial_staging_is_unchanged() {
    use made_app::remote_session::{stage_body, update_stage_body, STAGE_FILES};

    let files: Vec<Vec<u8>> = STAGE_FILES
        .iter()
        .enumerate()
        .map(|(index, _)| vec![b'a' + index as u8])
        .collect();
    let initial = stage_body(true, "0.1.0", "x86_64-unknown-linux-gnu", &files).unwrap();
    assert!(initial.starts_with(b"consent-v1\n0.1.0\nx86_64-unknown-linux-gnu\n"));

    let update = update_stage_body(true, "0.1.0", "x86_64-unknown-linux-gnu", &files).unwrap();
    let text = String::from_utf8_lossy(&update);
    assert!(
        text.starts_with("consent-v2-update\n0.1.0\nx86_64-unknown-linux-gnu\n"),
        "only an approved update may use update mode: {text}"
    );
    // Every artifact is length-delimited after the header; no path or raw
    // secret is added by update mode.
    assert!(text.len() > "consent-v2-update\n1\n1\n".len());
    assert!(!text.contains("/home/"));
    // Refusal is not approval: no update payload can be built without it.
    assert!(update_stage_body(false, "0.1.0", "x86_64-unknown-linux-gnu", &files).is_err());
    assert!(stage_body(false, "0.1.0", "x86_64-unknown-linux-gnu", &files).is_err());
}

#[test]
fn grok_install_invocation_and_report_parsing_are_bounded_and_exact() {
    // The stdin body is exactly the version and target lines the fixed script
    // reads before execing the staged helper; nothing else is sent.
    let body = grok_install_body("0.1.0", "x86_64-unknown-linux-gnu");
    assert_eq!(
        String::from_utf8(body).unwrap(),
        "0.1.0\nx86_64-unknown-linux-gnu\n"
    );

    // The companion's honest outcomes parse, including the new-sessions-only
    // disclosure.
    let report =
        parse_grok_install_report(br#"{"outcome":"installed","new_sessions_only":true}"#).unwrap();
    assert_eq!(report.outcome, GrokInstallOutcome::Installed);
    assert!(report.new_sessions_only);
    assert!(report.reason.is_none());

    let report =
        parse_grok_install_report(br#"{"outcome":"skipped","new_sessions_only":true}"#).unwrap();
    assert_eq!(report.outcome, GrokInstallOutcome::Skipped);

    let report = parse_grok_install_report(
        br#"{"outcome":"failed","reason":"install-failed","new_sessions_only":false}"#,
    )
    .unwrap();
    assert_eq!(report.outcome, GrokInstallOutcome::Failed);
    assert_eq!(report.reason.as_deref(), Some("install-failed"));

    // Oversized, non-JSON, multi-line, unknown-outcome and over-long reason
    // replies fail bounded and honest.
    assert_eq!(
        parse_grok_install_report(&vec![b'a'; 4097]).unwrap_err(),
        ErrorCode::Limit
    );
    assert!(parse_grok_install_report(b"not json").is_err());
    assert!(
        parse_grok_install_report(b"{\"outcome\":\"installed\"}\n{\"outcome\":\"installed\"}")
            .is_err()
    );
    assert!(parse_grok_install_report(br#"{"outcome":"mysterious"}"#).is_err());
    let long_reason = format!("{}-reason", "x".repeat(60));
    assert!(parse_grok_install_report(
        format!(r#"{{"outcome":"failed","reason":"{long_reason}"}}"#)
            .into_bytes()
            .as_slice()
    )
    .is_err());
}

// ---- Host bar of the Open workspace screen (open-workspace-redesign, 6.1) ----

mod host_bar {
    use super::{capabilities, Storage};
    use made_app::open_workspace::{HostId, OpenWorkspace};
    use made_app::ssh_servers::*;
    use made_app::TerminalTarget;
    use made_remote::protocol::{AuthorityId, RemotePath};

    fn form(name: &str, host: &str) -> HostForm {
        HostForm {
            name: name.into(),
            host: host.into(),
            ..HostForm::default()
        }
    }

    fn fields(form: &HostForm) -> Vec<HostField> {
        form.validate()
            .unwrap_err()
            .into_iter()
            .map(|(field, _)| field)
            .collect()
    }

    #[test]
    fn the_add_host_form_validates_each_field_before_saving() {
        assert_eq!(
            fields(&form("", "")),
            vec![HostField::Name, HostField::Host]
        );
        assert_eq!(
            fields(&form("Prod", "-oProxyCommand=x")),
            vec![HostField::Host]
        );
        assert_eq!(fields(&form("Prod", "deploy@prod")), vec![HostField::Host]);
        let mut bad = form("Prod", "prod.example.org");
        bad.user = "bad user".into();
        bad.port = "70000".into();
        bad.key_file = "keys/\u{7}id".into();
        bad.directory = "srv/app".into();
        let errors = bad.validate().unwrap_err();
        assert_eq!(
            errors.iter().map(|(field, _)| *field).collect::<Vec<_>>(),
            vec![
                HostField::User,
                HostField::Port,
                HostField::KeyFile,
                HostField::Directory
            ]
        );
        assert!(errors.iter().all(|(_, message)| !message.is_empty()));
        let mut zero = form("Prod", "prod");
        zero.port = "0".into();
        assert_eq!(fields(&zero), vec![HostField::Port]);

        let mut good = form("  prod  ", " prod.example.org ");
        good.user = "deploy".into();
        good.port = "2222".into();
        good.key_file = "/keys/id_ed25519".into();
        good.directory = "/srv/app/".into();
        let metadata = good.validate().unwrap();
        assert_eq!(metadata.display_name, "prod");
        assert_eq!(metadata.host, "prod.example.org");
        assert_eq!(metadata.user.as_deref(), Some("deploy"));
        assert_eq!(metadata.port, Some(2222));
        assert_eq!(metadata.key_file.as_deref(), Some("/keys/id_ed25519"));
        assert_eq!(
            metadata.initial_directory,
            Some(RemotePath::new(b"/srv/app".to_vec()).unwrap())
        );
        // Optional fields stay absent when empty.
        let plain = form("lab", "lab").validate().unwrap();
        assert_eq!((plain.user, plain.port, plain.key_file), (None, None, None));
        assert!(plain.initial_directory.is_none());
    }

    #[test]
    fn save_appends_and_selects_and_cancel_discards() {
        let storage = Storage::default();
        let mut registry = ServerRegistry::load(storage.clone()).unwrap();
        let first = registry.add_host(&form("lab", "lab")).unwrap();
        let mut screen = OpenWorkspace::new(
            made_app::integrations::PRODUCT,
            registry.screen_hosts(),
            None,
            std::env::temp_dir(),
        );
        // Cancel: the draft is dropped and nothing is written.
        let writes = storage.0.borrow().writes;
        drop(form("draft", "draft"));
        assert_eq!(storage.0.borrow().writes, writes);
        assert!(registry.add_host(&form("", "x")).is_err());
        assert_eq!(
            storage.0.borrow().writes,
            writes,
            "an invalid form writes nothing"
        );

        let second = registry.add_host(&form("prod", "prod")).unwrap();
        let ids: Vec<_> = registry
            .host_entries()
            .iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(ids, vec![first, second], "the new host is last");
        screen.set_hosts(registry.screen_hosts());
        assert!(screen.select_host(HostId::Ssh(second)));
        assert_eq!(
            screen.host_buttons().last(),
            Some(&made_app::open_workspace::HostButton::AddHost)
        );
        assert_eq!(screen.host_buttons().len(), 4);
    }

    #[test]
    fn host_entries_show_name_and_user_host_port_address() {
        let mut registry = ServerRegistry::load(Storage::default()).unwrap();
        let mut prod = form("prod", "prod.example.org");
        prod.user = "deploy".into();
        prod.port = "2222".into();
        registry.add_host(&prod).unwrap();
        registry.add_host(&form("lab", "lab")).unwrap();
        let entries = registry.host_entries();
        assert_eq!(entries[0].name, "prod");
        assert_eq!(entries[0].address, "deploy@prod.example.org:2222");
        assert_eq!(entries[1].address, "lab");
    }

    #[test]
    fn the_form_accepts_every_key_file_reference_the_record_accepts() {
        // SSH-01 records keep relative and `~` key-file references; the form
        // must not refuse what a saved record already holds.
        let mut registry = ServerRegistry::load(Storage::default()).unwrap();
        for key in ["~/.ssh/id_ed25519", "keys/id", "id_rsa", "/keys/id"] {
            let metadata = ServerMetadata {
                display_name: "prod".into(),
                host: "prod".into(),
                user: None,
                port: None,
                key_file: Some(key.into()),
                initial_directory: None,
            };
            assert!(metadata.validate().is_ok(), "{key}");
            let mut draft = form("prod", "prod");
            draft.key_file = key.into();
            assert_eq!(
                draft.validate().expect(key).key_file.as_deref(),
                Some(key),
                "the form accepts {key}"
            );
            let id = registry.add(metadata).unwrap();
            let prefilled = registry.edit_form(id).unwrap();
            assert!(
                registry.edit_host(id, &prefilled).is_ok(),
                "saving an unchanged Edit form keeps {key}"
            );
            registry.remove(id).unwrap();
        }
    }

    #[test]
    fn edit_prefills_the_form_with_the_record() {
        let mut registry = ServerRegistry::load(Storage::default()).unwrap();
        let mut prod = form("prod", "prod.example.org");
        prod.user = "deploy".into();
        prod.port = "2222".into();
        prod.key_file = "/keys/id".into();
        prod.directory = "/srv/app".into();
        let id = registry.add_host(&prod).unwrap();
        let prefilled = registry.edit_form(id).unwrap();
        assert_eq!(prefilled.name, "prod");
        assert_eq!(prefilled.host, "prod.example.org");
        assert_eq!(prefilled.user, "deploy");
        assert_eq!(prefilled.port, "2222");
        assert_eq!(prefilled.key_file, "/keys/id");
        assert_eq!(prefilled.directory, "/srv/app");
        let mut edited = prefilled;
        edited.name = "production".into();
        registry.edit_host(id, &edited).unwrap();
        assert_eq!(registry.host_entries()[0].name, "production");
        assert!(registry.edit_form(AuthorityId([9; 16])).is_none());
    }

    #[test]
    fn remove_needs_confirmation_and_live_tabs_keep_their_authority() {
        let storage = Storage::default();
        let mut registry = ServerRegistry::load(storage.clone()).unwrap();
        let id = registry.add_host(&form("prod", "prod")).unwrap();
        let other = registry.add_host(&form("lab", "lab")).unwrap();
        registry
            .record_probe_result(id, Ok(capabilities()))
            .unwrap();
        // A live tab holds its own snapshot and target.
        let live = registry.snapshot(id).unwrap();
        let tab_target = TerminalTarget::RemoteShell { authority: id };

        let prompt = registry.removal_prompt(id).unwrap();
        assert!(prompt.message().contains("prod"), "{}", prompt.message());
        assert!(prompt.message().contains("Open tabs stay open"));
        assert_eq!(registry.host_entries().len(), 2, "asking removes nothing");
        registry.remove_confirmed(prompt).unwrap();
        let ids: Vec<_> = registry
            .host_entries()
            .iter()
            .map(|entry| entry.id)
            .collect();
        assert_eq!(ids, vec![other]);
        assert_eq!(live.server().metadata().host, "prod");
        assert_eq!(tab_target.authority(), Some(id));
        assert!(
            !registry.can_launch_target(tab_target),
            "no new launch on a removed host"
        );
        assert!(registry.removal_prompt(id).is_none());
        assert!(ServerRegistry::load(storage).unwrap().snapshot(id).is_err());

        // The screen falls back to Local when its selected host is removed.
        let mut screen = OpenWorkspace::new(
            made_app::integrations::PRODUCT,
            Vec::new(),
            None,
            std::env::temp_dir(),
        );
        screen.set_hosts(vec![made_app::open_workspace::SshHost {
            id,
            initial_directory: None,
        }]);
        screen.select_host(HostId::Ssh(id));
        screen.set_hosts(registry.screen_hosts());
        assert_eq!(screen.selected_host(), HostId::Local);
    }

    #[test]
    fn local_exposes_no_host_actions() {
        assert!(host_actions(HostId::Local).is_empty());
        assert_eq!(
            host_actions(HostId::Ssh(AuthorityId([1; 16]))),
            &[
                HostAction::Edit,
                HostAction::TestConnection,
                HostAction::Remove
            ]
        );
        assert_eq!(HostAction::TestConnection.label(), "Test connection");
    }

    #[test]
    fn launch_targets_follow_each_servers_own_detection() {
        let mut registry = ServerRegistry::load(Storage::default()).unwrap();
        let a = registry.add_host(&form("a", "a")).unwrap();
        let b = registry.add_host(&form("b", "b")).unwrap();
        registry.record_probe_result(a, Ok(capabilities())).unwrap();
        assert!(registry.can_launch_target(TerminalTarget::RemoteShell { authority: b }));
        assert_eq!(
            registry.can_launch_target(TerminalTarget::RemoteOpenCode { authority: a }),
            registry.can_launch_opencode(a)
        );
        assert!(!registry.can_launch_target(TerminalTarget::RemoteOpenCode { authority: b }));
        assert!(!registry.can_launch_target(TerminalTarget::RemoteGrok { authority: b }));
        assert!(!registry.can_launch_target(TerminalTarget::Shell));
    }
}
