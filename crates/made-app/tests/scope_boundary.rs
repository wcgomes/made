//! V1 scope-boundary tests: the agents of the product only, no chat UI but the chat mode of
//! their tabs, no worktree management beyond deleting a linked worktree, and no separate
//! server requirement.

use std::path::{Path, PathBuf};

use made_app::integration_status::V1_SCOPE;
use made_app::integrations::{ANTIGRAVITY, CLAUDE_CODE, GROK, OPENCODE, PRODUCT};
use made_app::worktree::{
    is_branch_write_args, is_discard_write_args, is_read_only_git_args, GitCommand,
    BRANCH_WRITE_ARGUMENTS, DISCARD_WRITE_ARGUMENTS, EMPTY_TREE_SHA1, EMPTY_TREE_SHA256,
    READ_ONLY_GIT_ARGUMENTS, WORKTREE_ADD_ARGUMENTS, WORKTREE_MANAGEMENT_AVAILABLE,
    WORKTREE_REMOVE_ARGUMENTS,
};
use made_remote::git_sync::SYNC_ARGUMENTS;

const WORKTREE_SOURCE: &str = include_str!("../src/worktree.rs");
const CORE_SOURCES: &[&str] = &[
    include_str!("../src/workspace.rs"),
    include_str!("../src/workspace_picker.rs"),
    include_str!("../src/session_follow.rs"),
    include_str!("../src/session_map.rs"),
    include_str!("../src/session_focus.rs"),
    include_str!("../src/worktree.rs"),
    include_str!("../src/integration_status.rs"),
    include_str!("../src/diagnostics.rs"),
    include_str!("../src/metrics.rs"),
    include_str!("../src/runtime_guard.rs"),
];

/// Agents and surfaces that must stay out of the core and the integration
/// status code. Claude Code is an offered row, so it is not listed.
const FORBIDDEN_SURFACES: &[&str] = &["gemini", "copilot", "aider", "acp", "chat ui"];

#[test]
fn only_product_integrations_are_offered() {
    let rows: Vec<_> = V1_SCOPE
        .agent_integrations
        .iter()
        .map(|row| (row.descriptor().scope_id, row.descriptor().scope_name))
        .collect();
    let product: Vec<_> = PRODUCT
        .iter()
        .map(|row| (row.descriptor().scope_id, row.descriptor().scope_name))
        .collect();
    assert_eq!(rows, product);
    assert_eq!(V1_SCOPE.agent_integrations, PRODUCT);
    assert_eq!(
        rows,
        [
            ("antigravity-cli", "Antigravity"),
            ("claude-code", "Claude Code"),
            ("codex", "Codex"),
            ("grok-build", "Grok Build"),
            ("opencode-v2", "OpenCode v2"),
        ]
    );
    assert_eq!(V1_SCOPE.agent_integrations[0], ANTIGRAVITY);
    assert_eq!(V1_SCOPE.agent_integrations[1], CLAUDE_CODE);
    assert_eq!(
        V1_SCOPE.agent_integrations[2],
        made_app::integrations::CODEX
    );
    assert_eq!(V1_SCOPE.agent_integrations[3], GROK);
    assert_eq!(V1_SCOPE.agent_integrations[4], OPENCODE);
}

/// Every `.rs` file under `dir`, read recursively, as (path, text).
fn read_sources(dir: &Path, out: &mut Vec<(PathBuf, String)>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("{} is unreadable: {error}", dir.display()))
        .map(|entry| entry.expect("directory entry").path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            read_sources(&path, out);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            let text = std::fs::read_to_string(&path)
                .unwrap_or_else(|error| panic!("{} is unreadable: {error}", path.display()));
            out.push((path, text));
        }
    }
}

/// The sources of the integration modules, with a guard that the walk found
/// them: a scan over moved code must not pass because it read nothing.
fn integration_sources() -> Vec<(PathBuf, String)> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/integrations");
    let mut sources = Vec::new();
    read_sources(&root, &mut sources);
    let modules = sources
        .iter()
        .filter(|(path, _)| {
            path.file_name().is_some_and(|name| name == "mod.rs")
                && path.parent().is_some_and(|parent| parent != root)
        })
        .count();
    assert!(
        modules >= 3,
        "expected at least three integration modules, read {modules}"
    );
    sources
}

