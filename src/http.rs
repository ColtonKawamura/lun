//! Std-only HTTP/1.1 server layer for `lun serve`.
//!
//! Thread-per-connection on `std::net`. This module knows nothing about lun:
//! it parses requests (request line, headers, Content-Length and chunked
//! bodies, percent-decoding, query strings), writes responses (keep-alive,
//! HEAD, chunked streams for server-sent events), routes by method and path
//! pattern, and enforces limits and timeouts. `server.rs` builds the API on
//! top of it.
//!
//! Limits and behaviour mirror the HTTP stack the server used before
//! (see the notes on each item). Where the old stack had no limit at all
//! (idle keep-alive connections, stalled senders), this layer adds timeouts so
//! one slow client cannot hold resources forever.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub mod json_in;
pub mod mime;
mod mime_table;
pub mod multipart;
mod socket;

pub use socket::bind;

/// Largest request head (request line + headers) accepted. hyper's default
/// read buffer was 8 KiB + 100 * 4 KiB.
pub const HEAD_LIMIT: usize = 8 * 1024 + 100 * 4 * 1024;

/// Most header fields a request may carry (hyper's default: 100; more is 431).
pub const MAX_HEADERS: usize = 100;

/// Largest buffered request body (`Json`, `Bytes`, `Multipart` extractors in
/// the previous default body limit, 2 MiB).
pub const BODY_LIMIT: usize = 2 * 1024 * 1024;

/// How long a keep-alive connection may sit idle between requests.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// Deadline for a request head, and separately for its body, once the first
/// byte of the request has arrived.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// A single socket write that cannot make progress for this long is an error
/// (a client that stopped reading must not pin its thread forever).
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Unread request body left after a response is drained (keeps the connection
/// usable) up to this many bytes; more than that closes the connection.
const DRAIN_LIMIT: u64 = 64 * 1024;

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    Http10,
    Http11,
}

/// Header fields in arrival order. Names are matched case-insensitively.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Headers {
    list: Vec<(String, String)>,
}

