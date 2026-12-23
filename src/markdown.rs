//! Markdown rendering for the web UI: full-note preview, the live notes
//! editor's per-unit rendering, math placeholders and wikilinks.

mod block;
mod casefold;
mod entities;
mod inline;
mod puncttable;
mod render;
mod scan;
mod url;


/// Token for a math region in the placeholder-substituted text.
/// Alphanumeric only, so it survives as an intact text node.
fn math_token(idx: usize) -> String {
    format!("LUNMATH{:04x}Q", idx)
}

/// HTML-escape for use inside a double-quoted attribute.
/// Backslashes are left untouched (KaTeX needs them verbatim).
fn attr_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// Extract `$$display$$` and `$inline$` math regions out of the text.
/// Returns (text_with_tokens, [(tex, is_display)]).
fn extract_math(text: &str) -> (String, Vec<(String, bool)>) {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut out = String::with_capacity(text.len());
    let mut math: Vec<(String, bool)> = Vec::new();
    let mut i = 0;
    while i < n {
        if chars[i] == '$' {
            let display = i + 1 < n && chars[i + 1] == '$';
            let open_len = if display { 2 } else { 1 };
            let body_start = i + open_len;
            if body_start < n && chars[body_start] != ' ' {
                // Find the closing delimiter.
                let mut close: Option<usize> = None;
                let mut j = body_start;
                while j < n {
                    if chars[j] == '$'
                        && (!display || (j + 1 < n && chars[j + 1] == '$'))
                        && (display || j + 1 >= n || chars[j + 1] != '$')
                    {
                        close = Some(j);
                        break;
                    }
                    j += 1;
                }
                if let Some(c) = close {
                    let body: String = chars[body_start..c].iter().collect();
                    if !body.trim().is_empty() {
                        let idx = math.len();
                        math.push((body, display));
                        out.push_str(&math_token(idx));
                        i = c + open_len;
                        continue;
                    }
                }
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    (out, math)
}

/// Escape text for inclusion in HTML element content.
fn text_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

pub fn render_markdown(text: &str) -> String {
    render_pipeline(text, false)
}

/// Markdown for a log entry: the same pipeline as `render_markdown`, and bare
/// URLs (http, https, mailto, obsidian, file) become links, as GFM's autolink
/// literals do. Notes keep `render_markdown`; only the web board's history
/// asks for autolinking.
pub fn render_log_markdown(text: &str) -> String {
    render_pipeline(text, true)
}

fn render_pipeline(text: &str, autolink: bool) -> String {
    let text = resolve_wikilinks(text);
    // Extract math before markdown parsing: the TeX must reach the frontend
    // verbatim (single backslashes, no inline-markup interpretation). The raw
    // TeX travels in a data-tex attribute; the frontend calls katex.render()
    // on each .lun-math element.
    let (no_math, math) = extract_math(&text);
    let doc = block::parse(&no_math);
    let events = render::events(&doc);
    let html = if autolink {
        render::render_autolinked(&events)
    } else {
        render::render(&events)
    };
    // Replace math tokens with KaTeX spans carrying the raw TeX (single
    // backslashes, HTML-escaped for the attribute).
    let spans: Vec<String> = math
        .iter()
        .map(|(tex, display)| {
            let cls = if *display { "lun-math lun-math-display" } else { "lun-math" };
            format!(
                "<span class=\"{}\" data-tex=\"{}\" data-display=\"{}\"></span>",
                cls,
                attr_escape(tex),
                if *display { "1" } else { "0" }
            )
        })
        .collect();
    substitute_math(&html, &spans)
}

/// Single pass over `html`: each placeholder `math_token(idx)` with a known
/// index is replaced by `spans[idx]`. Inserted spans are not rescanned.
fn substitute_math(html: &str, spans: &[String]) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(p) = rest.find("LUNMATH") {
        out.push_str(&rest[..p]);
        let after = &rest[p + "LUNMATH".len()..];
        let hex_len = after.bytes().take_while(|b| b.is_ascii_hexdigit()).count();
        let mut done = false;
        if hex_len > 0 && after.as_bytes().get(hex_len) == Some(&b'Q') {
            if let Ok(idx) = usize::from_str_radix(&after[..hex_len], 16) {
                if idx < spans.len() && math_token(idx) == rest[p..p + "LUNMATH".len() + hex_len + 1] {
                    out.push_str(&spans[idx]);
                    rest = &after[hex_len + 1..];
                    done = true;
                }
            }
        }
        if !done {
            out.push_str("LUNMATH");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Inner HTML for one unit of the live notes editor.
///
/// The client wraps the fragment in its own block element and shows the raw
/// source in a textarea while the unit holds the caret, so the output carries
/// only what the unit needs: inline HTML, a list item, a table row or cell, an
/// `<hr>`, or a KaTeX placeholder. Inline content goes through the same
/// `render_markdown` pipeline as the full preview, so sanitizing and math
/// behave the same in both views.
pub fn render_markdown_unit(text: &str, kind: &str) -> String {
    match kind {
        // Code and fence lines are literal text; the wrapper keeps spacing.
        "code" | "fence" => unit_or_br(&text_escape(text)),
        "math" => render_math_unit(text),
        "thead" => render_table_row(text, true),
        "trow" => render_table_row(text, false),
        "tsep" => String::new(),
        _ => render_line_unit(text),
    }
}

/// A `<br>` for an empty unit, so the line keeps its height.
fn unit_or_br(inner: &str) -> String {
    if inner.trim().is_empty() {
        "<br>".to_string()
    } else {
        inner.to_string()
    }
}

/// KaTeX placeholder for a `$$ ... $$` block (the client renders it).
fn render_math_unit(text: &str) -> String {
    let t = text.trim();
    let inner = t.strip_prefix("$$").unwrap_or(t);
    let inner = inner.strip_suffix("$$").unwrap_or(inner).trim();
    if inner.is_empty() {
        return unit_or_br(&text_escape(text));
    }
    format!(
        "<span class=\"lun-math lun-math-display\" data-tex=\"{}\" data-display=\"1\"></span>",
        attr_escape(inner)
    )
}

/// One table row as flex cells (the client lays rows out as a table).
fn render_table_row(text: &str, header: bool) -> String {
    let mut out = String::from(if header { "<div class=\"md-tr md-thead\">" } else { "<div class=\"md-tr\">" });
    for cell in split_table_cells(text) {
        out.push_str("<span class=\"md-td\">");
        out.push_str(&render_inline(cell.trim()));
        out.push_str("</span>");
    }
    out.push_str("</div>");
    out
}

/// Split a table row into cells. Leading and trailing pipes are optional; `\|`
/// is a literal pipe inside a cell.
fn split_table_cells(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut chars = t.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' && chars.peek() == Some(&'|') {
            cur.push('|');
            chars.next();
        } else if c == '|' {
            cells.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        cells.push(cur);
    }
    cells
}

/// Inner HTML for an ordinary line: rule, heading, quote, list item or
/// paragraph. The client decides the wrapper class from the same markers.
fn render_line_unit(text: &str) -> String {
    if is_hr_line(text) {
        return "<hr>".to_string();
    }
    if let Some((_, content)) = heading_parts(text) {
        return unit_or_br(&render_inline(content));
    }
    if let Some(content) = quote_content(text) {
        return unit_or_br(&render_inline(content));
    }
    if let Some(item) = list_item_parts(text) {
        return render_list_item(&item);
    }
    unit_or_br(&render_inline(text.trim_start()))
}

/// Render inline markdown only: the full pipeline, minus the wrapping `<p>`.
fn render_inline(content: &str) -> String {
    let html = render_markdown(content);
    let t = html.trim();
    let t = t
        .strip_prefix("<p>")
        .and_then(|s| s.strip_suffix("</p>"))
        .unwrap_or(t);
    t.trim().to_string()
}

/// `---`, `***` or `___` (three or more, spaces allowed between).
fn is_hr_line(text: &str) -> bool {
    let t = text.trim();
    let mut chars = t.chars().filter(|c| !c.is_whitespace());
    let Some(first) = chars.next() else { return false };
    if !matches!(first, '-' | '*' | '_') {
        return false;
    }
    let rest: Vec<char> = chars.collect();
    rest.len() >= 2 && rest.iter().all(|c| *c == first)
}

/// `# Title` through `###### Title`: (level, content). Closing `#`s dropped.
fn heading_parts(text: &str) -> Option<(usize, &str)> {
    let t = text.trim_start_matches(' ');
    if text.len() - t.len() > 3 {
        return None;
    }
    let hashes = t.bytes().take_while(|b| *b == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &t[hashes..];
    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let c = rest.trim();
    let stripped = c.trim_end_matches('#');
    let content = if stripped.len() < c.len() && (stripped.is_empty() || stripped.ends_with(' ')) {
        stripped.trim_end()
    } else {
        c
    };
    Some((hashes, content))
}

/// `> quote` (nested `>` markers are stripped too).
fn quote_content(text: &str) -> Option<&str> {
    let t = text.trim_start_matches(' ');
    if text.len() - t.len() > 3 || !t.starts_with('>') {
        return None;
    }
    let mut rest = t;
    while let Some(r) = rest.strip_prefix('>') {
        rest = r.strip_prefix(' ').unwrap_or(r);
    }
    Some(rest)
}

struct ListItem<'a> {
    /// Leading spaces (nesting depth).
    indent: usize,
    /// Ordered list number, or None for a bullet.
    ordered: Option<u64>,
    /// `[ ]` / `[x]` task checkbox state, or None for a plain item.
    task: Option<bool>,
    content: &'a str,
}

/// `- item`, `* item`, `+ item`, `1. item`, `1) item`, `- [ ] task`.
fn list_item_parts(text: &str) -> Option<ListItem<'_>> {
    let indent = text.len() - text.trim_start_matches(' ').len();
    let t = &text[indent..];
    let (ordered, rest) = match t.chars().next() {
        Some('-') | Some('*') | Some('+') => {
            if t.len() > 1 && !t[1..].starts_with(' ') {
                return None;
            }
            (None, &t[1..])
        }
        _ => {
            let digits = t.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits == 0 || digits > 9 {
                return None;
            }
            let delim = t.as_bytes().get(digits).copied()?;
            if delim != b'.' && delim != b')' {
                return None;
            }
            let after = &t[digits + 1..];
            if !after.is_empty() && !after.starts_with(' ') {
                return None;
            }
            (Some(t[..digits].parse::<u64>().ok()?), after)
        }
    };
    let rest = rest.trim_start_matches(' ');
    let mut task = None;
    let mut content = rest;
    for (pat, checked) in [("[ ]", false), ("[x]", true), ("[X]", true)] {
        if let Some(r) = rest.strip_prefix(pat) {
            if r.is_empty() || r.starts_with(' ') {
                task = Some(checked);
                content = r.trim_start_matches(' ');
                break;
            }
        }
    }
    Some(ListItem { indent, ordered, task, content })
}

fn render_list_item(item: &ListItem) -> String {
    let mut class = String::from("md-li");
    if item.task.is_some() {
        class.push_str(" md-task");
    }
    let mut attrs = String::new();
    if let Some(n) = item.ordered {
        attrs.push_str(&format!(" data-n=\"{}\"", n));
    }
    if item.indent > 0 {
        attrs.push_str(&format!(" style=\"margin-left:{:.2}em\"", item.indent as f32 * 0.28));
    }
    let mut out = format!("<div class=\"{}\"{}>", class, attrs);
    match item.task {
        Some(true) => out.push_str("<input type=\"checkbox\" disabled checked>"),
        Some(false) => out.push_str("<input type=\"checkbox\" disabled>"),
        None => {}
    }
    let inline = render_inline(item.content);
    if inline.is_empty() {
        out.push_str("<br>");
    } else {
        out.push_str(&inline);
    }
    out.push_str("</div>");
    out
}

/// Percent-encodes every UTF-8 byte except ASCII alphanumerics and `-_.~`
/// (uppercase hex, as the URL-encoding convention).
fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn resolve_wikilinks(text: &str) -> String {
    let mut result = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '[' && chars.peek() == Some(&'[') {
            chars.next();
            let mut link = String::new();
            loop {
                match chars.next() {
                    Some(']') if chars.peek() == Some(&']') => { chars.next(); break; }
                    Some(ch) => link.push(ch),
                    None => break,
                }
            }
            let encoded = url_encode(&link);
            result.push_str(&format!("[{link}](obsidian://open?vault=personal&file={})", encoded));
        } else {
            result.push(c);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_render_markdown_inline_math_token() {
        let html = render_markdown("some $x^2$ math");
        assert!(html.contains("lun-math"), "inline math span expected: {}", html);
        assert!(html.contains("data-tex=\"x^2\""), "raw TeX in data-tex: {}", html);
        assert!(!html.contains("LUNMATH"), "no leftover tokens: {}", html);
    }

    #[test]
    fn test_render_markdown_backslashes_not_doubled() {
        let html = render_markdown("inline $a\\propto b$ and display $$10^{-4}\\langle f\\rangle$$");
        assert!(html.contains(r#"data-tex="a\propto b""#), "single backslash kept: {}", html);
        assert!(html.contains(r##"data-tex="10^{-4}\langle f\rangle"##), "display math backslashes kept: {}", html);
        assert!(!html.contains("\\\\"), "no doubled backslashes: {}", html);
        assert!(html.contains("data-display=\"1\""), "display flag set: {}", html);
    }

    #[test]
    fn test_render_markdown_tasklist_checkboxes() {
        let html = render_markdown("- [x] done item\n- [ ] open item");
        assert!(html.contains("task-item"), "task-item class present: {}", html);
        assert!(html.contains(r#"<input type="checkbox" disabled="" checked="""#), "checked box: {}", html);
        assert_eq!(html.matches("checkbox").count(), 2, "two checkboxes: {}", html);
    }

    #[test]
    fn test_render_markdown_headings_and_links() {
        let html = render_markdown("# Title\n\n[ok](https://example.com) [bad](javascript:alert(1))");
        assert!(html.contains("<h1>Title</h1>"), "h1: {}", html);
        assert!(html.contains("href=\"https://example.com\""), "safe link: {}", html);
        assert!(!html.contains("javascript:"), "bad scheme stripped: {}", html);
    }

    #[test]
    fn test_render_markdown_wikilinks() {
        let html = render_markdown("[[my note]]");
        assert!(html.contains("obsidian://open?vault=personal"),
            "wikilink should resolve to obsidian:// URL: {}", html);
    }

    #[test]
    fn test_render_markdown_block_math() {
        let html = render_markdown("$$x^2 + y^2$$");
        assert!(html.contains("lun-math-display"), "display math class: {}", html);
        assert!(html.contains("data-tex=\"x^2 + y^2\""), "display TeX verbatim: {}", html);
    }

    #[test]
    fn test_render_markdown_no_math_passthrough() {
        let html = render_markdown("no math here, $5 and $10 prices");
        // "$5 and $10" looks like math to the extractor; KaTeX will just
        // fail softly on it client-side. Either way, no leftover tokens.
        assert!(!html.contains("LUNMATH"), "no leftover tokens: {}", html);
    }

    // ---- Live notes editor: per-unit rendering -----------------------

    #[test]
    fn unit_heading_drops_hashes_and_keeps_inline_markup() {
        let html = render_markdown_unit("## Plan **now**", "line");
        assert!(html.contains("Plan <strong>now</strong>"), "{}", html);
        assert!(!html.contains("##"), "hashes must be dropped: {}", html);
        assert!(!html.contains("<h2>") && !html.contains("<p>"), "inner only: {}", html);
    }

    #[test]
    fn unit_hash_without_space_is_a_paragraph() {
        let html = render_markdown_unit("#hashtag", "line");
        assert!(html.contains("#hashtag"), "{}", html);
        assert!(!html.contains("<h1>"), "{}", html);
    }

    #[test]
    fn unit_rules_and_near_misses() {
        assert_eq!(render_markdown_unit("---", "line"), "<hr>");
        assert_eq!(render_markdown_unit("- - -", "line"), "<hr>");
        assert!(!render_markdown_unit("--", "line").contains("<hr>"));
    }

    #[test]
    fn unit_quote_and_bullet_wrappers() {
        let q = render_markdown_unit("> quoted _it_", "line");
        assert!(q.contains("quoted <em>it</em>"), "{}", q);
        assert!(!q.contains("&gt;"), "marker must be stripped: {}", q);

        let b = render_markdown_unit("- item", "line");
        assert!(b.starts_with("<div class=\"md-li\">") && b.contains("item"), "{}", b);
        assert!(!b.contains("<ul>"), "{}", b);
    }

    #[test]
    fn unit_ordered_and_nested_items() {
        let o = render_markdown_unit("3. third", "line");
        assert!(o.contains("data-n=\"3\""), "{}", o);
        assert_eq!(list_item_parts("2) x").unwrap().ordered, Some(2));
        let n = render_markdown_unit("    - deep", "line");
        assert!(n.contains("margin-left:1.12em"), "{}", n);
    }

    #[test]
    fn unit_task_items_show_checkbox_state() {
        let done = render_markdown_unit("- [x] done", "line");
        assert!(done.contains("md-task") && done.contains("checked"), "{}", done);
        assert!(done.contains("done") && !done.contains("[x]"), "{}", done);
        let open = render_markdown_unit("* [ ] open", "line");
        assert!(open.contains("md-task") && !open.contains("checked"), "{}", open);
    }

    #[test]
    fn unit_indented_text_is_not_a_code_block() {
        let html = render_markdown_unit("    not code", "line");
        assert!(!html.contains("<pre>"), "{}", html);
        assert!(html.contains("not code"), "{}", html);
    }

    #[test]
    fn unit_empty_lines_keep_height() {
        assert_eq!(render_markdown_unit("", "line"), "<br>");
        assert_eq!(render_markdown_unit("   ", "code"), "<br>");
        assert!(render_markdown_unit("- ", "line").contains("<br>"));
    }

    #[test]
    fn unit_code_and_fence_are_literal_and_escaped() {
        assert_eq!(render_markdown_unit("if a < b && c", "code"), "if a &lt; b &amp;&amp; c");
        assert_eq!(render_markdown_unit("```rust", "fence"), "```rust");
        // Markdown inside a code line is not rendered.
        assert!(render_markdown_unit("**x**", "code").contains("**x**"));
    }

    #[test]
    fn unit_math_block_keeps_raw_tex() {
        let m = render_markdown_unit("$$\n\\frac{a}{b}\n$$", "math");
        assert!(m.contains("lun-math-display"), "{}", m);
        assert!(m.contains("data-tex=\"\\frac{a}{b}\""), "single backslashes kept: {}", m);
        let empty = render_markdown_unit("$$\n$$", "math");
        assert!(!empty.contains("lun-math"), "{}", empty);
    }

    #[test]
    fn unit_inline_math_in_a_line() {
        let html = render_markdown_unit("energy $E=mc^2$ here", "line");
        assert!(html.contains("data-tex=\"E=mc^2\""), "{}", html);
        assert!(!html.contains("LUNMATH"), "{}", html);
    }

    #[test]
    fn unit_table_rows_and_cells() {
        let head = render_markdown_unit("| a | b |", "thead");
        assert!(head.contains("md-thead"), "{}", head);
        assert_eq!(head.matches("class=\"md-td\"").count(), 2, "{}", head);
        let row = render_markdown_unit("c | **d**", "trow");
        assert!(row.contains("<strong>d</strong>"), "{}", row);
        assert_eq!(row.matches("class=\"md-td\"").count(), 2, "{}", row);
        assert_eq!(render_markdown_unit("|---|---|", "tsep"), "");
    }

    #[test]
    fn unit_escaped_pipe_stays_in_its_cell() {
        let row = render_markdown_unit("| a \\| b | c |", "trow");
        assert_eq!(row.matches("class=\"md-td\"").count(), 2, "{}", row);
        assert!(row.contains("a | b"), "{}", row);
    }

    #[test]
    fn unit_sanitizes_html_and_unsafe_links() {
        let raw = render_markdown_unit("<img src=x onerror=alert(1)> hi", "line");
        assert!(!raw.contains("onerror"), "{}", raw);
        let link = render_markdown_unit("[bad](javascript:alert(1))", "line");
        assert!(!link.contains("href=\"javascript"), "{}", link);
    }

    #[test]
    fn unit_unknown_kind_renders_as_a_line() {
        assert_eq!(render_markdown_unit("plain", "nonsense"), render_markdown_unit("plain", "line"));
    }

    #[test]
    fn log_markdown_autolinks_bare_urls() {
        // The shape agents write: an app URI in parentheses. The closing `)`
        // must stay outside the anchor.
        let html = render_log_markdown(
            "working on (obsidian://open?vault=personal&file=for%20ball%20bounce%2C%20increasing%20chain%20length)",
        );
        assert!(
            html.contains("<a href=\"obsidian://open?vault=personal&amp;file=for%20ball%20bounce%2C%20increasing%20chain%20length\" rel=\"noopener noreferrer\">obsidian://open?vault=personal&amp;file=for%20ball%20bounce%2C%20increasing%20chain%20length</a>)"),
            "obsidian URL linked, closing paren kept outside: {}",
            html
        );
        // An underscore is two Text events in the inline parser; the URL still
        // links as one, and a sentence's full stop stays outside.
        let https = render_log_markdown("see https://example.com/a_b-c?q=1.");
        assert!(https.contains("<a href=\"https://example.com/a_b-c?q=1\""), "{}", https);
        assert!(https.contains("</a>."), "trailing period stays outside: {}", https);
        let mail = render_log_markdown("mail mailto:coder@example.com now");
        assert!(mail.contains("<a href=\"mailto:coder@example.com\""), "{}", mail);
    }

    #[test]
    fn log_markdown_leaves_code_and_existing_links_alone() {
        let code = render_log_markdown("`https://example.com` and\n\n```\nhttps://example.com\n```");
        assert!(!code.contains("<a "), "code spans and blocks untouched: {}", code);
        let link = render_log_markdown("[docs](https://docs.example.com) is https://other.example.com");
        assert!(link.contains("<a href=\"https://docs.example.com\" rel=\"noopener noreferrer\">docs</a>"), "{}", link);
        assert!(link.contains("<a href=\"https://other.example.com\""), "{}", link);
        assert_eq!(link.matches("<a ").count(), 2, "no nested anchor: {}", link);
        let bad = render_log_markdown("javascript:alert(1) and ftp://example.com");
        assert!(!bad.contains("<a "), "schemes outside the policy stay text: {}", bad);
        let glued = render_log_markdown("xhttps://example.com");
        assert!(!glued.contains("<a "), "no link glued to a word: {}", glued);
    }

    #[test]
    fn notes_markdown_does_not_autolink() {
        let html = render_markdown("https://example.com");
        assert!(!html.contains("<a "), "notes keep plain render_markdown: {}", html);
    }

    #[test]
    fn log_markdown_paired_emphasis_splits_a_url() {
        // CommonMark reads `_notes_` as emphasis before autolinking sees the
        // text, so the link covers only the part before it (DECISIONS #73).
        let html = render_log_markdown("see https://example.com/_notes_ today");
        assert!(
            html.contains("<a href=\"https://example.com/\" rel=\"noopener noreferrer\">https://example.com/</a><em>notes</em>"),
            "{}",
            html
        );
    }

    #[test]
    fn log_markdown_url_boundary_and_paren_trim() {
        // A letter or digit in any script before the scheme blocks the link.
        let accented = render_log_markdown("éhttps://example.com");
        assert!(!accented.contains("<a "), "non-ASCII letter before scheme: {}", accented);
        let glued = render_log_markdown("xhttps://example.com");
        assert!(!glued.contains("<a "), "{}", glued);
        let parens = render_log_markdown("see (https://example.com/x))");
        assert!(
            parens.contains("<a href=\"https://example.com/x\" rel=\"noopener noreferrer\">https://example.com/x</a>))"),
            "both unmatched closing parens stay outside: {}",
            parens
        );
    }

    #[test]
    fn log_markdown_matches_notes_markdown_without_urls() {
        // The log pipeline buffers plain-text runs; URL-free markdown must
        // still render byte-for-byte as it does in notes.
        let cases = [
            "# Head\n\n- a\n- **b**",
            "*em* and _em_ and ~~strike~~",
            "a &amp; b &copy; \\*escaped\\*",
            "> quote\n\n---",
            "| a | b |\n|---|---|\n| 1 | 2 |",
            "inline `code` here\n\n```\ncode\n```",
            "[[my note]]",
            "energy $E=mc^2$ and $$x$$",
            "don't -- wait ... ok",
            "[docs](https://docs.example.com)",
        ];
        for s in cases {
            assert_eq!(
                render_log_markdown(s),
                render_markdown(s),
                "URL-free input differs for {:?}",
                s
            );
        }
    }
}
