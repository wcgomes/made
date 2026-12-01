//! Bounded remote-image fetcher contract (git-discard-and-rich-preview task
//! G1.1, requirement `Images in rendered documents`).
//!
//! The fetcher is an outbound network boundary reached by untrusted documents,
//! so these tests only ever talk to loopback servers started here. A name is
//! resolved by an injected resolver and a loopback address is let through by an
//! injected policy; both seams exist only in this test binary: the module under
//! test is compiled into it by path with `cfg(test)` on, and the library build
//! of the same file has no seam at all (`the_seam_is_compiled_only_into_tests`).
//! Nothing here requests a real host.

#![cfg(feature = "desktop")]

#[path = "../src/image_fetch.rs"]
mod harness;

#[path = "../../made-app/tests/bounded_child/mod.rs"]
mod bounded_child;

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use harness::seam::{fetch_trusting, fetch_with as fetch_seam, redirect_target};
use harness::{
    address_allowed, check_url, port_allowed, FetchError, Fetched, DEADLINE, MAX_BODY_BYTES,
    MAX_DOWNLOAD_BYTES, MAX_LOOKUPS, MAX_REDIRECTS, MAX_URL_BYTES, USER_AGENT,
};

const LOOPBACK: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);

// ---------------------------------------------------------------------------
// Test server

struct Request {
    line: String,
    headers: Vec<(String, String)>,
}

impl Request {
    fn path(&self) -> &str {
        self.line.split(' ').nth(1).unwrap_or("")
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

struct Server {
    addr: SocketAddr,
    connections: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<Arc<Request>>>>,
    stop: Arc<AtomicBool>,
}

fn read_request(stream: &TcpStream) -> Option<Request> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    if line.is_empty() {
        return None;
    }
    let mut headers = Vec::new();
    loop {
        let mut header = String::new();
        reader.read_line(&mut header).ok()?;
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        let (name, value) = header.split_once(':')?;
        headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
    }
    Some(Request {
        line: line.trim_end().to_owned(),
        headers,
    })
}

impl Server {
    /// A server that reads one request per connection and hands it to
    /// `handler` together with the stream to answer on.
    fn http(handler: impl Fn(&Request, &mut TcpStream) + Send + Sync + 'static) -> Server {
        Server::start(move |stream, requests| {
            if let Some(request) = read_request(stream) {
                // Recorded before the answer, so a client that has its answer
                // finds the request already counted.
                let request = Arc::new(request);
                requests.lock().unwrap().push(request.clone());
                handler(&request, stream);
            }
        })
    }

    /// A server that answers without reading the request first.
    fn raw(handler: impl Fn(&mut TcpStream) + Send + Sync + 'static) -> Server {
        Server::start(move |stream, _| handler(stream))
    }

    fn start(
        handler: impl Fn(&mut TcpStream, &Mutex<Vec<Arc<Request>>>) + Send + Sync + 'static,
    ) -> Server {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let connections = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let handler = Arc::new(handler);
        {
            let connections = connections.clone();
            let requests = requests.clone();
            let stop = stop.clone();
            thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(mut stream) = stream else { continue };
                    connections.fetch_add(1, Ordering::SeqCst);
                    let handler = handler.clone();
                    let requests = requests.clone();
                    thread::spawn(move || handler(&mut stream, &requests));
                }
            });
        }
        Server {
            addr,
            connections,
            requests,
            stop,
        }
    }

    /// URL on the name `img.test`, which the test resolver maps to loopback.
    fn url(&self, path: &str) -> String {
        format!("http://img.test:{}{path}", self.addr.port())
    }

    fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }

    fn requests_seen(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
    }
}

