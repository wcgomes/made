//! Bounded fetcher for the remote images of a rendered document.
//!
//! A document is untrusted, so the URL it names is too: this is an outbound
//! network boundary reached by whatever a Markdown or HTML file says. The
//! rules (`Images in rendered documents`, git-discard-and-rich-preview):
//!
//! - The URL is checked before anything is resolved: `http` or `https` only,
//!   no user information, no control, whitespace or bidirectional-formatting
//!   character, at most [`MAX_URL_BYTES`] as written and as serialized, and a
//!   port that is neither 0 nor on the WHATWG Fetch bad-port list
//!   ([`port_allowed`]).
//! - The name is resolved here, once per hop, under the deadline. Every
//!   address is checked against [`address_allowed`] and the connection is made
//!   only to an address that passed: the checked address is handed to the HTTP
//!   client as its resolver answer, so nothing is resolved a second time and a
//!   DNS answer that changes between the check and the connection cannot be
//!   used (DNS rebinding).
//! - Redirects are followed by hand, at most [`MAX_REDIRECTS`], each target
//!   passing every check above again. A redirect to another scheme, from
//!   `https` to `http`, or to a URL already requested fails.
//! - No system or environment proxy, no cookie store, no credential, no
//!   referrer; the user agent is [`USER_AGENT`] and nothing else identifies
//!   the user, machine or project. `https` validates certificates with the
//!   client's built-in web roots.
//! - The body is bounded to [`MAX_BODY_BYTES`] twice: as received, before any
//!   content decoding, and as decoded, so neither a compression bomb nor a
//!   flood of empty compressed blocks that decode to nothing is read on.
//! - Every byte received is counted between the socket and TLS, over all hops:
//!   TLS handshake, certificates, session tickets and record overhead, then
//!   headers, chunk framing and trailers as well as the body.
//!   [`Fetched::downloaded`] reports it for every outcome, and a fetch stops
//!   once it passes the budget the caller passes.
//! - A fetch is abandoned [`DEADLINE`] after it started, covering name
//!   resolution, every hop and the body. At most [`MAX_LOOKUPS`] name lookups
//!   are in flight in the whole process; a fetch that finds them all taken
//!   waits for one until its deadline.
//! - An error names a reason of this module only; nothing of the HTTP
//!   client's or the system's own text reaches the caller.
//!
//! This module is a network edge only: it returns bytes. Whether they are a
//! supported image is decided by the decoders of the caller.
//!
//! The tests drive it through an injectable resolver, address policy and
//! deadline. That seam is `#[cfg(test)]` and the tests compile this file into
//! their own binary by path, so no library build, feature or other crate can
//! reach it.

use std::collections::HashSet;
use std::fmt;
use std::io::{self, Read};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{
    Buffers, ConnectionDetails, Connector, NextTimeout, RustlsConnector, TcpConnector, Transport,
};
use url::{Host, Url};

/// Longest URL, in bytes, that is requested.
pub const MAX_URL_BYTES: usize = 2048;
/// Most response bytes, counted both as received and after content decoding.
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Most redirects followed.
pub const MAX_REDIRECTS: usize = 5;
/// Time allowed from the start of a fetch to its last byte.
pub const DEADLINE: Duration = Duration::from_secs(15);
/// The only identification a request carries.
pub const USER_AGENT: &str = "Made";
/// Most name lookups in flight at once, across the process.
pub const MAX_LOOKUPS: usize = 16;
/// Most bytes one fetch downloads, whatever budget the caller passes.
pub const MAX_DOWNLOAD_BYTES: u64 = 64 * 1024 * 1024;

/// Most addresses kept from one answer; the HTTP client's own bound.
const MAX_ADDRESSES: usize = 16;

/// Ports the WHATWG Fetch standard blocks ("bad ports"), sorted.
const BAD_PORTS: &[u16] = &[
    1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42, 43, 53, 69, 77, 79, 87, 95, 101, 102,
    103, 104, 109, 110, 111, 113, 115, 117, 119, 123, 135, 137, 139, 143, 161, 179, 389, 427, 465,
    512, 513, 514, 515, 526, 530, 531, 532, 540, 548, 554, 556, 563, 587, 601, 636, 989, 990, 993,
    995, 1719, 1720, 1723, 2049, 3659, 4045, 4190, 5060, 5061, 6000, 6566, 6665, 6666, 6667, 6668,
    6669, 6679, 6697, 10080,
];

