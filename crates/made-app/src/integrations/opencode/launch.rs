//! OpenCode launch contribution: the composed configuration, passed to the
//! child under [`CONFIG_CONTENT_ENV`], and the folder of Made's skills, under
//! [`SERVER_CONFIG_ENV`].

use std::ffi::{OsStr, OsString};
use std::path::Path;

use made_bridge::config::CONFIG_CONTENT_ENV;
use made_platform::AppPaths;
use serde_json::{json, Value};

use crate::integrations::EnvContribution;

/// The inline configuration of OpenCode's server, which finds skills. The
/// `cli.json` settings of [`CONFIG_CONTENT_ENV`] are another file's.
pub(crate) const SERVER_CONFIG_ENV: &str = "OPENCODE_CONFIG_CONTENT";

/// Lets OpenCode find the skills of Made's package, when it has any.
pub(crate) fn skills(paths: Option<&AppPaths>) -> Option<(OsString, OsString)> {
    let folder = paths?.plugin_package_dir("opencode-made")?.join("skills");
    let folder = folder.is_dir().then_some(folder)?;
    let user = std::env::var_os(SERVER_CONFIG_ENV);
    Some((
        SERVER_CONFIG_ENV.into(),
        with_skills(user.as_deref(), &folder)?.into(),
    ))
}

/// The user's inline configuration with `folder` after its skill folders.
/// `None` when it cannot be added without losing something of the user's.
fn with_skills(user: Option<&OsStr>, folder: &Path) -> Option<String> {
    let folder = folder.to_str()?;
    let user = user.map(OsStr::to_str).unwrap_or(Some(""))?;
    let mut config: Value = if user.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(user).ok()?
    };
    let skills = config
        .as_object_mut()?
        .entry("skills")
        .or_insert_with(|| json!([]))
        .as_array_mut()?;
    if !skills.iter().any(|entry| entry == folder) {
        skills.push(folder.into());
    }
    Some(config.to_string())
}

/// The composed configuration as a launch contribution, for the targets the
/// policy covers.
pub(crate) fn contribution(composed: Option<String>, covered: bool) -> EnvContribution {
    match composed {
        Some(content) if covered => EnvContribution {
            set: vec![(CONFIG_CONTENT_ENV.into(), content.into())],
            strip: Vec::new(),
        },
        _ => EnvContribution::default(),
    }
}

/// Whether `contribution` carries the composed configuration.
pub(crate) fn composes(contribution: &EnvContribution) -> bool {
    contribution
        .set
        .iter()
        .any(|(key, _)| key == CONFIG_CONTENT_ENV)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_covered_launch_receives_the_configuration() {
        let covered = contribution(Some("{}".to_owned()), true);
        assert!(composes(&covered));
        assert!(!composes(&contribution(Some("{}".to_owned()), false)));
        assert!(!composes(&contribution(None, true)));
    }

    #[test]
    fn the_skill_folder_joins_the_users_server_configuration_once() {
        let folder = Path::new("/made/skills");
        let added = |user: &str| {
            let config = with_skills(Some(OsStr::new(user)), folder)?;
            Some(serde_json::from_str::<Value>(&config).unwrap())
        };
        let own = json!({"skills": ["/made/skills"]});
        assert_eq!(added(""), Some(own.clone()));
        assert_eq!(added(&own.to_string()), Some(own));
        assert_eq!(
            added(r#"{"model": "a/b", "skills": ["~/mine", "https://x.test/s"]}"#),
            Some(json!({
                "model": "a/b",
                "skills": ["~/mine", "https://x.test/s", "/made/skills"]
            }))
        );
        // Not ours to repair: the user's value stays as it is.
        for kept in ["[1]", "{ // comment\n }", r#"{"skills": "x"}"#] {
            assert_eq!(added(kept), None, "{kept}");
        }
    }
}