/// The bytes of a response with a body of known length.
fn render_response(status: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut head = format!("HTTP/1.1 {status}\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!(
        "Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    ));
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

fn respond(stream: &mut TcpStream, status: &str, headers: &[(&str, &str)], body: &[u8]) {
    let _ = stream.write_all(&render_response(status, headers, body));
}

fn ok(stream: &mut TcpStream, body: &[u8]) {
    respond(stream, "200 OK", &[("Content-Type", "image/png")], body);
}

fn redirect(stream: &mut TcpStream, status: u16, location: &str) {
    respond(
        stream,
        &format!("{status} Redirect"),
        &[("Location", location)],
        b"",
    );
}

// ---------------------------------------------------------------------------
// Seam helpers

/// The test resolver: every `*.test` name is the loopback server.
fn resolve_test_names(host: &str) -> std::io::Result<Vec<IpAddr>> {
    if host.ends_with(".test") {
        Ok(vec![LOOPBACK])
    } else {
        Err(std::io::Error::other("unknown name"))
    }
}

/// The production policy with the loopback test server treated as public.
fn loopback_is_public(ip: IpAddr) -> bool {
    ip == LOOPBACK || address_allowed(ip)
}

/// A document budget no test is expected to reach.
const BUDGET: u64 = MAX_DOWNLOAD_BYTES;

/// A deadline that only a machine far slower than any developer's reaches, for
/// the tests that move tens of megabytes.
const SLOW_MACHINE: Duration = Duration::from_secs(120);

fn fetch_with(
    url: &str,
    resolve: impl Fn(&str) -> std::io::Result<Vec<IpAddr>> + Send + Sync + 'static,
    allow: impl Fn(IpAddr) -> bool + Send + Sync + 'static,
    deadline: Duration,
) -> Result<Vec<u8>, FetchError> {
    fetch_seam(url, resolve, allow, deadline, BUDGET).result
}

fn fetch(url: &str) -> Result<Vec<u8>, FetchError> {
    harness::fetch(url, BUDGET).result
}

fn get_counted(url: &str, deadline: Duration, budget: u64) -> Fetched {
    fetch_seam(
        url,
        resolve_test_names,
        loopback_is_public,
        deadline,
        budget,
    )
}

fn get(url: &str) -> Result<Vec<u8>, FetchError> {
    get_counted(url, DEADLINE, BUDGET).result
}

fn get_within(url: &str, deadline: Duration) -> Result<Vec<u8>, FetchError> {
    get_counted(url, deadline, BUDGET).result
}

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

// ---------------------------------------------------------------------------
// URL rejection

#[test]
fn url_with_user_information_is_never_requested() {
    for url in [
        "http://user@img.test/a.png",
        "https://user:secret@img.test/a.png",
        "http://:secret@img.test/a.png",
        "http://@img.test/a.png",
        "http://:@img.test/a.png",
        "http://img.test%40evil.test@img.test/a.png",
        "http:\\\\user@img.test/a.png",
    ] {
        assert!(
            matches!(check_url(url), Err(FetchError::InvalidUrl(_))),
            "{url:?} carries user information"
        );
    }
}

#[test]
fn url_with_control_whitespace_or_bidi_characters_is_never_requested() {
    for bad in [
        '\u{0}', '\u{7}', '\t', '\n', '\r', '\u{1b}', '\u{7f}', '\u{85}', ' ', '\u{a0}',
        '\u{2028}', '\u{3000}', '\u{200e}', '\u{200f}', '\u{202a}', '\u{202e}', '\u{2066}',
        '\u{2069}', '\u{61c}',
    ] {
        for url in [
            format!("http://img.test/a{bad}b.png"),
            format!("http://img{bad}.test/a.png"),
            format!("{bad}http://img.test/a.png"),
            format!("http://img.test/a.png{bad}"),
        ] {
            assert!(
                matches!(check_url(&url), Err(FetchError::InvalidUrl(_))),
                "{url:?} holds a forbidden character"
            );
        }
    }
}

#[test]
fn url_longer_than_2048_bytes_is_never_requested() {
    let prefix = "http://img.test/";
    let at_limit = format!("{prefix}{}", "a".repeat(MAX_URL_BYTES - prefix.len()));
    assert_eq!(at_limit.len(), MAX_URL_BYTES);
    assert_eq!(check_url(&at_limit), Ok(()));
    let over = format!("{at_limit}a");
    assert!(matches!(check_url(&over), Err(FetchError::InvalidUrl(_))));
    // Bytes, not characters: 1025 two-byte characters pass 1025 characters.
    let wide = format!("{prefix}{}", "\u{e9}".repeat(1025));
    assert!(wide.chars().count() < MAX_URL_BYTES && wide.len() > MAX_URL_BYTES);
    assert!(matches!(check_url(&wide), Err(FetchError::InvalidUrl(_))));
}

#[test]
fn only_http_and_https_urls_are_requested() {
    for url in [
        "file:///etc/hosts",
        "ftp://img.test/a.png",
        "data:image/png;base64,AAAA",
        "javascript:alert(1)",
        "gopher://img.test/",
        "ws://img.test/",
        "blob:http://img.test/1",
        "//img.test/a.png",
        "img/a.png",
        "/a.png",
        "C:\\Windows\\x.png",
        "",
        "http:",
        "http://",
    ] {
        assert!(check_url(url).is_err(), "{url:?} must not be requested");
    }
    for url in [
        "http://img.test/a.png",
        "https://img.test/a.png",
        "HTTPS://IMG.TEST/a.png",
        "https://img.test:8443/a.png?x=1#fragment",
        "http://[2606:4700:4700::1111]/a.png",
        "http://8.8.8.8/a.png",
    ] {
        assert_eq!(check_url(url), Ok(()), "{url:?} is an ordinary image URL");
    }
}

// ---------------------------------------------------------------------------
// Address policy

#[test]
fn address_policy_refuses_every_not_globally_reachable_range() {
    let refused = [
        // The cases of the task, one per registry range.
        "127.0.0.1",
        "0.0.0.0",
        "10.0.0.5",
        "100.64.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "192.0.0.1",
        "192.0.2.1",
        "192.168.1.1",
        "198.18.0.1",
        "198.51.100.1",
        "203.0.113.1",
        "224.0.0.1",
        "240.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "fe80::1",
        "fec0::1",
        "fc00::1",
        "2001:db8::1",
        "ff02::1",
        "::ffff:192.168.1.1",
        "64:ff9b::a00:1",
        "2002:c0a8:101::1",
        // Both ends of each IPv4 range.
        "0.0.0.1",
        "0.255.255.255",
        "10.255.255.255",
        "100.127.255.255",
        "127.255.255.254",
        "169.254.0.1",
        "172.31.255.255",
        "192.0.0.9",
        "192.0.0.255",
        "192.0.2.255",
        "192.88.99.1",
        "192.168.255.255",
        "198.19.255.255",
        "198.51.100.255",
        "203.0.113.255",
        "224.0.0.251",
        "239.255.255.250",
        "240.0.0.0",
        "255.255.255.254",
        // IPv6 special-purpose and reserved ranges.
        "::2",
        "::192.168.1.1",
        "::ffff:127.0.0.1",
        "::ffff:0.0.0.0",
        "::ffff:10.0.0.1",
        "::ffff:169.254.169.254",
        "::ffff:0:192.168.1.1",
        "64:ff9b::7f00:1",
        "64:ff9b::c0a8:101",
        "64:ff9b::a9fe:a9fe",
        "64:ff9b:1::1",
        "64:ff9b:1::a00:1",
        "100::1",
        "100:0:0:1::1",
        "2001::1",
        "2001:0:4136:e378:8000:63bf:3fff:fdd2",
        "2001:1::1",
        "2001:2::1",
        "2001:10::1",
        "2001:20::1",
        "2001:1ff:ffff::1",
        "2001:db8:ffff::1",
        "3fff::1",
        "3fff:fff:ffff::1",
        "5f00::1",
        "fc00::",
        "fd12:3456:789a::1",
        "fdff:ffff::1",
        "fe80::abcd",
        "febf::1",
        "fec0::",
        "fecf::1",
        "feff:ffff::1",
        "ff00::1",
        "ff0e::1",
        "2002:7f00:1::",
        "2002:a00:1::1",
        "2002:a9fe:a9fe::1",
        "2002:c0a8:101::",
        "2002:0:0::1",
        "1000::1",
        "4000::1",
        "8000::1",
    ];
    for text in refused {
        assert!(!address_allowed(ip(text)), "{text} must not be contacted");
    }

    let allowed = [
        "1.1.1.1",
        "8.8.8.8",
        "93.184.216.34",
        "9.255.255.255",
        "11.0.0.1",
        "100.63.255.255",
        "100.128.0.1",
        "126.255.255.255",
        "128.0.0.1",
        "169.253.255.255",
        "169.255.0.1",
        "172.15.255.255",
        "172.32.0.1",
        "191.255.255.255",
        "192.0.1.1",
        "192.0.3.1",
        "192.88.98.1",
        "192.88.100.1",
        "192.167.255.255",
        "192.169.0.1",
        "198.17.255.255",
        "198.20.0.1",
        "198.51.99.255",
        "198.51.101.1",
        "203.0.112.255",
        "203.0.114.1",
        "223.255.255.255",
        "2606:4700:4700::1111",
        "2001:4860:4860::8888",
        "2a00:1450:4001:81b::200e",
        "2001:200::1",
        "2001:db7::1",
        "2001:db9::1",
        "2620:fe::fe",
        "2400:cb00::1",
        "::ffff:8.8.8.8",
        "64:ff9b::808:808",
        "2002:808:808::1",
        "2002:5db8:d822::1",
    ];
    for text in allowed {
        assert!(address_allowed(ip(text)), "{text} is globally reachable");
    }
}

#[test]
fn address_policy_refuses_every_ipv4_in_each_refused_range() {
    // Exhaustive over the second octet for the /8 and /16 style ranges, so a
    // mask typo anywhere in a range is caught, not only at its ends.
    for second in 0..=255u8 {
        assert!(!address_allowed(IpAddr::V4(Ipv4Addr::new(
            10, second, 1, 1
        ))));
        assert!(!address_allowed(IpAddr::V4(Ipv4Addr::new(
            127, second, 1, 1
        ))));
        assert!(!address_allowed(IpAddr::V4(Ipv4Addr::new(0, second, 1, 1))));
        assert!(!address_allowed(IpAddr::V4(Ipv4Addr::new(
            169, 254, second, 1
        ))));
        assert!(!address_allowed(IpAddr::V4(Ipv4Addr::new(
            192, 168, second, 1
        ))));
        assert_eq!(
            address_allowed(IpAddr::V4(Ipv4Addr::new(172, second, 1, 1))),
            !(16..=31).contains(&second),
            "172.{second}.1.1"
        );
        assert_eq!(
            address_allowed(IpAddr::V4(Ipv4Addr::new(100, second, 1, 1))),
            !(64..=127).contains(&second),
            "100.{second}.1.1"
        );
        assert_eq!(
            address_allowed(IpAddr::V4(Ipv4Addr::new(198, second, 1, 1))),
            !(18..=19).contains(&second),
            "198.{second}.1.1"
        );
    }
    for first in 224..=255u8 {
        assert!(!address_allowed(IpAddr::V4(Ipv4Addr::new(first, 1, 1, 1))));
    }
}

#[test]
fn address_policy_refuses_ipv4_mapped_nat64_and_6to4_forms_of_every_refused_ipv4() {
    for refused in [
        Ipv4Addr::new(127, 0, 0, 1),
        Ipv4Addr::new(10, 1, 2, 3),
        Ipv4Addr::new(172, 16, 5, 5),
        Ipv4Addr::new(192, 168, 0, 1),
        Ipv4Addr::new(169, 254, 169, 254),
        Ipv4Addr::new(100, 64, 0, 1),
        Ipv4Addr::new(198, 18, 0, 1),
        Ipv4Addr::new(0, 0, 0, 0),
        Ipv4Addr::new(224, 0, 0, 1),
        Ipv4Addr::new(255, 255, 255, 255),
    ] {
        let o = refused.octets();
        let hi = u16::from_be_bytes([o[0], o[1]]);
        let lo = u16::from_be_bytes([o[2], o[3]]);
        let mapped = Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, hi, lo);
        let nat64 = Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, hi, lo);
        let sixto4 = Ipv6Addr::new(0x2002, hi, lo, 0, 0, 0, 0, 1);
        for form in [mapped, nat64, sixto4] {
            assert!(
                !address_allowed(IpAddr::V6(form)),
                "{form} embeds {refused}"
            );
        }
    }
    for public in [Ipv4Addr::new(8, 8, 8, 8), Ipv4Addr::new(93, 184, 216, 34)] {
        let o = public.octets();
        let hi = u16::from_be_bytes([o[0], o[1]]);
        let lo = u16::from_be_bytes([o[2], o[3]]);
        for form in [
            Ipv6Addr::new(0, 0, 0, 0, 0, 0xffff, hi, lo),
            Ipv6Addr::new(0x64, 0xff9b, 0, 0, 0, 0, hi, lo),
            Ipv6Addr::new(0x2002, hi, lo, 0, 0, 0, 0, 1),
        ] {
            assert!(address_allowed(IpAddr::V6(form)), "{form} embeds {public}");
        }
    }
}

#[test]
fn literal_addresses_are_refused_without_a_connection() {
    let server = Server::http(|_, stream| ok(stream, b"secret"));
    let port = server.addr.port();
    for host in [
        "127.0.0.1",
        "0.0.0.0",
        "2130706433",
        "0x7f.1",
        "0177.0.0.1",
        "127.1",
        "[::1]",
        "[::ffff:127.0.0.1]",
        "[::ffff:7f00:1]",
        "[64:ff9b::7f00:1]",
        "[2002:7f00:1::]",
        "[::]",
    ] {
        let url = format!("http://{host}:{port}/a.png");
        assert_eq!(fetch(&url), Err(FetchError::AddressRefused), "{url}");
    }
    assert_eq!(server.connections(), 0, "a refused address was connected");
}

#[test]
fn spec_scenario_literal_addresses_on_default_ports_are_refused() {
    for url in [
        "http://127.0.0.1/a.png",
        "http://169.254.169.254/latest",
        "http://10.0.0.5/a.png",
        "http://100.64.0.1/a.png",
        "http://198.18.0.1/a.png",
        "http://[::1]/a.png",
        "http://[::ffff:192.168.1.1]/a.png",
        "http://[64:ff9b::a00:1]/a.png",
        "http://[2002:c0a8:101::1]/a.png",
        "http://[fc00::1]/a.png",
        "https://[fe80::1]/a.png",
        "http://[fec0::1]/a.png",
    ] {
        assert_eq!(fetch(url), Err(FetchError::AddressRefused), "{url}");
    }
}

#[test]
fn name_resolving_only_to_refused_addresses_fails_without_a_connection() {
    let server = Server::http(|_, stream| ok(stream, b"secret"));
    let calls = Arc::new(AtomicUsize::new(0));
    for answer in [
        vec!["192.168.1.10"],
        vec!["127.0.0.1", "::1"],
        vec!["10.0.0.5", "169.254.169.254", "fc00::1"],
        vec!["::ffff:192.168.1.1"],
        vec!["64:ff9b::a00:1"],
    ] {
        let answer: Vec<IpAddr> = answer.into_iter().map(ip).collect();
        let counted = calls.clone();
        let result = fetch_with(
            &server.url("/a.png"),
            move |_| {
                counted.fetch_add(1, Ordering::SeqCst);
                Ok(answer.clone())
            },
            address_allowed,
            DEADLINE,
        );
        assert_eq!(result, Err(FetchError::AddressRefused));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 5);
    assert_eq!(server.connections(), 0);
}

#[test]
fn a_name_that_does_not_resolve_fails() {
    let result = fetch_with(
        "http://nowhere.invalid/a.png",
        |_| Err(std::io::Error::other("no such name")),
        loopback_is_public,
        DEADLINE,
    );
    assert!(matches!(result, Err(FetchError::Resolve(_))), "{result:?}");
    let empty = fetch_with(
        "http://nowhere.invalid/a.png",
        |_| Ok(Vec::new()),
        loopback_is_public,
        DEADLINE,
    );
    assert!(matches!(empty, Err(FetchError::Resolve(_))), "{empty:?}");
}

