//! The browser's own tabs: their titles and icons as Chrome shows them.

use super::*;

/// How often the titles of the pages on screen are read.
pub(super) const TITLE_POLL: Duration = Duration::from_secs(1);
/// How long an icon may take, and its pixels per side.
pub(super) const ICON_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const ICON_PIXELS: u32 = 32;
/// Icons kept, for pages that change theirs all the time.
pub(super) const MAX_ICONS: usize = 64;

impl Watcher {
    /// Ask the CLI where Chrome listens. A frozen browser never answers, so the
    /// question is dropped at `end`; asking must not start one that ended.
    pub(super) fn chrome_address(&self, end: &Receiver<()>) -> Option<SocketAddr> {
        if self.shared.stop.load(Ordering::Acquire) || !self.launcher.folder.is_alive() {
            return None;
        }
        let mut asked = self
            .launcher
            .command(&["get", "cdp-url"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        while matches!(asked.try_wait(), Ok(None)) {
            if end.recv_timeout(Duration::from_millis(20)) == Err(RecvTimeoutError::Disconnected) {
                let _ = asked.kill();
                break;
            }
        }
        let output = asked.wait_with_output().ok()?;
        cdp_address(&String::from_utf8_lossy(&output.stdout))
    }

    /// Keep the tabs' titles as the pages set them, until `end` is dropped. The
    /// stream's list has them only as they were when a command ended.
    pub(super) fn follow_titles(&self, end: &Receiver<()>) {
        let mut address = None;
        let mut wait = Duration::ZERO;
        while matches!(end.recv_timeout(wait), Err(RecvTimeoutError::Timeout)) {
            wait = TITLE_POLL;
            if address.is_none() {
                address = self.chrome_address(end);
            }
            let Some(from) = address else {
                continue;
            };
            let Ok(pages) = listed_pages(from) else {
                continue;
            };
            // The titles do not wait for the icons.
            for load in [false, true] {
                let labels = pages
                    .iter()
                    .map(|page| {
                        let icon = page.icon.as_deref();
                        let label = PageLabel {
                            title: page.title.clone(),
                            icon: icon.and_then(|icon| self.icon(icon, page, load, from, end)),
                        };
                        (page.target.clone(), label)
                    })
                    .collect();
                let mut page = lock(&self.shared.page);
                let before = page.tabs.clone();
                label_tabs(&mut page.tabs, &labels);
                let changed = page.tabs != before;
                drop(page);
                *lock(&self.labels) = labels;
                if changed {
                    self.wake.wake();
                }
            }
        }
    }

    /// The icon at `address`, loaded if `load` says so and it is not known.
    pub(super) fn icon(
        &self,
        address: &str,
        page: &ListedPage,
        load: bool,
        chrome: SocketAddr,
        end: &Receiver<()>,
    ) -> Option<SiteIcon> {
        if let Some(known) = lock(&self.icons).get(address) {
            return known.clone();
        }
        if !load {
            return None;
        }
        let bytes = if address.starts_with("data:") {
            crate::rendered_images::data_address_bytes(address)
        } else {
            load_icon(chrome, &page.target, address, end)
        };
        let icon = bytes
            .and_then(|bytes| crate::rendered_images::site_icon(bytes, ICON_PIXELS))
            .map(|image| SiteIcon {
                address: address.into(),
                image: Arc::new(image),
            });
        let mut icons = lock(&self.icons);
        if icons.len() >= MAX_ICONS {
            icons.clear();
        }
        icons.insert(address.to_owned(), icon.clone());
        icon
    }

    pub(super) fn set_tabs(&self, mut tabs: Vec<PageTab>) {
        label_tabs(&mut tabs, &lock(&self.labels));
        let mut page = lock(&self.shared.page);
        if page.tabs != tabs {
            page.tabs = tabs;
            drop(page);
            self.wake.wake();
        }
    }

    /// `arrived` tells a page that was reached, or another tab, from an entry
    /// of the tab list, which also names an address that failed.
    pub(super) fn set_url(&self, url: &str, arrived: bool) {
        let mut page = lock(&self.shared.page);
        if !arrived && page.reported == url {
            // The tab list may repeat the old address after a failed one.
            return;
        }
        url.clone_into(&mut page.reported);
        // Chrome's own page for a failed address, which has its own message.
        let failed = url.starts_with("chrome-error:");
        let moved = page.url.trim_end_matches('/') != url.trim_end_matches('/');
        let shown = page.error.is_some();
        if !failed && (arrived || !shown) && (moved || shown) {
            url.clone_into(&mut page.url);
            // An older failure says nothing about this page.
            page.error = None;
            drop(page);
            self.wake.wake();
        }
    }
}

pub(super) fn label_tabs(tabs: &mut [PageTab], labels: &HashMap<String, PageLabel>) {
    for tab in tabs {
        let label = labels.get(&tab.target);
        let title = label.map_or(&tab.title, |label| &label.title);
        tab.title = tab_title(title, &tab.url);
        tab.icon = label.and_then(|label| label.icon.clone());
    }
}

/// One page of Chrome's own list.
pub(super) struct ListedPage {
    pub(super) target: String,
    pub(super) title: String,
    /// The address of its icon.
    pub(super) icon: Option<String>,
}

/// Load an icon through its page, so that it comes from Chrome's cache, with
/// the page's sign-ins, and Made itself connects to no site.
pub(super) fn load_icon(
    address: SocketAddr,
    target: &str,
    icon: &str,
    end: &Receiver<()>,
) -> Option<Vec<u8>> {
    const LIMIT: usize = 1024 * 1024;
    let tcp = TcpStream::connect_timeout(&address, Duration::from_secs(1)).ok()?;
    tcp.set_read_timeout(Some(Duration::from_secs(1))).ok()?;
    let page = format!("ws://{address}/devtools/page/{target}");
    let (mut socket, _) = tungstenite::client(page, tcp).ok()?;
    // Short from here on, so that `end` is noticed.
    let wait = Some(Duration::from_millis(100));
    socket.get_ref().set_read_timeout(wait).ok()?;
    let deadline = Instant::now() + ICON_TIMEOUT;
    let mut call = |id: u32, method: &str, params: Value| -> Option<Value> {
        let call = json!({"id": id, "method": method, "params": params});
        send(&mut socket, &call).ok()?;
        while Instant::now() < deadline && end.try_recv() != Err(mpsc::TryRecvError::Disconnected) {
            match socket.read() {
                Ok(Message::Text(reply)) => {
                    let mut reply: Value = serde_json::from_str(&reply).ok()?;
                    if reply["id"] == id {
                        return Some(reply["result"].take());
                    }
                }
                Err(tungstenite::Error::Io(error))
                    if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Ok(_) => {}
                Err(_) => return None,
            }
        }
        None
    };
    let options = json!({"disableCache": false, "includeCredentials": true});
    let loaded = call(
        1,
        "Network.loadNetworkResource",
        json!({"frameId": target, "url": icon, "options": options}),
    )?;
    let stream = loaded.pointer("/resource/stream")?.as_str()?.to_owned();
    let mut bytes = Vec::new();
    for id in 2.. {
        let part = call(id, "IO.read", json!({"handle": stream, "size": 256 * 1024}))?;
        let data = part["data"].as_str()?;
        if part["base64Encoded"] == true {
            let data = base64::engine::general_purpose::STANDARD.decode(data);
            bytes.extend(data.ok()?);
        } else {
            bytes.extend(data.as_bytes());
        }
        if bytes.len() > LIMIT {
            return None;
        }
        if part["eof"] == true || data.is_empty() {
            break;
        }
    }
    Some(bytes)
}

/// What a tab is called: the page's title, else its address without the scheme.
pub(super) fn tab_title(title: &str, url: &str) -> String {
    if url.is_empty() || url == "about:blank" || url.starts_with("chrome://newtab") {
        return "New tab".to_owned();
    }
    if !title.trim().is_empty() {
        return title.trim().to_owned();
    }
    let address = url.split_once("://").map_or(url, |(_, address)| address);
    address.trim_end_matches('/').to_owned()
}

/// The address in Chrome's `ws://127.0.0.1:1234/devtools/…`, if it is local.
pub(super) fn cdp_address(url: &str) -> Option<SocketAddr> {
    let address = url.trim().strip_prefix("ws://")?.split('/').next()?;
    let address: SocketAddr = address.parse().ok()?;
    address.ip().is_loopback().then_some(address)
}

/// Ask Chrome for its pages.
pub(super) fn listed_pages(address: SocketAddr) -> std::io::Result<Vec<ListedPage>> {
    const LIMIT: usize = 4 * 1024 * 1024;
    let tcp = TcpStream::connect_timeout(&address, Duration::from_secs(1))?;
    tcp.set_read_timeout(Some(Duration::from_secs(1)))?;
    let mut tcp = BufReader::new(tcp);
    write!(
        tcp.get_mut(),
        "GET /json/list HTTP/1.1\r\nHost: {address}\r\n\r\n"
    )?;
    // Chrome keeps the connection open: only the length tells the end.
    let mut length = 0;
    loop {
        let mut line = String::new();
        if tcp.by_ref().take(8192).read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0; length.min(LIMIT)];
    tcp.read_exact(&mut body)?;
    let pages: Vec<Value> = serde_json::from_slice(&body)?;
    let text = |page: &Value, key: &str| page[key].as_str().map(str::to_owned);
    Ok(pages
        .iter()
        .filter_map(|page| {
            Some(ListedPage {
                target: text(page, "id")?,
                title: text(page, "title")?,
                icon: text(page, "faviconUrl"),
            })
        })
        .collect())
}

/// A tab of the stream's list. Its id becomes a CLI argument.
pub(super) fn page_tab(tab: &Value) -> Option<PageTab> {
    let id = tab["tabId"].as_str()?;
    let number = id.strip_prefix('t')?;
    if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let text = |key: &str| tab[key].as_str().unwrap_or_default().to_owned();
    Some(PageTab {
        id: id.to_owned(),
        target: text("targetId"),
        title: text("title"),
        url: text("url"),
        icon: None,
        active: tab["active"] == true,
    })
}
