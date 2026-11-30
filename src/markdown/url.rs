//! The sanitizer's URL policy for `href` and `src`: a value is kept when it
//! has no scheme (relative), or its scheme is on the allowlist and the rest of
//! the URL parses (the WHATWG URL rules that decide whether a parse fails:
//! host, IPv4/IPv6, port). Anything else loses the attribute.
//!
//! Known approximation: non-ASCII hosts are only checked for forbidden code
//! points, not the full IDNA mapping table.

const ALLOWED_SCHEMES: &[&str] = &["http", "https", "ftp", "mailto", "obsidian", "file"];

/// Whether the sanitizer keeps a URL attribute with this (decoded) value.
pub(super) fn href_allowed(value: &str) -> bool {
    // WHATWG: drop ASCII tab/newline anywhere, and leading/trailing C0 or space.
    let cleaned: String = value.chars().filter(|&c| !matches!(c, '\t' | '\n' | '\r')).collect();
    let s = cleaned.trim_matches(|c: char| c <= ' ');
    let Some((scheme, rest)) = split_scheme(s) else {
        // No scheme: a relative reference, kept.
        return true;
    };
    let scheme = scheme.to_ascii_lowercase();
    if !ALLOWED_SCHEMES.contains(&scheme.as_str()) {
        return false;
    }
    let special = matches!(scheme.as_str(), "http" | "https" | "ftp" | "file");
    if special {
        parse_special(&scheme, rest)
    } else {
        parse_non_special(rest)
    }
}

/// Splits `scheme:rest` when the prefix is a valid scheme.
fn split_scheme(s: &str) -> Option<(&str, &str)> {
    let mut chars = s.char_indices();
    match chars.next() {
        Some((_, c)) if c.is_ascii_alphabetic() => {}
        _ => return None,
    }
    for (i, c) in chars {
        if c == ':' {
            return Some((&s[..i], &s[i + 1..]));
        }
        if !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
            return None;
        }
    }
    None
}

/// Special schemes: `//` (or any run of slashes/backslashes) then authority.
fn parse_special(scheme: &str, rest: &str) -> bool {
    let body = if scheme == "file" {
        rest.trim_start_matches(['/', '\\'])
    } else {
        rest.trim_start_matches(['/', '\\'])
    };
    let end = body.find(['/', '\\', '?', '#']).unwrap_or(body.len());
    let authority = &body[..end];
    if scheme == "file" {
        // A file URL may have an empty host; a non-empty host must be valid.
        let host = authority.rsplit('@').next().unwrap_or("");
        if host.is_empty() {
            return true;
        }
        return valid_host(host, true);
    }
    let host_port = authority.rsplit('@').next().unwrap_or("");
    let (host, port) = split_port(host_port);
    if host.is_empty() {
        return false;
    }
    if let Some(p) = port {
        if !p.is_empty() && (!p.bytes().all(|b| b.is_ascii_digit()) || p.parse::<u32>().map_or(true, |v| v > 65535)) {
            return false;
        }
    }
    valid_host(host, true)
}

/// Non-special schemes: an authority only when `//` follows; otherwise an
/// opaque path, which always parses.
fn parse_non_special(rest: &str) -> bool {
    let Some(after) = rest.strip_prefix("//") else {
        return true;
    };
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let authority = &after[..end];
    let host_port = authority.rsplit('@').next().unwrap_or("");
    let (host, port) = split_port(host_port);
    if let Some(p) = port {
        if !p.is_empty() && (!p.bytes().all(|b| b.is_ascii_digit()) || p.parse::<u32>().map_or(true, |v| v > 65535)) {
            return false;
        }
    }
    if host.is_empty() {
        return true;
    }
    if host.starts_with('[') {
        return valid_ipv6_bracketed(host);
    }
    !host.chars().any(is_forbidden_host_cp)
}

/// Splits `host:port`, keeping bracketed IPv6 hosts intact.
fn split_port(s: &str) -> (&str, Option<&str>) {
    if s.starts_with('[') {
        if let Some(close) = s.find(']') {
            let after = &s[close + 1..];
            if let Some(p) = after.strip_prefix(':') {
                return (&s[..close + 1], Some(p));
            }
            return (&s[..close + 1], None);
        }
        return (s, None);
    }
    match s.rfind(':') {
        Some(i) => (&s[..i], Some(&s[i + 1..])),
        None => (s, None),
    }
}

fn is_forbidden_host_cp(c: char) -> bool {
    matches!(c, '\0' | '\t' | '\n' | '\r' | ' ' | '#' | '/' | ':' | '<' | '>' | '?' | '@' | '[' | '\\' | ']' | '^' | '|')
}

fn is_forbidden_domain_cp(c: char) -> bool {
    is_forbidden_host_cp(c) || (c as u32) <= 0x1f || c == '%' || c == '\u{7f}'
}