#[test]
fn the_chat_mode_of_an_agent_tab_is_the_only_chat_ui_and_no_other_agent_is_integrated() {
    const { assert!(V1_SCOPE.chat_ui) };
    // Only an agent of the product has a chat, and the interface of that
    // agent opens in the same tab.
    assert_eq!(PRODUCT.len(), V1_SCOPE.agent_integrations.len());
    for entry in PRODUCT.iter().filter(|entry| entry.chat().is_some()) {
        let program = entry.session_program().expect("an agent with sessions");
        assert!(V1_SCOPE
            .agent_integrations
            .iter()
            .any(|offered| offered.descriptor().key == entry.descriptor().key));
        assert!(made_remote::sessions::resume_arguments(program, "conversation").is_some());
    }
    for source in CORE_SOURCES {
        let lower = source.to_ascii_lowercase();
        for forbidden in FORBIDDEN_SURFACES {
            assert!(
                !lower.contains(forbidden),
                "core source mentions forbidden agent/chat surface {forbidden:?}"
            );
        }
    }
    let sources = integration_sources();
    for (path, source) in &sources {
        // Antigravity installs its plugin under the vendor's `.gemini`
        // config directory inside `installed_plugin_dir`; strip only that
        // exact literal line so any other mention still fails.
        let filtered = if path.ends_with("integrations/antigravity/plugin.rs") {
            source.replace("path.push(\".gemini\");", "")
        } else {
            source.clone()
        };
        let lower = filtered.to_ascii_lowercase();
        for forbidden in FORBIDDEN_SURFACES {
            assert!(
                !lower.contains(forbidden),
                "{} mentions forbidden agent/chat surface {forbidden:?}",
                path.display()
            );
        }
    }
    let integration = sources
        .iter()
        .map(|(_, source)| source.to_ascii_lowercase())
        .collect::<String>();
    for offered in ["grok build", "claude code"] {
        assert!(
            integration.contains(offered),
            "{offered} is an offered integration, not a forbidden mention"
        );
    }
}

#[test]
fn the_only_worktree_writes_are_the_unforced_removal_and_addition() {
    const { assert!(!V1_SCOPE.worktree_management) };
    const { assert!(!WORKTREE_MANAGEMENT_AVAILABLE) };
    assert_eq!(WORKTREE_REMOVE_ARGUMENTS, ["worktree", "remove"]);
    assert_eq!(
        WORKTREE_ADD_ARGUMENTS,
        [
            "worktree",
            "add",
            "--quiet",
            "--no-track",
            "--no-guess-remote",
            "-b"
        ]
    );
    for write in [WORKTREE_REMOVE_ARGUMENTS, WORKTREE_ADD_ARGUMENTS] {
        assert!(!is_read_only_git_args(write));
        assert!(!is_branch_write_args(write));
        assert!(!is_discard_write_args(write));
        assert!(!write
            .iter()
            .any(|arg| arg.starts_with("--force") || *arg == "-f"));
    }

    for command in GitCommand::ALL {
        assert!(
            is_read_only_git_args(command.args()),
            "{} is not read-only",
            command.label()
        );
    }
    for command in READ_ONLY_GIT_ARGUMENTS {
        let joined = command.join(" ");
        assert!(!joined.contains(" add "));
        assert!(!joined.contains(" remove "));
        assert!(!joined.contains(" merge "));
        assert!(!joined.contains(" prune "));
    }

    let lower = WORKTREE_SOURCE.to_ascii_lowercase();
    for forbidden in [
        "worktree add",
        "--force",
        "worktree remove",
        "worktree merge",
        "worktree prune",
        "create_worktree",
        "remove_worktree",
        "merge_worktree",
        "prune_worktree",
    ] {
        assert!(
            !lower.contains(forbidden),
            "worktree module exposes mutating surface {forbidden:?}"
        );
    }
}

