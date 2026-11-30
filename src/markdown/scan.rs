//! Byte-level scanners shared by the block and inline parsers: entities,
//! backslash escapes, link destinations and titles, autolinks and raw HTML
//! recognition. Everything works on UTF-8 bytes; the delimiters scanned for
//! are ASCII, so byte offsets stay on char boundaries.

use super::entities;

/// ASCII punctuation as defined by CommonMark.
pub(super) fn is_punct(b: u8) -> bool {
    b.is_ascii_punctuation()
}

/// Decodes a numeric character reference body (`#123` or `#x7B`, without the
/// `&` and `;`). Invalid code points become U+FFFD.
fn numeric_ref(body: &str) -> Option<char> {
    let (digits, radix) = match body.strip_prefix('x').or_else(|| body.strip_prefix('X')) {
        Some(h) => (h, 16),
        None => (body, 10),
    };
    if digits.is_empty() || digits.len() > if radix == 16 { 6 } else { 7 } {
        return None;
    }
    if !digits.bytes().all(|b| (b as char).is_digit(radix)) {
        return None;
    }
    let v = u32::from_str_radix(digits, radix).ok()?;
    Some(char::from_u32(v).filter(|_| v != 0).unwrap_or('\u{FFFD}'))
}

/// Scans a character reference starting at `b[i] == b'&'`. Returns the number
/// of bytes consumed and the decoded text.
pub(super) fn scan_entity(s: &str, i: usize) -> Option<(usize, String)> {
    let b = s.as_bytes();
    debug_assert!(b.get(i) == Some(&b'&'));
    let rest = &b[i + 1..];
    if rest.first() == Some(&b'#') {
        let mut j = 1;
        while j < rest.len() && j <= 8 && rest[j] != b';' {
            j += 1;
        }
        if j < rest.len() && rest[j] == b';' {
            // body is rest[1..j]
            let body = std::str::from_utf8(&rest[1..j]).ok()?;
            let c = numeric_ref(body)?;
            let mut out = String::new();
            out.push(c);
            return Some((j + 2, out));
        }
        return None;
    }
    let mut j = 0;
    while j < rest.len() && rest[j].is_ascii_alphanumeric() {
        j += 1;
    }
    if j == 0 || j > 32 || rest.get(j) != Some(&b';') {
        return None;
    }
    let name = std::str::from_utf8(&rest[..j]).ok()?;
    let exp = entities::lookup(name)?;
    Some((j + 2, exp.to_string()))
}

