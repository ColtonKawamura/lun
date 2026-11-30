//! Media types: lookup from a file path (as the previous lookup did) and
//! parsing of `Content-Type` values (as the `mime` crate did, for the JSON
//! content-type check and the multipart boundary).
//!
//! Table: `mime_table.rs` (generated from mime_guess 2.0.5's data). Lookup
//! rules: the extension is `Path::extension()`, matched case-insensitively
//! against the table (`unicase` folding), first media type wins, and
//! `Mime::to_string()` lowercases a parameterless media type.

use std::path::Path;

use super::mime_table::MIME_TYPES;

/// Media type served for paths with no known extension.
pub const OCTET_STREAM: &str = "application/octet-stream";

/// Media type for `path` (only its extension matters).
pub fn for_path(path: &str) -> &'static str {
    let ext = match Path::new(path).extension().and_then(|e| e.to_str()) {
        Some(e) if !e.is_empty() => e,
        _ => return OCTET_STREAM,
    };
    match lookup(ext) {
        Some(types) => types.first().copied().unwrap_or(OCTET_STREAM),
        None => OCTET_STREAM,
    }
}

/// Case-insensitive table lookup (the previous lookup's binary search over folded keys).
fn lookup(ext: &str) -> Option<&'static [&'static str]> {
    let folded = fold(ext)?;
    MIME_TYPES
        .binary_search_by(|(k, _)| (*k).cmp(folded.as_str()))
        .ok()
        .map(|i| MIME_TYPES[i].1)
}

/// Full case folding restricted to what can equal an ASCII key. Returns `None`
/// when the extension contains a character that cannot fold to ASCII.
fn fold(ext: &str) -> Option<String> {
    let mut out = String::with_capacity(ext.len());
    for c in ext.chars() {
        match c {
            'A'..='Z' => out.push(c.to_ascii_lowercase()),
            'a'..='z' | '0'..='9' | '-' | '.' | '_' => out.push(c),
            // Non-ASCII characters whose case folding is ASCII.
            '\u{212A}' => out.push('k'),                   // KELVIN SIGN
            '\u{017F}' => out.push('s'),                   // LATIN SMALL LETTER LONG S
            '\u{00DF}' | '\u{1E9E}' => out.push_str("ss"), // sharp s
            '\u{FB00}' => out.push_str("ff"),              // ff ligature
            '\u{FB01}' => out.push_str("fi"),
            '\u{FB02}' => out.push_str("fl"),
            '\u{FB03}' => out.push_str("ffi"),
            '\u{FB04}' => out.push_str("ffl"),
            '\u{FB05}' | '\u{FB06}' => out.push_str("st"),
            _ => return None,
        }
    }
    Some(out)
}

/// A parsed `Content-Type` value. Type and subtype are lowercase; `subtype`
/// ends at the last `+` when there is one (as `Mime::subtype` does), and
/// `suffix` is what follows that `+`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentType {
    pub type_: String,
    pub subtype: String,
    pub suffix: Option<String>,
    /// `(lowercase name, value)` in order; values keep their case.
    pub params: Vec<(String, String)>,
}

impl ContentType {
    /// First parameter named `name` (case-insensitive name).
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
}

fn is_token(b: u8) -> bool {
    matches!(b,
        b'!' | b'#' | b'$' | b'%' | b'&' | b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
        | b'0'..=b'9' | b'a'..=b'z' | b'A'..=b'Z')
}

