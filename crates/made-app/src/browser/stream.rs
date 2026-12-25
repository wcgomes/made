//! Follows a browser's presence and, while it is on screen, its page images.

use super::*;

/// How often a running browser is checked, and one that may be starting.
const PRESENCE_POLL: Duration = Duration::from_secs(1);
/// How long a browser that was asked for may take to appear.
const STARTING: Duration = Duration::from_secs(120);

/// What makes the watcher act.
pub(super) enum Signal {
    /// Something changed: look at the browser now.
    Look,
    /// The user's input for the page.
    Input(Value),
    /// Connect to the stream again.
    Restart,
    /// The connection of this number ended.
    StreamEnded(u64),
}

/// The stream's connection, read by one thread and written by two: a message
/// goes out whole.
#[derive(Clone)]
struct Connection {
    tcp: Arc<TcpStream>,
    writing: Arc<Mutex<()>>,
}

impl std::io::Read for Connection {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        (&*self.tcp).read(buffer)
    }
}

impl std::io::Write for Connection {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let _whole = lock(&self.writing);
        (&*self.tcp).write_all(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Follows the browser's presence and, while it is on screen, its stream.
pub(super) struct Watcher {
    pub(super) launcher: Launcher,
    /// The pages' titles and icons by target, as Chrome shows them on its tabs.
    pub(super) labels: Mutex<HashMap<String, PageLabel>>,
    /// The icons by address; `None` for one that cannot be shown.
    pub(super) icons: Mutex<HashMap<String, Option<SiteIcon>>>,
    pub(super) shared: Arc<Shared>,
    pub(super) signals: Sender<Signal>,
    pub(super) tasks: Sender<Task>,
    pub(super) wake: AppWake,
}

impl Watcher {
    pub(super) fn run(&self, signals: &Receiver<Signal>) {
        let mut starting: Option<Instant> = None;
        let mut connections = 0;
        let mut process = None;
        while !self.shared.stop.load(Ordering::Acquire) {
            if self.shared.wanted.swap(false, Ordering::AcqRel) {
                prepare_chrome(&self.launcher.chrome, &self.shared, &self.wake);
            }
            let port = self.port();
            if port.is_some() {
                // Another browser may have taken the place of the last unseen.
                let now = std::fs::read_to_string(self.launcher.folder.pid_file()).ok();
                if now.is_some() && now != process {
                    *lock(&self.shared.sizing) = Sizing::default();
                    process = now;
                }
            }
            self.set_running(port.is_some());
            if let Some(port) = port.filter(|_| self.watching()) {
                let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
                if let Ok(tcp) = TcpStream::connect_timeout(&address, Duration::from_secs(1)) {
                    // An error means the browser went away: look for it again.
                    connections += 1;
                    if self.stream(port, tcp, connections, signals) == Ok(true) {
                        // What the user did meanwhile waits for the next one.
                        continue;
                    }
                }
            }
            // Only a signal can start a browser that is not there.
            let poll = port.is_some() || starting.is_some_and(|since| since.elapsed() < STARTING);
            let signal = if poll {
                signals.recv_timeout(PRESENCE_POLL)
            } else {
                signals.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match signal {
                Ok(Signal::Look) => starting = Some(Instant::now()),
                Ok(_) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// The stream's port, while the browser runs.
    fn port(&self) -> Option<u16> {
        let text = std::fs::read_to_string(self.launcher.folder.port_file()).ok()?;
        let port = text.trim().parse().ok()?;
        if self.launcher.folder.is_alive() {
            return Some(port);
        }
        // It crashed: its Chrome must not stay, nor stand in the next one's way.
        self.launcher.folder.end_processes(&self.launcher.tools.cli);
        None
    }

    fn watching(&self) -> bool {
        self.shared.watching.load(Ordering::Acquire) > 0
            && !self.shared.stop.load(Ordering::Acquire)
    }

    fn set_running(&self, running: bool) {
        let mut page = lock(&self.shared.page);
        if page.running == running {
            return;
        }
        page.running = running;
        if !running {
            // It is opened again after a download.
            let url = if page.repair.is_some() {
                std::mem::take(&mut page.url)
            } else {
                String::new()
            };
            *page = PageState {
                url,
                repair: page.repair,
                busy: page.busy,
                error: page.error.take(),
                notice: page.notice.take(),
                setup: page.setup,
                ..PageState::default()
            };
            lock(&self.shared.frame).1 = None;
            *lock(&self.shared.sizing) = Sizing::default();
        }
        drop(page);
        self.wake.wake();
        if running {
            let _ = self.tasks.send(Task::CheckStart);
            self.launcher.chrome.update_if_due();
        }
    }

    /// Show the page until nobody watches it any more or the browser ends.
    /// Returns whether to connect again at once.
    fn stream(
        &self,
        port: u16,
        tcp: TcpStream,
        number: u64,
        signals: &Receiver<Signal>,
    ) -> Result<bool, String> {
        let text = |error: &dyn std::fmt::Display| error.to_string();
        tcp.set_nodelay(true).map_err(|error| text(&error))?;
        tcp.set_read_timeout(Some(Duration::from_secs(2)))
            .map_err(|error| text(&error))?;
        let connection = Connection {
            tcp: Arc::new(tcp),
            writing: Arc::default(),
        };
        let (mut reader, _) = tungstenite::client(
            format!("ws://127.0.0.1:{port}/?pacing=ack&maxFps=60"),
            connection.clone(),
        )
        .map_err(|error| text(&error))?;
        connection
            .tcp
            .set_read_timeout(None)
            .map_err(|error| text(&error))?;
        let mut writer = WebSocket::from_raw_socket(connection.clone(), Role::Client, None);
        let (ended, end) = mpsc::channel::<()>();
        let mut again = false;
        std::thread::scope(|scope| {
            scope.spawn(move || self.follow_titles(&end));
            scope.spawn(move || {
                self.read_stream(&mut reader);
                lock(&self.shared.sizing).disconnect();
                let _ = self.signals.send(Signal::StreamEnded(number));
            });
            while self.watching() {
                match signals.recv() {
                    Ok(Signal::Input(event)) if send(&mut writer, &event).is_ok() => {}
                    Ok(Signal::Look) => {}
                    Ok(Signal::StreamEnded(ended)) if ended != number => {}
                    Ok(Signal::Restart) => {
                        again = true;
                        break;
                    }
                    Ok(Signal::Input(_) | Signal::StreamEnded(_)) | Err(_) => break,
                }
            }
            drop(ended);
            let _ = connection.tcp.shutdown(Shutdown::Both);
        });
        Ok(again)
    }

    fn read_stream(&self, socket: &mut WebSocket<Connection>) {
        let mut given = GivenSize::default();
        lock(&self.shared.sizing).disconnect();
        loop {
            match socket.read() {
                Ok(Message::Text(message)) => {
                    let message: Value = serde_json::from_str(&message).unwrap_or_default();
                    if message["type"] == "frame" {
                        // The browser prepares the next one meanwhile.
                        let ack = json!({"type": "ack", "seq": message["seq"]});
                        if send(socket, &ack).is_err() {
                            return;
                        }
                    }
                    self.receive(&message, &mut given);
                }
                Ok(Message::Close(_)) | Err(_) => return,
                Ok(_) => {}
            }
        }
    }

    /// Apply one stream message, if it is a known one.
    fn receive(&self, message: &Value, given: &mut GivenSize) -> Option<()> {
        if let Some(size) = told_size(message) {
            if lock(&self.shared.sizing).tell(size) {
                self.wake.wake();
            }
        }
        if given.note(message) {
            let signals = self.signals.clone();
            std::thread::spawn(move || {
                std::thread::sleep(RESTART_AFTER);
                let _ = signals.send(Signal::Restart);
            });
        }
        match message["type"].as_str()? {
            "frame" => {
                let size = egui::vec2(
                    message.pointer("/metadata/deviceWidth")?.as_f64()? as f32,
                    message.pointer("/metadata/deviceHeight")?.as_f64()? as f32,
                );
                if let Some(mut image) = message["data"].as_str().and_then(decode_frame) {
                    let size = given.crop(&mut image, size);
                    let mut frame = lock(&self.shared.frame);
                    frame.0 += 1;
                    frame.1 = Some(Arc::new(image));
                    drop(frame);
                    let mut page = lock(&self.shared.page);
                    page.size = size;
                    if page.repair.take().is_some() {
                        // The agent got a Chrome to start after all.
                        page.error = None;
                        self.launcher.failed.store(false, Ordering::Release);
                    }
                    drop(page);
                    self.wake.wake();
                }
                Some(())
            }
            "url" => {
                if given.is_narrow() {
                    let shared = Arc::clone(&self.shared);
                    let signals = self.signals.clone();
                    let before = lock(&shared.frame).0;
                    std::thread::spawn(move || {
                        std::thread::sleep(IMAGE_LATE);
                        if lock(&shared.frame).0 == before {
                            let _ = signals.send(Signal::Restart);
                        }
                    });
                }
                self.set_url(message["url"].as_str()?, true);
                None
            }
            "tabs" => {
                let tabs = message["tabs"].as_array()?;
                let id = |tabs: &[PageTab]| {
                    let active = tabs.iter().find(|tab| tab.active);
                    active.map(|tab| tab.id.clone())
                };
                let before = id(&lock(&self.shared.page).tabs);
                let listed: Vec<PageTab> = tabs.iter().filter_map(page_tab).collect();
                let switched = before.is_some() && before != id(&listed);
                if let Some(tab) = id(&listed) {
                    lock(&self.shared.sizing).show_tab(&tab);
                }
                self.set_tabs(listed);
                let active = tabs.iter().find(|tab| tab["active"] == true)?;
                self.set_url(active["url"].as_str()?, switched);
                None
            }
            _ => None,
        }
    }
}

pub(super) fn send<S: std::io::Read + std::io::Write>(
    socket: &mut WebSocket<S>,
    value: &Value,
) -> Result<(), String> {
    socket
        .send(Message::text(value.to_string()))
        .map_err(|error| error.to_string())
}

pub(super) fn decode_frame(data: &str) -> Option<egui::ColorImage> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    let image = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)
        .ok()?
        .into_rgb8();
    let size = [image.width() as usize, image.height() as usize];
    Some(egui::ColorImage::from_rgb(size, image.as_raw()))
}
