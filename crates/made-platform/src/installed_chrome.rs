//! Where a Chrome that the user installed is found.

use std::path::{Path, PathBuf};

use crate::PlatformFamily;

/// Names below an applications folder of macOS.
const MACOS: [&str; 3] = [
    "Google Chrome.app/Contents/MacOS/Google Chrome",
    "Chromium.app/Contents/MacOS/Chromium",
    "Brave Browser.app/Contents/MacOS/Brave Browser",
];
/// Commands of Linux packages.
const LINUX: [&str; 6] = [
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
    "brave-browser",
    "brave-browser-stable",
];
/// Names below a programs folder of Windows.
const WINDOWS: [&str; 2] = [
    r"Google\Chrome\Application\chrome.exe",
    r"BraveSoftware\Brave-Browser\Application\brave.exe",
];

/// The Chrome, or a browser built from it, that is installed on this computer.
pub fn installed_chrome() -> Option<PathBuf> {
    let folder = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let (folders, names): (Vec<PathBuf>, &[&str]) = match PlatformFamily::current() {
        PlatformFamily::MacOs => {
            let own = std::env::home_dir().map(|home| home.join("Applications"));
            let folders = [Some(PathBuf::from("/Applications")), own];
            (folders.into_iter().flatten().collect(), &MACOS)
        }
        PlatformFamily::Linux => {
            let path = std::env::var_os("PATH").unwrap_or_default();
            (std::env::split_paths(&path).collect(), &LINUX)
        }
        PlatformFamily::Windows => {
            let folders = ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"].map(folder);
            (folders.into_iter().flatten().collect(), &WINDOWS)
        }
    };
    first_file(&folders, names)
}

/// The first of `names` that is a file in one of `folders`; an earlier name
/// wins over an earlier folder.
fn first_file(folders: &[impl AsRef<Path>], names: &[&str]) -> Option<PathBuf> {
    names.iter().find_map(|name| {
        folders
            .iter()
            .filter(|folder| folder.as_ref().is_absolute())
            .map(|folder| folder.as_ref().join(name))
            .find(|path| path.is_file())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preferred_browser_wins_over_the_order_of_the_folders() {
        let temp = tempfile::tempdir().unwrap();
        let [one, two] = ["one", "two"].map(|name| temp.path().join(name));
        for folder in [&one, &two] {
            std::fs::create_dir(folder).unwrap();
        }
        let folders = [&one, &two];
        assert_eq!(first_file(&folders, &["chrome", "brave"]), None);
        std::fs::write(one.join("brave"), "").unwrap();
        std::fs::create_dir(one.join("chrome")).unwrap();
        assert_eq!(
            first_file(&folders, &["chrome", "brave"]),
            Some(one.join("brave"))
        );
        std::fs::write(two.join("chrome"), "").unwrap();
        assert_eq!(
            first_file(&folders, &["chrome", "brave"]),
            Some(two.join("chrome"))
        );
    }
}
