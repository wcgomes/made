//! Whether the user's desktop is dark or light.
//!
//! The window system does not tell it to Made while Made runs: its own window
//! is always dark, and winit reports no change to a window with a theme of its
//! own, nor anything on Linux.

/// The look that the user chose for applications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SystemTheme {
    Dark,
    Light,
}

/// Ask the system now; `None` when it does not say. On Linux this waits for a
/// program, so not on the UI thread.
#[must_use]
pub fn system_theme() -> Option<SystemTheme> {
    read()
}

#[cfg(target_os = "macos")]
fn read() -> Option<SystemTheme> {
    use objc2_foundation::{ns_string, NSUserDefaults};
    // Without a value the desktop is light.
    let style =
        NSUserDefaults::standardUserDefaults().stringForKey(ns_string!("AppleInterfaceStyle"));
    let dark = style.is_some_and(|style| style.to_string().eq_ignore_ascii_case("dark"));
    Some(if dark {
        SystemTheme::Dark
    } else {
        SystemTheme::Light
    })
}

#[cfg(windows)]
fn read() -> Option<SystemTheme> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain(Some(0)).collect() };
    let key = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    let name = wide("AppsUseLightTheme");
    let mut light = 0_u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: both strings end in NUL and outlive the call, and the value goes
    // to a `u32`, whose size is given and whose type is asked for.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&raw mut light).cast(),
            &raw mut size,
        )
    };
    match (status, light) {
        (0, 0) => Some(SystemTheme::Dark),
        (0, _) => Some(SystemTheme::Light),
        _ => None,
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn read() -> Option<SystemTheme> {
    // The desktop portal's setting, which GNOME, KDE and others keep. `gdbus`
    // comes with GLib; without it or the portal there is no answer.
    let output = std::process::Command::new("gdbus")
        .args(["call", "--session", "--timeout", "2"])
        .args(["--dest", "org.freedesktop.portal.Desktop"])
        .args(["--object-path", "/org/freedesktop/portal/desktop"])
        .args(["--method", "org.freedesktop.portal.Settings.Read"])
        .args(["org.freedesktop.appearance", "color-scheme"])
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let reply = String::from_utf8_lossy(&output.stdout);
    output.status.success().then(|| portal_theme(&reply))?
}

/// What the portal answered, such as `(<<uint32 1>>,)`: 1 prefers dark, 2
/// light, and 0 nothing, which applications show as light.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn portal_theme(reply: &str) -> Option<SystemTheme> {
    let (_, value) = reply.split_once("uint32 ")?;
    match value.trim_end().trim_end_matches(['>', ',', ')']) {
        "1" => Some(SystemTheme::Dark),
        "0" | "2" => Some(SystemTheme::Light),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_portal_answer_is_read() {
        let read = |value: &str| portal_theme(&format!("(<<uint32 {value}>>,)\n"));
        assert_eq!(read("1"), Some(SystemTheme::Dark));
        assert_eq!(read("2"), Some(SystemTheme::Light));
        assert_eq!(read("0"), Some(SystemTheme::Light));
        assert_eq!(read("7"), None);
        assert_eq!(portal_theme(""), None);
    }

    #[cfg(any(target_os = "macos", windows))]
    #[test]
    fn this_system_tells() {
        // Windows says nothing where nobody ever chose, as on a server.
        assert!(system_theme().is_some() || cfg!(windows));
    }
}