#[test]
fn only_the_address_that_passed_the_check_is_connected() {
    let server = Server::http(|_, stream| ok(stream, b"image"));
    // The first answer is refused; if the fetcher connected to it, the request
    // would never reach the server.
    let body = fetch_with(
        &server.url("/a.png"),
        |_| Ok(vec![ip("10.0.0.5"), ip("192.168.1.10"), LOOPBACK]),
        loopback_is_public,
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(body, b"image");
    assert_eq!(server.requests_seen(), 1);
}

#[test]
fn the_connection_goes_to_the_resolved_address_and_the_host_header_keeps_the_name() {
    let server = Server::http(|_, stream| ok(stream, b"image"));
    let port = server.addr.port();
    let body = get(&server.url("/a.png")).unwrap();
    assert_eq!(body, b"image");
    let requests = server.requests.lock().unwrap();
    assert_eq!(
        requests[0].header("host"),
        Some(format!("img.test:{port}").as_str())
    );
}

#[test]
fn a_name_is_resolved_once_per_hop_so_a_rebinding_answer_is_never_connected() {
    let server = Server::http(|request, stream| match request.path() {
        "/start" => redirect(stream, 302, "/next"),
        _ => ok(stream, b"image"),
    });
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    // The first answer is the (public) test server; every later answer is the
    // cloud metadata address. Resolving twice for one hop would let the second
    // answer win between the check and the connection.
    let result = fetch_with(
        &server.url("/start"),
        move |_| {
            Ok(match counted.fetch_add(1, Ordering::SeqCst) {
                0 => vec![LOOPBACK],
                _ => vec![ip("169.254.169.254")],
            })
        },
        loopback_is_public,
        Duration::from_secs(5),
    );
    assert_eq!(result, Err(FetchError::AddressRefused));
    assert_eq!(calls.load(Ordering::SeqCst), 2, "one resolution per hop");
    assert_eq!(
        server.requests_seen(),
        1,
        "the second hop was not requested"
    );
}

#[test]
fn rebinding_to_a_refused_address_within_one_answer_cannot_be_chosen_later() {
    let server = Server::http(|_, stream| ok(stream, b"image"));
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let body = fetch_with(
        &server.url("/a.png"),
        move |_| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(vec![LOOPBACK])
        },
        loopback_is_public,
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(body, b"image");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// Ports

/// The bad-port list of the WHATWG Fetch standard.
const BAD_PORTS: &[u16] = &[
    1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42, 43, 53, 69, 77, 79, 87, 95, 101, 102,
    103, 104, 109, 110, 111, 113, 115, 117, 119, 123, 135, 137, 139, 143, 161, 179, 389, 427, 465,
    512, 513, 514, 515, 526, 530, 531, 532, 540, 548, 554, 556, 563, 587, 601, 636, 989, 990, 993,
    995, 1719, 1720, 1723, 2049, 3659, 4045, 4190, 5060, 5061, 6000, 6566, 6665, 6666, 6667, 6668,
    6669, 6679, 6697, 10080,
];

#[test]
fn fetch_standard_bad_ports_are_refused_before_any_resolution() {
    let calls = Arc::new(AtomicUsize::new(0));
    for port in BAD_PORTS {
        assert!(!port_allowed(*port), "{port}");
        let counted = calls.clone();
        let result = fetch_with(
            &format!("http://img.test:{port}/a.png"),
            move |_| {
                counted.fetch_add(1, Ordering::SeqCst);
                Ok(vec![LOOPBACK])
            },
            loopback_is_public,
            DEADLINE,
        );
        assert_eq!(result, Err(FetchError::PortRefused(*port)));
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "a refused port was resolved"
    );
    // The default port of a scheme is checked as well as an explicit one.
    assert_eq!(
        check_url("http://img.test:25/"),
        Err(FetchError::PortRefused(25))
    );
    assert_eq!(
        check_url("https://img.test:6667/"),
        Err(FetchError::PortRefused(6667))
    );
    assert_eq!(
        check_url("http://img.test:0/"),
        Err(FetchError::PortRefused(0))
    );
}

#[test]
fn every_port_outside_the_bad_port_list_is_allowed() {
    let bad: BTreeSet<u16> = BAD_PORTS.iter().copied().collect();
    for port in 1..=u16::MAX {
        assert_eq!(port_allowed(port), !bad.contains(&port), "{port}");
    }
    assert!(!port_allowed(0));
    for port in [80, 443, 8080, 8443, 3000, 65535] {
        assert_eq!(check_url(&format!("http://img.test:{port}/")), Ok(()));
    }
}

// ---------------------------------------------------------------------------
// Redirects

fn hop_server(hops: usize) -> Server {
    Server::http(move |request, stream| {
        let hop: usize = request
            .path()
            .strip_prefix("/hop/")
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        if hop < hops {
            redirect(stream, 302, &format!("/hop/{}", hop + 1));
        } else {
            ok(stream, b"image");
        }
    })
}

#[test]
fn up_to_five_redirects_are_followed() {
    for hops in [0, 1, 2, MAX_REDIRECTS] {
        let server = hop_server(hops);
        assert_eq!(get(&server.url("/hop/0")).unwrap(), b"image", "{hops} hops");
        assert_eq!(server.requests_seen(), hops + 1);
    }
}

#[test]
fn every_redirect_status_is_followed_as_a_get() {
    for status in [301, 302, 303, 307, 308] {
        let server = Server::http(move |request, stream| match request.path() {
            "/a" => redirect(stream, status, "/b"),
            _ => ok(stream, b"image"),
        });
        assert_eq!(get(&server.url("/a")).unwrap(), b"image", "{status}");
        let requests = server.requests.lock().unwrap();
        assert!(requests.iter().all(|r| r.line.starts_with("GET ")));
    }
}

#[test]
fn a_sixth_redirect_fails() {
    let server = hop_server(MAX_REDIRECTS + 1);
    assert_eq!(
        get(&server.url("/hop/0")),
        Err(FetchError::TooManyRedirects)
    );
    assert_eq!(server.requests_seen(), MAX_REDIRECTS + 1);
}

#[test]
fn a_redirect_loop_is_refused_at_the_first_repeat() {
    let server = Server::http(|request, stream| match request.path() {
        "/a" => redirect(stream, 302, "/b"),
        _ => redirect(stream, 302, "/a"),
    });
    assert_eq!(get(&server.url("/a")), Err(FetchError::RedirectLoop));
    assert_eq!(server.requests_seen(), 2);
    let selfish = Server::http(|_, stream| redirect(stream, 302, "/same"));
    assert_eq!(get(&selfish.url("/same")), Err(FetchError::RedirectLoop));
    assert_eq!(selfish.requests_seen(), 1);
    // A repeat that differs only by fragment is still the same request.
    let fragment = Server::http(|_, stream| redirect(stream, 302, "/same#again"));
    assert_eq!(get(&fragment.url("/same")), Err(FetchError::RedirectLoop));
}

#[test]
fn a_redirect_to_another_scheme_fails() {
    for location in [
        "file:///etc/passwd",
        "ftp://img.test/a.png",
        "data:image/png;base64,AAAA",
        "javascript:alert(1)",
        "gopher://img.test/",
    ] {
        let server = Server::http(move |_, stream| redirect(stream, 302, location));
        assert!(
            matches!(get(&server.url("/a")), Err(FetchError::RedirectRefused(_))),
            "{location}"
        );
        assert_eq!(server.requests_seen(), 1);
    }
}

#[test]
fn a_redirect_from_https_to_http_fails_and_http_to_https_is_allowed() {
    assert!(matches!(
        redirect_target("https://img.test/a.png", "http://img.test/b.png"),
        Err(FetchError::RedirectRefused(_))
    ));
    assert!(matches!(
        redirect_target("https://img.test/a.png", "http://8.8.8.8/b.png"),
        Err(FetchError::RedirectRefused(_))
    ));
    // A scheme-relative location inherits the scheme, so it cannot downgrade.
    assert_eq!(
        redirect_target("https://img.test/a.png", "//cdn.test/b.png").as_deref(),
        Ok("https://cdn.test/b.png")
    );
    assert_eq!(
        redirect_target("http://img.test/a.png", "https://img.test/b.png").as_deref(),
        Ok("https://img.test/b.png")
    );
    assert_eq!(
        redirect_target("https://img.test/dir/a.png", "../b.png?x=1#frag").as_deref(),
        Ok("https://img.test/b.png?x=1")
    );
    assert_eq!(
        redirect_target("http://img.test:8080/a.png", "/b.png").as_deref(),
        Ok("http://img.test:8080/b.png")
    );
}

#[test]
fn a_redirect_target_passes_the_same_url_and_port_checks() {
    assert_eq!(
        redirect_target("http://img.test/a", "http://user@img.test/b"),
        Err(FetchError::InvalidUrl("user information"))
    );
    assert_eq!(
        redirect_target("http://img.test/a", "http://img.test:25/b"),
        Err(FetchError::PortRefused(25))
    );
    assert!(matches!(
        redirect_target("http://img.test/a", "http://img.test/b\u{202e}c"),
        Err(FetchError::InvalidUrl(_))
    ));
    assert!(matches!(
        redirect_target("http://img.test/a", "http://img.test/b c"),
        Err(FetchError::InvalidUrl(_))
    ));
    let long = format!("/{}", "a".repeat(MAX_URL_BYTES));
    assert!(matches!(
        redirect_target("http://img.test/a", &long),
        Err(FetchError::InvalidUrl(_))
    ));
    assert!(matches!(
        redirect_target("http://img.test/a", "http://"),
        Err(FetchError::RedirectRefused(_) | FetchError::InvalidUrl(_))
    ));
}

#[test]
fn a_redirect_to_a_refused_address_or_port_is_never_requested() {
    let target = Arc::new(Mutex::new(String::new()));
    // Loopback is the public test server here, so the refused targets are the
    // other private forms; the literal loopback forms are covered above under
    // the production policy.
    let sink = Server::http(|_, stream| ok(stream, b"secret"));
    let sink_port = sink.addr.port();
    let location = target.clone();
    let origin = Server::http(move |_, stream| {
        redirect(stream, 302, &location.lock().unwrap());
    });
    for refused in [
        format!("http://10.0.0.5:{sink_port}/a.png"),
        format!("http://[::1]:{sink_port}/a.png"),
        format!("http://[::ffff:192.168.1.1]:{sink_port}/a.png"),
        format!("http://169.254.169.254:{sink_port}/latest"),
        format!("http://[64:ff9b::a00:1]:{sink_port}/a.png"),
        format!("http://[2002:c0a8:101::1]:{sink_port}/a.png"),
        format!("http://0xa9fea9fe:{sink_port}/latest"),
    ] {
        *target.lock().unwrap() = refused.clone();
        let result = get(&origin.url("/a.png"));
        assert_eq!(result, Err(FetchError::AddressRefused), "{refused}");
    }
    *target.lock().unwrap() = "http://img.test:25/a.png".to_owned();
    assert_eq!(get(&origin.url("/a.png")), Err(FetchError::PortRefused(25)));
    assert_eq!(sink.connections(), 0, "a refused redirect was connected");
}

#[test]
fn a_redirect_without_a_location_or_with_an_unfollowed_status_fails() {
    let bare = Server::http(|_, stream| respond(stream, "302 Found", &[], b""));
    assert!(matches!(
        get(&bare.url("/a")),
        Err(FetchError::RedirectRefused(_))
    ));
    for status in [300, 304, 305] {
        let server = Server::http(move |_, stream| {
            respond(
                stream,
                &format!("{status} Other"),
                &[("Location", "/b")],
                b"",
            );
        });
        assert_eq!(get(&server.url("/a")), Err(FetchError::Status(status)));
        assert_eq!(server.requests_seen(), 1);
    }
}

// ---------------------------------------------------------------------------
// Status

#[test]
fn a_non_success_status_fails() {
    for status in [400, 401, 403, 404, 410, 429, 500, 502, 503] {
        let server = Server::http(move |_, stream| {
            respond(stream, &format!("{status} Nope"), &[], b"<html>no</html>");
        });
        assert_eq!(get(&server.url("/a.png")), Err(FetchError::Status(status)));
    }
    let empty = Server::http(|_, stream| respond(stream, "204 No Content", &[], b""));
    assert_eq!(get(&empty.url("/a.png")), Ok(Vec::new()));
}

#[test]
fn a_connection_that_is_closed_without_an_answer_fails() {
    let server = Server::raw(|stream| {
        let _ = stream.shutdown(std::net::Shutdown::Both);
    });
    assert!(matches!(
        get(&server.url("/a.png")),
        Err(FetchError::Transport(_))
    ));
}

#[test]
fn https_is_never_answered_in_plain_text() {
    // A plain-text server behind an `https` URL: no TLS handshake can succeed,
    // so the image must not be accepted.
    let server = Server::raw(|stream| {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nimage");
    });
    let url = format!("https://img.test:{}/a.png", server.addr.port());
    let result = fetch_with(
        &url,
        resolve_test_names,
        loopback_is_public,
        Duration::from_secs(5),
    );
    assert!(
        matches!(result, Err(FetchError::Transport(_) | FetchError::Timeout)),
        "{result:?}"
    );
}

// ---------------------------------------------------------------------------
// What a request carries

#[test]
fn a_request_carries_only_host_accept_and_a_made_user_agent() {
    let server = Server::http(|_, stream| ok(stream, b"image"));
    assert_eq!(get(&server.url("/a.png?size=2")).unwrap(), b"image");
    let requests = server.requests.lock().unwrap();
    let request = &requests[0];
    assert_eq!(request.line, "GET /a.png?size=2 HTTP/1.1");
    assert_eq!(request.header("user-agent"), Some(USER_AGENT));
    assert_eq!(USER_AGENT, "Made");
    let names: BTreeSet<&str> = request.headers.iter().map(|(n, _)| n.as_str()).collect();
    let allowed: BTreeSet<&str> = ["host", "user-agent", "accept", "accept-encoding"]
        .into_iter()
        .collect();
    assert!(
        names.is_subset(&allowed),
        "unexpected request headers: {:?}",
        names.difference(&allowed).collect::<Vec<_>>()
    );
    for forbidden in [
        "cookie",
        "authorization",
        "proxy-authorization",
        "referer",
        "origin",
        "x-forwarded-for",
        "from",
    ] {
        assert!(request.header(forbidden).is_none(), "{forbidden}");
    }
}

#[test]
fn cookies_are_neither_stored_nor_replayed_and_no_header_follows_a_redirect() {
    let server = Server::http(|request, stream| match request.path() {
        "/a" => respond(
            stream,
            "302 Found",
            &[
                ("Location", "/b"),
                ("Set-Cookie", "session=1; Path=/"),
                ("WWW-Authenticate", "Basic realm=\"x\""),
            ],
            b"",
        ),
        _ => ok(stream, b"image"),
    });
    assert_eq!(get(&server.url("/a")).unwrap(), b"image");
    // A second fetch of the same host must not carry the cookie either.
    assert_eq!(get(&server.url("/b")).unwrap(), b"image");
    for request in server.requests.lock().unwrap().iter() {
        assert!(request.header("cookie").is_none());
        assert!(request.header("authorization").is_none());
        assert!(request.header("referer").is_none());
    }
}

/// Set by the parent of the proxy test on its child process.
const PROBE: &str = "MADE_IMAGE_FETCH_PROBE";

#[test]
fn probe_child() {
    let Ok(mode) = std::env::var(PROBE) else {
        return;
    };
    let (mode, url) = mode.split_once(' ').unwrap();
    match mode {
        // The control: the client's own default does follow the environment.
        "control" => {
            let agent = ureq::Agent::new_with_defaults();
            let _ = agent.get(url).call();
        }
        // The fetcher must ignore it.
        "fetch" => assert_eq!(get(url).unwrap(), b"direct"),
        // More simultaneous slow name lookups than the process allows.
        "lookups" => lookup_probe(url),
        other => panic!("unknown probe {other}"),
    }
}

fn lookup_probe(url: &str) {
    let fetches = MAX_LOOKUPS + 4;

    // Lookups slower than the deadline: no more than the cap ever start, and
    // the fetches that found no place waited for one until their deadline.
    let started = Arc::new(AtomicUsize::new(0));
    let threads: Vec<_> = (0..fetches)
        .map(|_| {
            let started = started.clone();
            thread::spawn(move || {
                fetch_with(
                    "http://slow.test/a.png",
                    move |_| {
                        started.fetch_add(1, Ordering::SeqCst);
                        thread::sleep(Duration::from_millis(1200));
                        Ok(vec![LOOPBACK])
                    },
                    loopback_is_public,
                    Duration::from_millis(300),
                )
            })
        })
        .collect();
    let results: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    assert_eq!(started.load(Ordering::SeqCst), MAX_LOOKUPS);
    assert!(
        results.iter().all(|r| *r == Err(FetchError::Timeout)),
        "{results:?}"
    );

    // The places come back when the lookups end.
    thread::sleep(Duration::from_millis(1500));
    assert_eq!(get(url).unwrap(), b"direct");

    // Lookups that are quick: a fetch that finds the cap full waits for a place
    // inside its deadline instead of failing at once.
    let threads: Vec<_> = (0..fetches)
        .map(|_| {
            thread::spawn({
                let url = url.to_owned();
                move || {
                    fetch_with(
                        &url,
                        |_| {
                            thread::sleep(Duration::from_millis(300));
                            Ok(vec![LOOPBACK])
                        },
                        loopback_is_public,
                        Duration::from_secs(10),
                    )
                }
            })
        })
        .collect();
    for thread in threads {
        assert_eq!(thread.join().unwrap(), Ok(b"direct".to_vec()));
    }
}

fn run_probe(mode: &str, url: &str, proxy: Option<&Server>) {
    use bounded_child::BoundedOutput as _;

    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", "probe_child", "--nocapture", "--test-threads=1"])
        .env(PROBE, format!("{mode} {url}"))
        .env_remove("NO_PROXY")
        .env_remove("no_proxy");
    if let Some(proxy) = proxy {
        let proxy_url = format!("http://127.0.0.1:{}", proxy.addr.port());
        for name in [
            "HTTP_PROXY",
            "http_proxy",
            "HTTPS_PROXY",
            "https_proxy",
            "ALL_PROXY",
            "all_proxy",
        ] {
            command.env(name, &proxy_url);
        }
    }
    let output = command.bounded_output(None);
    assert!(
        output.status.success(),
        "{mode} probe failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn http_https_and_all_proxy_environment_variables_are_ignored() {
    let origin = Server::http(|_, stream| ok(stream, b"direct"));
    // The URL names an `img.test` host the child resolves to loopback itself;
    // a client that used the proxy would send it there, name unresolved.
    let url = origin.url("/a.png");

    let control_proxy = Server::http(|_, stream| respond(stream, "502 Bad Gateway", &[], b""));
    run_probe(
        "control",
        &format!("http://127.0.0.1:{}/a.png", origin.addr.port()),
        Some(&control_proxy),
    );
    assert!(
        control_proxy.connections() >= 1,
        "the probe must be able to see a proxy being used"
    );

    let proxy = Server::http(|_, stream| respond(stream, "502 Bad Gateway", &[], b""));
    run_probe("fetch", &url, Some(&proxy));
    assert_eq!(
        proxy.connections(),
        0,
        "a request was sent through the proxy"
    );
    assert_eq!(origin.requests_seen(), 1, "the origin was reached directly");
}

// ---------------------------------------------------------------------------
// Body bound

fn body_of(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i % 251) as u8).collect()
}

#[test]
fn a_body_of_exactly_16_mib_is_accepted_and_one_byte_more_fails() {
    let exact = body_of(MAX_BODY_BYTES);
    let expected = exact.clone();
    let server = Server::http(move |_, stream| ok(stream, &exact));
    let body = get(&server.url("/exact")).unwrap();
    assert_eq!(body.len(), MAX_BODY_BYTES);
    assert!(body == expected);

    let over = body_of(MAX_BODY_BYTES + 1);
    let server = Server::http(move |_, stream| ok(stream, &over));
    assert_eq!(get(&server.url("/over")), Err(FetchError::TooLarge));
}

#[test]
fn a_body_without_an_end_is_read_no_further_than_the_bound() {
    let written = Arc::new(AtomicUsize::new(0));
    let counted = written.clone();
    let server = Server::http(move |_, stream| {
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
        let chunk = vec![7u8; 64 * 1024];
        for _ in 0..16 * 1024 {
            if stream.write_all(&chunk).is_err() {
                break;
            }
            counted.fetch_add(chunk.len(), Ordering::SeqCst);
        }
    });
    assert_eq!(get(&server.url("/endless")), Err(FetchError::TooLarge));
    thread::sleep(Duration::from_millis(200));
    let sent = written.load(Ordering::SeqCst);
    // Sockets buffer a few MiB beyond what the client read; a client that kept
    // reading would have drained the whole gibibyte.
    assert!(
        sent < 3 * MAX_BODY_BYTES,
        "the server could send {sent} bytes, the client read on"
    );
}

/// Bits of a deflate stream, filled from the least significant bit.
#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    used: u32,
}