#[test]
fn no_core_module_exposes_a_worktree_lifecycle_function() {
    for source in CORE_SOURCES {
        for line in source.lines() {
            let line = line.trim();
            if !line.starts_with("pub fn ") && !line.starts_with("pub async fn ") {
                continue;
            }
            let index = if line.starts_with("pub async fn ") {
                3
            } else {
                2
            };
            let name = line
                .split_whitespace()
                .nth(index)
                .unwrap_or_default()
                .trim_end_matches('(');
            for forbidden in [
                "create_worktree",
                "remove_worktree",
                "merge_worktree",
                "prune_worktree",
            ] {
                assert!(
                    !name.contains(forbidden),
                    "core module exposes mutating function {name}"
                );
            }
        }
    }
}

#[test]
fn no_separate_opencode_server_is_required() {
    const { assert!(!V1_SCOPE.separate_opencode_server) };
    for source in CORE_SOURCES {
        let lower = source.to_ascii_lowercase();
        assert!(!lower.contains("serve --stdio"));
        assert!(!lower.contains("command::new(\"opencode\")"));
        assert!(!lower.contains("command::new(\"opencode.exe\")"));
        assert!(!lower.contains("\"serve\","));
    }
}

#[test]
fn the_core_is_headless_and_ui_agnostic() {
    for source in CORE_SOURCES {
        for forbidden in ["egui::", "eframe::", "wgpu::", "winit::"] {
            assert!(
                !source.contains(forbidden),
                "a core module imports the UI/windowing dependency {forbidden}"
            );
        }
    }
}

#[test]
fn the_app_core_has_no_acp_or_multi_agent_protocol_types() {
    for source in CORE_SOURCES {
        let lower = source.to_ascii_lowercase();
        assert!(!lower.contains("acp::"));
        assert!(!lower.contains("agentprotocol"));
        assert!(!lower.contains("agent_protocol"));
    }
}

const GIT_SOURCES: &[(&str, &str)] = &[
    ("git.rs", include_str!("../../made-remote/src/git.rs")),
    (
        "git_diff.rs",
        include_str!("../../made-remote/src/git_diff.rs"),
    ),
    (
        "git_branch.rs",
        include_str!("../../made-remote/src/git_branch.rs"),
    ),
    (
        "git_recoverable.rs",
        include_str!("../../made-remote/src/git_recoverable.rs"),
    ),
    (
        "git_discard.rs",
        include_str!("../../made-remote/src/git_discard.rs"),
    ),
    (
        "git_history.rs",
        include_str!("../../made-remote/src/git_history.rs"),
    ),
    (
        "git_sync.rs",
        include_str!("../../made-remote/src/git_sync.rs"),
    ),
    (
        "sync_server.rs",
        include_str!("../../made-remote/src/sync_server.rs"),
    ),
];

/// The verbs a sync operation runs, by the one source that spells them. Git
/// writes only as `fetch`, `merge` (fast-forward only) and `push` (publish is a
/// push with `--set-upstream`); every other source names none of them.
const SYNC_VERBS: &[(&str, &[&str])] = &[("git_sync.rs", &["fetch", "merge", "push"])];

/// The constants that may spell `"restore"`, by source: the discard write
/// templates and the `restore -h` probe, which prints usage and changes
/// nothing. No other line of the git layer names that verb.
const RESTORE_CONSTANTS: &[(&str, &[&str])] = &[
    ("git.rs", &["RESTORE_USAGE_ARGS"]),
    (
        "git_discard.rs",
        &[
            "RESTORE_ARGS",
            "RESTORE_FILE_ARGS",
            "UNSTAGE_ARGS",
            "UNSTAGE_FILE_ARGS",
            "UNSTAGE_SHA1_ARGS",
            "UNSTAGE_SHA1_FILE_ARGS",
            "UNSTAGE_SHA256_ARGS",
            "UNSTAGE_SHA256_FILE_ARGS",
        ],
    ),
];

