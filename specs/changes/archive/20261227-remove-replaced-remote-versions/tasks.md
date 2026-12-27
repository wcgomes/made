# Tasks: remove-replaced-remote-versions

Readiness: recorded after the implementation; review ran against the change itself.

## Global constraints
- OS-specific code only in `made-platform` (`cross_platform` test).

## 1. Removal
- [x] 1.1 Find whether a folder is in use by program, argument or environment, with a test for each (path: crates/made-platform/src/process.rs) (executor: main)
- [x] 1.2 `old_versions`: remove older releases that are unused for 7 days, with tests for order, use, age, links, permissions and development builds (path: crates/made-platform/src/old_versions.rs) (executor: main)
- [x] 1.3 The supervisor starts it (path: crates/made-remote/src/main.rs) (executor: main)

## 2. Recovery
- [x] 2.1 A browse connection that ends makes the next one store the release again, with a test (path: crates/made-app/src/app.rs) (executor: main)

## Checkpoint
- [x] `Update`, `Release in use`: the real supervisor on macOS and Linux beside an older unused, an older running and a newer release
- [x] `Recently used release`, `Files that are not a replaced release`: tests of 1.2
- [x] `Release removed while the app is open`: test of 2.1, which checks that the release is no longer taken for stored