impl Bits {
    fn bit(&mut self, bit: u32) {
        if self.used.is_multiple_of(8) {
            self.bytes.push(0);
        }
        *self.bytes.last_mut().unwrap() |= (bit as u8) << (self.used % 8);
        self.used += 1;
    }

    /// A header or extra-bits field: least significant bit first.
    fn field(&mut self, value: u32, width: u32) {
        for index in 0..width {
            self.bit((value >> index) & 1);
        }
    }

    /// A Huffman code: most significant bit first.
    fn code(&mut self, value: u32, width: u32) {
        for index in (0..width).rev() {
            self.bit((value >> index) & 1);
        }
    }

    /// One zero byte as a fixed-code literal.
    fn zero_literal(&mut self) {
        self.code(0x30, 8);
    }

    /// 258 bytes copied from one byte back: length symbol 285, distance code 0.
    fn copy_258(&mut self) {
        self.code(0xc0 + (285 - 280), 8);
        self.code(0, 5);
    }

    /// Whole bytes written so far; the partial last byte stays.
    fn take_complete(&mut self) -> Vec<u8> {
        let complete = (self.used / 8) as usize;
        let out: Vec<u8> = self.bytes.drain(..complete).collect();
        self.used %= 8;
        out
    }
}

const GZIP_HEADER: [u8; 10] = [0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];

