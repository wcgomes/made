//! The events of the service, read on a thread of their own so that a slow
//! answer to a request loses none.

use std::io::{self, BufRead, Read};
use std::sync::mpsc::Sender;

use serde_json::Value;

use super::http::{Client, HttpError, MAX_ANSWER};
use super::worker::Input;

/// Begins to receive. It returns when the service has said that events come,
/// so that what is read after it misses none.
pub(super) fn begin(
    client: &Client,
    generation: u64,
    inputs: Sender<Input>,
) -> Result<(), HttpError> {
    let mut input = client.stream("/api/event")?;
    next(&mut input)?.ok_or(HttpError::Lost)?;
    std::thread::Builder::new()
        .name("opencode-events".into())
        .spawn(move || {
            while let Ok(Some(event)) = next(&mut input) {
                if inputs.send(Input::Event(generation, event)).is_err() {
                    return;
                }
            }
            let _ = inputs.send(Input::Lost(generation));
        })?;
    Ok(())
}

/// The next event; `None` at the end. One that is no JSON or too large ends
/// the stream, since the state is read afresh after that.
fn next(input: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut data = Vec::new();
    loop {
        let mut line = Vec::new();
        let room = MAX_ANSWER.saturating_sub(data.len()) as u64;
        input.take(room).read_until(b'\n', &mut line)?;
        if line.pop() != Some(b'\n') {
            return if line.is_empty() && data.is_empty() && room > 0 {
                Ok(None)
            } else {
                Err(io::ErrorKind::InvalidData.into())
            };
        }
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.is_empty() {
            if data.is_empty() {
                continue;
            }
            return Ok(Some(serde_json::from_slice(&data)?));
        }
        // Comments and other fields say nothing that is needed.
        if let Some(rest) = line.strip_prefix(b"data:") {
            data.extend_from_slice(rest);
            data.push(b'\n');
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_put_together_and_comments_skipped() {
        let mut input: &[u8] =
            b": heartbeat\n\ndata: {\"a\":\ndata: 1}\r\n\r\nid: 4\ndata: {}\n\ndata: {";
        assert_eq!(next(&mut input).unwrap().unwrap()["a"], 1);
        assert_eq!(next(&mut input).unwrap().unwrap(), serde_json::json!({}));
        assert!(next(&mut input).is_err(), "cut off");
        assert!(next(&mut &b""[..]).unwrap().is_none());
        assert!(next(&mut &b"data: no\n\n"[..]).is_err());
    }
}