/// Resolves backslash escapes and character references in a raw span
/// (link destinations, titles, info strings).
pub(super) fn unescape(raw: &str) -> String {
    if !raw.contains(['\\', '&']) {
        return raw.to_string();
    }
    let b = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    let mut mark = 0;
    while i < b.len() {
        match b[i] {
            b'\\' if i + 1 < b.len() && is_punct(b[i + 1]) => {
                out.push_str(&raw[mark..i]);
                out.push(b[i + 1] as char);
                i += 2;
                mark = i;
            }
            b'&' => {
                if let Some((len, text)) = scan_entity(raw, i) {
                    out.push_str(&raw[mark..i]);
                    out.push_str(&text);
                    i += len;
                    mark = i;
                } else {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    out.push_str(&raw[mark..]);
    out
}

/// Link destination at `b[i..]`. Returns (end, raw destination text).
/// Either `<...>` (no line ending, no unescaped `<` or `>`) or a bare run with
/// no spaces, control characters, and balanced parentheses up to `max_nest`.
pub(super) fn scan_link_dest(s: &str, i: usize, max_nest: usize) -> Option<(usize, &str)> {
    let b = s.as_bytes();
    if b.get(i) == Some(&b'<') {
        let mut j = i + 1;
        while j < b.len() {
            match b[j] {
                b'\\' if j + 1 < b.len() && is_punct(b[j + 1]) => j += 2,
                b'>' => return Some((j + 1, &s[i + 1..j])),
                b'<' | b'\n' | b'\r' => return None,
                _ => j += 1,
            }
        }
        return None;
    }
    let mut j = i;
    let mut depth = 0usize;
    while j < b.len() {
        let c = b[j];
        match c {
            b'\\' if j + 1 < b.len() && is_punct(b[j + 1]) => j += 2,
            b'(' => {
                depth += 1;
                if depth > max_nest {
                    return None;
                }
                j += 1;
            }
            b')' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
                j += 1;
            }
            _ if c <= 0x20 || c == 0x7f => break,
            _ => j += 1,
        }
    }
    if depth != 0 {
        return None;
    }
    if j == i {
        // An empty bare destination is allowed only when followed by ')'
        // (handled by the caller); report it as an empty match.
        return Some((i, ""));
    }
    Some((j, &s[i..j]))
}

/// Link title at `b[i..]` (`"..."`, `'...'`, or `(...)`). Returns (end, raw).
pub(super) fn scan_link_title(s: &str, i: usize) -> Option<(usize, &str)> {
    let b = s.as_bytes();
    let close = match b.get(i)? {
        b'"' => b'"',
        b'\'' => b'\'',
        b'(' => b')',
        _ => return None,
    };
    let mut j = i + 1;
    while j < b.len() {
        let c = b[j];
        if c == b'\\' && j + 1 < b.len() && is_punct(b[j + 1]) {
            j += 2;
        } else if c == close {
            return Some((j + 1, &s[i + 1..j]));
        } else if close == b')' && c == b'(' {
            return None;
        } else {
            j += 1;
        }
    }
    None
}

/// Autolink at `b[i] == b'<'`: `<scheme:...>` or `<email>`. Returns
/// (end, destination text as written, is_email).
pub(super) fn scan_autolink(s: &str, i: usize) -> Option<(usize, &str, bool)> {
    let b = s.as_bytes();
    // URI autolink
    let mut j = i + 1;
    if j < b.len() && b[j].is_ascii_alphabetic() {
        let mut k = j + 1;
        while k < b.len() && (b[k].is_ascii_alphanumeric() || matches!(b[k], b'+' | b'-' | b'.')) {
            k += 1;
        }
        let slen = k - j;
        if (2..=32).contains(&slen) && k < b.len() && b[k] == b':' {
            let mut m = k + 1;
            while m < b.len() && b[m] != b'>' {
                let c = b[m];
                if c <= 0x20 || c == b'<' || c == 0x7f {
                    break;
                }
                m += 1;
            }
            if m < b.len() && b[m] == b'>' {
                return Some((m + 1, &s[i + 1..m], false));
            }
        }
    }
    // email autolink
    j = i + 1;
    let mut k = j;
    while k < b.len() && (b[k].is_ascii_alphanumeric() || b"!#$%&'*+/=?^_`{|}~.-".contains(&b[k])) {
        k += 1;
    }
    if k == j || k >= b.len() || b[k] != b'@' {
        return None;
    }
    let mut m = k + 1;
    loop {
        // one label: alnum, then up to 61 alnum/-, ending alnum
        let start = m;
        if m >= b.len() || !b[m].is_ascii_alphanumeric() {
            return None;
        }
        m += 1;
        while m < b.len() && (b[m].is_ascii_alphanumeric() || b[m] == b'-') {
            m += 1;
        }
        if m - start > 63 || !b[m - 1].is_ascii_alphanumeric() {
            return None;
        }
        if m < b.len() && b[m] == b'.' {
            m += 1;
            continue;
        }
        break;
    }
    if m < b.len() && b[m] == b'>' {
        return Some((m + 1, &s[i + 1..m], true));
    }
    None
}

/// Skips ASCII spaces, tabs and at most one line ending (inline HTML).
fn skip_html_ws(b: &[u8], mut j: usize) -> usize {
    let mut nl = 0;
    while j < b.len() {
        match b[j] {
            b' ' | b'\t' => j += 1,
            b'\n' | b'\r' if nl == 0 => {
                nl += 1;
                j += 1;
            }
            _ => break,
        }
    }
    j
}

fn scan_tag_name(b: &[u8], j: usize) -> Option<usize> {
    if j < b.len() && b[j].is_ascii_alphabetic() {
        let mut k = j + 1;
        while k < b.len() && (b[k].is_ascii_alphanumeric() || b[k] == b'-') {
            k += 1;
        }
        Some(k)
    } else {
        None
    }
}

/// Attribute name at `b[j..]`.
fn scan_attr_name(b: &[u8], j: usize) -> Option<usize> {
    if j < b.len() && (b[j].is_ascii_alphabetic() || matches!(b[j], b'_' | b':')) {
        let mut k = j + 1;
        while k < b.len() && (b[k].is_ascii_alphanumeric() || matches!(b[k], b'_' | b'.' | b':' | b'-')) {
            k += 1;
        }
        Some(k)
    } else {
        None
    }
}

/// Attribute value at `b[j..]` (after `=`, whitespace skipped by caller).
fn scan_attr_value(b: &[u8], j: usize) -> Option<usize> {
    match b.get(j)? {
        q @ (b'"' | b'\'') => {
            let mut k = j + 1;
            while k < b.len() && b[k] != *q {
                k += 1;
            }
            if k < b.len() {
                Some(k + 1)
            } else {
                None
            }
        }
        _ => {
            let mut k = j;
            while k < b.len() && !matches!(b[k], b' ' | b'\t' | b'\n' | b'\r' | b'"' | b'\'' | b'=' | b'<' | b'>' | b'`') {
                k += 1;
            }
            if k == j {
                None
            } else {
                Some(k)
            }
        }
    }
}

/// Inline raw HTML at `b[i] == b'<'`: open tag, closing tag, comment,
/// processing instruction, declaration or CDATA. Returns the end offset.
pub(super) fn scan_raw_html(s: &str, i: usize) -> Option<usize> {
    let b = s.as_bytes();
    let j = i + 1;
    match b.get(j)? {
        b'/' => {
            let k = scan_tag_name(b, j + 1)?;
            let k = skip_html_ws(b, k);
            if b.get(k) == Some(&b'>') {
                Some(k + 1)
            } else {
                None
            }
        }
        b'?' => {
            let mut k = j + 1;
            while k + 1 < b.len() {
                if b[k] == b'?' && b[k + 1] == b'>' {
                    return Some(k + 2);
                }
                k += 1;
            }
            None
        }
        b'!' => {
            if s[j + 1..].starts_with("--") {
                let body = &s[j + 3..];
                if let Some(rest) = body.strip_prefix('>') {
                    let _ = rest;
                    return Some(j + 4);
                }
                if body.starts_with("->") {
                    return Some(j + 5);
                }
                let end = body.find("-->")?;
                return Some(j + 3 + end + 3);
            }
            if s[j + 1..].starts_with("[CDATA[") {
                let body = &s[j + 8..];
                let end = body.find("]]>")?;
                return Some(j + 8 + end + 3);
            }
            if b.get(j + 1).is_some_and(|c| c.is_ascii_alphabetic()) {
                let end = s[j + 1..].find('>')?;
                return Some(j + 1 + end + 1);
            }
            None
        }
        _ => {
            let mut k = scan_tag_name(b, j)?;
            loop {
                let after = skip_html_ws(b, k);
                if after == k {
                    break;
                }
                match scan_attr_name(b, after) {
                    Some(n) => {
                        let mut m = skip_html_ws(b, n);
                        if b.get(m) == Some(&b'=') {
                            m = skip_html_ws(b, m + 1);
                            k = scan_attr_value(b, m)?;
                        } else {
                            k = n;
                        }
                    }
                    None => break,
                }
            }
            let mut m = skip_html_ws(b, k);
            if b.get(m) == Some(&b'/') {
                m += 1;
            }
            if b.get(m) == Some(&b'>') {
                Some(m + 1)
            } else {
                None
            }
        }
    }
}

/// Block-level HTML start condition (1..=7) for a line beginning at `s`
/// (already at the first non-space byte). `in_paragraph` forbids type 7.
pub(super) fn html_block_start(s: &str, in_paragraph: bool) -> Option<u8> {
    let b = s.as_bytes();
    if b.first() != Some(&b'<') {
        return None;
    }
    let lower = |k: usize, pat: &str| -> bool {
        b.len() >= k + pat.len() && b[k..k + pat.len()].eq_ignore_ascii_case(pat.as_bytes())
    };
    // type 1
    for tag in ["script", "pre", "style", "textarea"] {
        if lower(1, tag) {
            let after = b.get(1 + tag.len());
            if after.is_none() || matches!(after, Some(b' ' | b'\t' | b'>')) {
                return Some(1);
            }
        }
    }
    if s.starts_with("<!--") {
        return Some(2);
    }
    if s.starts_with("<?") {
        return Some(3);
    }
    if b.get(1) == Some(&b'!') && b.get(2).is_some_and(|c| c.is_ascii_alphabetic()) {
        return Some(4);
    }
    if s.starts_with("<![CDATA[") {
        return Some(5);
    }
    // type 6
    let name_start = if b.get(1) == Some(&b'/') { 2 } else { 1 };
    if let Some(end) = scan_tag_name(b, name_start) {
        let name = s[name_start..end].to_ascii_lowercase();
        if BLOCK_TAGS.contains(&name.as_str()) {
            let after = b.get(end);
            if after.is_none() || matches!(after, Some(b' ' | b'\t' | b'>')) || s[end..].starts_with("/>") {
                return Some(6);
            }
        }
    }
    // type 7: complete open or closing tag followed only by whitespace
    if !in_paragraph {
        if let Some(end) = scan_raw_html(s, 0) {
            if s[end..].bytes().all(|c| matches!(c, b' ' | b'\t')) {
                return Some(7);
            }
        }
    }
    None
}

const BLOCK_TAGS: &[&str] = &[
    "address", "article", "aside", "base", "basefont", "blockquote", "body", "caption", "center", "col",
    "colgroup", "dd", "details", "dialog", "dir", "div", "dl", "dt", "fieldset", "figcaption", "figure",
    "footer", "form", "frame", "frameset", "h1", "h2", "h3", "h4", "h5", "h6", "head", "header", "hr",
    "html", "iframe", "legend", "li", "link", "main", "menu", "menuitem", "nav", "noframes", "ol",
    "optgroup", "option", "p", "param", "search", "section", "summary", "table", "tbody", "td", "tfoot",
    "th", "thead", "title", "tr", "track", "ul",
];

/// Does `s` contain the end marker for a block HTML type 1..=5 start?
pub(super) fn html_block_ends(kind: u8, s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    match kind {
        1 => ["</script>", "</pre>", "</style>", "</textarea>"].iter().any(|e| lower.contains(e)),
        2 => s.contains("-->"),
        3 => s.contains("?>"),
        4 => s.contains('>'),
        5 => s.contains("]]>"),
        _ => false,
    }
}
