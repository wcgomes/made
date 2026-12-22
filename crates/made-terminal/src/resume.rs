//! Receive Codex session metadata over the Program Resume Protocol (OSC 7577).
//! The executable and arguments identify a Codex report and are discarded.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::{
    alphabet,
    engine::{
        general_purpose::URL_SAFE_NO_PAD, DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig,
    },
    Engine,
};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// The Program Resume Protocol's per-terminal environment variable.
pub const RESUME_TOKEN_ENV: &str = "OSC7577_TOKEN";

/// Length of the entire OSC sequence, including introducer and terminator.
const SEQUENCE_LIMIT: usize = 2048;
const CLOCK_WINDOW: u64 = 60;
const MAX_REPORTS: usize = 64;
const TOKEN_BYTES: usize = 32;
const TOKEN_LEN: usize = 43;
const BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// A per-terminal OSC 7577 credential. Generate a fresh one for each launch.
#[derive(Clone)]
pub struct ResumeToken(String);

impl ResumeToken {
    pub fn generate() -> Option<Self> {
        let mut bytes = [0; TOKEN_BYTES];
        getrandom::fill(&mut bytes).ok()?;
        Some(Self(URL_SAFE_NO_PAD.encode(bytes)))
    }

    /// Recover a credential from the explicit launch environment prepared by Made.
    pub fn from_env_value(value: &str) -> Option<Self> {
        let mut bytes = [0; TOKEN_BYTES];
        if value.len() != TOKEN_LEN
            || URL_SAFE_NO_PAD.decode_slice(value, &mut bytes).ok()? != bytes.len()
        {
            return None;
        }
        Some(Self(value.to_owned()))
    }

    pub fn as_env_value(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ResumeToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ResumeToken([redacted])")
    }
}

/// Authenticated metadata from one terminal's stream. The host checks process ownership.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeReport {
    Set {
        pid: u32,
        session_id: String,
        cwd: Option<PathBuf>,
    },
    Clear {
        pid: u32,
    },
}

#[derive(Default)]
pub(crate) struct ResumeReports {
    token: Option<ResumeToken>,
    last_time_by_pid: HashMap<u32, u64>,
    events: VecDeque<ResumeReport>,
}

impl ResumeReports {
    pub(crate) fn reset(&mut self, token: Option<ResumeToken>) {
        self.token = token;
        self.last_time_by_pid.clear();
        self.events.clear();
    }

    pub(crate) fn take(&mut self) -> Vec<ResumeReport> {
        std::mem::take(&mut self.events).into()
    }

    pub(crate) fn observe(&mut self, payload: &[u8], terminator_len: usize) {
        let Some(token) = &self.token else { return };
        if b"\x1b]7577;".len() + payload.len() + terminator_len > SEQUENCE_LIMIT {
            return;
        }
        let Ok(clock) = SystemTime::now().duration_since(UNIX_EPOCH) else {
            return;
        };
        let now = clock.as_secs();
        let Some((time, report)) = verify_report(payload, token, now) else {
            return;
        };
        let pid = match report {
            ResumeReport::Set { pid, .. } | ResumeReport::Clear { pid } => pid,
        };
        self.last_time_by_pid
            .retain(|_, last| *last >= now.saturating_sub(CLOCK_WINDOW));
        match self.last_time_by_pid.get(&pid) {
            Some(last) if time < *last => return,
            None if self.last_time_by_pid.len() >= MAX_REPORTS => return,
            _ => {}
        }
        self.last_time_by_pid.insert(pid, time);
        if self.events.len() == MAX_REPORTS {
            self.events.pop_front();
        }
        self.events.push_back(report);
    }
}