impl Headers {
    /// First value of `name`, case-insensitively.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.list
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Every value of `name`, in arrival order.
    pub fn get_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.list
            .iter()
            .filter(move |(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn push(&mut self, name: impl Into<String>, value: impl Into<String>) {
        self.list.push((name.into(), value.into()));
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
}

/// A parsed request head. The body is read through [`Exchange`].
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    /// The request path exactly as sent (not percent-decoded), like
    /// `Uri::path()`. Fragments are dropped.
    pub path: String,
    /// The raw query string without the `?` (empty when there is none).
    pub query: String,
    pub version: Version,
    pub headers: Headers,
    /// `Transfer-Encoding: chunked` (takes precedence over Content-Length).
    pub chunked: bool,
    /// Declared Content-Length, when present and not chunked.
    pub content_length: Option<u64>,
    /// `Expect: 100-continue` was sent.
    pub expect_continue: bool,
    /// Whether the connection stays open after this request's response.
    pub keep_alive: bool,
}

/// Why a request head could not be parsed. `status` is the response to send
/// (`None`: close without a response, as hyper does for unsupported versions).
#[derive(Debug)]
pub struct HeadError {
    pub status: Option<u16>,
}

fn is_tchar(b: u8) -> bool {
    matches!(b,
        b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
        | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z')
}

/// Bytes that `http::Uri` accepts in a request target (path and query).
/// Bytes >= 0x80 are accepted and must form valid UTF-8 overall.
fn target_ok(t: &[u8]) -> bool {
    let mut in_query = false;
    let mut in_fragment = false;
    for &b in t {
        if in_fragment {
            if !valid_fragment_byte(b) {
                return false;
            }
            continue;
        }
        if b == b'#' {
            in_fragment = true;
            continue;
        }
        if b == b'?' {
            in_query = true;
            continue;
        }
        let ok = if b >= 0x80 {
            true
        } else if in_query {
            matches!(b, 0x21 | 0x24..=0x3B | 0x3D | 0x3F..=0x7E)
        } else {
            matches!(b, 0x21 | 0x24..=0x3B | 0x3D | 0x40..=0x5F | 0x61..=0x7A | 0x7C | 0x7E | b'"' | b'{' | b'}')
        };
        if !ok {
            return false;
        }
    }
    std::str::from_utf8(t).is_ok()
}

fn valid_fragment_byte(b: u8) -> bool {
    b >= 0x80 || matches!(b, 0x21 | 0x23..=0x3B | 0x3D | 0x3F..=0x7E)
}

/// Split a request target into (path, raw query), dropping any fragment and
/// the scheme/authority of absolute-form targets.
fn split_target(target: &str) -> Option<(String, String)> {
    let mut t = target;
    if let Some(pos) = t.find("://") {
        let scheme = &t[..pos];
        if !scheme.is_empty() && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.') {
            let rest = &t[pos + 3..];
            t = match rest.find('/') {
                Some(i) => &rest[i..],
                None => "/",
            };
        }
    }
    let t = match t.find('#') {
        Some(i) => &t[..i],
        None => t,
    };
    if t == "*" {
        return Some(("*".to_string(), String::new()));
    }
    if !t.starts_with('/') {
        return None;
    }
    match t.find('?') {
        Some(i) => Some((t[..i].to_string(), t[i + 1..].to_string())),
        None => Some((t.to_string(), String::new())),
    }
}

/// Parse a request head (without the terminating blank line).
fn parse_head(head: &[u8]) -> Result<Request, HeadError> {
    let bad = Err(HeadError { status: Some(400) });
    let text_end = head.len();
    let mut lines = head[..text_end].split(|&b| b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l));
    let request_line = match lines.next() {
        Some(l) => l,
        None => return bad,
    };
    let mut parts = request_line.splitn(3, |&b| b == b' ');
    let method = parts.next().unwrap_or(b"");
    let target = parts.next();
    let version = parts.next();
    let (target, version) = match (target, version) {
        (Some(t), Some(v)) => (t, v),
        _ => return bad,
    };
    if method.is_empty() || !method.iter().all(|&b| is_tchar(b)) {
        return bad;
    }
    let version = match version {
        b"HTTP/1.1" => Version::Http11,
        b"HTTP/1.0" => Version::Http10,
        // hyper closes without a response for versions it does not speak.
        _ => return Err(HeadError { status: Some(400) }),
    };
    if target.is_empty() || !target_ok(target) {
        return bad;
    }
    let target_str = match std::str::from_utf8(target) {
        Ok(s) => s,
        Err(_) => return bad,
    };
    let (path, query) = match split_target(target_str) {
        Some(p) => p,
        None => return bad,
    };

    let mut headers = Headers::default();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if line[0] == b' ' || line[0] == b'\t' {
            return bad; // obs-fold
        }
        let colon = match line.iter().position(|&b| b == b':') {
            Some(c) => c,
            None => return bad,
        };
        let name = &line[..colon];
        if name.is_empty() || !name.iter().all(|&b| is_tchar(b)) {
            return bad;
        }
        let value = trim_ows(&line[colon + 1..]);
        if !value.iter().all(|&b| b == b'\t' || (b >= 0x20 && b != 0x7f)) {
            return bad;
        }
        let value = match std::str::from_utf8(value) {
            Ok(v) => v.to_string(),
            Err(_) => String::from_utf8_lossy(value).into_owned(),
        };
        headers.push(String::from_utf8_lossy(name).into_owned(), value);
        if headers.len() > MAX_HEADERS {
            return Err(HeadError { status: Some(431) });
        }
    }

    // Body framing.
    let te: Vec<&str> = headers.get_all("transfer-encoding").collect();
    let chunked = if te.is_empty() {
        false
    } else {
        let last = te.last().map(|v| v.rsplit(',').next().unwrap_or("").trim().to_ascii_lowercase());
        if last.as_deref() != Some("chunked") {
            return bad;
        }
        true
    };
    let mut content_length = None;
    if !chunked {
        let values: Vec<&str> = headers.get_all("content-length").collect();
        for v in &values {
            let v = v.trim();
            if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                return bad;
            }
            let n: u64 = match v.parse() {
                Ok(n) => n,
                Err(_) => return bad,
            };
            match content_length {
                None => content_length = Some(n),
                Some(prev) if prev != n => return bad,
                _ => {}
            }
        }
    }

    let expect_continue = headers
        .get("expect")
        .map(|v| v.trim().eq_ignore_ascii_case("100-continue"))
        .unwrap_or(false);

    let connection_tokens: Vec<String> = headers
        .get_all("connection")
        .flat_map(|v| v.split(','))
        .map(|t| t.trim().to_ascii_lowercase())
        .collect();
    let close = connection_tokens.iter().any(|t| t == "close");
    let keep_alive = match version {
        Version::Http11 => !close,
        Version::Http10 => connection_tokens.iter().any(|t| t == "keep-alive") && !close,
    };

    Ok(Request {
        method: String::from_utf8_lossy(method).into_owned(),
        path,
        query,
        version,
        headers,
        chunked,
        content_length,
        expect_continue,
        keep_alive,
    })
}