fn crc32_of_zeros(len: usize) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for _ in 0..len {
        crc ^= 0;
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A valid gzip stream of `1 + 258 * copies` zero bytes in about 13 bits per
/// 258 bytes.
fn gzip_of_zeros(copies: usize) -> (Vec<u8>, usize) {
    let mut bits = Bits::default();
    bits.field(1, 1); // final block
    bits.field(1, 2); // fixed Huffman codes
    bits.zero_literal();
    for _ in 0..copies {
        bits.copy_258();
    }
    bits.code(0, 7); // end of block
    let len = 1 + 258 * copies;
    let mut out = GZIP_HEADER.to_vec();
    out.extend(bits.bytes);
    out.extend(crc32_of_zeros(len).to_le_bytes());
    out.extend((len as u32).to_le_bytes());
    (out, len)
}

#[test]
fn gzip_is_decoded_and_the_decoded_bytes_are_returned() {
    let (compressed, decoded) = gzip_of_zeros(200);
    assert!(compressed.len() < decoded / 50);
    let server = Server::http(move |_, stream| {
        respond(
            stream,
            "200 OK",
            &[("Content-Encoding", "gzip"), ("Content-Type", "image/png")],
            &compressed,
        );
    });
    let body = get(&server.url("/a.png")).unwrap();
    assert_eq!(body.len(), decoded);
    assert!(body.iter().all(|byte| *byte == 0));
}

#[test]
fn a_gzip_bomb_stops_at_the_bound_counted_after_decoding() {
    let written = Arc::new(AtomicUsize::new(0));
    let counted = written.clone();
    let server = Server::http(move |_, stream| {
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nConnection: close\r\n\r\n");
        let mut bits = Bits::default();
        bits.field(0, 1); // not the final block: it never ends
        bits.field(1, 2);
        bits.zero_literal();
        let mut out = GZIP_HEADER.to_vec();
        // One gibibyte decoded needs about 6.6 MB of this; the client must
        // stop at 16 MiB decoded, a hundred kilobytes.
        for _ in 0..(1usize << 30) / (258 * 1024) {
            for _ in 0..1024 {
                bits.copy_258();
            }
            out.extend(bits.take_complete());
            if stream.write_all(&out).is_err() {
                return;
            }
            counted.fetch_add(out.len(), Ordering::SeqCst);
            out.clear();
        }
    });
    assert_eq!(get(&server.url("/bomb")), Err(FetchError::TooLarge));
    thread::sleep(Duration::from_millis(200));
    let sent = written.load(Ordering::SeqCst);
    assert!(
        sent < MAX_BODY_BYTES,
        "{sent} compressed bytes were pulled: the wire size was counted, not the decoded size"
    );
}

// ---------------------------------------------------------------------------
// Deadline

#[test]
fn the_deadline_is_fifteen_seconds_and_the_limits_are_the_specified_ones() {
    assert_eq!(DEADLINE, Duration::from_secs(15));
    assert_eq!(MAX_BODY_BYTES, 16 * 1024 * 1024);
    assert_eq!(MAX_REDIRECTS, 5);
    assert_eq!(MAX_URL_BYTES, 2048);
}

fn assert_abandoned_near(started: Instant, deadline: Duration) {
    let elapsed = started.elapsed();
    assert!(
        elapsed >= deadline.mul_f32(0.8) && elapsed < deadline + Duration::from_secs(1),
        "abandoned after {elapsed:?} for a deadline of {deadline:?}"
    );
}

#[test]
fn a_slow_name_resolution_is_abandoned_at_the_deadline() {
    let server = Server::http(|_, stream| ok(stream, b"image"));
    let deadline = Duration::from_millis(600);
    let started = Instant::now();
    let result = fetch_with(
        &server.url("/a.png"),
        |_| {
            thread::sleep(Duration::from_secs(4));
            Ok(vec![LOOPBACK])
        },
        loopback_is_public,
        deadline,
    );
    assert_eq!(result, Err(FetchError::Timeout));
    assert_abandoned_near(started, deadline);
    assert_eq!(server.connections(), 0);
}

#[test]
fn a_server_that_never_answers_is_abandoned_at_the_deadline() {
    let server = Server::raw(|_stream| thread::sleep(Duration::from_secs(4)));
    let deadline = Duration::from_millis(600);
    let started = Instant::now();
    assert_eq!(
        get_within(&server.url("/a.png"), deadline),
        Err(FetchError::Timeout)
    );
    assert_abandoned_near(started, deadline);
}

#[test]
fn a_body_that_never_finishes_is_abandoned_at_the_deadline() {
    let server = Server::http(|_, stream| {
        let _ = stream.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\nConnection: close\r\n\r\n0123456789",
        );
        let _ = stream.flush();
        thread::sleep(Duration::from_secs(4));
    });
    let deadline = Duration::from_millis(600);
    let started = Instant::now();
    assert_eq!(
        get_within(&server.url("/a.png"), deadline),
        Err(FetchError::Timeout)
    );
    assert_abandoned_near(started, deadline);
}

#[test]
fn a_body_that_trickles_is_abandoned_at_the_deadline() {
    let server = Server::http(|_, stream| {
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000000\r\nConnection: close\r\n\r\n");
        for _ in 0..100 {
            if stream.write_all(b"x").is_err() {
                return;
            }
            let _ = stream.flush();
            thread::sleep(Duration::from_millis(100));
        }
    });
    let deadline = Duration::from_millis(800);
    let started = Instant::now();
    assert_eq!(
        get_within(&server.url("/a.png"), deadline),
        Err(FetchError::Timeout)
    );
    assert_abandoned_near(started, deadline);
}

#[test]
fn a_chain_of_slow_redirects_shares_one_deadline() {
    // Four hops that each wait a third of the deadline: no hop is slow on its
    // own, together they pass it. The real limit is 15 s with 5 s hops.
    let server = Server::http(|request, stream| {
        let hop: usize = request
            .path()
            .strip_prefix("/hop/")
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        thread::sleep(Duration::from_millis(300));
        if hop < 4 {
            redirect(stream, 302, &format!("/hop/{}", hop + 1));
        } else {
            ok(stream, b"image");
        }
    });
    let deadline = Duration::from_millis(900);
    let started = Instant::now();
    assert_eq!(
        get_within(&server.url("/hop/0"), deadline),
        Err(FetchError::Timeout)
    );
    assert_abandoned_near(started, deadline);
    assert!(
        server.connections() < 5,
        "the chain was followed to its end"
    );
}

#[test]
fn name_resolution_of_every_hop_counts_against_the_same_deadline() {
    let server = hop_server(3);
    let deadline = Duration::from_millis(900);
    let started = Instant::now();
    let result = fetch_with(
        &server.url("/hop/0"),
        |_| {
            thread::sleep(Duration::from_millis(350));
            Ok(vec![LOOPBACK])
        },
        loopback_is_public,
        deadline,
    );
    assert_eq!(result, Err(FetchError::Timeout));
    assert_abandoned_near(started, deadline);
}

#[test]
fn a_chain_that_fits_the_deadline_succeeds() {
    let server = hop_server(2);
    assert_eq!(
        get_within(&server.url("/hop/0"), Duration::from_secs(5)).unwrap(),
        b"image"
    );
}

// ---------------------------------------------------------------------------
// The pinned client and the seam

fn manifest(path: &str) -> String {
    std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
}

