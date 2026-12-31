//! The permission mode of Grok's own interface, which it does not tell.

use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::time::SystemTime;

use serde_json::Value;

use super::super::string;
use super::usage::read_config;

const ASKS: &str = "default";

/// The permission mode in which the interface works on conversation `id`, or a
/// stricter one. `home` is the folder of the program's data, `began` when the
/// interface was started and `given` the mode it was started with.
///
/// The conversation tells only of the plan mode and of approving everything.
/// Any other change by the user goes to the settings, which every window
/// writes: they count only where nobody changed them since the start, they do
/// not contradict `given`, and nothing else can set the mode.
pub fn permission_in_use(
    home: &Path,
    id: &str,
    began: SystemTime,
    given: Option<&str>,
) -> &'static str {
    let Some(folder) = folder(home, id) else {
        return ASKS;
    };
    let plan = fs::read(folder.join("plan_mode.json")).ok();
    if let Some(plan) = plan {
        let plan = serde_json::from_slice::<Value>(&plan).unwrap_or_default();
        if string(&plan, "state") != Some("Inactive") {
            return "plan";
        }
    }
    match approves_everything(&folder) {
        Some(true) => return "bypassPermissions",
        Some(false) => {}
        None => return ASKS,
    }
    let settings = home.join("config.toml");
    let changed = fs::metadata(&settings).and_then(|settings| settings.modified());
    if changed.is_ok_and(|changed| changed >= began) {
        return ASKS;
    }
    let configured = || {
        let config = read_config(settings.to_str()?)?;
        let mode = config.get("ui")?.get("permission_mode")?.as_str()?;
        Some(mode.to_owned())
    };
    let overlays = ["GROK_CONFIG", "GROK_CONFIG_PATH"].map(std::env::var_os);
    let required = [home, Path::new("/etc/grok")].map(|folder| folder.join("requirements.toml"));
    if overlays.iter().any(Option::is_some) || required.iter().any(|file| file.exists()) {
        return ASKS;
    }
    match (given, configured().as_deref()) {
        (None | Some("auto"), Some("auto")) | (Some("auto"), None) => "auto",
        (Some("acceptEdits"), None | Some("auto" | "acceptEdits"))
        | (None, Some("acceptEdits")) => "acceptEdits",
        _ => ASKS,
    }
}

/// Each project has a folder with one for each conversation.
fn folder(home: &Path, id: &str) -> Option<std::path::PathBuf> {
    let projects = fs::read_dir(home.join("sessions")).ok()?;
    let mut folders = projects.flatten().map(|project| project.path().join(id));
    folders.find(|folder| folder.is_dir())
}

/// What the last answer began with, unless it was changed since.
fn approves_everything(folder: &Path) -> Option<bool> {
    let events = BufReader::new(File::open(folder.join("events.jsonl")).ok()?);
    let mut last = None;
    for line in events.split(b'\n').map_while(Result::ok) {
        let Ok(event) = serde_json::from_slice::<Value>(&line) else {
            continue;
        };
        let told = match string(&event, "type") {
            Some("turn_started") => &event["yolo_mode"],
            Some("yolo_toggled") => &event["enabled"],
            _ => continue,
        };
        last = told.as_bool();
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn the_mode_is_known_or_the_strict_one() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path().canonicalize().unwrap();
        let folder = home.join("sessions/%2Fwork/0a1b");
        fs::create_dir_all(&folder).unwrap();
        let settings = home.join("config.toml");
        let write = |mode: &str| {
            fs::write(&settings, format!("[ui]\npermission_mode = \"{mode}\"\n")).unwrap();
        };
        let later = SystemTime::now() + Duration::from_secs(60);
        let earlier = SystemTime::now() - Duration::from_secs(60);
        let mode = |began, given| permission_in_use(&home, "0a1b", began, given);
        write("auto");
        assert_eq!(mode(later, None), "default", "no answer has begun");

        let events = |lines: &str| fs::write(folder.join("events.jsonl"), lines).unwrap();
        let begun = "{\"type\":\"turn_started\",\"yolo_mode\":false}\n";
        events(begun);
        assert_eq!(mode(later, None), "auto");
        assert_eq!(mode(later, Some("default")), "default");
        assert_eq!(mode(earlier, None), "default", "it was changed since");
        write("ask");
        assert_eq!(mode(later, None), "default");
        assert_eq!(mode(later, Some("auto")), "default", "which is newer?");

        write("auto");
        let on = "{\"type\":\"yolo_toggled\",\"enabled\":true}\n";
        events(&format!("{begun}{on}"));
        assert_eq!(mode(later, None), "bypassPermissions");
        events(&format!("{begun}{on}{}", on.replace("true", "false")));
        assert_eq!(mode(later, None), "auto");

        let plan = folder.join("plan_mode.json");
        fs::write(&plan, r#"{"state":"Active"}"#).unwrap();
        assert_eq!(mode(later, None), "plan");
        fs::write(&plan, r#"{"state":"Inactive"}"#).unwrap();
        assert_eq!(mode(later, None), "auto");

        fs::write(home.join("requirements.toml"), "").unwrap();
        assert_eq!(mode(later, None), "default");
    }
}