/// Why a fetch did not produce bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// The URL may not be requested; the reason is program-neutral.
    InvalidUrl(&'static str),
    /// Every address the name resolved to is refused.
    AddressRefused,
    /// The port is on the bad-port list.
    PortRefused(u16),
    /// More than [`MAX_REDIRECTS`] redirects.
    TooManyRedirects,
    /// A redirect to a URL that was already requested.
    RedirectLoop,
    /// A redirect that may not be followed.
    RedirectRefused(&'static str),
    /// A status that is not a success.
    Status(u16),
    /// More than [`MAX_BODY_BYTES`] after decoding.
    TooLarge,
    /// The download budget was used up.
    BudgetExceeded,
    /// [`DEADLINE`] passed.
    Timeout,
    /// The name did not resolve, or could not be looked up.
    Resolve(&'static str),
    /// Connection, TLS or protocol failure.
    Transport(&'static str),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(reason) => write!(f, "the image address is not allowed: {reason}"),
            Self::AddressRefused => f.write_str("the image host is not a public address"),
            Self::PortRefused(port) => write!(f, "port {port} is not allowed for images"),
            Self::TooManyRedirects => f.write_str("the image address redirects too often"),
            Self::RedirectLoop => f.write_str("the image address redirects in a loop"),
            Self::RedirectRefused(reason) => write!(f, "the image redirect is refused: {reason}"),
            Self::Status(status) => write!(f, "the image server answered {status}"),
            Self::TooLarge => f.write_str("the image is larger than 16 MiB"),
            Self::BudgetExceeded => f.write_str("the download budget of the document is used up"),
            Self::Timeout => f.write_str("the image took longer than 15 seconds"),
            Self::Resolve(reason) => write!(f, "the image host could not be found: {reason}"),
            Self::Transport(reason) => write!(f, "the image could not be fetched: {reason}"),
        }
    }
}

impl std::error::Error for FetchError {}

/// Whether `raw` is a URL that may be requested: `http` or `https`, within
/// the length bound, without user information or forbidden characters, and on
/// an allowed port. The host's address is checked at fetch time.
pub fn check_url(raw: &str) -> Result<(), FetchError> {
    parse_url(raw).map(drop)
}

/// Whether `port` may be requested: not on the Fetch bad-port list. Port 0,
/// which that list does not name, is refused as well: no service listens on it.
pub fn port_allowed(port: u16) -> bool {
    port != 0 && BAD_PORTS.binary_search(&port).is_err()
}

/// Whether the address may be contacted: it must be globally reachable.
///
/// IPv4 refuses the ranges the IANA IPv4 Special-Purpose Address Registry
/// marks as not globally reachable, the deprecated 6to4 relay anycast block,
/// multicast and the reserved class E block with the broadcast address. IPv6
/// accepts only global unicast (`2000::/3`) outside the registry's
/// special-purpose blocks, so unspecified, loopback, unique-local,
/// link-local, the deprecated site-local `fec0::/10`, multicast and every
/// unallocated range are refused; IPv4-mapped, NAT64 (`64:ff9b::/96`) and
/// 6to4 (`2002::/16`) addresses are accepted only when the IPv4 address they
/// embed is, and so are ISATAP addresses (interface identifier `0:5efe` or
/// `200:5efe` under any prefix, 6to4 included) whose embedded IPv4 is.
pub fn address_allowed(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(address) => ipv4_allowed(address),
        IpAddr::V6(address) => ipv6_allowed(address),
    }
}

/// What a fetch produced and what it cost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    /// Bytes received from the server over all hops, counted between the
    /// socket and TLS: everything that crossed the wire, before decryption and
    /// before content decoding. The count is the growth of the socket's input
    /// buffer at each read, never negative, and a fetch stops at the first
    /// read that takes it past its budget, so it may exceed the budget by up to
    /// one read (about 128 KiB). Fetches do not share a count: a document that
    /// fetches in parallel must give each fetch only a share of what is left
    /// of its budget, reserved before it starts, and add `downloaded` back
    /// when it ends.
    pub downloaded: u64,
    /// The image bytes, or why there are none.
    pub result: Result<Vec<u8>, FetchError>,
}