#[test]
fn the_client_is_pinned_and_has_no_cookie_socks_or_system_proxy_support() {
    let cargo = manifest("Cargo.toml");
    let line = cargo
        .lines()
        .find(|line| line.starts_with("ureq = "))
        .expect("made-platform depends on ureq");
    assert!(
        line.contains("version = \"=3."),
        "ureq must be pinned to an exact version: {line}"
    );
    for forbidden in [
        "cookies",
        "socks-proxy",
        "win-system-proxy",
        "native-tls",
        "json",
    ] {
        assert!(!line.contains(forbidden), "{forbidden}: {line}");
    }
    // The pin is the version that was probed, and the lock agrees with it.
    let pinned = line
        .split("version = \"=")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap();
    let lock = manifest("../../Cargo.lock");
    assert!(
        lock.contains(&format!("name = \"ureq\"\nversion = \"{pinned}\"")),
        "Cargo.lock does not hold ureq {pinned}"
    );
    // No webview, C or TLS-library dependency was added for the fetcher.
    for forbidden in [
        "webview",
        "wry",
        "reqwest",
        "hyper",
        "curl",
        "openssl",
        "native-tls",
    ] {
        assert!(
            !cargo
                .lines()
                .any(|l| !l.trim_start().starts_with('#') && l.contains(forbidden)),
            "{forbidden}"
        );
    }
}

#[test]
fn the_pinned_client_connects_to_the_address_its_resolver_returns() {
    use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
    use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

    #[derive(Debug)]
    struct Fixed(SocketAddr);

    impl Resolver for Fixed {
        fn resolve(
            &self,
            _uri: &ureq::http::Uri,
            _config: &ureq::config::Config,
            _timeout: NextTimeout,
        ) -> Result<ResolvedSocketAddrs, ureq::Error> {
            let mut out = self.empty();
            out.push(self.0);
            Ok(out)
        }
    }

    let server = Server::http(|_, stream| ok(stream, b"pinned"));
    let config = ureq::Agent::config_builder().proxy(None).build();
    let agent = ureq::Agent::with_parts(config, DefaultConnector::default(), Fixed(server.addr));
    // The name does not resolve anywhere; the request reaches the server only
    // because the resolver, not DNS, chose the address.
    let mut response = agent
        .get("http://never-resolves.invalid/a.png")
        .call()
        .unwrap();
    let mut body = Vec::new();
    response
        .body_mut()
        .as_reader()
        .read_to_end(&mut body)
        .unwrap();
    assert_eq!(body, b"pinned");
    let requests = server.requests.lock().unwrap();
    assert_eq!(requests[0].header("host"), Some("never-resolves.invalid"));
}

#[test]
fn the_seam_is_compiled_only_into_tests() {
    let source = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/image_fetch.rs"),
    )
    .unwrap();
    let seam = source.find("pub mod seam").expect("the test seam module");
    assert!(
        source[..seam].trim_end().ends_with("#[cfg(test)]"),
        "the seam must be gated on cfg(test) and nothing weaker"
    );
    // Every injectable entry point lives inside that module.
    let after = &source[seam..];
    for name in ["fn fetch_with", "fn fetch_trusting", "fn redirect_target"] {
        assert_eq!(source.matches(name).count(), 1, "{name}");
        assert!(after.contains(name), "{name} must be inside the seam");
    }
    // No feature enables it, and no other crate or source file reaches for it.
    let cargo = manifest("Cargo.toml");
    assert!(
        !cargo.contains("image-fetch"),
        "no feature may enable the seam"
    );
    let lib = manifest("src/lib.rs");
    assert!(lib.contains("#[cfg(feature = \"desktop\")]\npub mod image_fetch;"));
    assert!(!lib.contains("image_fetch::seam"));
}

#[test]
fn the_library_registers_the_fetcher_under_the_desktop_feature() {
    let server = Server::http(|_, stream| ok(stream, b"secret"));
    let url = format!("http://127.0.0.1:{}/a.png", server.addr.port());
    assert_eq!(
        made_platform::image_fetch::fetch(&url, BUDGET).result,
        Err(made_platform::image_fetch::FetchError::AddressRefused)
    );
    assert_eq!(server.connections(), 0);
}

// ---------------------------------------------------------------------------
// Bytes downloaded are bounded before decoding and reported

/// Stream `prefix`, then `unit` repeated until `total` bytes, then `suffix`,
/// counting what was written until the client hangs up.
fn flood_server(
    prefix: Vec<u8>,
    unit: Vec<u8>,
    total: usize,
    suffix: Vec<u8>,
    written: Arc<AtomicUsize>,
) -> Server {
    Server::raw(move |stream| {
        if stream.write_all(&prefix).is_err() {
            return;
        }
        let chunk = unit.repeat(65536 / unit.len());
        let mut sent = 0;
        while sent < total {
            if stream.write_all(&chunk).is_err() {
                return;
            }
            sent += chunk.len();
            written.fetch_add(chunk.len(), Ordering::SeqCst);
        }
        let _ = stream.write_all(&suffix);
    })
}

const GZIP_HEAD: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nConnection: close\r\n\r\n";
/// A deflate block of no data that is not the last: type 0, length 0.
const EMPTY_BLOCK: [u8; 5] = [0x00, 0x00, 0x00, 0xff, 0xff];
/// The last block, empty, then the CRC-32 and size of no data.
const GZIP_END: [u8; 13] = [0x01, 0, 0, 0xff, 0xff, 0, 0, 0, 0, 0, 0, 0, 0];

fn empty_gzip_member() -> Vec<u8> {
    let mut member = GZIP_HEADER.to_vec();
    member.extend([0x03, 0x00]); // a last block holding only its end marker
    member.extend([0; 8]); // CRC-32 and size of no data
    member
}

/// What a download that stopped at the bound looks like from outside.
fn assert_stopped_at_the_bound(fetched: &Fetched, written: &AtomicUsize) {
    let bound = MAX_BODY_BYTES as u64;
    assert_eq!(fetched.result, Err(FetchError::TooLarge));
    assert!(
        fetched.downloaded >= bound && fetched.downloaded < bound + 1024 * 1024,
        "downloaded {} for a bound of {bound}",
        fetched.downloaded
    );
    thread::sleep(Duration::from_millis(200));
    assert!(
        written.load(Ordering::SeqCst) < 3 * MAX_BODY_BYTES,
        "the server could still send {} bytes",
        written.load(Ordering::SeqCst)
    );
}

#[test]
fn a_gzip_of_200_mib_of_empty_blocks_is_not_a_success() {
    let written = Arc::new(AtomicUsize::new(0));
    let mut prefix = GZIP_HEAD.to_vec();
    prefix.extend(GZIP_HEADER);
    let server = flood_server(
        prefix,
        EMPTY_BLOCK.to_vec(),
        200 * 1024 * 1024,
        GZIP_END.to_vec(),
        written.clone(),
    );
    let fetched = get_counted(&server.url("/a.png"), SLOW_MACHINE, BUDGET);
    assert_stopped_at_the_bound(&fetched, &written);
}

#[test]
fn a_gzip_that_never_ends_in_empty_blocks_stops_at_the_bound() {
    let written = Arc::new(AtomicUsize::new(0));
    let mut prefix = GZIP_HEAD.to_vec();
    prefix.extend(GZIP_HEADER);
    let server = flood_server(
        prefix,
        EMPTY_BLOCK.to_vec(),
        1 << 30,
        Vec::new(),
        written.clone(),
    );
    let fetched = get_counted(&server.url("/a.png"), SLOW_MACHINE, BUDGET);
    assert_stopped_at_the_bound(&fetched, &written);
}

#[test]
fn a_gzip_of_empty_members_stops_at_the_bound() {
    let written = Arc::new(AtomicUsize::new(0));
    let server = flood_server(
        GZIP_HEAD.to_vec(),
        empty_gzip_member(),
        1 << 30,
        Vec::new(),
        written.clone(),
    );
    let fetched = get_counted(&server.url("/a.png"), SLOW_MACHINE, BUDGET);
    assert_stopped_at_the_bound(&fetched, &written);
}

const CHUNKED_HEAD: &[u8] =
    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";

#[test]
fn one_byte_chunks_are_counted_with_their_framing_and_stop_at_the_budget() {
    // 1 byte of image costs 6 on the wire: the budget is spent six times as
    // fast as a count of body bytes alone would spend it.
    for budget in [1024 * 1024, 4 * 1024 * 1024] {
        let written = Arc::new(AtomicUsize::new(0));
        let server = flood_server(
            CHUNKED_HEAD.to_vec(),
            b"1\r\nx\r\n".to_vec(),
            1 << 29,
            b"0\r\n\r\n".to_vec(),
            written.clone(),
        );
        let fetched = get_counted(&server.url("/a.png"), SLOW_MACHINE, budget);
        assert_eq!(fetched.result, Err(FetchError::BudgetExceeded), "{budget}");
        assert!(
            fetched.downloaded >= budget && fetched.downloaded < budget + 1024 * 1024,
            "downloaded {} for a budget of {budget}",
            fetched.downloaded
        );
    }
}

#[test]
fn no_budget_raises_a_fetch_above_64_mib() {
    // An image of one byte followed by trailer lines without end: framing that
    // never reaches the body, so neither body bound can stop it, only the
    // download cap.
    let mut prefix = CHUNKED_HEAD.to_vec();
    prefix.extend(b"1\r\nx\r\n0\r\n");
    let unit = [b"X-Padding: ".as_slice(), &[b'p'; 1000], b"\r\n"].concat();
    for budget in [u64::MAX, BUDGET] {
        let written = Arc::new(AtomicUsize::new(0));
        let server = flood_server(
            prefix.clone(),
            unit.clone(),
            1 << 30,
            b"\r\n".to_vec(),
            written.clone(),
        );
        let fetched = get_counted(&server.url("/a.png"), SLOW_MACHINE, budget);
        assert_eq!(fetched.result, Err(FetchError::BudgetExceeded), "{budget}");
        assert!(
            fetched.downloaded >= MAX_DOWNLOAD_BYTES
                && fetched.downloaded < MAX_DOWNLOAD_BYTES + 1024 * 1024,
            "downloaded {}",
            fetched.downloaded
        );
    }
}

