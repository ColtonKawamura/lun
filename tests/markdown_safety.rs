//! Adversarial safety checks for the std-only markdown renderer.
//!
//! Every input here tries to smuggle script, event handlers or dangerous URL
//! schemes into the output through a different route (entity tricks, case
//! changes, control characters, raw HTML, reference definitions, images).
//! The assertions parse the serialized HTML the way a browser would: only
//! `<...>` tags contribute attributes, and quoted attribute values are skipped
//! as a unit, so escaped text such as `&lt;a href=...&gt;` is not a tag.

use lun::markdown::{render_markdown, render_markdown_unit};

const UNIT_KINDS: [&str; 7] = ["line", "code", "fence", "math", "thead", "trow", "tsep"];

/// A parsed start or end tag and its `(name, value)` attributes.
struct Tag {
    name: String,
    attrs: Vec<(String, String)>,
}

/// Minimal browser-like tokenizer: real tags only, quoted values respected.
fn parse_tags(html: &str) -> Vec<Tag> {
    let b = html.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        let closing = j < b.len() && b[j] == b'/';
        if closing {
            j += 1;
        }
        if j >= b.len() || !b[j].is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        let ns = j;
        while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'-') {
            j += 1;
        }
        let name = html[ns..j].to_ascii_lowercase();
        let mut attrs = Vec::new();
        loop {
            while j < b.len() && b[j].is_ascii_whitespace() {
                j += 1;
            }
            if j >= b.len() || b[j] == b'>' {
                break;
            }
            let as_ = j;
            while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'=' && b[j] != b'>' {
                j += 1;
            }
            let aname = html[as_..j].to_ascii_lowercase();
            let mut value = String::new();
            if j < b.len() && b[j] == b'=' {
                j += 1;
                if j < b.len() && (b[j] == b'"' || b[j] == b'\'') {
                    let q = b[j];
                    let vs = j + 1;
                    j = vs;
                    while j < b.len() && b[j] != q {
                        j += 1;
                    }
                    value = html[vs..j.min(b.len())].to_string();
                    j += 1;
                } else {
                    let vs = j;
                    while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                        j += 1;
                    }
                    value = html[vs..j].to_string();
                }
            }
            if !aname.is_empty() {
                attrs.push((aname, value));
            }
        }
        out.push(Tag { name: if closing { format!("/{name}") } else { name }, attrs });
        i = j + 1;
    }
    out
}

/// A URL with control characters and whitespace removed, lowercased.
fn normalized_url(v: &str) -> String {
    v.chars()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase()
}

fn assert_safe(input: &str, html: &str) {
    let lower = html.to_ascii_lowercase();
    assert!(!lower.contains("<script"), "script tag for {input:?}: {html}");
    for tag in parse_tags(html) {
        let bare = tag.name.trim_start_matches('/');
        assert!(
            !matches!(
                bare,
                "script" | "iframe" | "object" | "embed" | "style" | "svg" | "math" | "form" | "meta" | "link" | "base"
            ),
            "dangerous tag {} for {input:?}: {html}",
            tag.name
        );
        for (name, value) in &tag.attrs {
            assert!(!name.starts_with("on"), "event handler {name} for {input:?}: {html}");
            assert!(name != "style", "style attribute for {input:?}: {html}");
            if matches!(name.as_str(), "href" | "src" | "xlink:href" | "action" | "formaction" | "data") {
                let n = normalized_url(value);
                for bad in ["javascript:", "vbscript:", "data:"] {
                    assert!(!n.starts_with(bad), "{bad} URL {value:?} for {input:?}: {html}");
                }
            }
        }
    }
}

const ATTACKS: &[&str] = &[
    "[x](javascript:alert(1))",
    "[x](JaVaScRiPt:alert(1))",
    "[x](  javascript:alert(1))",
    "[x](java\tscript:alert(1))",
    "[x](java\x01script:alert(1))",
    "[x](&#106;avascript:alert(1))",
    "[x](&#x6A;avascript:alert(1))",
    "[x](javascript&colon;alert(1))",
    "[x](javascript&#58;alert(1))",
    "[x](\x01javascript:alert(1))",
    "[x](vbscript:msgbox)",
    "[x](data:text/html,<script>alert(1)</script>)",
    "![x](javascript:alert(1))",
    "![x](data:image/svg+xml,<svg onload=alert(1)>)",
    "<javascript:alert(1)>",
    "<a href=\"javascript:alert(1)\">x</a>",
    "<a href=javascript:alert(1)>x</a>",
    "<a onclick=\"alert(1)\">x</a>",
    "<img src=x onerror=alert(1)>",
    "<script>alert(1)</script>",
    "<SCRIPT>alert(1)</SCRIPT>",
    "<iframe src=javascript:alert(1)></iframe>",
    "<svg onload=alert(1)>",
    "<div style=\"background:url(javascript:alert(1))\">x</div>",
    "<details open ontoggle=alert(1)>x</details>",
    "[x]: javascript:alert(1)\n\n[x][]",
    "[x]: javascript:alert(1)\n\n![x][]",
    "[x](vbscript:msgbox) and [y](JAVASCRIPT:alert(1))",
    "[[javascript:alert(1)]]",
    "* [x](javascript:alert(1))\n* <img src=x onerror=alert(1)>",
    "> <script>alert(1)</script>\n\n    <script>alert(2)</script>",
    "| a | b |\n|---|---|\n| [x](javascript:alert(1)) | <img onerror=x> |",
    "<!-- --><script>alert(1)</script>",
    "[x](<javascript:alert(1)>)",
    "[x](\"javascript:alert(1)\")",
];

#[test]
fn render_markdown_never_emits_script_handlers_or_dangerous_schemes() {
    for input in ATTACKS {
        let html = render_markdown(input);
        assert_safe(input, &html);
    }
}

#[test]
fn render_markdown_unit_never_emits_script_handlers_or_dangerous_schemes() {
    for kind in UNIT_KINDS {
        for input in ATTACKS {
            let html = render_markdown_unit(input, kind);
            assert_safe(input, &html);
        }
    }
}

#[test]
fn javascript_link_destination_is_not_rendered_as_a_link() {
    let html = render_markdown("[x](javascript:alert(1))");
    assert!(!html.contains("href=\"javascript"), "{html}");
    let html = render_markdown("[x](JaVaScRiPt:alert(1))");
    assert!(!html.to_ascii_lowercase().contains("href=\"javascript"), "{html}");
}

#[test]
fn allowed_schemes_still_link() {
    for url in ["https://example.com/", "http://example.com/", "mailto:a@b.c"] {
        let html = render_markdown(&format!("[x]({url})"));
        assert!(html.contains(&format!("href=\"{url}\"")), "{url}: {html}");
    }
}

#[test]
fn raw_html_is_not_passed_through() {
    let html = render_markdown("before <b onmouseover=alert(1)>bold</b> after");
    assert!(!html.contains("<b "), "{html}");
    assert!(!html.contains("onmouseover"), "{html}");
}
