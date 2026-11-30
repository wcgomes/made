//! The replacement file of a guarded save takes the original's identity before
//! any content is written.

#[cfg(unix)]
use std::fs;

use made_platform::create_replacement_file;

#[cfg(unix)]
#[test]
fn the_replacement_has_the_permissions_of_the_original() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let temp = tempfile::tempdir().unwrap();
    for mode in [0o600, 0o640, 0o755, 0o666] {
        let original = temp.path().join(format!("original-{mode:o}"));
        fs::write(&original, b"old").unwrap();
        fs::set_permissions(&original, fs::Permissions::from_mode(mode)).unwrap();
        let metadata = fs::metadata(&original).unwrap();

        let replacement = temp.path().join(format!("replacement-{mode:o}"));
        let file = create_replacement_file(&replacement, Some(&metadata)).unwrap();

        assert_eq!(
            file.metadata().unwrap().mode() & 0o7777,
            mode,
            "mode {mode:o}"
        );
    }
}

#[cfg(unix)]
#[test]
fn another_users_file_does_not_fail_the_replacement_and_never_gives_it_away() {
    use std::os::unix::fs::MetadataExt;

    let temp = tempfile::tempdir().unwrap();
    // The root directory belongs to another user for any ordinary account.
    let foreign = fs::metadata("/").unwrap();
    let replacement = temp.path().join("replacement");
    let file = create_replacement_file(&replacement, Some(&foreign)).unwrap();

    let own = fs::metadata(temp.path()).unwrap();
    if own.uid() != foreign.uid() {
        assert_eq!(file.metadata().unwrap().uid(), own.uid());
    }
}

#[cfg(unix)]
#[test]
fn permissions_for_a_group_that_cannot_be_kept_are_not_applied_under_another_group() {
    use std::os::unix::fs::MetadataExt;

    let temp = tempfile::tempdir().unwrap();
    // The root directory: group-readable, and in a group an ordinary account
    // does not belong to.
    let foreign = fs::metadata("/").unwrap();
    let replacement = temp.path().join("replacement");
    let file = create_replacement_file(&replacement, Some(&foreign)).unwrap();

    let made = file.metadata().unwrap();
    if made.gid() == foreign.gid() {
        eprintln!("skipped: the group of / can be kept here");
        return;
    }
    assert_eq!(
        made.mode() & 0o2070,
        0,
        "no group bits (nor set-group-ID) for a group the file is not in"
    );
    assert_eq!(
        made.mode() & 0o4707,
        foreign.mode() & 0o4707,
        "the owner and other bits are the original's"
    );
}

#[test]
fn a_replacement_without_an_original_is_a_new_empty_file_and_never_replaces_one() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("fresh");
    let file = create_replacement_file(&path, None).unwrap();
    assert_eq!(file.metadata().unwrap().len(), 0);
    assert!(
        create_replacement_file(&path, None).is_err(),
        "an existing file is not replaced"
    );
}