fn trim_ows(v: &[u8]) -> &[u8] {
    let start = v.iter().position(|&b| b != b' ' && b != b'\t').unwrap_or(v.len());
    let end = v.iter().rposition(|&b| b != b' ' && b != b'\t').map(|i| i + 1).unwrap_or(start);
    &v[start..end.max(start)]
}

// ---------------------------------------------------------------------------
// Connection buffer and body reading
// ---------------------------------------------------------------------------

/// Buffered reader over the socket, so pipelined requests parse in order.
struct Conn {
    stream: TcpStream,
    buf: Vec<u8>,
    start: usize,
    eof: bool,
}

impl Conn {
    fn avail(&self) -> &[u8] {
        &self.buf[self.start..]
    }

    fn consume(&mut self, n: usize) {
        self.start += n;
        if self.start == self.buf.len() {
            self.buf.clear();
            self.start = 0;
        } else if self.start > 64 * 1024 {
            self.buf.drain(..self.start);
            self.start = 0;
        }
    }

    /// Read more bytes into the buffer. `Ok(0)` is end of stream. A deadline in
    /// the past (or a `None` deadline meaning "no limit") is handled here.
    fn fill(&mut self, deadline: Option<Instant>) -> io::Result<usize> {
        if self.eof {
            return Ok(0);
        }
        match deadline {
            Some(d) => {
                let left = d.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "request timed out"));
                }
                self.stream.set_read_timeout(Some(left))?;
            }
            None => self.stream.set_read_timeout(None)?,
        }
        let mut tmp = [0u8; 16 * 1024];
        loop {
            match self.stream.read(&mut tmp) {
                Ok(0) => {
                    self.eof = true;
                    return Ok(0);
                }
                Ok(n) => {
                    self.buf.extend_from_slice(&tmp[..n]);
                    return Ok(n);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }

    /// Read until `needle` appears; returns the bytes up to and including it.
    fn read_until(&mut self, needle: &[u8], limit: usize, deadline: Option<Instant>) -> io::Result<Option<Vec<u8>>> {
        let mut scanned = 0usize;
        loop {
            let hay = self.avail();
            if let Some(pos) = find(&hay[scanned.saturating_sub(needle.len())..], needle) {
                let end = scanned.saturating_sub(needle.len()) + pos + needle.len();
                let out = hay[..end].to_vec();
                self.consume(end);
                return Ok(Some(out));
            }
            scanned = hay.len();
            if hay.len() > limit {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "too large"));
            }
            if self.fill(deadline)? == 0 {
                return Ok(None);
            }
        }
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// End (exclusive) of a request head: the first blank line, CRLF or LF style.
fn head_end(hay: &[u8]) -> Option<usize> {
    let mut i = 0;
    while let Some(off) = hay[i..].iter().position(|&b| b == b'\n') {
        let next = i + off + 1;
        match hay.get(next) {
            None => return None,
            Some(b'\n') => return Some(next + 1),
            Some(b'\r') if hay.get(next + 1) == Some(&b'\n') => return Some(next + 2),
            _ => i = next,
        }
    }
    None
}

impl Conn {
    /// A request head up to and including its blank line. `Ok(None)` when the
    /// stream ends before any byte arrives.
    fn read_head(&mut self, deadline: Option<Instant>) -> io::Result<Option<Vec<u8>>> {
        loop {
            let hay = self.avail();
            if let Some(end) = head_end(hay) {
                if end > HEAD_LIMIT {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "request head too large"));
                }
                let out = hay[..end].to_vec();
                self.consume(end);
                return Ok(Some(out));
            }
            if hay.len() > HEAD_LIMIT {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "request head too large"));
            }
            let had = hay.len();
            if self.fill(deadline)? == 0 {
                return if had == 0 {
                    Ok(None)
                } else {
                    Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed mid-head"))
                };
            }
        }
    }
}

