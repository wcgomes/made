//! Provenance, hashes and licenses of the bundled document fonts.
//!
//! Runs offline against the files in `assets/document-fonts/`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

const INTER_ASSET: &str = "https://github.com/rsms/inter/releases/download/v4.1/Inter-4.1.zip";
const INTER_ASSET_SHA256: &str = "9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e";
const DEJAVU_ASSET: &str =
    "https://github.com/dejavu-fonts/dejavu-fonts/releases/download/version_2_37/dejavu-fonts-ttf-2.37.zip";
const DEJAVU_ASSET_SHA256: &str =
    "7576310b219e04159d35ff61dd4a4ec4cdba4f35c00e002a136f00e96a908b0a";
/// OS metadata files ignored in the asset root, as in `terminal_font_assets.rs`.
const OS_METADATA_FILES: [&str; 2] = [".DS_Store", "Thumbs.db"];

/// Each shipped file with its sha256.
const FILES: [(&str, &str); 8] = [
    (
        "Inter-Regular.ttf",
        "40d692fce188e4471e2b3cba937be967878f631ad3ebbbdcd587687c7ebe0c82",
    ),
    (
        "Inter-Bold.ttf",
        "288316099b1e0a47a4716d159098005eef7c0066921f34e3200393dbdb01947f",
    ),
    (
        "Inter-Italic.ttf",
        "bbc051dd204b5019a1aa0bc0ae2aa8a05ab13e7a3f979fa357631dc7feb6833a",
    ),
    (
        "Inter-BoldItalic.ttf",
        "948405a16cdc62701da5f4005ed068ca5f4d27061d98f7974ccfc37831d9581d",
    ),
    (
        "DejaVuSans.ttf",
        "7da195a74c55bef988d0d48f9508bd5d849425c1770dba5d7bfc6ce9ed848954",
    ),
    (
        "DejaVuSans-Bold.ttf",
        "e6476c1b80502924294eed40894c5b18e06c181444ca953e5334262df9c27724",
    ),
    (
        "LICENSE-Inter",
        "262481e844521b326f5ecd053e59b98c8b2da78c8ee1bdbb6e8174305e54935a",
    ),
    (
        "LICENSE-DejaVu",
        "7a083b136e64d064794c3419751e5c7dd10d2f64c108fe5ba161eae5e5958a93",
    ),
];

fn assets_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("assets")
        .join("document-fonts")
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn the_asset_root_holds_exactly_the_faces_licenses_and_provenance() {
    let root = assets_dir();
    let mut expected: BTreeSet<String> = FILES.iter().map(|(name, _)| (*name).to_owned()).collect();
    expected.insert("README.md".to_owned());
    let mut names = BTreeSet::new();
    for entry in fs::read_dir(&root).expect("asset root") {
        let entry = entry.expect("asset entry");
        let name = entry.file_name().to_string_lossy().into_owned();
        if OS_METADATA_FILES.contains(&name.as_str()) {
            continue;
        }
        assert!(
            entry.file_type().expect("file type").is_file(),
            "{name} must be a regular file"
        );
        names.insert(name);
    }
    assert_eq!(names, expected, "no stray, subset or renamed face");
}

#[test]
fn every_file_is_the_unmodified_upstream_file() {
    let root = assets_dir();
    for (name, hash) in FILES {
        let bytes = fs::read(root.join(name)).unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(
            sha256(&bytes),
            hash,
            "{name} differs from the upstream file"
        );
    }
}

#[test]
fn the_licenses_are_the_upstream_texts() {
    let root = assets_dir();
    let inter = fs::read_to_string(root.join("LICENSE-Inter")).expect("LICENSE-Inter");
    assert!(inter.starts_with("Copyright (c) 2016 The Inter Project Authors"));
    assert!(inter.contains("SIL OPEN FONT LICENSE Version 1.1"));
    // The DejaVu text is the same file the terminal font ships.
    let dejavu = fs::read(root.join("LICENSE-DejaVu")).expect("LICENSE-DejaVu");
    let terminal = fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("assets")
            .join("terminal-font")
            .join("LICENSE-DejaVu"),
    )
    .expect("terminal LICENSE-DejaVu");
    assert_eq!(dejavu, terminal);
    assert!(String::from_utf8_lossy(&dejavu).contains("Bitstream Vera Fonts Copyright"));
}

#[test]
fn the_readme_rows_match_the_files() {
    let readme = fs::read_to_string(assets_dir().join("README.md")).expect("README.md");
    for required in [
        "https://github.com/rsms/inter",
        "4.1",
        INTER_ASSET,
        INTER_ASSET_SHA256,
        "33707794",
        "upstream publishes no digest",
        "https://github.com/dejavu-fonts/dejavu-fonts",
        "2.37",
        DEJAVU_ASSET,
        DEJAVU_ASSET_SHA256,
        "SIL Open Font License 1.1",
        "Bitstream Vera",
    ] {
        assert!(readme.contains(required), "README.md lacks {required:?}");
    }
    for (name, hash) in FILES {
        assert!(readme.contains(name), "README.md lacks a row for {name}");
        assert!(
            readme.contains(hash),
            "README.md lacks the sha256 of {name}"
        );
    }
    let render = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/render.rs"))
        .expect("render.rs");
    for (name, _) in FILES.iter().filter(|(name, _)| name.ends_with(".ttf")) {
        assert!(
            render.contains(&format!("assets/document-fonts/{name}")),
            "{name} is not embedded by src/render.rs"
        );
    }
}