/// Fetch the image at `url` and return its bytes, stopping once more than
/// `budget` bytes (at most [`MAX_DOWNLOAD_BYTES`]) have been received. The
/// budget is checked per read, so [`Fetched::downloaded`] may exceed it by up
/// to one read; a fetch does not share its count with others, so parallel
/// fetches must be given reserved parts of the budget.
pub fn fetch(url: &str, budget: u64) -> Fetched {
    fetch_in(&Environment::production(), url, budget)
}

/// Not globally reachable IPv4 blocks as (network, prefix length).
const REFUSED_V4: &[([u8; 4], u32)] = &[
    ([0, 0, 0, 0], 8),       // "This network" and the unspecified address
    ([10, 0, 0, 0], 8),      // private use
    ([100, 64, 0, 0], 10),   // shared address space (carrier-grade NAT)
    ([127, 0, 0, 0], 8),     // loopback
    ([169, 254, 0, 0], 16),  // link local, including the cloud metadata address
    ([172, 16, 0, 0], 12),   // private use
    ([192, 0, 0, 0], 24),    // IETF protocol assignments
    ([192, 0, 2, 0], 24),    // documentation (TEST-NET-1)
    ([192, 88, 99, 0], 24),  // deprecated 6to4 relay anycast
    ([192, 168, 0, 0], 16),  // private use
    ([198, 18, 0, 0], 15),   // benchmarking
    ([198, 51, 100, 0], 24), // documentation (TEST-NET-2)
    ([203, 0, 113, 0], 24),  // documentation (TEST-NET-3)
    ([224, 0, 0, 0], 4),     // multicast
    ([240, 0, 0, 0], 4),     // reserved, including 255.255.255.255
];

fn ipv4_allowed(address: Ipv4Addr) -> bool {
    let value = u32::from(address);
    !REFUSED_V4.iter().any(|(network, prefix)| {
        let mask = u32::MAX << (32 - prefix);
        value & mask == u32::from(Ipv4Addr::from(*network)) & mask
    })
}

fn ipv6_allowed(address: Ipv6Addr) -> bool {
    if let Some(mapped) = address.to_ipv4_mapped() {
        return ipv4_allowed(mapped);
    }
    let s = address.segments();
    let embedded = |high: u16, low: u16| {
        let [a, b] = high.to_be_bytes();
        let [c, d] = low.to_be_bytes();
        Ipv4Addr::new(a, b, c, d)
    };
    // NAT64 well-known prefix 64:ff9b::/96: the embedded IPv4 decides.
    if s[..2] == [0x64, 0xff9b] && s[2..6] == [0; 4] {
        return ipv4_allowed(embedded(s[6], s[7]));
    }
    // 6to4 2002::/16: the embedded IPv4 must be allowed too; the address is
    // global unicast otherwise and still goes through the checks below.
    if s[0] == 0x2002 && !ipv4_allowed(embedded(s[1], s[2])) {
        return false;
    }
    // Only global unicast 2000::/3 is allocated for the public internet.
    // That refuses ::/8 (unspecified, loopback, IPv4-compatible, SIIT and the
    // local-use NAT64 prefix, discard-only), fc00::/7, fe80::/10, fec0::/10
    // and ff00::/8, and everything else outside it.
    if s[0] & 0xe000 != 0x2000 {
        return false;
    }
    let special = (s[0] == 0x2001 && s[1] < 0x0200) // 2001::/23 IETF protocol assignments, Teredo, benchmarking
        || (s[0] == 0x2001 && s[1] == 0x0db8) // 2001:db8::/32 documentation
        || (s[0] == 0x3fff && s[1] < 0x1000); // 3fff::/20 documentation
    if special {
        return false;
    }
    // ISATAP interface identifiers (`::0:5efe:a.b.c.d` and `::200:5efe:a.b.c.d`)
    // embed an IPv4 address under any prefix; the embedded address decides.
    !(matches!(s[4], 0 | 0x0200) && s[5] == 0x5efe && !ipv4_allowed(embedded(s[6], s[7])))
}

// ---------------------------------------------------------------------------
// URL checks