/// Host for a special scheme (domain or IPv4 or IPv6).
fn valid_host(host: &str, special: bool) -> bool {
    let _ = special;
    if host.starts_with('[') {
        return valid_ipv6_bracketed(host);
    }
    // Percent-decoding does not produce new forbidden code points here
    // beyond what the domain check already rejects.
    let decoded = percent_decode(host);
    if decoded.chars().any(is_forbidden_domain_cp) {
        return false;
    }
    if decoded.is_ascii() {
        let lower = decoded.to_ascii_lowercase();
        for label in lower.split('.') {
            if let Some(rest) = label.strip_prefix("xn--") {
                if !punycode_ok(rest) {
                    return false;
                }
            }
        }
        if ends_in_number(&lower) {
            return parse_ipv4(&lower).is_some();
        }
    }
    true
}

/// Percent-decoding for host validation (invalid escapes are left as-is).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() + 0 && i + 2 <= b.len() - 1 {
            let h = |c: u8| (c as char).to_digit(16);
            if let (Some(x), Some(y)) = (h(b[i + 1]), h(b[i + 2])) {
                out.push((x * 16 + y) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether the last non-empty label looks like an IPv4 number (WHATWG
/// "ends in a number").
fn ends_in_number(host: &str) -> bool {
    let mut parts: Vec<&str> = host.split('.').collect();
    if parts.last() == Some(&"") {
        parts.pop();
    }
    let Some(last) = parts.last() else { return false };
    if !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    if let Some(h) = last.strip_prefix("0x") {
        return h.bytes().all(|b| b.is_ascii_hexdigit());
    }
    false
}

/// IPv4 parser (WHATWG): 1 to 4 parts, each decimal, octal (leading 0) or hex.
fn parse_ipv4(host: &str) -> Option<u32> {
    let mut parts: Vec<&str> = host.split('.').collect();
    if parts.last() == Some(&"") && parts.len() > 1 {
        parts.pop();
    }
    if parts.len() > 4 {
        return None;
    }
    let mut nums = Vec::with_capacity(parts.len());
    for p in &parts {
        nums.push(parse_ipv4_number(p)?);
    }
    let n = nums.len();
    for (i, &v) in nums.iter().enumerate() {
        if i + 1 < n {
            if v > 255 {
                return None;
            }
        } else if v >= 256u64.pow((5 - n) as u32) {
            return None;
        }
    }
    let mut ipv4: u64 = nums[n - 1];
    for (i, &v) in nums[..n - 1].iter().enumerate() {
        ipv4 += v * 256u64.pow((3 - i) as u32);
    }
    Some(ipv4 as u32)
}

fn parse_ipv4_number(s: &str) -> Option<u64> {
    if s.is_empty() {
        return None;
    }
    let (digits, radix) = if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        (h, 16)
    } else if s.len() > 1 && s.starts_with('0') {
        (&s[1..], 8)
    } else {
        (s, 10)
    };
    if digits.is_empty() {
        return Some(0);
    }
    if !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    // Very long numbers overflow u64 and are out of range anyway.
    u64::from_str_radix(digits, radix).ok().or(Some(u64::MAX))
}

/// `xn--` label remainder: basic code points, then a valid punycode tail.
fn punycode_ok(rest: &str) -> bool {
    if rest.is_empty() {
        return false;
    }
    // The part after the last '-' is the variable-length integer stream.
    let (basic, tail) = match rest.rfind('-') {
        Some(i) => (&rest[..i], &rest[i + 1..]),
        None => ("", rest),
    };
    if !basic.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return false;
    }
    tail.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// `[...]` IPv6 literal (WHATWG rules, simplified to the parse/fail decision).
fn valid_ipv6_bracketed(host: &str) -> bool {
    let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) else {
        return false;
    };
    parse_ipv6(inner)
}

fn parse_ipv6(s: &str) -> bool {
    let (head, tail, has_compress) = match s.find("::") {
        Some(i) => {
            if s[i + 2..].contains("::") {
                return false;
            }
            (&s[..i], &s[i + 2..], true)
        }
        None => (s, "", false),
    };
    let count_groups = |part: &str, allow_v4: bool| -> Option<usize> {
        if part.is_empty() {
            return Some(0);
        }
        let groups: Vec<&str> = part.split(':').collect();
        let mut n = 0;
        for (i, g) in groups.iter().enumerate() {
            if allow_v4 && i == groups.len() - 1 && g.contains('.') {
                if !valid_v4_dotted(g) {
                    return None;
                }
                n += 2;
                continue;
            }
            if g.is_empty() || g.len() > 4 || !g.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            n += 1;
        }
        Some(n)
    };
    if has_compress {
        let (Some(h), Some(t)) = (count_groups(head, false), count_groups(tail, true)) else {
            return false;
        };
        h + t < 8
    } else {
        matches!(count_groups(s, true), Some(8))
    }
}

fn valid_v4_dotted(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    if parts.len() != 4 {
        return false;
    }
    parts.iter().all(|p| {
        !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()) && (p.len() == 1 || !p.starts_with('0')) && p.parse::<u32>().map_or(false, |v| v <= 255)
    })
}
