//! `multipart/form-data` reader with the same observable behaviour as the
//! multipart parser the server used before (multer 3.1.0, behind the previous extractor):
//!
//! * bytes before the first `--boundary` are a preamble and are skipped;
//! * a field's data ends at the next `\r\n--boundary`, and the part headers end
//!   at the first `\r\n\r\n` after the boundary line;
//! * after `--boundary--` the stream is finished (epilogue ignored);
//! * a malformed part, a truncated body, or a body over the size limit ends
//!   the stream with an error. Fields completed before that point were already
//!   delivered, so the caller keeps them (the upload route does exactly that);
//! * the filename is read from the first `Content-Disposition` header with
//!   multer's attribute rules (quoted, unquoted, `\"` escapes). A filename that
//!   is not UTF-8 counts as no filename, so the part is skipped.
//!
//! The reader pulls body chunks on demand from a [`Source`], so an upload is
//! processed as it arrives, as it was before.

use super::{Headers, MAX_HEADERS};

/// Source of body chunks. `Ok(None)` is the end of the body.
pub trait Source {
    fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, Error>;
}

/// Why the stream stopped. The caller only needs to know that it did.
#[derive(Debug)]
pub enum Error {
    /// The body ended in the middle of a part, or the framing is wrong.
    Incomplete,
    /// A part's header block could not be parsed.
    BadHeaders,
    /// The body is larger than the limit.
    Limit,
    /// The connection failed.
    Io(std::io::Error),
}

/// One part of the form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub name: Option<String>,
    pub file_name: Option<String>,
    pub headers: Headers,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    FindFirstBoundary,
    ReadBoundary,
    DetermineType,
    Padding,
    Headers,
    Data,
    Eof,
}

/// Multipart stream reader.
pub struct Multipart<S: Source> {
    src: S,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
    dash_boundary: Vec<u8>,
    delim: Vec<u8>,
    stage: Stage,
}

impl<S: Source> Multipart<S> {
    pub fn new(src: S, boundary: &str) -> Self {
        let mut dash = b"--".to_vec();
        dash.extend_from_slice(boundary.as_bytes());
        let mut delim = b"\r\n".to_vec();
        delim.extend_from_slice(&dash);
        Multipart {
            src,
            buf: Vec::new(),
            pos: 0,
            eof: false,
            dash_boundary: dash,
            delim,
            stage: Stage::FindFirstBoundary,
        }
    }

