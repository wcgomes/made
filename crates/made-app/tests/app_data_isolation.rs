//! No test may use the developer's real Made data: the saved SSH hosts, known
//! hosts, preferences, logs, spools and clipboard images, or the home and agent
//! configuration around them.
//!
//! Two checks hold that. `private_home` fails a child that an `isolated` helper
//! did not start in a private home, and the source scan here fails a test that
//! reaches app data without calling such a helper at all. The scan follows the
//! helper functions of a test binary, so a fixture that builds the app makes
//! every test that uses it need isolation.

mod isolated_home;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use isolated_home::{isolated, private_home};
use made_platform::repository_root;

/// What resolves app data or the home directory from the environment.
const APP_DATA_USES: [&str; 13] = [
    ".app_paths(",
    ".home_dir(",
    "AppModel::from_launch",
    "AppModel::new",
    "GitRunner::",
    "PathsInputs::from_env",
    "Supervisor::create",
    "WorkspaceLaunch::from_selection(WorkspaceSelection::",
    "Workbench::bind_remote",
    "Workbench::start",
    "bare_workbench(",
    "from_app_paths(",
    "waiting_for_picker(",
];

/// What puts the rest of a test in a private home without a child of its own:
/// the child half of a pair of tests, and an environment that is swapped under
/// a lock.
const PRIVATE_FROM_HERE: [&str; 2] = ["private_home::require(", "IsolatedAppPaths::new("];

struct Function {
    name: String,
    /// The type of the `impl` the function is in.
    owner: Option<String>,
    /// The inline modules around it.
    modules: Vec<String>,
    /// A test that runs by default: an ignored one is started on purpose,
    /// against the real environment.
    is_test: bool,
    /// Blanked and original text of the body.
    code: String,
    source: String,
}

