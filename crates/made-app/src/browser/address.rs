//! What the user types in the address field.

use std::net::Ipv4Addr;

/// The address to open for what the user typed, or `None` when it is not a web
/// address. Nothing is ever sent to a search engine.
pub fn normalize_address(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() || text.starts_with('-') || text.contains(char::is_whitespace) {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(text.to_owned());
    }
    if text.contains("://") {
        return None;
    }
    let authority = lower.split(['/', '?', '#']).next()?;
    let (host, port) = match authority.rsplit_once(':') {
        // The colons inside `[::1]` are not a port's.
        Some(_) if authority.ends_with(']') => (authority, None),
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    // `mailto:x`, `javascript:x`: a scheme, not a host and its port.
    if host.is_empty() || port.is_some_and(|port| port.parse::<u16>().is_err()) {
        return None;
    }
    let local = host == "localhost"
        || host.ends_with(".localhost")
        || host.parse::<Ipv4Addr>().is_ok()
        || host.starts_with('[');
    if local || port.is_some() {
        Some(format!("http://{text}"))
    } else {
        host.contains('.').then(|| format!("https://{text}"))
    }
}