/// Characters a URL may not hold: control, whitespace and bidirectional
/// formatting. They are checked on the raw text, before parsing, because the
/// URL parser silently drops some of them.
fn forbidden_character(c: char) -> bool {
    c.is_control()
        || c.is_whitespace()
        || matches!(
            c,
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

fn is_scheme(text: &str) -> bool {
    let mut characters = text.chars();
    characters.next().is_some_and(|c| c.is_ascii_alphabetic())
        && characters.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

/// The authority of `raw`, read the way a browser reads it: after the scheme
/// and any slashes or backslashes, or, for a reference without a scheme, after
/// two of them. `None` when there is no authority.
fn authority_of(raw: &str) -> Option<&str> {
    let (rest, slashes_needed) = match raw.split_once(':') {
        Some((scheme, rest)) if is_scheme(scheme) => (rest, 0),
        _ => (raw, 2),
    };
    let trimmed = rest.trim_start_matches(['/', '\\']);
    if rest.len() - trimmed.len() < slashes_needed {
        return None;
    }
    trimmed.split(['/', '\\', '?', '#']).next()
}

/// Whether `raw` names an authority with user information, even an empty one
/// (`http://@host/`, `//@host/`) that the URL parser would drop.
fn has_user_information(raw: &str) -> bool {
    authority_of(raw).is_some_and(|authority| authority.contains('@'))
}

fn check_text(raw: &str) -> Result<(), FetchError> {
    if raw.len() > MAX_URL_BYTES {
        return Err(FetchError::InvalidUrl("longer than 2048 bytes"));
    }
    if raw.chars().any(forbidden_character) {
        return Err(FetchError::InvalidUrl(
            "contains a control, whitespace or bidirectional character",
        ));
    }
    Ok(())
}

/// Parse and check a URL; the fragment, which is never sent, is dropped.
fn parse_url(raw: &str) -> Result<Url, FetchError> {
    check_text(raw)?;
    let mut url = Url::parse(raw).map_err(|_| FetchError::InvalidUrl("not an absolute URL"))?;
    // Percent-encoding can make the URL longer than the text it came from.
    if url.as_str().len() > MAX_URL_BYTES {
        return Err(FetchError::InvalidUrl("longer than 2048 bytes"));
    }
    if !matches!(url.scheme(), "http" | "https") {
        return Err(FetchError::InvalidUrl("not an http or https URL"));
    }
    if has_user_information(raw) || !url.username().is_empty() || url.password().is_some() {
        return Err(FetchError::InvalidUrl("user information"));
    }
    if url.host().is_none() {
        return Err(FetchError::InvalidUrl("no host"));
    }
    let port = url
        .port_or_known_default()
        .ok_or(FetchError::InvalidUrl("no port"))?;
    if !port_allowed(port) {
        return Err(FetchError::PortRefused(port));
    }
    url.set_fragment(None);
    Ok(url)
}

/// The URL a redirect from `from` to `location` requests, after the same
/// checks as any other URL and the redirect rules: another scheme, and
/// `https` to `http`, are refused.
fn redirect_to(from: &Url, location: &str) -> Result<Url, FetchError> {
    check_text(location)?;
    if has_user_information(location) {
        return Err(FetchError::InvalidUrl("user information"));
    }
    let target = from
        .join(location)
        .map_err(|_| FetchError::RedirectRefused("the location is not a URL"))?;
    if !matches!(target.scheme(), "http" | "https") {
        return Err(FetchError::RedirectRefused("another scheme"));
    }
    if from.scheme() == "https" && target.scheme() == "http" {
        return Err(FetchError::RedirectRefused("https to http"));
    }
    parse_url(target.as_str())
}

// ---------------------------------------------------------------------------
// The fetch

type ResolveFn = dyn Fn(&str) -> io::Result<Vec<IpAddr>> + Send + Sync;
type AllowFn = dyn Fn(IpAddr) -> bool + Send + Sync;

/// Everything a fetch takes from outside: how names are resolved, which
/// addresses are public and how long it may run.
struct Environment {
    resolve: Arc<ResolveFn>,
    allow: Arc<AllowFn>,
    deadline: Duration,
    /// DER of the one certificate a test server's chain ends at; the built-in
    /// web roots are used when it is `None`, and always outside the tests.
    #[cfg(test)]
    trusted_root: Option<Vec<u8>>,
}

impl Environment {
    fn production() -> Environment {
        Environment {
            resolve: Arc::new(|host| {
                (host, 0)
                    .to_socket_addrs()
                    .map(|addresses| addresses.map(|address| address.ip()).collect())
            }),
            allow: Arc::new(address_allowed),
            deadline: DEADLINE,
            #[cfg(test)]
            trusted_root: None,
        }
    }
}

/// Bytes received so far, over every hop, and the most that may be.
#[derive(Debug)]
struct Download {
    received: AtomicU64,
    limit: u64,
}

impl Download {
    fn new(budget: u64) -> Download {
        Download {
            received: AtomicU64::new(0),
            limit: budget.min(MAX_DOWNLOAD_BYTES),
        }
    }

    fn received(&self) -> u64 {
        self.received.load(Ordering::SeqCst)
    }

    fn exhausted(&self) -> bool {
        self.received() > self.limit
    }
}

/// A connector between the TCP socket and TLS that counts what the transport
/// it wraps receives. That is every byte the server sent, as it came off the
/// socket: TLS handshake messages, certificates, session tickets, alerts and
/// record headers and padding, then the response with its headers and chunk
/// framing, all before decryption and before content decoding. Counted above
/// TLS, whatever the TLS layer swallows would cost the budget nothing.
#[derive(Debug)]
struct CountingConnector(Arc<Download>);

impl<In: Transport> Connector<In> for CountingConnector {
    type Out = CountingTransport<In>;

    fn connect(
        &self,
        _details: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        Ok(chained.map(|inner| CountingTransport {
            inner,
            download: self.0.clone(),
        }))
    }
}

#[derive(Debug)]
struct CountingTransport<In> {
    inner: In,
    download: Arc<Download>,
}

impl<In: Transport> Transport for CountingTransport<In> {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }

    fn transmit_output(&mut self, amount: usize, timeout: NextTimeout) -> Result<(), ureq::Error> {
        self.inner.transmit_output(amount, timeout)
    }

    fn await_input(&mut self, timeout: NextTimeout) -> Result<bool, ureq::Error> {
        // What one read added to the unconsumed input of the socket's buffer.
        // Reads only append, so the growth is never negative; the subtraction
        // saturates rather than wraps should a transport ever consume inside
        // its read.
        let before = self.inner.buffers().input().len();
        let progressed = self.inner.await_input(timeout)?;
        let after = self.inner.buffers().input().len();
        self.download
            .received
            .fetch_add(after.saturating_sub(before) as u64, Ordering::SeqCst);
        if self.download.exhausted() {
            return Err(ureq::Error::Io(io::Error::other("download budget used up")));
        }
        Ok(progressed)
    }

    fn is_open(&mut self) -> bool {
        self.inner.is_open()
    }

    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

fn fetch_in(environment: &Environment, raw: &str, budget: u64) -> Fetched {
    let download = Arc::new(Download::new(budget));
    let result = if download.limit == 0 {
        Err(FetchError::BudgetExceeded)
    } else {
        run(environment, raw, &download)
    };
    // A fetch that went over the budget failed because of it, whatever the
    // client made of the cut connection.
    let result = if download.exhausted() {
        Err(FetchError::BudgetExceeded)
    } else {
        result
    };
    Fetched {
        downloaded: download.received(),
        result,
    }
}

fn run(
    environment: &Environment,
    raw: &str,
    download: &Arc<Download>,
) -> Result<Vec<u8>, FetchError> {
    let deadline = Instant::now() + environment.deadline;
    let mut url = parse_url(raw)?;
    let mut requested = HashSet::from([url.as_str().to_owned()]);
    let mut redirects = 0;
    loop {
        let addresses = checked_addresses(environment, &url, deadline)?;
        let response = request(environment, &url, addresses, download, deadline)?;
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if redirects == MAX_REDIRECTS {
                return Err(FetchError::TooManyRedirects);
            }
            let location = response
                .headers()
                .get("location")
                .and_then(|value| value.to_str().ok())
                .ok_or(FetchError::RedirectRefused("no location"))?
                .to_owned();
            url = redirect_to(&url, &location)?;
            if !requested.insert(url.as_str().to_owned()) {
                return Err(FetchError::RedirectLoop);
            }
            redirects += 1;
            continue;
        }
        if !(200..300).contains(&status) {
            return Err(FetchError::Status(status));
        }
        return read_body(response, deadline);
    }
}

fn remaining(deadline: Instant) -> Result<Duration, FetchError> {
    let left = deadline.saturating_duration_since(Instant::now());
    if left.is_zero() {
        Err(FetchError::Timeout)
    } else {
        Ok(left)
    }
}

/// Name lookups in flight in the whole process. A lookup cannot be cancelled,
/// so one that outlives its fetch keeps its thread until the system answers.
static LOOKUPS: Mutex<usize> = Mutex::new(0);
static LOOKUP_FREED: Condvar = Condvar::new();

/// One of the [`MAX_LOOKUPS`] places, given back when dropped.
struct LookupSlot;

impl LookupSlot {
    /// Wait for a place until `deadline`.
    fn take(deadline: Instant) -> Result<LookupSlot, FetchError> {
        let mut live = LOOKUPS.lock().unwrap_or_else(PoisonError::into_inner);
        while *live >= MAX_LOOKUPS {
            let left = remaining(deadline)?;
            live = LOOKUP_FREED
                .wait_timeout(live, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        *live += 1;
        Ok(LookupSlot)
    }
}

impl Drop for LookupSlot {
    fn drop(&mut self) {
        let mut live = LOOKUPS.lock().unwrap_or_else(PoisonError::into_inner);
        *live -= 1;
        LOOKUP_FREED.notify_one();
    }
}

/// Resolve the host of `url` under the deadline and keep only the addresses
/// that pass the policy, each with the port of the URL.
fn checked_addresses(
    environment: &Environment,
    url: &Url,
    deadline: Instant,
) -> Result<Vec<SocketAddr>, FetchError> {
    let port = url
        .port_or_known_default()
        .ok_or(FetchError::InvalidUrl("no port"))?;
    let resolved = match url.host().ok_or(FetchError::InvalidUrl("no host"))? {
        Host::Ipv4(address) => vec![IpAddr::V4(address)],
        Host::Ipv6(address) => vec![IpAddr::V6(address)],
        Host::Domain(name) => {
            let slot = LookupSlot::take(deadline)?;
            let (sender, receiver) = mpsc::sync_channel(1);
            let resolve = environment.resolve.clone();
            let name = name.to_owned();
            thread::Builder::new()
                .name("image-dns".to_owned())
                .spawn(move || {
                    let _slot = slot;
                    let _ = sender.send(resolve(&name));
                })
                .map_err(|_| FetchError::Resolve("no thread for the name lookup"))?;
            match receiver.recv_timeout(remaining(deadline)?) {
                Ok(Ok(addresses)) => addresses,
                Ok(Err(_)) => return Err(FetchError::Resolve("the name did not resolve")),
                Err(RecvTimeoutError::Timeout) => return Err(FetchError::Timeout),
                // The lookup ended without an answer: it panicked.
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(FetchError::Resolve("the name lookup failed"))
                }
            }
        }
    };
    if resolved.is_empty() {
        return Err(FetchError::Resolve("the name has no address"));
    }
    let mut checked: Vec<SocketAddr> = Vec::new();
    for address in resolved {
        // An IPv4-mapped answer is connected as the IPv4 address it names.
        let address = match address {
            IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(address, IpAddr::V4),
            IpAddr::V4(_) => address,
        };
        let socket = SocketAddr::new(address, port);
        if (environment.allow)(address) && !checked.contains(&socket) {
            checked.push(socket);
        }
    }
    checked.truncate(MAX_ADDRESSES);
    if checked.is_empty() {
        Err(FetchError::AddressRefused)
    } else {
        Ok(checked)
    }
}

/// The HTTP client's resolver, answering with the addresses that already
/// passed the check and nothing else.
#[derive(Debug)]
struct CheckedAddresses(Vec<SocketAddr>);

impl Resolver for CheckedAddresses {
    fn resolve(
        &self,
        _uri: &ureq::http::Uri,
        _config: &ureq::config::Config,
        _timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut answer = self.empty();
        for address in &self.0 {
            answer.push(*address);
        }
        Ok(answer)
    }
}

/// One request, without following a redirect, connected only to `addresses`.
fn request(
    environment: &Environment,
    url: &Url,
    addresses: Vec<SocketAddr>,
    download: &Arc<Download>,
    deadline: Instant,
) -> Result<ureq::http::Response<ureq::Body>, FetchError> {
    let builder = ureq::Agent::config_builder()
        // The address check is the only way out, so no proxy may stand in.
        .proxy(None)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .user_agent(USER_AGENT)
        .timeout_global(Some(remaining(deadline)?));
    #[cfg(test)]
    let builder = match &environment.trusted_root {
        Some(root) => builder.tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::new_with_certs(&[
                    ureq::tls::Certificate::from_der(root).to_owned(),
                ]))
                .build(),
        ),
        None => builder,
    };
    #[cfg(not(test))]
    let _ = environment;
    let config = builder.build();
    // TCP, then the count, then TLS: the count sees the socket, not what TLS
    // hands on. No proxy connector is needed, proxies are off.
    let connector =
        ().chain(TcpConnector::default())
            .chain(CountingConnector(download.clone()))
            .chain(RustlsConnector::default());
    let agent = ureq::Agent::with_parts(config, connector, CheckedAddresses(addresses));
    agent
        .get(url.as_str())
        .call()
        .map_err(|error| classify(&error, deadline))
}

fn read_body(
    response: ureq::http::Response<ureq::Body>,
    deadline: Instant,
) -> Result<Vec<u8>, FetchError> {
    // The body is limited as it comes off the wire, before any decoding, so a
    // stream that decodes to nothing is cut as well; one byte past the bound
    // tells an exact fit from an overflow. The decoded bytes are then limited
    // the same way, and the reader is not asked for more.
    let mut reader = response
        .into_body()
        .into_with_config()
        .limit(MAX_BODY_BYTES as u64 + 1)
        .reader()
        .take(MAX_BODY_BYTES as u64 + 1);
    let mut bytes = Vec::new();
    reader
        .read_to_end(&mut bytes)
        .map_err(|error| classify_io(&error, deadline))?;
    if bytes.len() > MAX_BODY_BYTES {
        return Err(FetchError::TooLarge);
    }
    Ok(bytes)
}

/// A reason of this module for what the HTTP client reported.
fn classify(error: &ureq::Error, deadline: Instant) -> FetchError {
    match error {
        ureq::Error::Timeout(_) => FetchError::Timeout,
        ureq::Error::HostNotFound => FetchError::Resolve("the name did not resolve"),
        ureq::Error::BodyExceedsLimit(_) => FetchError::TooLarge,
        ureq::Error::Io(error) => classify_io(error, deadline),
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => {
            FetchError::Transport("the secure connection failed")
        }
        ureq::Error::Protocol(_) | ureq::Error::Http(_) | ureq::Error::BadUri(_) => {
            FetchError::Transport("the server answered badly")
        }
        _ => FetchError::Transport("the connection failed"),
    }
}

fn classify_io(error: &io::Error, deadline: Instant) -> FetchError {
    if let Some(inner) = error
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<ureq::Error>())
    {
        return classify(inner, deadline);
    }
    if error.kind() == io::ErrorKind::TimedOut || Instant::now() >= deadline {
        FetchError::Timeout
    } else {
        FetchError::Transport("the connection failed")
    }
}