/// Parse a media type with parameters. `None` where the `mime` crate would
/// return an error.
pub fn parse_content_type(s: &str) -> Option<ContentType> {
    let b = s.as_bytes();
    if s == "*/*" {
        return Some(ContentType {
            type_: "*".into(),
            subtype: "*".into(),
            suffix: None,
            params: Vec::new(),
        });
    }
    // type: token chars, then '/' not at index 0.
    let slash = b.iter().position(|&c| !is_token(c))?;
    if slash == 0 || b[slash] != b'/' {
        return None;
    }
    // subtype: token chars or '+' (not as the first char), ended by ';' (not
    // first) or the end.
    let sub_start = slash + 1;
    let mut i = sub_start;
    let mut last_plus = None;
    while i < b.len() {
        match b[i] {
            b'+' if i > sub_start => {
                last_plus = Some(i);
                i += 1;
            }
            c if is_token(c) => i += 1,
            b';' if i > sub_start => break,
            _ => return None,
        }
    }
    let sub_end = last_plus.unwrap_or(i);
    let type_ = s[..slash].to_ascii_lowercase();
    let subtype = s[sub_start..sub_end].to_ascii_lowercase();
    let suffix = last_plus.map(|p| {
        let end = if i < b.len() { i } else { b.len() };
        s[p + 1..end].to_ascii_lowercase()
    });
    let mut params = Vec::new();
    if i < b.len() {
        // b[i] == ';'
        let mut pos = i + 1;
        while pos < b.len() {
            // Spaces are allowed only before a parameter name.
            while pos < b.len() && b[pos] == b' ' {
                pos += 1;
            }
            if pos >= b.len() {
                break;
            }
            let name_start = pos;
            let mut j = pos;
            loop {
                if j >= b.len() {
                    return None; // no '='
                }
                match b[j] {
                    c if is_token(c) => j += 1,
                    b'=' if j > name_start => break,
                    _ => return None,
                }
            }
            let name = s[name_start..j].to_ascii_lowercase();
            let k = j + 1; // after '='
            let value: String;
            if k < b.len() && b[k] == b'"' {
                // Quoted value: restricted chars until a '"' that is not first.
                let vstart = k + 1;
                let mut m = vstart;
                loop {
                    if m >= b.len() {
                        return None; // missing closing quote
                    }
                    if b[m] == b'"' && m > vstart {
                        break;
                    }
                    if b[m] <= 31 || b[m] == 127 {
                        return None;
                    }
                    m += 1;
                }
                value = s[vstart..m].to_string();
                // Spaces, then ';' or the end.
                let mut t = m + 1;
                loop {
                    if t >= b.len() {
                        pos = b.len();
                        break;
                    }
                    match b[t] {
                        b';' => {
                            pos = t + 1;
                            break;
                        }
                        b' ' => t += 1,
                        _ => return None,
                    }
                }
            } else {
                let mut m = k;
                loop {
                    if m >= b.len() {
                        value = s[k..m].to_string();
                        pos = b.len();
                        break;
                    }
                    match b[m] {
                        b';' if m > k => {
                            value = s[k..m].to_string();
                            pos = m + 1;
                            break;
                        }
                        c if is_token(c) => m += 1,
                        _ => return None,
                    }
                }
            }
            params.push((name, value));
        }
    }
    Some(ContentType { type_, subtype, suffix, params })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_and_unknown_extensions() {
        assert_eq!(for_path("index.html"), "text/html");
        assert_eq!(for_path("sw.js"), "text/javascript");
        assert_eq!(for_path("manifest.json"), "application/json");
        assert_eq!(for_path("icon-192.png"), "image/png");
        assert_eq!(for_path("icon.svg"), "image/svg+xml");
        assert_eq!(for_path("INDEX.HTML"), "text/html");
        assert_eq!(for_path("noext"), OCTET_STREAM);
        assert_eq!(for_path("trailing."), OCTET_STREAM);
        assert_eq!(for_path("a.unknownext"), OCTET_STREAM);
        assert_eq!(for_path("dir.d/file"), OCTET_STREAM);
        // Verified against the previous lookup through the scratch oracle:
        assert_eq!(for_path("x.ps1"), OCTET_STREAM);
        assert_eq!(for_path("x.xlsm"), "application/vnd.ms-excel.sheet.macroenabled.12");
        assert_eq!(for_path("x.md"), "text/markdown");
    }

    #[test]
    fn table_is_sorted_and_lowercase() {
        for w in MIME_TYPES.windows(2) {
            assert!(w[0].0 < w[1].0, "{} !< {}", w[0].0, w[1].0);
        }
        for (k, v) in MIME_TYPES {
            assert_eq!(*k, k.to_ascii_lowercase());
            assert!(!v.is_empty());
            assert_eq!(v[0], v[0].to_ascii_lowercase());
        }
    }

    #[test]
    fn content_type_parsing() {
        let m = parse_content_type("multipart/form-data; boundary=abc").unwrap();
        assert_eq!((m.type_.as_str(), m.subtype.as_str()), ("multipart", "form-data"));
        assert_eq!(m.param("boundary"), Some("abc"));
        let q = parse_content_type("Multipart/Form-Data;Boundary=\"a b;c\"").unwrap();
        assert_eq!(q.type_, "multipart");
        assert_eq!(q.param("boundary"), Some("a b;c"));
        let j = parse_content_type("application/vnd.api+json; charset=utf-8").unwrap();
        assert_eq!(j.subtype, "vnd.api");
        assert_eq!(j.suffix.as_deref(), Some("json"));
        assert!(parse_content_type("text/plain").unwrap().param("boundary").is_none());
        // Accepted by the mime crate (checked against the oracle's `ct` mode):
        assert_eq!(parse_content_type("a/b;").unwrap().subtype, "b");
        assert_eq!(parse_content_type("application/").unwrap().subtype, "");
        assert_eq!(parse_content_type("multipart/form-data; boundary=").unwrap().param("boundary"), Some(""));
        for bad in [
            "",
            "json",
            "/json",
            "a/b; x",
            "a/b; x=\"y",
            "a/b;=x",
            "a b/c",
            "application/json ; charset=utf-8",
            "application/json;;",
            "application/json,text/plain",
        ] {
            assert!(parse_content_type(bad).is_none(), "{bad:?}");
        }
    }
}