/// Why reading a request body stopped early.
#[derive(Debug)]
pub enum BodyError {
    /// The body is larger than the limit the handler asked for (the previous
    /// `LengthLimitError`).
    TooLarge,
    /// The chunked framing or the connection was broken.
    Broken(io::Error),
}

impl fmt::Display for BodyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BodyError::TooLarge => f.write_str("length limit exceeded"),
            BodyError::Broken(_) => f.write_str("error reading a body from connection"),
        }
    }
}

#[derive(Clone, Copy)]
enum BodyState {
    /// No body (or fully read).
    Done,
    /// Content-Length bytes still to read.
    Length(u64),
    /// Chunked framing; `chunk_left` bytes remain in the current chunk.
    Chunked { chunk_left: u64, trailers_only: bool },
}

/// One request being handled: the parsed head plus access to its body.
pub struct Exchange<'c> {
    pub req: Request,
    conn: &'c mut Conn,
    body: BodyState,
    deadline: Option<Instant>,
    continue_sent: bool,
    /// Bytes of body consumed so far (for limits).
    consumed: u64,
}

impl<'c> Exchange<'c> {
    fn new(req: Request, conn: &'c mut Conn, deadline: Option<Instant>) -> Self {
        let body = if req.chunked {
            BodyState::Chunked { chunk_left: 0, trailers_only: false }
        } else {
            match req.content_length {
                Some(0) | None => BodyState::Done,
                Some(n) => BodyState::Length(n),
            }
        };
        Exchange { req, conn, body, deadline, continue_sent: false, consumed: 0 }
    }

    /// Declared body size, if the request declares one (`None` for chunked).
    pub fn declared_length(&self) -> Option<u64> {
        if self.req.chunked {
            None
        } else {
            Some(self.req.content_length.unwrap_or(0))
        }
    }

    /// Whether the request has a body that has not been read yet.
    pub fn body_pending(&self) -> bool {
        !matches!(self.body, BodyState::Done)
    }

    /// Send `100 Continue` if the client asked for it and it has not been sent.
    /// Called right before a handler starts reading a body, like hyper does.
    pub fn start_body(&mut self) -> io::Result<()> {
        if self.req.expect_continue && !self.continue_sent && self.body_pending() {
            self.continue_sent = true;
            let w = self.conn.stream.try_clone()?;
            let mut w = w;
            w.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
            w.flush()?;
        }
        Ok(())
    }