    fn avail(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    /// Pull one more chunk. `Ok(false)` when the body has ended.
    fn more(&mut self) -> Result<bool, Error> {
        if self.eof {
            return Ok(false);
        }
        match self.src.next_chunk()? {
            Some(chunk) => {
                if self.pos > 64 * 1024 {
                    self.buf.drain(..self.pos);
                    self.pos = 0;
                }
                self.buf.extend_from_slice(&chunk);
                Ok(true)
            }
            None => {
                self.eof = true;
                Ok(false)
            }
        }
    }

    /// The next part, or `None` at the closing boundary. Unread data of the
    /// previous part is discarded first.
    pub fn next_field(&mut self) -> Result<Option<Field>, Error> {
        if self.stage == Stage::Data {
            self.read_data_to_delimiter()?;
        }
        loop {
            match self.stage {
                Stage::Eof => return Ok(None),
                Stage::FindFirstBoundary => {
                    let dash = self.dash_boundary.clone();
                    if let Some(i) = find(self.avail(), &dash) {
                        self.pos += i;
                        self.stage = Stage::ReadBoundary;
                    } else if !self.more()? {
                        return Err(Error::Incomplete);
                    }
                }
                Stage::ReadBoundary => {
                    let n = self.dash_boundary.len();
                    if self.avail().len() < n {
                        if !self.more()? {
                            return Err(Error::Incomplete);
                        }
                        continue;
                    }
                    if self.avail()[..n] != self.dash_boundary[..] {
                        return Err(Error::Incomplete);
                    }
                    self.pos += n;
                    self.stage = Stage::DetermineType;
                }
                Stage::DetermineType => {
                    if self.avail().len() < 2 {
                        if !self.more()? {
                            return Err(Error::Incomplete);
                        }
                        continue;
                    }
                    if &self.avail()[..2] == b"--" {
                        self.stage = Stage::Eof;
                        return Ok(None);
                    }
                    self.stage = Stage::Padding;
                }
                Stage::Padding => {
                    let skip = self.avail().iter().position(|&b| b != b' ' && b != b'\t');
                    match skip {
                        Some(n) => {
                            self.pos += n;
                            // CRLF must follow the padding.
                            if self.avail().len() < 2 {
                                if !self.more()? {
                                    return Err(Error::Incomplete);
                                }
                                continue;
                            }
                            if &self.avail()[..2] != b"\r\n" {
                                return Err(Error::Incomplete);
                            }
                            self.pos += 2;
                            self.stage = Stage::Headers;
                        }
                        None => {
                            self.pos = self.buf.len();
                            if !self.more()? {
                                return Err(Error::Incomplete);
                            }
                        }
                    }
                }
                Stage::Headers => {
                    if let Some(i) = find(self.avail(), b"\r\n\r\n") {
                        let block = self.avail()[..i + 4].to_vec();
                        self.pos += i + 4;
                        let (headers, disposition) = parse_part_headers(&block).ok_or(Error::BadHeaders)?;
                        self.stage = Stage::Data;
                        let (name, file_name) = content_disposition(disposition.as_deref());
                        return Ok(Some(Field { name, file_name, headers }));
                    }
                    if !self.more()? {
                        return Err(Error::Incomplete);
                    }
                }
                Stage::Data => unreachable!("data is read by read_data_to_delimiter"),
            }
        }
    }

    /// Data of the part returned by the last `next_field`.
    pub fn field_bytes(&mut self) -> Result<Vec<u8>, Error> {
        self.read_data_to_delimiter()
    }

    /// Read the current part's data up to the delimiter, consuming the CRLF
    /// before the boundary so the next boundary line is at the cursor.
    fn read_data_to_delimiter(&mut self) -> Result<Vec<u8>, Error> {
        loop {
            let delim = self.delim.clone();
            if let Some(i) = find(self.avail(), &delim) {
                let data = self.avail()[..i].to_vec();
                // Skip the data and the CRLF; the boundary itself is next.
                self.pos += i + 2;
                self.stage = Stage::ReadBoundary;
                return Ok(data);
            }
            if !self.more()? {
                return Err(Error::Incomplete);
            }
        }
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Parse a part's header block (through its blank line). Header names are
/// tokens; values may not contain control characters except tab; folding is
/// rejected; more than [`MAX_HEADERS`] headers is an error.
fn parse_part_headers(block: &[u8]) -> Option<(Headers, Option<Vec<u8>>)> {
    let mut headers = Headers::default();
    let mut disposition: Option<Vec<u8>> = None;
    let mut rest = block;
    loop {
        let eol = rest.windows(2).position(|w| w == b"\r\n")?;
        let line = &rest[..eol];
        rest = &rest[eol + 2..];
        if line.is_empty() {
            return Some((headers, disposition));
        }
        if line[0] == b' ' || line[0] == b'\t' {
            return None;
        }
        let colon = line.iter().position(|&b| b == b':')?;
        let name = &line[..colon];
        if name.is_empty() || !name.iter().all(|&b| is_tchar(b)) {
            return None;
        }
        let value = trim(&line[colon + 1..]);
        if !value.iter().all(|&b| b == b'\t' || (b >= 0x20 && b != 0x7f)) {
            return None;
        }
        if disposition.is_none() && name.eq_ignore_ascii_case(b"content-disposition") {
            disposition = Some(value.to_vec());
        }
        headers.push(String::from_utf8_lossy(name).into_owned(), String::from_utf8_lossy(value).into_owned());
        if headers.len() > MAX_HEADERS {
            return None;
        }
    }
}

fn is_tchar(b: u8) -> bool {
    matches!(b,
        b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
        | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z')
}

fn trim(v: &[u8]) -> &[u8] {
    let start = v.iter().position(|&b| b != b' ' && b != b'\t').unwrap_or(v.len());
    let end = v.iter().rposition(|&b| b != b' ' && b != b'\t').map(|i| i + 1).unwrap_or(start);
    &v[start..end.max(start)]
}

/// `(name, filename)` from the raw first Content-Disposition value. The raw
/// bytes are used so a non-UTF-8 filename is seen as such (and skipped), not
/// lossily replaced.
fn content_disposition(raw: Option<&[u8]>) -> (Option<String>, Option<String>) {
    match raw {
        Some(raw) => (attribute(raw, b"name"), attribute(raw, b"filename")),
        None => (None, None),
    }
}

/// Value of attribute `prefix` (`name` or `filename`) in a Content-Disposition
/// value, multer's rules: the attribute must start a token (preceded by
/// nothing, a space, or `;`); a quoted value runs to the next unescaped quote
/// (`\"` becomes `"`); an unquoted value runs to `;` or a space. Returns
/// `None` when the attribute is missing or its bytes are not UTF-8.
fn attribute(header: &[u8], prefix: &[u8]) -> Option<String> {
    let mut h = header;
    loop {
        let i = find(h, prefix)?;
        let after = &h[i + prefix.len()..];
        let preceded_ok = i == 0 || h[i - 1].is_ascii_whitespace() || h[i - 1] == b';';
        if !preceded_ok {
            h = after;
            continue;
        }
        // '=' after optional spaces; anything else ends the search.
        let t = skip_ws(after);
        if t.first() != Some(&b'=') {
            return None;
        }
        let rest = skip_ws(&t[1..]);
        let (bytes, escaped) = if rest.first() == Some(&b'"') {
            let body = &rest[1..];
            let mut k = body.iter().position(|&b| b == b'"')?;
            let mut escaped = false;
            while k > 0 && body[k - 1] == b'\\' {
                escaped = true;
                k += 1 + body[k + 1..].iter().position(|&b| b == b'"')?;
            }
            (&body[..k], escaped)
        } else {
            let rest = trim_start(rest);
            let j = rest.iter().position(|&b| b == b';' || b == b' ').unwrap_or(rest.len());
            (&rest[..j], false)
        };
        let s = std::str::from_utf8(bytes).ok()?;
        return Some(if escaped { s.replace("\\\"", "\"") } else { s.to_string() });
    }
}

fn skip_ws(v: &[u8]) -> &[u8] {
    let n = v.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(v.len());
    &v[n..]
}

fn trim_start(v: &[u8]) -> &[u8] {
    skip_ws(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Chunks(Vec<Vec<u8>>);
    impl Source for Chunks {
        fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, Error> {
            if self.0.is_empty() {
                Ok(None)
            } else {
                Ok(Some(self.0.remove(0)))
            }
        }
    }

    fn fields(body: &str, boundary: &str) -> Result<Vec<(Option<String>, Vec<u8>)>, Error> {
        let mut mp = Multipart::new(Chunks(vec![body.as_bytes().to_vec()]), boundary);
        let mut out = Vec::new();
        while let Some(f) = mp.next_field()? {
            let data = mp.field_bytes()?;
            out.push((f.file_name, data));
        }
        Ok(out)
    }

    #[test]
    fn filenames_follow_multer() {
        assert_eq!(attribute(br#"form-data; name="f"; filename="a b.txt""#, b"filename").as_deref(), Some("a b.txt"));
        assert_eq!(attribute(b"form-data; name=f; filename=x.txt", b"filename").as_deref(), Some("x.txt"));
        assert_eq!(attribute(b"form-data; filename=\"q\\\"x\"", b"filename").as_deref(), Some("q\"x"));
        assert_eq!(attribute(b"form-data; filename=\"a;b\"", b"filename").as_deref(), Some("a;b"));
        assert_eq!(attribute(b"form-data; filename=\"\xff\"", b"filename"), None);
        assert_eq!(attribute(b"form-data; name=\"x\"", b"filename"), None);
        assert_eq!(attribute(b"form-data; myfilename=\"x\"", b"filename"), None);
    }

    #[test]
    fn parts_and_preamble() {
        let body = "preamble\r\n--XB\r\nContent-Disposition: form-data; name=\"a\"; filename=\"one.txt\"\r\n\r\nhello\r\n--XB\r\nContent-Disposition: form-data; name=\"b\"\r\n\r\nplain\r\n--XB--\r\nepilogue";
        let got = fields(body, "XB").unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0], (Some("one.txt".to_string()), b"hello".to_vec()));
        assert_eq!(got[1], (None, b"plain".to_vec()));
    }

    #[test]
    fn truncated_body_is_an_error_after_earlier_parts() {
        let body = "--XB\r\nContent-Disposition: form-data; filename=\"a\"\r\n\r\nx\r\n--XB\r\nContent-Disposition: form-data; filename=\"b\"\r\n\r\nyyy";
        let mut mp = Multipart::new(Chunks(vec![body.as_bytes().to_vec()]), "XB");
        let f1 = mp.next_field().unwrap().unwrap();
        assert_eq!(f1.file_name.as_deref(), Some("a"));
        assert_eq!(mp.field_bytes().unwrap(), b"x".to_vec());
        assert!(mp.next_field().unwrap().is_some());
        assert!(matches!(mp.field_bytes(), Err(Error::Incomplete)));
    }

    #[test]
    fn missing_boundary_is_an_error() {
        assert!(matches!(fields("no boundary here", "XB"), Err(Error::Incomplete)));
    }
}