fn verify_report(payload: &[u8], token: &ResumeToken, now: u64) -> Option<(u64, ResumeReport)> {
    const MAC_PREFIX: &[u8] = b":mac=";
    const HEX_LEN: usize = 64;
    let (body, suffix) = payload.split_at(payload.len().checked_sub(MAC_PREFIX.len() + HEX_LEN)?);
    let tag = suffix.strip_prefix(MAC_PREFIX)?;
    let mac = Sha256::new()
        .chain_update(body)
        .chain_update(b":")
        .chain_update(token.as_env_value())
        .finalize();
    let mut decoded = [0; 32];
    for (byte, &[high, low]) in decoded.iter_mut().zip(tag.as_chunks::<2>().0) {
        *byte = hex_digit(high)? << 4 | hex_digit(low)?;
    }
    if !bool::from(mac.as_slice().ct_eq(&decoded)) {
        return None;
    }

    let body = std::str::from_utf8(body).ok()?;
    let time = body
        .split(':')
        .find_map(|field| field.strip_prefix("time="))?;
    let time: u64 = positive_decimal(time)?;
    if now.abs_diff(time) > CLOCK_WINDOW {
        return None;
    }
    Some((time, parse_report(body)?))
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn parse_report(body: &str) -> Option<ResumeReport> {
    let mut seen = HashSet::new();
    let mut pid = None;
    let mut cwd = None;
    let mut argv = None;
    let mut clear = false;
    for field in body.split(':') {
        let (key, value) = field.split_once('=')?;
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_lowercase())
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b))
            || !seen.insert(key)
        {
            return None;
        }
        match key {
            "pid" => pid = Some(positive_decimal(value)?),
            "cwd" => {
                let path = PathBuf::from(decode_text(value)?);
                if !path.is_absolute() {
                    return None;
                }
                cwd = Some(path);
            }
            "argv" => argv = Some(value),
            "clear" if value == "1" => clear = true,
            "clear" | "mac" => return None,
            "need"
                if !value.split(',').all(|required| {
                    matches!(
                        required,
                        "pid" | "time" | "mac" | "cwd" | "argv" | "clear" | "need"
                    )
                }) =>
            {
                return None
            }
            _ => {}
        }
    }
    let pid = pid?;
    match (clear, argv) {
        (true, None) => Some(ResumeReport::Clear { pid }),
        (false, Some(argv)) => Some(ResumeReport::Set {
            pid,
            session_id: codex_session(argv)?,
            cwd,
        }),
        _ => None,
    }
}

fn positive_decimal<T: std::str::FromStr>(text: &str) -> Option<T> {
    if !matches!(text.as_bytes().first(), Some(b'1'..=b'9'))
        || !text.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    text.parse().ok()
}

fn decode_text(field: &str) -> Option<String> {
    let text = String::from_utf8(BASE64.decode(field).ok()?).ok()?;
    (!text.chars().any(char::is_control)).then_some(text)
}

fn codex_session(argv: &str) -> Option<String> {
    let mut args = argv.split(',');
    let executable = decode_text(args.next()?)?;
    let path = Path::new(&executable);
    if !path.is_absolute() || !codex_name(path.file_name()?.to_str()?) {
        return None;
    }
    if decode_text(args.next()?)? != "resume" {
        return None;
    }
    let session_id = decode_text(args.next()?)?;
    let id = session_id.as_bytes();
    if id.len() != 36
        || !id.iter().enumerate().all(|(i, byte)| match i {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
    {
        return None;
    }
    if let Some(flag) = args.next() {
        if decode_text(flag)? != "--no-daemon" || args.next().is_some() {
            return None;
        }
    }
    Some(session_id)
}

fn codex_name(name: &str) -> bool {
    let name = name.strip_suffix(".exe").unwrap_or(name);
    if name == "codex" {
        return true;
    }
    let Some((arch, target)) = name
        .strip_prefix("codex-")
        .and_then(|suffix| suffix.split_once('-'))
    else {
        return false;
    };
    matches!(arch, "x86_64" | "aarch64")
        && matches!(
            target,
            "apple-darwin" | "unknown-linux-gnu" | "unknown-linux-musl" | "pc-windows-msvc"
        )
}