    /// Next piece of the body, or `None` once it is complete.
    pub fn read_body_chunk(&mut self, max: usize) -> Result<Option<Vec<u8>>, BodyError> {
        if let BodyState::Done = self.body {
            return Ok(None);
        }
        if let Err(e) = self.start_body() {
            return Err(BodyError::Broken(e));
        }
        match self.body {
            BodyState::Done => Ok(None),
            BodyState::Length(left) => {
                if self.conn.avail().is_empty() {
                    self.conn.fill(self.deadline).map_err(BodyError::Broken)?;
                    if self.conn.avail().is_empty() {
                        return Err(BodyError::Broken(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed")));
                    }
                }
                let take = (self.conn.avail().len() as u64).min(left).min(max as u64) as usize;
                let data = self.conn.avail()[..take].to_vec();
                self.conn.consume(take);
                let left = left - take as u64;
                self.consumed += take as u64;
                self.body = if left == 0 { BodyState::Done } else { BodyState::Length(left) };
                Ok(Some(data))
            }
            BodyState::Chunked { .. } => self.read_chunked_piece(max),
        }
    }

    fn read_chunked_piece(&mut self, max: usize) -> Result<Option<Vec<u8>>, BodyError> {
        loop {
            let (chunk_left, trailers_only) = match self.body {
                BodyState::Chunked { chunk_left, trailers_only } => (chunk_left, trailers_only),
                _ => return Ok(None),
            };
            if trailers_only {
                // Consume trailer lines until the blank line.
                let line = self.read_line().map_err(BodyError::Broken)?;
                if line.is_empty() {
                    self.body = BodyState::Done;
                    return Ok(None);
                }
                continue;
            }
            if chunk_left == 0 {
                let line = self.read_line().map_err(BodyError::Broken)?;
                let size_hex = line.split(';').next().unwrap_or("").trim();
                let size = u64::from_str_radix(size_hex, 16)
                    .ok()
                    .filter(|_| !size_hex.is_empty())
                    .ok_or_else(|| BodyError::Broken(io::Error::new(io::ErrorKind::InvalidData, "bad chunk size")))?;
                if size == 0 {
                    self.body = BodyState::Chunked { chunk_left: 0, trailers_only: true };
                } else {
                    self.body = BodyState::Chunked { chunk_left: size, trailers_only: false };
                }
                continue;
            }
            if self.conn.avail().is_empty() {
                self.conn.fill(self.deadline).map_err(BodyError::Broken)?;
                if self.conn.avail().is_empty() {
                    return Err(BodyError::Broken(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed")));
                }
            }
            let take = (self.conn.avail().len() as u64).min(chunk_left).min(max as u64) as usize;
            let data = self.conn.avail()[..take].to_vec();
            self.conn.consume(take);
            self.consumed += take as u64;
            let left = chunk_left - take as u64;
            if left == 0 {
                // The chunk's data is followed by CRLF.
                let crlf = self.read_line().map_err(BodyError::Broken)?;
                if !crlf.is_empty() {
                    return Err(BodyError::Broken(io::Error::new(io::ErrorKind::InvalidData, "missing chunk CRLF")));
                }
            }
            self.body = BodyState::Chunked { chunk_left: left, trailers_only: false };
            return Ok(Some(data));
        }
    }

    /// One CRLF-terminated line (without the CRLF), limited in size.
    fn read_line(&mut self) -> io::Result<String> {
        match self.conn.read_until(b"\n", 4096, self.deadline)? {
            Some(line) => {
                let s = String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']).to_string();
                Ok(s)
            }
            None => Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed")),
        }
    }

    /// Read the whole body into memory, failing once it exceeds `limit`.
    pub fn read_body(&mut self, limit: usize) -> Result<Vec<u8>, BodyError> {
        if let Some(n) = self.declared_length() {
            if n > limit as u64 {
                return Err(BodyError::TooLarge);
            }
        }
        let mut out = Vec::new();
        while let Some(piece) = self.read_body_chunk(64 * 1024)? {
            if out.len() + piece.len() > limit {
                return Err(BodyError::TooLarge);
            }
            out.extend_from_slice(&piece);
        }
        Ok(out)
    }
}

/// Close after an unread body: half-close, then read and discard what the
/// client is still sending (bounded), so the response is delivered before the
/// kernel would reset the connection over unread data.
fn linger_close(stream: &mut TcpStream) {
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut sink = [0u8; 8192];
    let mut total = 0usize;
    while total < LINGER_LIMIT {
        match stream.read(&mut sink) {
            Ok(0) | Err(_) => break,
            Ok(n) => total += n,
        }
    }
}

/// Bytes a closing connection may still read and discard.
const LINGER_LIMIT: usize = 4 * 1024 * 1024;

/// Discard whatever is left of a request body so the connection can be reused.
/// Returns `false` when the rest is too large or broken (close the connection).
fn drain_body(ex: &mut Exchange<'_>) -> bool {
    if !ex.body_pending() {
        return true;
    }
    if let Some(n) = ex.declared_length() {
        if n.saturating_sub(ex.consumed) > DRAIN_LIMIT {
            return false;
        }
    } else {
        // Chunked bodies of unknown size: only drain when small enough below.
    }
    let mut total = 0u64;
    loop {
        match ex.read_body_chunk(64 * 1024) {
            Ok(Some(piece)) => {
                total += piece.len() as u64;
                if total > DRAIN_LIMIT {
                    return false;
                }
            }
            Ok(None) => return true,
            Err(_) => return false,
        }
    }
}

// ---------------------------------------------------------------------------
// Responses
// ---------------------------------------------------------------------------

/// A complete response with a buffered body.
#[derive(Debug, Clone, Default)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn new(status: u16) -> Self {
        Response { status, headers: Vec::new(), body: Vec::new() }
    }

    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_string(), value.into()));
        self
    }

    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.body = body.into();
        self
    }
}