/// The names of the `const` items whose text spells `"restore"` in `source`,
/// one per occurrence, in source order.
fn constants_naming_restore(source: &str) -> Vec<String> {
    source
        .match_indices("\"restore\"")
        .map(|(at, _)| {
            let start = source[..at]
                .rfind("const ")
                .unwrap_or_else(|| panic!("\"restore\" outside a const at byte {at}"));
            let name: String = source[start + "const ".len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            // The occurrence must be inside that const's array, not after it.
            let end = source[start..]
                .find("];")
                .map_or(source.len(), |end| start + end);
            assert!(at < end, "\"restore\" outside a const at byte {at}");
            name
        })
        .collect()
}

/// Source-control writes stay limited to the three branch operations:
/// switch, create (with an optional upstream) and delete, whose forced form is
/// the one the user confirms after git refused the safe one.
#[test]
fn the_only_branch_writes_are_switch_create_and_delete() {
    assert_eq!(BRANCH_WRITE_ARGUMENTS.len(), 5);
    let verbs: Vec<_> = BRANCH_WRITE_ARGUMENTS.iter().map(|args| args[0]).collect();
    assert_eq!(verbs, ["switch", "switch", "switch", "branch", "branch"]);
    for args in BRANCH_WRITE_ARGUMENTS {
        assert!(is_branch_write_args(args));
        // Never a forced switch, never a rename.
        for forbidden in [
            "--force",
            "-f",
            "-C",
            "-m",
            "-M",
            "--move",
            "--discard-changes",
            "--merge",
            "--orphan",
            "--detach",
            "--delete",
            "--set-upstream-to",
        ] {
            assert!(!args.contains(&forbidden), "{args:?}");
        }
        assert!(
            !READ_ONLY_GIT_ARGUMENTS.contains(args),
            "a write is in the read allowlist"
        );
    }
    assert!(BRANCH_WRITE_ARGUMENTS.contains(&["branch", "-d", "--end-of-options"].as_slice()));
    assert!(BRANCH_WRITE_ARGUMENTS.contains(&["branch", "-D", "--end-of-options"].as_slice()));
    for banned in [
        &["add", "."][..],
        &["restore", "--staged", "x"],
        &["reset", "--hard"],
        &["checkout", "--", "x"],
        &["commit", "-m", "x"],
        &["commit", "--amend"],
        &["stash"],
        &["merge", "x"],
        &["rebase", "x"],
        &["cherry-pick", "x"],
        &["tag", "x"],
        &["fetch"],
        &["pull"],
        &["push"],
        &["branch", "-D", "x"],
        &["branch", "-m", "a", "b"],
        &["switch", "--force", "x"],
        &["worktree", "add", "/tmp/x"],
    ] {
        assert!(!is_branch_write_args(banned), "{banned:?}");
        assert!(!is_read_only_git_args(banned), "{banned:?}");
    }
}

/// The read allowlist stays read-only after the diff and branch reads join it.
#[test]
fn the_read_allowlist_stays_read_only() {
    assert_eq!(GitCommand::ALL.len(), READ_ONLY_GIT_ARGUMENTS.len());
    for command in GitCommand::ALL {
        let args = command.args();
        assert!(is_read_only_git_args(args), "{}", command.label());
        assert!(
            [
                "rev-parse",
                "worktree",
                "log",
                "status",
                "config",
                "diff",
                "for-each-ref",
                "symbolic-ref",
                "remote",
                "ls-files",
                "restore",
                "cat-file",
                "show-ref",
                "diff-tree"
            ]
            .contains(&args[0]),
            "{}",
            command.label()
        );
        // The only `restore` of the read set prints usage and changes nothing.
        if args[0] == "restore" {
            assert_eq!(args, ["restore", "-h"]);
        }
        // `config` reads: never a `--add`, `--unset`, `--replace-all` ...
        if args[0] == "config" {
            assert!(args.contains(&"--get-regexp"));
        }
        for forbidden in [
            "--ext-diff",
            "--textconv",
            "--output",
            "-d",
            "-D",
            "--delete",
            "--create",
            "--force",
            "--fetch",
        ] {
            assert!(
                !args.contains(&forbidden),
                "{} has {forbidden}",
                command.label()
            );
        }
    }
    // The diff reads pin the no-conversion switches.
    for command in [
        GitCommand::DiffStaged,
        GitCommand::DiffWorkingTree,
        GitCommand::DiffUntracked,
    ] {
        assert!(command.args().contains(&"--no-ext-diff"));
        assert!(command.args().contains(&"--no-textconv"));
    }
}

/// No source of the git layer spells a git verb outside the allowlists.
#[test]
fn the_git_sources_name_no_other_git_verb() {
    for (name, source) in GIT_SOURCES {
        let sync = SYNC_VERBS
            .iter()
            .find(|(file, _)| file == name)
            .map_or(&[][..], |(_, verbs)| *verbs);
        for verb in [
            "add",
            "commit",
            "reset",
            "stash",
            "merge",
            "rebase",
            "cherry-pick",
            "tag",
            "fetch",
            "pull",
            "push",
            "checkout",
            "clean",
            "rm",
            "mv",
            "revert",
            "apply",
            "gc",
            "prune",
            "init",
            "clone",
            "update-ref",
        ] {
            if sync.contains(&verb) {
                continue;
            }
            assert!(
                !source.contains(&format!("\"{verb}\"")),
                "{name} names the git verb {verb:?}"
            );
        }
        for flag in [
            "\"-D\"",
            "\"--force\"",
            "\"-f\"",
            "\"--hard\"",
            "\"--discard-changes\"",
        ] {
            // The forced deletion of a branch, once, in its vector.
            let allowed = usize::from(*name == "git_branch.rs" && flag == "\"-D\"");
            assert_eq!(
                source.matches(flag).count(),
                allowed,
                "{name} passes {flag}"
            );
        }
    }
}

/// Every git write is one of the branch, discard or sync vectors, and nothing
/// else: the sync writes are exactly fetch, fast-forward-only merge, push and
/// publish, never forced, pruned, tagged, rebased or auto-stashed.
/// Scenario `No other git write is offered`.
#[test]
fn the_git_writes_are_branch_discard_and_sync_vectors_only() {
    const WRITE_VERBS: [&str; 6] = ["switch", "branch", "restore", "fetch", "merge", "push"];
    let sync_writes: Vec<&[&str]> = SYNC_ARGUMENTS
        .iter()
        .copied()
        .filter(|args| !matches!(args[0], "config" | "symbolic-ref"))
        .collect();
    assert_eq!(sync_writes.len(), 4, "{sync_writes:?}");
    assert!(sync_writes.contains(
        &[
            "merge",
            "--ff-only",
            "--no-autostash",
            "--no-verify-signatures",
            "--no-edit",
            "--end-of-options",
            "@{upstream}",
        ]
        .as_slice()
    ));
    let writes: Vec<&[&str]> = BRANCH_WRITE_ARGUMENTS
        .iter()
        .chain(DISCARD_WRITE_ARGUMENTS)
        .copied()
        .chain(sync_writes.iter().copied())
        .collect();
    for args in writes {
        assert!(WRITE_VERBS.contains(&args[0]), "{args:?}");
        assert!(!is_read_only_git_args(args), "{args:?} is in the read set");
    }
    // A sync write is never forced, pruned, tagged, rebased, stashed or a
    // rename; the safe branch delete keeps its `-d`, which a sync never uses.
    for args in &sync_writes {
        for forbidden in [
            "--force",
            "-f",
            "--force-with-lease",
            "--prune",
            "--prune-tags",
            "--tags",
            "--all",
            "--mirror",
            "--delete",
            "-d",
            "-u",
            "--rebase",
            "--autostash",
            "--no-ff",
            "--squash",
            "--recurse-submodules=on-demand",
            "--recurse-submodules=yes",
            "--follow-tags",
        ] {
            assert!(!args.contains(&forbidden), "{args:?} has {forbidden}");
        }
    }
}

/// The sync verbs are spelled only by the fixed sync vectors of `git_sync.rs`:
/// one `fetch`, one `merge` and two `push` (plain and publish). No pull verb
/// exists; a pull is a fetch and a merge.
#[test]
fn the_sync_verbs_are_spelled_only_by_the_sync_vectors() {
    let (name, source) = GIT_SOURCES
        .iter()
        .find(|(name, _)| *name == "git_sync.rs")
        .expect("the sync source");
    for (verb, count) in [("fetch", 1), ("merge", 1), ("push", 2), ("pull", 0)] {
        assert_eq!(
            source.matches(&format!("\"{verb}\"")).count(),
            count,
            "{name} spells {verb:?}"
        );
    }
    // Each of them starts one of the `*_ARGS` vectors, never a free argument.
    for (at, _) in source
        .match_indices("\"push\"")
        .chain(source.match_indices("\"fetch\""))
        .chain(source.match_indices("\"merge\""))
    {
        let start = source[..at]
            .rfind("const ")
            .unwrap_or_else(|| panic!("{name}: a verb outside a const at byte {at}"));
        let constant: String = source[start + "const ".len()..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        assert!(constant.ends_with("_ARGS"), "{name}: {constant}");
    }
}

/// `restore` is spelled only by the discard write templates and the usage
/// probe; `reset`, `checkout`, `clean`, `rm` and `stash` stay banned in every
/// source, and no source names a restore of a branch, a commit or a source
/// other than `HEAD` and the two empty trees.
#[test]
fn the_restore_verb_is_spelled_only_by_the_discard_templates_and_the_probe() {
    for (name, source) in GIT_SOURCES {
        let allowed = RESTORE_CONSTANTS
            .iter()
            .find(|(file, _)| file == name)
            .map_or(&[][..], |(_, constants)| *constants);
        let found = constants_naming_restore(source);
        for constant in &found {
            assert!(
                allowed.contains(&constant.as_str()),
                "{name} spells \"restore\" in {constant}"
            );
        }
        // Every allowed constant exists: the guard cannot pass over nothing.
        assert_eq!(found.len(), allowed.len(), "{name}: {found:?}");
        for constant in allowed {
            assert!(
                found.iter().any(|name| name == constant),
                "{name}: {constant}"
            );
        }
        for verb in ["reset", "checkout", "clean", "rm", "stash"] {
            assert!(
                !source.contains(&format!("\"{verb}\"")),
                "{name} names the git verb {verb:?}"
            );
        }
    }
}

/// The discard writes are exactly eight `restore` vectors, beside the
/// unchanged branch writes; the object-format read and the usage probe are
/// read-only templates that write nothing.
#[test]
fn the_discard_writes_are_exactly_eight_restore_vectors_and_the_probes_write_nothing() {
    assert_eq!(BRANCH_WRITE_ARGUMENTS.len(), 5);
    assert_eq!(DISCARD_WRITE_ARGUMENTS.len(), 8);
    let separator = ["--pathspec-from-file=-", "--pathspec-file-nul"];
    let mut worktree = 0;
    let mut staged = 0;
    let mut sources = Vec::new();
    for args in DISCARD_WRITE_ARGUMENTS {
        assert!(is_discard_write_args(args));
        assert!(!is_branch_write_args(args), "{args:?}");
        assert!(!is_read_only_git_args(args), "{args:?}");
        assert!(!READ_ONLY_GIT_ARGUMENTS.contains(args), "{args:?}");
        assert!(!BRANCH_WRITE_ARGUMENTS.contains(args), "{args:?}");
        assert_eq!(args[0], "restore");
        assert_eq!(*args.last().unwrap(), "--");
        match args[1] {
            "--worktree" => worktree += 1,
            "--staged" => staged += 1,
            other => panic!("{args:?} acts on {other}"),
        }
        // A restore never names a source of its own except the two empty
        // trees of an unborn unstage, and only for the staged side.
        for argument in &args[2..args.len() - 1] {
            if let Some(source) = argument.strip_prefix("--source=") {
                assert_eq!(args[1], "--staged", "{args:?}");
                sources.push(source.to_owned());
            } else {
                assert!(separator.contains(argument), "{args:?} has {argument}");
            }
        }
        assert_eq!(
            args.contains(&separator[0]),
            args.contains(&separator[1]),
            "{args:?}"
        );
        for forbidden in [
            "--force",
            "-f",
            "--ours",
            "--theirs",
            "--merge",
            "--recurse-submodules",
            "--ignore-unmerged",
            "--overlay",
            "--patch",
            "-p",
            "--worktree-and-staged",
        ] {
            assert!(!args.contains(&forbidden), "{args:?}");
        }
    }
    assert_eq!((worktree, staged), (2, 6));
    sources.sort();
    let mut expected = vec![
        EMPTY_TREE_SHA1.to_owned(),
        EMPTY_TREE_SHA1.to_owned(),
        EMPTY_TREE_SHA256.to_owned(),
        EMPTY_TREE_SHA256.to_owned(),
    ];
    expected.sort();
    assert_eq!(sources, expected);
    for banned in [
        &["restore", "--staged", "--worktree", "--"][..],
        &["restore", "--source=HEAD~1", "--worktree", "--"],
        &["restore", "--staged", "x"],
        &["reset", "--", "x"],
        &["checkout", "--", "x"],
        &["clean", "-fd"],
        &["rm", "--cached", "x"],
        &["stash"],
    ] {
        assert!(!is_discard_write_args(banned), "{banned:?}");
    }

    // The two reads are in the read set, take no operands and write nothing.
    for (command, expected) in [
        (
            GitCommand::ObjectFormat,
            &["rev-parse", "--show-object-format"][..],
        ),
        (GitCommand::RestoreUsage, &["restore", "-h"][..]),
    ] {
        assert!(GitCommand::ALL.contains(&command));
        assert_eq!(command.args(), expected);
        assert!(is_read_only_git_args(command.args()));
        assert!(!is_discard_write_args(command.args()));
        assert!(!command.takes_operands());
    }
}

/// The only `cat-file` vectors are the presence check, whose names arrive on
/// standard input, and the raw content of one object whose validated id is its
/// only operand. Both only read and neither is reachable from a server request.
#[test]
fn the_object_reads_are_the_two_fixed_cat_file_vectors_and_stay_local() {
    let mut vectors = Vec::new();
    for command in GitCommand::ALL {
        if command.args()[0] == "cat-file" {
            assert!(is_read_only_git_args(command.args()));
            assert!(!is_branch_write_args(command.args()));
            assert!(!is_discard_write_args(command.args()));
            assert!(!command.takes_operands(), "no file operands");
            vectors.push(command.args());
        }
    }
    assert_eq!(
        vectors,
        [
            &["cat-file", "--batch-check"][..],
            &["cat-file", "blob"][..]
        ]
    );
    for (name, source) in GIT_SOURCES {
        // Conversions and listings of every object are in no source.
        for banned in [
            "--textconv",
            "--filters",
            "--batch",
            "--batch-all-objects",
            "--batch-command",
            "--follow-symlinks",
        ] {
            assert!(
                !source.contains(&format!("\"{banned}\"")),
                "{name} names {banned}"
            );
        }
        let spelled = source.matches("\"cat-file\"").count();
        assert_eq!(spelled, if *name == "git.rs" { 2 } else { 0 }, "{name}");
    }
    // The content read is given one operand, checked to be an object id.
    let discard = GIT_SOURCES
        .iter()
        .find(|(name, _)| *name == "git_discard.rs")
        .unwrap()
        .1;
    assert_eq!(discard.matches("GitCommand::ObjectContent").count(), 1);
    assert_eq!(discard.matches("GitCommand::ObjectCheck").count(), 1);
    for (name, source) in GIT_SOURCES {
        if *name != "git_discard.rs" && *name != "git.rs" {
            assert!(!source.contains("GitCommand::Object"), "{name}");
        }
    }
    // Every request a server can make, exhaustively, maps to another read.
    use made_remote::protocol::GitRead;
    for read in [
        GitRead::ShowToplevel,
        GitRead::Branch,
        GitRead::GitDir,
        GitRead::CommonDir,
        GitRead::WorktreeList,
        GitRead::CommitId,
        GitRead::CommitSubject,
        GitRead::Status,
    ] {
        match read {
            GitRead::ShowToplevel
            | GitRead::Branch
            | GitRead::GitDir
            | GitRead::CommonDir
            | GitRead::WorktreeList
            | GitRead::CommitId
            | GitRead::CommitSubject
            | GitRead::Status => {}
        }
        assert_ne!(GitCommand::from(read).args()[0], "cat-file");
    }
}

/// One place starts git, and it gives every process, reads and writes, the
/// unpredictable transport name and no redirection variable; lists reach git
/// as a complete file, never through a pipe.
#[test]
fn every_git_process_disallows_every_transport_by_an_unpredictable_name() {
    let mut starts = 0;
    for (name, source) in GIT_SOURCES {
        starts += source.matches("Command::new(").count();
        assert!(!source.contains(".stdin.take()"), "{name} feeds a pipe");
        assert!(
            !source.contains("Stdio::piped()\n            } else"),
            "{name}"
        );
    }
    assert_eq!(starts, 1, "git is started in one place");
    let git = GIT_SOURCES[0].1;
    assert_eq!(
        git.matches(".env(\"GIT_ALLOW_PROTOCOL\", protocol)")
            .count(),
        1
    );
    assert_eq!(git.matches("GIT_ALLOW_PROTOCOL\"").count(), 1);
    let value = git
        .split_once("fn allowed_protocol()")
        .unwrap()
        .1
        .split_once("\n}\n")
        .unwrap()
        .0;
    assert!(value.contains("[0_u8; 16]") && value.contains("getrandom::fill("));
    assert!(value.contains("{byte:02x}"), "letters and digits only");
    assert!(git.contains("\"GIT_REDIRECT_\""));
}

/// The sources above are the whole git layer: the only module they take from
/// another place is the unit tests of the runner, which no release contains.
#[test]
fn the_git_sources_take_in_only_the_tests_of_the_runner() {
    for (name, source) in GIT_SOURCES {
        let expected = usize::from(*name == "git.rs");
        assert_eq!(source.matches("#[path").count(), expected, "{name}");
    }
    let (_, git) = GIT_SOURCES[0];
    assert!(
        git.contains("\n#[cfg(test)]\n#[path = "),
        "the module from another place is not only for tests"
    );
}

/// Write forms of the verbs the read set uses, and verbs that touch the index,
/// refs, notes, submodules or large-file state, stay out of every source and
/// out of the allowlists; `spawn` takes a typed template, not argument text.
#[test]
fn no_write_form_of_a_read_verb_or_index_verb_exists() {
    for command in GitCommand::ALL {
        let args = command.args();
        match args[0] {
            // `symbolic-ref <name> <target>` writes; only the fixed read form.
            "symbolic-ref" => assert_eq!(args, ["symbolic-ref", "--short", "-q", "HEAD"]),
            // `remote add|remove|rename|set-url|update|prune` write or fetch.
            "remote" => assert_eq!(args, ["remote"]),
            // `ls-files` only lists: never `--refresh`, `--others`, `--deleted`
            // or any option beyond the fixed read of the recoverability.
            "ls-files" => assert_eq!(args, ["ls-files", "-v", "-s", "-z", "--"]),
            "config" => {
                assert!(args.contains(&"--get-regexp"), "{args:?}");
                // Names only: no value of the configuration is read.
                assert!(args.contains(&"--name-only"), "{args:?}");
                for forbidden in [
                    "--add",
                    "--unset",
                    "--unset-all",
                    "--replace-all",
                    "--edit",
                    "--rename-section",
                    "--remove-section",
                    "--file",
                    "--global",
                ] {
                    assert!(!args.contains(&forbidden), "{args:?}");
                }
            }
            _ => {}
        }
    }
    for (name, source) in GIT_SOURCES {
        for verb in [
            "update-index",
            "read-tree",
            "write-tree",
            "submodule",
            "lfs",
            "notes",
            "replace",
            "maintenance",
            "set-url",
            "--unset",
            "--unset-all",
            "--add",
            "--replace-all",
            "--edit",
        ] {
            assert!(
                !source.contains(&format!("\"{verb}\"")),
                "{name} names {verb:?}"
            );
        }
    }
    // The runner takes a closed, typed template: no free argument text.
    let git = GIT_SOURCES[0].1;
    assert!(
        !git.contains("pub(crate) args: &'static [&'static str]"),
        "`Run` carries untyped argument text"
    );
    assert!(git.contains("pub(crate) template: Template"));
}

/// Only the running app lets documents load remote images, at its start, and
/// only the image loader reaches the fetcher, so nothing else makes a request
/// for what a document names.
#[test]
fn only_the_running_app_allows_remote_document_images() {
    let mut sources = Vec::new();
    read_sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut sources,
    );
    let naming = |needle: &str| -> Vec<String> {
        sources
            .iter()
            .filter(|(_, text)| text.contains(needle))
            .map(|(path, _)| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    };
    assert_eq!(naming("allow_remote"), ["main.rs", "rendered_images.rs"]);
    assert_eq!(naming("image_fetch"), ["rendered_images.rs"]);
    let main = include_str!("../src/main.rs");
    assert_eq!(main.matches("ImageService::allow_remote();").count(), 1);
    let (before, _) = main.split_once("eframe::run_native(").unwrap();
    assert!(before.contains("allow_remote"), "before the window opens");
}
