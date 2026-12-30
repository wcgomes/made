use std::fs;

use made_platform::{tui_data_roots, Environment};

#[test]
fn tui_roots_lists_existing_overridden_folders_canonically() {
    let home = tempfile::tempdir().unwrap();
    let custom_codex = tempfile::tempdir().unwrap();
    let custom_claude = tempfile::tempdir().unwrap();
    for path in [
        home.path().join(".gemini"),
        home.path().join(".grok"),
        home.path().join(".local/share/opencode"),
        home.path().join(".config/opencode"),
    ] {
        fs::create_dir_all(path).unwrap();
    }
    // Missing roots are omitted.
    assert!(!home.path().join(".claude").exists());
    assert!(!home.path().join(".codex").exists());
    let environment = Environment::from_pairs([
        ("CODEX_HOME", custom_codex.path().as_os_str()),
        ("CLAUDE_CONFIG_DIR", custom_claude.path().as_os_str()),
    ]);
    let roots = tui_data_roots(home.path(), &environment);
    let canonical = |path: &std::path::Path| fs::canonicalize(path).unwrap();
    assert!(roots.contains(&canonical(&home.path().join(".gemini"))));
    assert!(roots.contains(&canonical(&home.path().join(".grok"))));
    assert!(roots.contains(&canonical(&home.path().join(".local/share/opencode"))));
    assert!(roots.contains(&canonical(&home.path().join(".config/opencode"))));
    assert!(roots.contains(&canonical(custom_codex.path())));
    assert!(roots.contains(&canonical(custom_claude.path())));
    assert!(!roots.iter().any(|root| root.ends_with(".claude")));
    // A relative override is ignored.
    let relative = Environment::from_pairs([("GROK_HOME", "relative/grok")]);
    let roots = tui_data_roots(home.path(), &relative);
    assert!(roots.contains(&canonical(&home.path().join(".grok"))));
}