#[cfg(test)]
pub mod seam {
    use super::*;

    /// Fetch with an injected resolver, address policy and deadline.
    pub fn fetch_with(
        url: &str,
        resolve: impl Fn(&str) -> io::Result<Vec<IpAddr>> + Send + Sync + 'static,
        allow: impl Fn(IpAddr) -> bool + Send + Sync + 'static,
        deadline: Duration,
        budget: u64,
    ) -> Fetched {
        fetch_in(
            &Environment {
                resolve: Arc::new(resolve),
                allow: Arc::new(allow),
                deadline,
                trusted_root: None,
            },
            url,
            budget,
        )
    }

    /// Fetch over `https` from a test server whose chain ends at `root`, the
    /// DER of a certificate, instead of at the built-in web roots.
    pub fn fetch_trusting(
        url: &str,
        resolve: impl Fn(&str) -> io::Result<Vec<IpAddr>> + Send + Sync + 'static,
        allow: impl Fn(IpAddr) -> bool + Send + Sync + 'static,
        deadline: Duration,
        budget: u64,
        root: Vec<u8>,
    ) -> Fetched {
        fetch_in(
            &Environment {
                resolve: Arc::new(resolve),
                allow: Arc::new(allow),
                deadline,
                trusted_root: Some(root),
            },
            url,
            budget,
        )
    }

    /// The URL a redirect from `from` to `location` would request.
    pub fn redirect_target(from: &str, location: &str) -> Result<String, FetchError> {
        redirect_to(&parse_url(from)?, location).map(String::from)
    }
}
