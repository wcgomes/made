//! The shape of the pointer over the page. The stream does not tell it, so
//! Chrome is asked at its own door: a question through the CLI would hold up
//! the agent's commands while a page hangs, and could cost it the page.

use super::*;

/// A function that tells the shape at a point of the page.
const SCRIPT: &str = include_str!("pointer_shape.js");
/// The least time between two questions.
const PACE: Duration = Duration::from_millis(50);
/// A page may change the shape in answer to the pointer: ask once more when it
/// has rested for this long.
const REST: Duration = Duration::from_millis(200);
/// How long Chrome may take to answer.
const ANSWER: Duration = Duration::from_secs(1);
const MAX_ANSWER: usize = 64 * 1024;

/// Where on the page `event` puts the pointer.
pub(super) fn pointer_place(event: &Value) -> Option<(f64, f64)> {
    let at = |side: &str| event[side].as_f64();
    (event["type"] == "input_mouse").then_some((at("x")?, at("y")?))
}

impl Watcher {
    /// Keep the shape for where the pointer is, until the other end of
    /// `places` is dropped.
    pub(super) fn follow_pointer(&self, places: &Receiver<(f64, f64)>) {
        let mut page = None;
        let mut moved = None;
        loop {
            let place = match moved {
                None => places.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(_) => places.recv_timeout(REST),
            };
            let place = match (place, moved) {
                (Ok(place), _) => {
                    let place = places.try_iter().last().unwrap_or(place);
                    moved = Some(place);
                    place
                }
                (Err(RecvTimeoutError::Timeout), Some(place)) => {
                    moved = None;
                    place
                }
                (Err(_), _) => return,
            };
            let shape = self.shape_at(&mut page, place).unwrap_or_default();
            if std::mem::replace(&mut *lock(&self.shared.pointer), shape) != shape {
                self.wake.wake();
            }
            std::thread::sleep(PACE);
        }
    }

    /// Ask the page on screen, over the connection of the last question if it
    /// still leads there.
    fn shape_at(
        &self,
        page: &mut Option<(String, WebSocket<Line>)>,
        place: (f64, f64),
    ) -> Option<egui::CursorIcon> {
        let target = {
            let state = lock(&self.shared.page);
            state.tabs.iter().find(|tab| tab.active)?.target.clone()
        };
        let mut socket = match page.take() {
            Some((known, socket)) if known == target => socket,
            _ => {
                let line = self.launcher.connect(Door::Chrome).ok()?;
                line.set_read_timeout(Some(ANSWER)).ok()?;
                let address = format!("ws://127.0.0.1/devtools/page/{target}");
                let mut socket = tungstenite::client(address, line).ok()?.0;
                // The page may answer anything.
                socket.set_config(|config| config.max_message_size = Some(MAX_ANSWER));
                socket
            }
        };
        let shape = ask(&mut socket, place)?;
        *page = Some((target, socket));
        Some(shape)
    }
}

fn ask(socket: &mut WebSocket<Line>, (x, y): (f64, f64)) -> Option<egui::CursorIcon> {
    let script = format!("({})({x}, {y})", SCRIPT.trim());
    let params = json!({"expression": script, "silent": true, "returnByValue": true});
    send(
        socket,
        &json!({"id": 1, "method": "Runtime.evaluate", "params": params}),
    )
    .ok()?;
    let deadline = Instant::now() + ANSWER;
    while Instant::now() < deadline {
        if let Message::Text(reply) = socket.read().ok()? {
            let reply: Value = serde_json::from_str(&reply).ok()?;
            if reply["id"] == 1 {
                return Some(icon(reply.pointer("/result/result/value")?.as_str()?));
            }
        }
    }
    None
}

/// The shape with this CSS name.
fn icon(name: &str) -> egui::CursorIcon {
    use egui::CursorIcon as Icon;
    match name {
        "none" => Icon::None,
        "context-menu" => Icon::ContextMenu,
        "help" => Icon::Help,
        "pointer" => Icon::PointingHand,
        "progress" => Icon::Progress,
        "wait" => Icon::Wait,
        "cell" => Icon::Cell,
        "crosshair" => Icon::Crosshair,
        "text" => Icon::Text,
        "vertical-text" => Icon::VerticalText,
        "alias" => Icon::Alias,
        "copy" => Icon::Copy,
        "move" => Icon::Move,
        "no-drop" => Icon::NoDrop,
        "not-allowed" => Icon::NotAllowed,
        "grab" => Icon::Grab,
        "grabbing" => Icon::Grabbing,
        "all-scroll" => Icon::AllScroll,
        "ew-resize" => Icon::ResizeHorizontal,
        "nesw-resize" => Icon::ResizeNeSw,
        "nwse-resize" => Icon::ResizeNwSe,
        "ns-resize" => Icon::ResizeVertical,
        "e-resize" => Icon::ResizeEast,
        "se-resize" => Icon::ResizeSouthEast,
        "s-resize" => Icon::ResizeSouth,
        "sw-resize" => Icon::ResizeSouthWest,
        "w-resize" => Icon::ResizeWest,
        "nw-resize" => Icon::ResizeNorthWest,
        "n-resize" => Icon::ResizeNorth,
        "ne-resize" => Icon::ResizeNorthEast,
        "col-resize" => Icon::ResizeColumn,
        "row-resize" => Icon::ResizeRow,
        "zoom-in" => Icon::ZoomIn,
        "zoom-out" => Icon::ZoomOut,
        _ => Icon::Default,
    }
}