/// `source` with comments and the contents of literals blanked, so that byte
/// offsets stay the same.
fn blanked(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut code = bytes.to_vec();
    let blank = |code: &mut [u8], from: usize, to: usize| {
        for byte in &mut code[from..to] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    let mut at = 0;
    while at < bytes.len() {
        let rest = &bytes[at..];
        let end = if rest.starts_with(b"//") {
            at + rest.iter().position(|b| *b == b'\n').unwrap_or(rest.len())
        } else if rest.starts_with(b"/*") {
            let close = rest.windows(2).position(|pair| pair == b"*/");
            at + close.map_or(rest.len(), |close| close + 2)
        } else if let Some(end) = raw_string_end(bytes, at) {
            end
        } else if rest[0] == b'"' {
            let mut end = at + 1;
            while end < bytes.len() && bytes[end] != b'"' {
                end += 1 + usize::from(bytes[end] == b'\\');
            }
            (end + 1).min(bytes.len())
        } else if rest[0] == b'\'' && rest.get(1) == Some(&b'\\') {
            let close = rest[3..].iter().position(|b| *b == b'\'');
            at + close.map_or(1, |close| close + 4)
        } else if rest[0] == b'\'' && rest.get(2) == Some(&b'\'') {
            at + 3
        } else {
            at += 1;
            continue;
        };
        blank(&mut code, at, end);
        at = end;
    }
    String::from_utf8_lossy(&code).into_owned()
}

/// The end of a raw string that starts at `at`.
fn raw_string_end(bytes: &[u8], at: usize) -> Option<usize> {
    if bytes[at] != b'r'
        || at
            .checked_sub(1)
            .is_some_and(|b| is_word(bytes[b]) && bytes[b] != b'b')
    {
        return None;
    }
    let hashes = bytes[at + 1..].iter().take_while(|b| **b == b'#').count();
    if bytes.get(at + 1 + hashes) != Some(&b'"') {
        return None;
    }
    let mut close = vec![b'"'];
    close.resize(1 + hashes, b'#');
    let body = at + 2 + hashes;
    let length = bytes[body..]
        .windows(close.len())
        .position(|window| window == close)?;
    Some(body + length + close.len())
}

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// The word that starts at `at`.
fn word(code: &str, at: usize) -> &str {
    let length = code.as_bytes()[at..]
        .iter()
        .take_while(|byte| is_word(**byte))
        .count();
    &code[at..at + length]
}

/// Where `needle` starts a word in `code`.
fn words<'a>(code: &'a str, needle: &'a str) -> impl Iterator<Item = usize> + 'a {
    code.match_indices(needle)
        .map(|(at, _)| at)
        .filter(move |at| {
            let bytes = code.as_bytes();
            let end = at + needle.len();
            (*at == 0 || !is_word(bytes[at - 1])) && bytes.get(end).is_none_or(|b| !is_word(*b))
        })
}

/// The end of the block whose `{` is at `open`.
fn block_end(code: &str, open: usize) -> usize {
    let mut depth = 0;
    for (offset, byte) in code.as_bytes()[open..].iter().enumerate() {
        match byte {
            b'{' => depth += 1,
            b'}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return open + offset + 1;
        }
    }
    code.len()
}

/// The blocks that `keyword` opens: the header between the keyword and its `{`,
/// and the range of the block.
fn blocks(code: &str, keyword: &str) -> Vec<(String, usize, usize)> {
    words(code, keyword)
        .filter_map(|at| {
            let after = at + keyword.len();
            let stop = after + code[after..].find(['{', ';'])?;
            (code.as_bytes()[stop] == b'{').then(|| {
                let header = code[after..stop].trim().to_owned();
                (header, stop, block_end(code, stop))
            })
        })
        .collect()
}

/// The type an `impl` header names.
fn implemented(header: &str) -> String {
    let target = header.rsplit(" for ").next().unwrap_or(header);
    let target = match target.strip_prefix('<') {
        Some(generic) => generic.split_once('>').map_or(generic, |(_, name)| name),
        None => target,
    };
    let path = target.split('<').next().unwrap_or(target).trim();
    path.rsplit("::").next().unwrap_or(path).trim().to_owned()
}

fn functions(source: &str) -> Vec<Function> {
    let code = blanked(source);
    let impls = blocks(&code, "impl");
    let modules = blocks(&code, "mod");
    let around = |blocks: &[(String, usize, usize)], at: usize| -> Vec<String> {
        blocks
            .iter()
            .filter(|(_, from, to)| (*from..*to).contains(&at))
            .map(|(header, _, _)| header.clone())
            .collect()
    };
    words(&code, "fn")
        .filter_map(|at| {
            let start = at + 2 + code[at + 2..].find(|c: char| !c.is_whitespace())?;
            let name = word(&code, start);
            if name.is_empty() {
                return None;
            }
            let stop = start + code[start..].find(['{', ';'])?;
            if code.as_bytes()[stop] == b';' {
                return None;
            }
            let end = block_end(&code, stop);
            let attributes = code[..at].rfind(['}', '{', ';']).map_or(0, |from| from + 1);
            Some(Function {
                name: name.to_owned(),
                owner: around(&impls, at).last().map(|header| implemented(header)),
                modules: around(&modules, at),
                is_test: code[attributes..at].contains("#[test]")
                    && !code[attributes..at].contains("#[ignore"),
                code: code[stop..end].to_owned(),
                source: source[stop..end].to_owned(),
            })
        })
        .collect()
}

/// Whether `code` calls `function` of the same test binary.
fn calls(code: &str, caller: &Function, function: &Function) -> bool {
    words(code, &function.name).any(|at| {
        let called = code[at + function.name.len()..].starts_with(['(', ':', ')', ',']);
        let before = &code[..at];
        match &function.owner {
            _ if !called => false,
            None => !before.ends_with('.') && !before.ends_with("fn "),
            Some(_) if before.ends_with('.') => true,
            Some(owner) => before.strip_suffix("::").is_some_and(|path| {
                path.ends_with(owner.as_str())
                    || (path.ends_with("Self") && caller.owner.as_ref() == Some(owner))
            }),
        }
    })
}

/// The functions for which `matches` holds, or that call one of them.
fn closure(functions: &[Function], matches: impl Fn(&Function) -> bool) -> BTreeSet<usize> {
    let mut found: BTreeSet<usize> = (0..functions.len())
        .filter(|index| matches(&functions[*index]))
        .collect();
    loop {
        let more: Vec<usize> = (0..functions.len())
            .filter(|index| !found.contains(index))
            .filter(|index| {
                let caller = &functions[*index];
                found
                    .iter()
                    .map(|callee| &functions[*callee])
                    .any(|callee| !callee.is_test && calls(&caller.code, caller, callee))
            })
            .collect();
        if more.is_empty() {
            return found;
        }
        found.extend(more);
    }
}

/// Why `test` is not isolated, if it is not. `path` is its full name.
fn unisolated(test: &Function, path: &str, helpers: &[&Function]) -> Option<String> {
    if PRIVATE_FROM_HERE
        .iter()
        .any(|needle| test.code.contains(needle))
    {
        return None;
    }
    let call = helpers
        .iter()
        .flat_map(|helper| words(&test.code, &helper.name))
        .filter(|at| word(&test.code, *at).len() < test.code.len() - at)
        .min();
    let Some(at) = call else {
        return Some("reaches app data and runs in the developer's home".to_owned());
    };
    let named = test.source[at..].split('"').nth(1).unwrap_or_default();
    (path != named && !path.ends_with(&format!("::{named}")))
        .then(|| format!("isolates {named:?}, which is not this test"))
}

fn rust_files(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(rust_files(&path));
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    files.sort();
    files
}

/// The unit tests of a source file: from its test module on.
fn unit_tests(source: &str) -> &str {
    match source.find("#[cfg(test)]\nmod ") {
        Some(at) => &source[at..],
        None => "",
    }
}

/// The test binaries of a crate as (label, module path of the file, sources).
fn binaries(root: &Path) -> Vec<(String, String, Vec<String>)> {
    let read = |path: &PathBuf| fs::read_to_string(path).unwrap();
    let label = |path: &Path| {
        let relative = path.strip_prefix(root).unwrap();
        relative.to_string_lossy().replace('\\', "/")
    };
    let shared: Vec<PathBuf> = rust_files(&root.join("crates/made-app/tests"))
        .into_iter()
        .filter(|path| path.ends_with("mod.rs"))
        .collect();
    let mut binaries = Vec::new();
    for entry in fs::read_dir(root.join("crates")).unwrap() {
        let package = entry.unwrap().path();
        for path in rust_files(&package.join("tests")) {
            if path.parent() != Some(&package.join("tests")) {
                continue;
            }
            let mut sources = vec![read(&path)];
            let mut modules: Vec<&PathBuf> = shared.iter().collect();
            loop {
                let (declared, rest): (Vec<_>, Vec<_>) = modules.into_iter().partition(|module| {
                    let name = module.parent().unwrap().file_name().unwrap();
                    let name = name.to_string_lossy();
                    // By its name, or by its path under another one.
                    let declarations = [format!("mod {name};"), format!("/{name}/mod.rs\"]")];
                    sources.iter().any(|source| {
                        declarations
                            .iter()
                            .any(|declaration| source.contains(declaration))
                    })
                });
                if declared.is_empty() {
                    break;
                }
                sources.extend(declared.into_iter().map(read));
                modules = rest;
            }
            binaries.push((label(&path), String::new(), sources));
        }
        for path in rust_files(&package.join("src")) {
            let source = read(&path);
            let module = path.strip_prefix(package.join("src")).unwrap();
            let module = module
                .with_extension("")
                .to_string_lossy()
                .replace(['/', '\\'], "::");
            let mut sources = vec![unit_tests(&source).to_owned()];
            if sources[0].contains("isolated_home::") {
                sources.push(read(
                    &root.join("crates/made-app/tests/isolated_home/mod.rs"),
                ));
            }
            binaries.push((label(&path), module, sources));
        }
    }
    binaries
}

/// Tests that reach app data outside a private home.
fn offenders(binaries: &[(String, String, Vec<String>)]) -> Vec<String> {
    let mut offenders = Vec::new();
    for (label, module, sources) in binaries {
        let functions: Vec<Function> = sources.iter().flat_map(|s| functions(s)).collect();
        let helpers: Vec<&Function> = closure(&functions, |function| {
            !function.is_test && function.code.contains("private_home::require(")
        })
        .into_iter()
        .map(|index| &functions[index])
        .filter(|function| !function.is_test)
        .collect();
        let reaching = closure(&functions, |function| {
            APP_DATA_USES
                .iter()
                .any(|needle| function.code.contains(needle))
        });
        for test in reaching.into_iter().map(|index| &functions[index]) {
            if !test.is_test {
                continue;
            }
            let mut path: Vec<&str> = Vec::new();
            if !module.is_empty() {
                path.push(module);
            }
            path.extend(test.modules.iter().map(String::as_str));
            path.push(&test.name);
            let path = path.join("::");
            if let Some(reason) = unisolated(test, &path, &helpers) {
                offenders.push(format!("{label}: {path} {reason}"));
            }
        }
    }
    offenders
}

#[test]
fn no_test_reaches_app_data_in_the_real_home() {
    let binaries = binaries(&repository_root());
    let tests = |label: &str| {
        binaries
            .iter()
            .filter(|(binary, _, _)| binary == label)
            .flat_map(|(_, _, sources)| sources.iter().flat_map(|s| functions(s)))
            .filter(|function| function.is_test)
            .count()
    };
    for label in [
        "crates/made-app/tests/ui_model.rs",
        "crates/made-app/src/workbench.rs",
        "crates/made-remote/tests/git_discard.rs",
    ] {
        assert!(tests(label) > 50, "{label} was not read: {}", tests(label));
    }
    let offenders = offenders(&binaries);
    assert!(
        offenders.is_empty(),
        "call an `isolated` helper first in:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn the_scan_finds_tests_that_reach_app_data_outside_a_private_home() {
    let source = r##"
        fn isolated(name: &str) -> bool { private_home::require(); spawn(name) }
        fn scenario(name: &str) { if isolated(name) { return; } let _ = Fixture::new(); }
        struct Fixture;
        impl Drop for Fixture { fn drop(&mut self) {} }
        impl Fixture { fn new() -> Self { let _ = AppModel::from_launch(); Self } fn open() {} }
        #[test]
        fn direct() { let _ = "{ isolated("direct")"; AppModel::new(); } // isolated("direct")
        #[test]
        fn through_a_fixture() { let _ = Fixture::new(); }
        #[test]
        fn isolated_under_another_name() { if isolated("direct") { return; } Fixture::new(); }
        #[test]
        fn isolated_by_name() { if isolated("isolated_by_name") { return; } Fixture::new(); }
        #[test]
        fn isolated_in_a_scenario() { scenario("isolated_in_a_scenario"); }
        #[test]
        fn child_half() { private_home::require(); let _ = Fixture::new(); }
        #[test]
        fn unrelated() { let open = '"'; Fixture::open(); let _ = r#"AppModel::new"#; }
        #[test]
        #[ignore = "real"]
        fn on_purpose() { let _ = Fixture::new(); }
        mod inner {
            #[test]
            fn nested() { let _ = super::Fixture::new(); }
            #[test]
            fn nested_by_name() { if isolated("inner::nested_by_name") { return; } scenario(); }
        }
    "##;
    let binaries = [("file".to_owned(), String::new(), vec![source.to_owned()])];
    let home = "reaches app data and runs in the developer's home";
    assert_eq!(
        offenders(&binaries),
        [
            format!("file: direct {home}"),
            format!("file: through_a_fixture {home}"),
            "file: isolated_under_another_name isolates \"direct\", which is not this test"
                .to_owned(),
            format!("file: inner::nested {home}"),
        ]
    );
}

#[test]
fn an_isolated_child_resolves_app_data_in_its_private_home() {
    if isolated("an_isolated_child_resolves_app_data_in_its_private_home") {
        return;
    }
    private_home::require();
}

/// Setting the child variable by hand skips the isolation, so the child must
/// refuse to run: this is how fake hosts once reached a real registry.
#[test]
fn a_child_variable_set_by_hand_runs_no_test() {
    let home = tempfile::tempdir().unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "an_isolated_child_resolves_app_data_in_its_private_home",
            "--nocapture",
        ])
        .env("HOME", home.path())
        .env("USERPROFILE", home.path());
    command.env(isolated_home::CHILD_ENV, "1");
    let alone = command.output().unwrap();
    private_home::mark(&mut command, &home.path().join("another"));
    let in_another_home = command.output().unwrap();
    for output in [alone, in_another_home] {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{stderr}");
        assert!(stderr.contains("isolated test"), "{stderr}");
    }
}

/// A helper that runs a test in a child checks that the child ran one: with a
/// name that matches nothing the child succeeds too.
#[test]
fn every_child_helper_checks_that_a_test_ran() {
    let tests = repository_root().join("crates/made-app/tests");
    for file in [
        "app_harness/mod.rs",
        "claude_agents.rs",
        "claude_privacy.rs",
        "diagnostics.rs",
        "fake_integration.rs",
        "isolated_home/mod.rs",
        "launch_env_characterization.rs",
        "launch_workspace.rs",
        "smoke_markers.rs",
        "ui_model.rs",
        "workspace_tabs.rs",
    ] {
        let source = fs::read_to_string(tests.join(file)).unwrap();
        let children = source.matches("\"--exact\"").count();
        assert!(children > 0, "{file} starts no child");
        assert_eq!(
            source.matches("contains(\"1 passed\")").count(),
            children,
            "{file}: a child whose name matches no test passes"
        );
    }
}