#[test]
fn a_fetch_stops_at_the_budget_it_was_given() {
    let image = body_of(8 * 1024 * 1024);
    let expected = render_response("200 OK", &[("Content-Type", "image/png")], &image).len() as u64;
    let for_server = image.clone();
    let server = Server::http(move |_, stream| ok(stream, &for_server));
    let budget = 1024 * 1024;
    let stopped = get_counted(&server.url("/a.png"), SLOW_MACHINE, budget);
    assert_eq!(stopped.result, Err(FetchError::BudgetExceeded));
    assert!(
        stopped.downloaded >= budget && stopped.downloaded < budget + 512 * 1024,
        "downloaded {}",
        stopped.downloaded
    );
    // Exactly enough is enough, and the whole response is what was counted.
    let enough = get_counted(&server.url("/a.png"), DEADLINE, expected);
    assert!(enough.result.is_ok_and(|bytes| bytes == image));
    assert_eq!(enough.downloaded, expected);
    // One byte short is not.
    let short = get_counted(&server.url("/a.png"), DEADLINE, expected - 1);
    assert_eq!(short.result, Err(FetchError::BudgetExceeded));
    assert_eq!(
        get_counted(&server.url("/a.png"), DEADLINE, 0).downloaded,
        0
    );
}

#[test]
fn downloaded_counts_headers_every_hop_and_failed_fetches() {
    let server = hop_server(2);
    let hop = render_response("302 Redirect", &[("Location", "/hop/1")], b"").len()
        + render_response("302 Redirect", &[("Location", "/hop/2")], b"").len();
    let image = render_response("200 OK", &[("Content-Type", "image/png")], b"image").len();
    let fetched = get_counted(&server.url("/hop/0"), DEADLINE, BUDGET);
    assert_eq!(fetched.result, Ok(b"image".to_vec()));
    assert_eq!(fetched.downloaded, (hop + image) as u64);

    let missing = Server::http(|_, stream| respond(stream, "404 Nope", &[], b"<html>no</html>"));
    let fetched = get_counted(&missing.url("/a.png"), DEADLINE, BUDGET);
    assert_eq!(fetched.result, Err(FetchError::Status(404)));
    assert!(fetched.downloaded > 0);

    let too_many = hop_server(MAX_REDIRECTS + 1);
    let fetched = get_counted(&too_many.url("/hop/0"), DEADLINE, BUDGET);
    assert_eq!(fetched.result, Err(FetchError::TooManyRedirects));
    let six: usize = (0..=MAX_REDIRECTS)
        .map(|n| {
            render_response(
                "302 Redirect",
                &[("Location", &format!("/hop/{}", n + 1))],
                b"",
            )
            .len()
        })
        .sum();
    assert_eq!(fetched.downloaded, six as u64);

    // Nothing was requested, nothing was downloaded.
    let refused = harness::fetch("http://127.0.0.1/a.png", BUDGET);
    assert_eq!(refused.result, Err(FetchError::AddressRefused));
    assert_eq!(refused.downloaded, 0);
    let invalid = harness::fetch("ftp://img.test/a.png", BUDGET);
    assert_eq!(invalid.downloaded, 0);
}

// ---------------------------------------------------------------------------
// Redirect locations and long URLs

#[test]
fn a_redirect_to_empty_user_information_is_refused() {
    for location in [
        "//@img.test/b",
        "http://@img.test/b",
        "https://@img.test/b",
        "http:\\\\@img.test/b",
        "http:/\\@img.test/b",
        "\\\\@img.test/b",
        "/\\@img.test/b",
        "//:@img.test/b",
        "//u:p@img.test/b",
    ] {
        assert_eq!(
            redirect_target("http://img.test/a", location),
            Err(FetchError::InvalidUrl("user information")),
            "{location}"
        );
    }
    // An @ after the authority is part of the path, not user information.
    assert_eq!(
        redirect_target("http://img.test/a", "/b@c?x=@").as_deref(),
        Ok("http://img.test/b@c?x=@")
    );
    let server = Server::http(|_, stream| {
        redirect(stream, 302, "//@img.test:1234/b");
    });
    assert_eq!(
        get(&server.url("/a")),
        Err(FetchError::InvalidUrl("user information"))
    );
    assert_eq!(server.requests_seen(), 1);
}

#[test]
fn a_url_longer_than_2048_bytes_once_serialized_is_never_requested() {
    // 800 two-byte characters are 1600 bytes raw and 4800 once percent-encoded.
    let url = format!("http://img.test/{}", "\u{e9}".repeat(800));
    assert!(url.len() <= MAX_URL_BYTES);
    assert!(matches!(check_url(&url), Err(FetchError::InvalidUrl(_))));
    let fetched = harness::fetch(&url, BUDGET);
    assert!(matches!(fetched.result, Err(FetchError::InvalidUrl(_))));
}

// ---------------------------------------------------------------------------
// ISATAP

#[test]
fn address_policy_refuses_isatap_addresses_embedding_a_refused_ipv4() {
    for text in [
        "2001:4860:1:2:0:5efe:192.168.1.1",
        "2606:4700:0:0:200:5efe:10.0.0.1",
        "2a00:1450::200:5efe:127.0.0.1",
        "2001:4860::5efe:169.254.169.254",
        "2001:4860:1:2:0:5efe:100.64.0.1",
        "2001:4860:1:2:200:5efe:0.0.0.0",
        "2400:cb00:1:2:0:5efe:224.0.0.1",
        // 6to4 with a public embedded address still falls through to ISATAP.
        "2002:808:808:0:0:5efe:192.168.1.1",
        "2002:808:808::200:5efe:10.0.0.1",
    ] {
        assert!(!address_allowed(ip(text)), "{text}");
    }
    for text in [
        "2001:4860:1:2:0:5efe:8.8.8.8",
        "2606:4700:0:0:200:5efe:93.184.216.34",
        "2002:808:808:0:0:5efe:8.8.8.8",
        "2001:4860:1:2:1:5efe:192.168.1.1", // another interface id: not ISATAP
    ] {
        assert!(address_allowed(ip(text)), "{text}");
    }
}

// ---------------------------------------------------------------------------
// The answer handed to the client