/// Writer handed to a streaming response's body closure. Each `write` becomes
/// one HTTP chunk; an error means the client is gone.
pub struct StreamWriter<'a> {
    stream: &'a mut TcpStream,
    chunked: bool,
}

impl StreamWriter<'_> {
    /// Write bytes to the client (framed as one chunk for HTTP/1.1).
    pub fn write_bytes(&mut self, data: &[u8]) -> io::Result<()> {
        if data.is_empty() {
            return Ok(());
        }
        if self.chunked {
            let mut frame = format!("{:x}\r\n", data.len()).into_bytes();
            frame.extend_from_slice(data);
            frame.extend_from_slice(b"\r\n");
            self.stream.write_all(&frame)?;
        } else {
            self.stream.write_all(data)?;
        }
        self.stream.flush()
    }
}

/// What a handler wants sent back.
pub enum Reply {
    Full(Response),
    /// Headers, then a body produced incrementally until the closure returns
    /// (or a write fails). The connection closes afterwards.
    Stream {
        status: u16,
        headers: Vec<(String, String)>,
        body: Box<dyn FnOnce(&mut StreamWriter<'_>) + Send>,
    },
}

pub fn reason_phrase(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Entity",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

/// `Date` header value (IMF-fixdate) for the given time.
pub fn http_date(now: SystemTime) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let secs = now.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant's algorithm), proleptic Gregorian.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    let wd = DAYS[days.rem_euclid(7) as usize];
    format!(
        "{}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        wd,
        d,
        MONTHS[(m - 1) as usize],
        y,
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn write_head(out: &mut impl Write, version: Version, status: u16, headers: &[(String, String)], body_len: Option<u64>, chunked: bool, keep_alive: bool) -> io::Result<()> {
    let v = match version {
        Version::Http11 => "HTTP/1.1",
        Version::Http10 => "HTTP/1.0",
    };
    let mut s = format!("{v} {status} {}\r\n", reason_phrase(status));
    for (k, val) in headers {
        s.push_str(k);
        s.push_str(": ");
        s.push_str(val);
        s.push_str("\r\n");
    }
    s.push_str(&format!("date: {}\r\n", http_date(SystemTime::now())));
    if chunked {
        s.push_str("transfer-encoding: chunked\r\n");
    } else if let Some(n) = body_len {
        s.push_str(&format!("content-length: {n}\r\n"));
    }
    if !keep_alive {
        s.push_str("connection: close\r\n");
    } else if version == Version::Http10 {
        s.push_str("connection: keep-alive\r\n");
    }
    s.push_str("\r\n");
    out.write_all(s.as_bytes())
}

// ---------------------------------------------------------------------------
// Connection loop
// ---------------------------------------------------------------------------

/// Serve one connection until it closes, errors, or asks to close.
pub fn serve_connection(stream: TcpStream, handler: &(dyn Fn(&mut Exchange<'_>) -> Reply + Sync)) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let mut conn = Conn { stream, buf: Vec::new(), start: 0, eof: false };
    loop {
        // Wait for the first byte of the next request under the idle timeout.
        if conn.avail().is_empty() {
            match conn.fill(Some(Instant::now() + IDLE_TIMEOUT)) {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
        let deadline = Some(Instant::now() + REQUEST_TIMEOUT);
        let head = match conn.read_head(deadline) {
            Ok(Some(h)) => h,
            Ok(None) => return,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                // Head too large (hyper: 431). The client may still be sending
                // it, so let it read the response before the socket closes.
                let _ = write_error(&mut conn.stream, 431);
                linger_close(&mut conn.stream);
                return;
            }
            Err(_) => return,
        };
        let req = match parse_head(&head) {
            Ok(r) => r,
            Err(e) => {
                if let Some(status) = e.status {
                    let _ = write_error(&mut conn.stream, status);
                    linger_close(&mut conn.stream);
                }
                return;
            }
        };
        let version = req.version;
        let method_is_head = req.method == "HEAD";
        let mut keep = req.keep_alive;
        let mut ex = Exchange::new(req, &mut conn, deadline);
        let reply = handler(&mut ex);
        match reply {
            Reply::Full(resp) => {
                let body_len = resp.body.len() as u64;
                let drained = drain_body(&mut ex);
                // The header reflects the client's wish; an unread body closes the
                // connection after the response without advertising it (as hyper did).
                let keep_hdr = keep;
                keep = keep && drained;
                let stream = &mut ex.conn.stream;
                let wrote = write_head(stream, version, resp.status, &resp.headers, Some(body_len), false, keep_hdr)
                    .and_then(|_| if method_is_head { Ok(()) } else { stream.write_all(&resp.body) })
                    .and_then(|_| stream.flush());
                if wrote.is_err() {
                    return;
                }
                if !drained {
                    // The rest of the body is still in flight: let the client
                    // read this response instead of a connection reset.
                    linger_close(stream);
                    return;
                }
            }
            Reply::Stream { status, headers, body } => {
                let drained = drain_body(&mut ex);
                let stream = &mut ex.conn.stream;
                if method_is_head {
                    // HEAD: the head only, and the connection stays usable.
                    keep = keep && drained;
                    if write_head(stream, version, status, &headers, None, false, keep).is_err() {
                        return;
                    }
                } else {
                    let chunked = version == Version::Http11;
                    if !drained || write_head(stream, version, status, &headers, None, chunked, false).is_err() {
                        return;
                    }
                    let mut sw = StreamWriter { stream, chunked };
                    body(&mut sw);
                    if chunked {
                        let _ = sw.stream.write_all(b"0\r\n\r\n");
                    }
                    return;
                }
            }
        }
        if !keep {
            return;
        }
    }
}

/// Write a bare error response and close.
fn write_error(stream: &mut TcpStream, status: u16) -> io::Result<()> {
    write_head(stream, Version::Http11, status, &[], Some(0), false, false)?;
    stream.flush()
}

/// Accept connections forever, one thread each. Accept errors pause briefly
/// (as the previous server did) and do not stop the server.
pub fn run<H>(listener: std::net::TcpListener, handler: H) -> io::Result<()>
where
    H: Fn(&mut Exchange<'_>) -> Reply + Send + Sync + 'static,
{
    let handler = Arc::new(handler);
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                let h = Arc::clone(&handler);
                let spawned = std::thread::Builder::new().spawn(move || {
                    serve_connection(stream, &*h);
                });
                if let Err(e) = spawned {
                    eprintln!("lun serve: cannot start a connection thread: {e}");
                }
            }
            Err(e) => {
                eprintln!("lun serve: accept failed: {e}");
                std::thread::sleep(Duration::from_secs(1));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Percent-decoding and form parsing
// ---------------------------------------------------------------------------

/// Percent-decode to bytes. Invalid `%` sequences are kept literally (as the
/// percent-encoding crate does).
pub fn percent_decode_bytes(raw: &str) -> Vec<u8> {
    let b = raw.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Percent-decode a path parameter; `None` when the result is not UTF-8.
pub fn decode_param(raw: &str) -> Option<String> {
    String::from_utf8(percent_decode_bytes(raw)).ok()
}

/// `application/x-www-form-urlencoded` pairs (form_urlencoded rules): empty
/// segments are skipped, `+` is a space, values are percent-decoded and lossy
/// UTF-8, and a key without `=` has an empty value.
pub fn parse_form(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|seg| !seg.is_empty())
        .map(|seg| {
            let (k, v) = match seg.find('=') {
                Some(i) => (&seg[..i], &seg[i + 1..]),
                None => (seg, ""),
            };
            (form_decode(k), form_decode(v))
        })
        .collect()
}

fn form_decode(s: &str) -> String {
    let replaced = s.replace('+', " ");
    String::from_utf8_lossy(&percent_decode_bytes(&replaced)).into_owned()
}

// ---------------------------------------------------------------------------
// Routing
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum Seg {
    Lit(&'static str),
    Param(&'static str),
}

/// Result of matching a request against the route table.
pub enum Found<'a, H> {
    /// A handler, and the raw (still percent-encoded) values of its
    /// `{name}` segments in pattern order.
    Route { handler: &'a H, params: Vec<(&'static str, String)> },
    /// The path matches a route but not the method. `allow` is the value for
    /// the `Allow` header.
    MethodNotAllowed { allow: String },
    /// No route matches the path.
    NotFound,
}

struct Route<H> {
    pattern: Vec<Seg>,
    methods: Vec<(&'static str, H)>,
    allow: String,
}

/// Method/path router. Patterns use `{name}` for one non-empty segment.
/// Literal segments win over parameters, per segment, from the left (matchit's
/// rule). A GET route also answers HEAD (body dropped by the writer).
pub struct Router<H> {
    routes: Vec<Route<H>>,
}

impl<H> Default for Router<H> {
    fn default() -> Self {
        Router { routes: Vec::new() }
    }
}

impl<H> Router<H> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn route(mut self, pattern: &'static str, method: &'static str, handler: H) -> Self {
        let segs: Vec<Seg> = pattern
            .trim_start_matches('/')
            .split('/')
            .map(|s| match s.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                Some(name) => Seg::Param(name),
                None => Seg::Lit(s),
            })
            .collect();
        let idx = match self.routes.iter().position(|r| r.pattern == segs) {
            Some(i) => i,
            None => {
                self.routes.push(Route { pattern: segs, methods: Vec::new(), allow: String::new() });
                self.routes.len() - 1
            }
        };
        let r = &mut self.routes[idx];
        assert!(!r.methods.iter().any(|(m, _)| *m == method), "overlapping method route {method} {pattern}");
        r.methods.push((method, handler));
        r.allow = r
            .methods
            .iter()
            .flat_map(|(m, _)| if *m == "GET" { vec!["GET", "HEAD"] } else { vec![*m] })
            .collect::<Vec<_>>()
            .join(",");
        self
    }

    pub fn lookup(&self, method: &str, path: &str) -> Found<'_, H> {
        // Exactly one leading slash is the route separator (matchit): "//x" has
        // an empty first segment and matches nothing.
        let rest = path.strip_prefix('/').unwrap_or(path);
        let segs: Vec<&str> = rest.split('/').collect();
        let mut best: Option<(Vec<u8>, &Route<H>, Vec<(&'static str, String)>)> = None;
        for route in &self.routes {
            if route.pattern.len() != segs.len() {
                continue;
            }
            let mut params = Vec::new();
            let mut key = Vec::with_capacity(segs.len());
            let mut ok = true;
            for (p, s) in route.pattern.iter().zip(segs.iter()) {
                match p {
                    Seg::Lit(l) => {
                        if l != s {
                            ok = false;
                            break;
                        }
                        key.push(0u8);
                    }
                    Seg::Param(name) => {
                        if s.is_empty() {
                            ok = false;
                            break;
                        }
                        params.push((*name, (*s).to_string()));
                        key.push(1u8);
                    }
                }
            }
            if !ok {
                continue;
            }
            if best.as_ref().map(|(k, _, _)| key < *k).unwrap_or(true) {
                best = Some((key, route, params));
            }
        }
        let (_, route, params) = match best {
            Some(b) => b,
            None => return Found::NotFound,
        };
        let want = if method == "HEAD" { "GET" } else { method };
        if let Some((_, h)) = route.methods.iter().find(|(m, _)| *m == want) {
            return Found::Route { handler: h, params };
        }
        Found::MethodNotAllowed { allow: route.allow.clone() }
    }
}

// Re-exported for the server module's error paths.
pub fn plain_response(status: u16, body: &str) -> Response {
    Response::new(status)
        .header("content-type", "text/plain; charset=utf-8")
        .body(body.as_bytes().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_pairs_follow_form_urlencoded() {
        assert_eq!(
            parse_form("a=1&&b=x+y&c=%41%zz&d&e=%FF"),
            vec![
                ("a".into(), "1".into()),
                ("b".into(), "x y".into()),
                ("c".into(), "A%zz".into()),
                ("d".into(), "".into()),
                ("e".into(), "\u{fffd}".into()),
            ]
        );
    }

    #[test]
    fn http_date_known_value() {
        // 2026-11-30 15:28:23 UTC, a Monday (checked with python3 datetime).
        let t = UNIX_EPOCH + Duration::from_secs(1_796_052_503);
        assert_eq!(http_date(t), "Mon, 30 Nov 2026 15:28:23 GMT");
        assert_eq!(http_date(UNIX_EPOCH), "Thu, 01 Jan 1970 00:00:00 GMT");
    }
}