#[test]
fn a_long_answer_is_cut_to_what_the_client_can_hold_and_still_connects() {
    let server = Server::http(|_, stream| ok(stream, b"image"));
    let mut answer = vec![LOOPBACK];
    answer.extend((2..=60u8).map(|n| IpAddr::V4(Ipv4Addr::new(127, 0, 0, n))));
    answer.extend(std::iter::repeat_n(LOOPBACK, 40));
    let body = fetch_with(
        &server.url("/a.png"),
        move |_| Ok(answer.clone()),
        |_| true,
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(body, b"image");
}

#[test]
fn a_mapped_answer_is_checked_and_connected_as_the_ipv4_address_it_names() {
    let server = Server::http(|_, stream| ok(stream, b"image"));
    let checked = Arc::new(Mutex::new(Vec::new()));
    let seen = checked.clone();
    let body = fetch_with(
        &server.url("/a.png"),
        |_| Ok(vec![ip("::ffff:127.0.0.1")]),
        move |address| {
            seen.lock().unwrap().push(address);
            address == LOOPBACK
        },
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(body, b"image");
    assert_eq!(*checked.lock().unwrap(), vec![LOOPBACK]);
}

#[test]
fn a_later_checked_address_is_used_when_the_first_does_not_connect() {
    // Nothing listens on ::1 at the server's port, so a client given only the
    // first checked address would fail instead of moving on to the second.
    let server = Server::http(|_, stream| ok(stream, b"image"));
    let body = fetch_with(
        &server.url("/a.png"),
        |_| Ok(vec![ip("::1"), LOOPBACK]),
        |_| true,
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(body, b"image");
}

#[test]
fn an_address_that_failed_the_check_is_never_handed_to_the_client() {
    // The refused answer comes first and is a live listener, so a client that
    // was given every resolved address would connect to it before the server.
    let server = Server::http(|_, stream| ok(stream, b"image"));
    let Ok(decoy_listener) = TcpListener::bind((Ipv6Addr::LOCALHOST, server.addr.port())) else {
        eprintln!("no IPv6 loopback here: the decoy cannot listen");
        return;
    };
    let decoy = Arc::new(AtomicUsize::new(0));
    let counted = decoy.clone();
    thread::spawn(move || {
        for _ in decoy_listener.incoming() {
            counted.fetch_add(1, Ordering::SeqCst);
        }
    });
    let body = fetch_with(
        &server.url("/a.png"),
        |_| Ok(vec![ip("::1"), LOOPBACK]),
        |address| address == LOOPBACK,
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(body, b"image");
    assert_eq!(
        decoy.load(Ordering::SeqCst),
        0,
        "a refused address was connected"
    );
}

// ---------------------------------------------------------------------------
// Name lookups

#[test]
fn a_resolver_that_panics_is_a_resolve_failure_and_not_a_timeout() {
    let started = Instant::now();
    let result = fetch_with(
        "http://img.test/a.png",
        |_| panic!("the resolver failed"),
        loopback_is_public,
        Duration::from_secs(10),
    );
    assert!(matches!(result, Err(FetchError::Resolve(_))), "{result:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn live_name_lookups_are_capped_for_the_whole_process() {
    let origin = Server::http(|_, stream| ok(stream, b"direct"));
    // In its own process: the cap is global, and this test fills it.
    run_probe("lookups", &origin.url("/a.png"), None);
}

// ---------------------------------------------------------------------------
// Errors carry nothing from the client library

#[test]
fn errors_carry_no_text_from_the_client_library_or_the_system() {
    let closed_port = {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.local_addr().unwrap().port()
    };
    let hangup = Server::raw(|stream| {
        let _ = stream.shutdown(std::net::Shutdown::Both);
    });
    let garbage = Server::raw(|stream| {
        let _ = stream.write_all(b"not http at all\r\n\r\n");
    });
    let errors = [
        get(&format!("http://img.test:{closed_port}/a.png")),
        get(&hangup.url("/a.png")),
        get(&garbage.url("/a.png")),
        fetch_with(
            "http://img.test/a.png",
            |_| Err(std::io::Error::other("secret system text")),
            loopback_is_public,
            DEADLINE,
        ),
        fetch_with(
            "http://img.test/a.png",
            |_| Ok(Vec::new()),
            loopback_is_public,
            DEADLINE,
        ),
        fetch_with(
            &format!("https://img.test:{}/a.png", garbage.addr.port()),
            resolve_test_names,
            loopback_is_public,
            Duration::from_secs(5),
        ),
    ];
    for result in errors {
        let error = result.unwrap_err();
        let text = format!("{error} {error:?}").to_lowercase();
        for forbidden in [
            "ureq",
            "rustls",
            "webpki",
            "os error",
            "kind",
            "secret",
            "refused by",
            "invalid http",
            "http/1",
            "errno",
        ] {
            assert!(!text.contains(forbidden), "{forbidden} in {text}");
        }
        assert!(
            matches!(error, FetchError::Transport(_) | FetchError::Resolve(_)),
            "{error:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// TLS

/// A P-256 certificate for `img.test` issued by a test CA that nothing trusts
/// but the tests that name it, valid until 2126, with its PKCS#8 key, and the
/// CA certificate; generated once with OpenSSL for these tests.
const TEST_CERT_DER: &str = "308201793082011fa003020102020900f89150ccfd435144300a06082a8648ce3d04030230233121301f06035504030c184d61646520696d61676520666574636820746573742043413020170d3236313132383231323235395a180f32313236313130343231323235395a30133111300f06035504030c08696d672e746573743059301306072a8648ce3d020106082a8648ce3d03010703420004afe94ca3cd7dd7f02c3517add16b354b9696b49a0d3c7e9cfe087249cfbd55d97c7de2e1b601a7098b501bd626aaefcfcb866227558e06cc708decf996314705a34a304830130603551d11040c300a8208696d672e74657374300c0603551d130101ff04023000300e0603551d0f0101ff04040302078030130603551d25040c300a06082b06010505070301300a06082a8648ce3d0403020348003045022012cee158db8944ef0b85abb6fed4eabab664f84a82347e1f001414b90527c320022100ff28425d1d089323abbe09f689e2f8732f69e3561422190ac84beb34b40992c2";
const TEST_KEY_DER: &str = "308187020100301306072a8648ce3d020106082a8648ce3d030107046d306b02010104207f42de815280f5d44e4d4b3345cfc94c1993b587d69058a318d88b347426f9aca14403420004afe94ca3cd7dd7f02c3517add16b354b9696b49a0d3c7e9cfe087249cfbd55d97c7de2e1b601a7098b501bd626aaefcfcb866227558e06cc708decf996314705";
const TEST_ROOT_DER: &str = "3082016130820108a003020102020900ba3ac4e2c05756e4300a06082a8648ce3d04030230233121301f06035504030c184d61646520696d61676520666574636820746573742043413020170d3236313132383231323235395a180f32313236313130343231323235395a30233121301f06035504030c184d61646520696d61676520666574636820746573742043413059301306072a8648ce3d020106082a8648ce3d03010703420004dd4edf206174c9c2a67bfc7b35c167bae5bf988ea75ef67b966944c0c2ed1c6cba0b944edceb1fab459491e9cfaecc4445fc755b594bbff6b01a97985f3fc70da3233021300f0603551d130101ff040530030101ff300e0603551d0f0101ff040403020106300a06082a8648ce3d0403020347003044022076e91e30239c7ff8622f8b272798d7c094bd24a6dc9b0fa09de6639c5ad1859602207669006b7d18f106ddc864ecef3736d9fbf0e784e7745ec65fd977f3d5d1601b";

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).unwrap())
        .collect()
}

/// A server configuration with `extra` copies of the CA certificate after the
/// server's own in its chain, and `tickets` session tickets sent after the
/// handshake.
fn tls_config(extra: usize, tickets: usize) -> Arc<rustls::ServerConfig> {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut chain = vec![CertificateDer::from(unhex(TEST_CERT_DER))];
    chain.extend((0..extra).map(|_| CertificateDer::from(unhex(TEST_ROOT_DER))));
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            chain,
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(unhex(TEST_KEY_DER))),
        )
        .unwrap();
    config.send_tls13_tickets = tickets;
    Arc::new(config)
}

/// An HTTPS server presenting the certificate; `served` counts the requests
/// that got through the handshake.
fn tls_server(served: Arc<AtomicUsize>) -> Server {
    tls_server_with(served, tls_config(0, 2))
}

fn tls_server_with(served: Arc<AtomicUsize>, config: Arc<rustls::ServerConfig>) -> Server {
    Server::raw(move |stream| {
        let Ok(mut connection) = rustls::ServerConnection::new(config.clone()) else {
            return;
        };
        let mut tls = rustls::Stream::new(&mut connection, stream);
        let mut request = Vec::new();
        let mut buffer = [0u8; 2048];
        while !request.windows(4).any(|w| w == b"\r\n\r\n") {
            match tls.read(&mut buffer) {
                Ok(0) | Err(_) => return,
                Ok(n) => request.extend_from_slice(&buffer[..n]),
            }
        }
        served.fetch_add(1, Ordering::SeqCst);
        let _ = tls.write_all(&render_response("200 OK", &[], b"secure"));
        let _ = tls.flush();
        connection.send_close_notify();
        let _ = connection.complete_io(stream);
    })
}

/// Fetch from `server` over `https`, trusting the test CA.
fn get_tls(server: &Server, budget: u64) -> Fetched {
    fetch_trusting(
        &format!("https://img.test:{}/a.png", server.addr.port()),
        resolve_test_names,
        loopback_is_public,
        SLOW_MACHINE,
        budget,
        unhex(TEST_ROOT_DER),
    )
}

#[test]
fn a_trusted_https_server_is_fetched_and_its_handshake_is_counted() {
    let served = Arc::new(AtomicUsize::new(0));
    let server = tls_server(served.clone());
    let fetched = get_tls(&server, BUDGET);
    assert_eq!(fetched.result, Ok(b"secure".to_vec()));
    // Counted below TLS: the server's certificate crossed the wire as well as
    // the response, and neither is the decrypted response alone.
    let response = render_response("200 OK", &[], b"secure").len();
    assert!(
        fetched.downloaded as usize > response + unhex(TEST_CERT_DER).len(),
        "downloaded {}",
        fetched.downloaded
    );
}

#[test]
fn a_large_certificate_chain_is_counted() {
    let served = Arc::new(AtomicUsize::new(0));
    let server = tls_server_with(served.clone(), tls_config(100, 2));
    let fetched = get_tls(&server, BUDGET);
    assert_eq!(fetched.result, Ok(b"secure".to_vec()));
    let chain = 100 * unhex(TEST_ROOT_DER).len();
    assert!(
        fetched.downloaded as usize > chain,
        "downloaded {} for a chain of {chain}",
        fetched.downloaded
    );
}

#[test]
fn a_flood_of_tls_session_tickets_is_counted_and_stops_at_the_budget() {
    // Tickets are handshake records the TLS layer swallows: they never reach
    // the HTTP body, so only a count below TLS can see them.
    let served = Arc::new(AtomicUsize::new(0));
    let server = tls_server_with(served.clone(), tls_config(0, 40_000));
    let budget = 32 * 1024;
    let fetched = get_tls(&server, budget);
    assert_eq!(fetched.result, Err(FetchError::BudgetExceeded));
    assert!(
        fetched.downloaded >= budget && fetched.downloaded < budget + 512 * 1024,
        "downloaded {}",
        fetched.downloaded
    );
}

#[test]
fn what_a_flood_of_tls_session_tickets_cost_is_reported_even_when_the_client_gives_up() {
    // The TLS client of the pinned version gives up on this flood by itself;
    // what crossed the wire before it did must still be charged, not zero.
    let served = Arc::new(AtomicUsize::new(0));
    let server = tls_server_with(served.clone(), tls_config(0, 40_000));
    let fetched = get_tls(&server, BUDGET);
    assert!(fetched.result.is_err(), "{:?}", fetched.result);
    assert!(
        fetched.downloaded > 32 * 1024,
        "downloaded {}",
        fetched.downloaded
    );
}

#[test]
fn the_test_tls_server_works_when_verification_is_off() {
    // The control for the next test: this server completes a handshake and
    // answers, so a refusal below is the certificate and nothing else.
    let served = Arc::new(AtomicUsize::new(0));
    let server = tls_server(served.clone());
    let config = ureq::Agent::config_builder()
        .proxy(None)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .disable_verification(true)
                .build(),
        )
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut response = agent
        .get(&format!("https://127.0.0.1:{}/a.png", server.addr.port()))
        .call()
        .unwrap();
    assert_eq!(response.body_mut().read_to_string().unwrap(), "secure");
    assert_eq!(served.load(Ordering::SeqCst), 1);
}

#[test]
fn a_certificate_nothing_trusts_fails_the_fetch_before_any_request() {
    let served = Arc::new(AtomicUsize::new(0));
    let server = tls_server(served.clone());
    let url = format!("https://img.test:{}/a.png", server.addr.port());
    let fetched = get_counted(&url, Duration::from_secs(5), BUDGET);
    assert!(
        matches!(fetched.result, Err(FetchError::Transport(_))),
        "{:?}",
        fetched.result
    );
    thread::sleep(Duration::from_millis(200));
    assert_eq!(
        served.load(Ordering::SeqCst),
        0,
        "a request was sent over an unverified connection"
    );
}

#[test]
fn a_tls_handshake_that_trickles_is_abandoned_at_the_deadline() {
    // The first bytes of a handshake record of 64 bytes, then one byte every
    // 100 ms: the client keeps waiting for the rest.
    let server = Server::raw(|stream| {
        if stream.write_all(&[0x16, 3, 3, 0, 64]).is_err() {
            return;
        }
        for _ in 0..200 {
            thread::sleep(Duration::from_millis(100));
            if stream.write_all(&[0]).is_err() {
                return;
            }
        }
    });
    let url = format!("https://img.test:{}/a.png", server.addr.port());
    let deadline = Duration::from_millis(800);
    let started = Instant::now();
    assert_eq!(get_within(&url, deadline), Err(FetchError::Timeout));
    assert_abandoned_near(started, deadline);
}
