//! HTML output. Walks the block tree into events (block events interleaved
//! with inline events), then renders them with the same mapping the old
//! pipeline used in `render_events`. Output is produced already normalized the
//! way the old pipeline's HTML sanitizer left it:
//! text and attribute escaping, NUL and CR handling, implicit `<tbody>`/`<tr>`
//! wrappers, and the URL scheme policy on `href` and `src`.

use super::block::{Blk, Doc, Ty, NONE};
use super::inline::{self, Ev, Tag};
/// Walks the document into events.
pub(super) fn events(doc: &Doc) -> Vec<Ev> {
    let mut out = Vec::new();
    // Iterative DFS: (block id, phase). phase 0 = enter, 1 = exit.
    let mut stack: Vec<(usize, bool)> = vec![(0, false)];
    while let Some((b, exit)) = stack.pop() {
        let blk: &Blk = &doc.blocks[b];
        if exit {
            if let Some(tag) = exit_tag(blk) {
                out.push(Ev::End(tag));
            }
            continue;
        }
        match blk.ty {
            Ty::Document | Ty::Footnote | Ty::DefList | Ty::DefItem => {}
            Ty::Quote => out.push(Ev::Start(Tag::BlockQuote)),
            Ty::List => out.push(Ev::Start(Tag::List(if blk.ordered { Some(blk.start) } else { None }))),
            Ty::Item => {
                out.push(Ev::Start(Tag::Item));
                if let Some(checked) = blk.task {
                    if blk.task_direct {
                        out.push(Ev::TaskMarker(checked));
                    }
                }
            }
            Ty::Paragraph => {
                // Titles and paragraphs of tight items are unwrapped. A task
                // checkbox goes at the start of an item's first paragraph.
                let tight_item = blk.parent != NONE && {
                    let p = &doc.blocks[blk.parent];
                    p.parent != NONE
                        && matches!(p.ty, Ty::Item | Ty::DefItem)
                        && doc.blocks[p.parent].tight
                };
                let bare = blk.def_title || tight_item;
                if !bare {
                    out.push(Ev::Start(Tag::Paragraph));
                }
                if blk.parent != NONE {
                    let p = &doc.blocks[blk.parent];
                    if p.ty == Ty::Item && !p.task_direct && p.children.first() == Some(&b) {
                        if let Some(checked) = p.task {
                            out.push(Ev::TaskMarker(checked));
                        }
                    }
                }
                out.extend(inline::parse(&blk.content, &doc.refs, false));
                if !bare {
                    out.push(Ev::End(Tag::Paragraph));
                }
                continue;
            }
            Ty::Heading => {
                out.push(Ev::Start(Tag::Heading(blk.level)));
                out.extend(inline::parse(&blk.content, &doc.refs, false));
                out.push(Ev::End(Tag::Heading(blk.level)));
                continue;
            }
            Ty::Code => {
                let tag = if blk.fenced { Tag::CodeBlock(Some(blk.info.clone())) } else { Tag::CodeBlock(None) };
                out.push(Ev::Start(tag));
                if !blk.content.is_empty() {
                    out.push(Ev::Text(blk.content.clone()));
                }
                out.push(Ev::End(Tag::CodeBlock(None)));
                continue;
            }
            Ty::Html => {
                if blk.html_indent > 0 {
                    out.push(Ev::Text(" ".repeat(blk.html_indent)));
                }
                continue;
            }
            Ty::Meta => {
                if !blk.content.is_empty() {
                    out.push(Ev::Text(blk.content.clone()));
                }
                continue;
            }
            Ty::Rule => {
                out.push(Ev::Rule);
                continue;
            }
            Ty::Table => {
                table_events(doc, blk, &mut out);
                continue;
            }
            Ty::TableRow => continue,
        }
        // exit marker, then children in reverse so they pop in order
        stack.push((b, true));
        for &c in blk.children.iter().rev() {
            stack.push((c, false));
        }
    }
    out
}

/// A table: header row, then one `<tbody>` holding the body rows (if any).
/// Cells are split and padded or truncated to the header's column count.
fn table_events(doc: &Doc, blk: &Blk, out: &mut Vec<Ev>) {
    let cols = blk.cols;
    out.push(Ev::Start(Tag::Table));
    out.push(Ev::Start(Tag::TableHead));
    for cell in split_cells(&blk.content, cols) {
        push_cell(doc, &cell, out);
    }
    out.push(Ev::End(Tag::TableHead));
    if !blk.children.is_empty() {
        out.push(Ev::Start(Tag::TableBody));
        for &row in &blk.children {
            out.push(Ev::Start(Tag::TableRow));
            for cell in split_cells(&doc.blocks[row].content, cols) {
                push_cell(doc, &cell, out);
            }
            out.push(Ev::End(Tag::TableRow));
        }
        out.push(Ev::End(Tag::TableBody));
    }
    out.push(Ev::End(Tag::Table));
}

fn push_cell(doc: &Doc, cell: &str, out: &mut Vec<Ev>) {
    out.push(Ev::Start(Tag::TableCell));
    // the old parser rewrites `\|` to `|` in the cell before inline parsing.
    let text = cell.replace("\\|", "|");
    out.extend(inline::parse(&text, &doc.refs, true));
    out.push(Ev::End(Tag::TableCell));
}

/// Splits a table row into cells: an optional leading pipe, then cells up to
/// each unescaped pipe. Cells are trimmed; missing cells become empty, and
/// cells past `cols` are dropped.
fn split_cells(line: &str, cols: usize) -> Vec<String> {
    let b = line.as_bytes();
    let is_ws = |c: u8| c == b' ' || c == b'\t';
    let mut i = 0;
    let mut cells: Vec<String> = Vec::new();
    while i < b.len() && is_ws(b[i]) {
        i += 1;
    }
    loop {
        if i < b.len() && b[i] == b'|' {
            i += 1;
        }
        while i < b.len() && is_ws(b[i]) {
            i += 1;
        }
        if i >= b.len() || b[i] == b'\n' || b[i] == b'\r' {
            break;
        }
        let start = i;
        let mut j = i;
        while j < b.len() && !(b[j] == b'|' && !(j > 0 && b[j - 1] == b'\\')) {
            j += 1;
        }
        cells.push(line[start..j].trim_matches(|c| c == ' ' || c == '\t').to_string());
        i = j;
    }
    cells.resize(cols.max(cells.len()), String::new());
    cells.truncate(cols);
    cells
}

fn exit_tag(blk: &Blk) -> Option<Tag> {
    Some(match blk.ty {
        Ty::Document | Ty::Footnote | Ty::DefList | Ty::DefItem => return None,
        Ty::Quote => Tag::BlockQuote,
        Ty::List => Tag::List(if blk.ordered { Some(blk.start) } else { None }),
        Ty::Item => Tag::Item,
        Ty::Paragraph | Ty::Heading | Ty::Code | Ty::Html | Ty::Rule | Ty::Meta | Ty::Table | Ty::TableRow => return None,
    })
}

// ---------------------------------------------------------------- escaping

/// Attribute value as the old pipeline's sanitizer serialized it: NUL becomes
/// U+FFFD, CR becomes LF, and `& " < > nbsp` are escaped.
pub(super) fn attr_out(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '"' => out.push_str("&quot;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '\0' => out.push('\u{FFFD}'),
            '\r' => out.push('\n'),
            _ => out.push(c),
        }
    }
}

/// Element text as the old pipeline's sanitizer serialized it: `& < > nbsp`
/// escaped, NUL dropped, CR becomes LF.
pub(super) fn text_out(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '\0' => {}
            '\r' => out.push('\n'),
            _ => out.push(c),
        }
    }
}

// ---------------------------------------------------------------- rendering

/// Link state while rendering: `Bad` links emit no anchor, `Closed` anchors
/// were ended early by a nested link.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LinkState {
    Bad,
    Open,
    Closed,
}

/// Renders events to HTML. Mirrors the old `render_events` mapping.
pub(super) fn render(events: &[Ev]) -> String {
    render_with(events, false)
}

/// Renders events to HTML with bare-URL autolinking in plain text: the web
/// board's log history uses this.
pub(super) fn render_autolinked(events: &[Ev]) -> String {
    render_with(events, true)
}

fn render_with(events: &[Ev], autolink: bool) -> String {
    let mut out = String::new();
    let mut links: Vec<LinkState> = Vec::new();
    let mut a_open = false;
    let mut in_code_block = false;
    let mut in_image = 0usize;
    // Autolinking needs whole text runs: inline parsing splits one sentence
    // across Text events at a lone `_`, `-` or `.`, so adjacent text events
    // are joined before the bare-URL scan sees them.
    let mut pending = String::new();
    for ev in events {
        if autolink {
            if let Ev::Text(s) = ev {
                if !in_code_block && links.is_empty() && in_image == 0 {
                    pending.push_str(s);
                    continue;
                }
            }
            if !pending.is_empty() {
                linkify_text(&pending, &mut out);
                pending.clear();
            }
        }
        match ev {
            Ev::Start(tag) => match tag {
                Tag::Paragraph => out.push_str("<p>"),
                Tag::Heading(n) => out.push_str(&format!("<h{}>", n)),
                Tag::BlockQuote => out.push_str("<blockquote>"),
                // The sanitizer strips `class` from <code> (no allowance for
                // that tag), so the info string never reaches the output.
                Tag::CodeBlock(_) => {
                    in_code_block = true;
                    out.push_str("<pre><code>");
                }
                Tag::Link(dest, _title) => {
                    if url_scheme_ok(dest) {
                        // An `<a>` inside an open `<a>` closes the outer one
                        // (the HTML parser's rule, applied by the sanitizer).
                        if a_open {
                            out.push_str("</a>");
                            if let Some(outer) = links.iter_mut().rev().find(|s| **s == LinkState::Open) {
                                *outer = LinkState::Closed;
                            }
                        }
                        out.push_str("<a");
                        if super::url::href_allowed(dest) {
                            out.push_str(" href=\"");
                            attr_out(dest, &mut out);
                            out.push('"');
                        }
                        out.push_str(" rel=\"noopener noreferrer\">");
                        a_open = true;
                        links.push(LinkState::Open);
                    } else {
                        links.push(LinkState::Bad);
                    }
                }
                Tag::Image(dest, title) => {
                    in_image += 1;
                    if url_scheme_ok(dest) {
                        out.push_str("<img");
                        if super::url::href_allowed(dest) {
                            out.push_str(" src=\"");
                            attr_out(dest, &mut out);
                            out.push('"');
                        }
                        out.push_str(" alt=\"");
                        attr_out(title, &mut out);
                        out.push_str("\">");
                    }
                }
                Tag::Emphasis => out.push_str("<em>"),
                Tag::Strong => out.push_str("<strong>"),
                Tag::Strike => out.push_str("<del>"),
                Tag::List(None) => out.push_str("<ul>"),
                Tag::List(Some(start)) => out.push_str(&format!("<ol start=\"{}\">", start)),
                Tag::Item => out.push_str("<li>"),
                Tag::Table => out.push_str("<table>"),
                Tag::TableHead => out.push_str("<thead><tr>"),
                Tag::TableBody => out.push_str("<tbody>"),
                Tag::TableRow => out.push_str("<tr>"),
                Tag::TableCell => out.push_str("<td>"),
            },
            Ev::End(tag) => match tag {
                Tag::Paragraph => out.push_str("</p>"),
                Tag::Heading(n) => out.push_str(&format!("</h{}>", n)),
                Tag::BlockQuote => out.push_str("</blockquote>"),
                Tag::CodeBlock(_) => {
                    in_code_block = false;
                    out.push_str("</code></pre>");
                }
                Tag::Link(..) => {
                    if links.pop() == Some(LinkState::Open) {
                        out.push_str("</a>");
                        a_open = false;
                    }
                }
                Tag::Image(..) => {
                    in_image = in_image.saturating_sub(1);
                }
                Tag::Emphasis => out.push_str("</em>"),
                Tag::Strong => out.push_str("</strong>"),
                Tag::Strike => out.push_str("</del>"),
                Tag::List(None) => out.push_str("</ul>"),
                Tag::List(Some(_)) => out.push_str("</ol>"),
                Tag::Item => out.push_str("</li>"),
                Tag::Table => out.push_str("</table>"),
                Tag::TableHead => out.push_str("</tr></thead>"),
                Tag::TableBody => out.push_str("</tbody>"),
                Tag::TableRow => out.push_str("</tr>"),
                Tag::TableCell => out.push_str("</td>"),
            },
            Ev::Text(s) => text_out(s, &mut out),
            Ev::Code(s) => {
                out.push_str("<code>");
                text_out(s, &mut out);
                out.push_str("</code>");
            }
            Ev::TaskMarker(checked) => {
                // The <li> was just emitted; tag it and add the checkbox.
                if let Some(pos) = out.rfind("<li>") {
                    out.replace_range(pos..pos + 4, "<li class=\"task-item\">");
                }
                out.push_str(if *checked {
                    "<input type=\"checkbox\" disabled=\"\" checked=\"\"> "
                } else {
                    "<input type=\"checkbox\" disabled=\"\"> "
                });
            }
            Ev::SoftBreak => out.push('\n'),
            Ev::HardBreak => out.push_str("<br>"),
            Ev::Rule => out.push_str("<hr>"),
        }
    }
    if autolink && !pending.is_empty() {
        linkify_text(&pending, &mut out);
    }
    out
}

// ------------------------------------------------------------ bare URLs

/// A character that ends a bare URL: whitespace, or one browsers never take
/// inside an unescaped URL in running text.
fn url_stop_char(c: char) -> bool {
    c.is_whitespace() || matches!(c, '<' | '>' | '"' | '`')
}

/// Whether a bare scheme may start after `prefix`: not glued to a letter or
/// digit (any script) or to another scheme's characters (`xhttp://`,
/// `éhttps://`, `a.https://`).
fn url_boundary(prefix: &str) -> bool {
    match prefix.chars().next_back() {
        None => true,
        Some(c) => !(c.is_alphanumeric() || matches!(c, '+' | '-' | '.')),
    }
}

/// The end of the bare URL starting at `start` (the scheme's first letter),
/// or None. The set of schemes is the sanitizer's link policy (http, https,
/// mailto, obsidian, file); the trailing punctuation GFM leaves out of an
/// autolink — `? ! . , : * _ ~`, and a `)` beyond the URL's own opening ones —
/// is cut off, so a URL written inside `(...)` stops before the `)`.
fn bare_url_end(s: &str, start: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut j = start;
    while j < b.len() && (b[j].is_ascii_alphanumeric() || matches!(b[j], b'+' | b'-' | b'.')) {
        j += 1;
    }
    if j == start || b.get(j) != Some(&b':') {
        return None;
    }
    let scheme = s[start..j].to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "mailto" | "obsidian" | "file") {
        return None;
    }
    let mut k = j + 1;
    if scheme == "mailto" {
        if k >= b.len() || url_stop_char(s[k..].chars().next()?) {
            return None;
        }
    } else {
        if b.get(k) != Some(&b'/') || b.get(k + 1) != Some(&b'/') {
            return None;
        }
        k += 2;
        if k >= b.len() || url_stop_char(s[k..].chars().next()?) {
            return None;
        }
    }
    let mut e = k;
    while e < b.len() {
        let c = s[e..].chars().next()?;
        if url_stop_char(c) {
            break;
        }
        e += c.len_utf8();
    }
    let mut opens = 0usize;
    let mut closes = 0usize;
    for c in s[start..e].chars() {
        match c {
            '(' => opens += 1,
            ')' => closes += 1,
            _ => {}
        }
    }
    loop {
        let last = s[start..e].chars().next_back()?;
        if matches!(last, '?' | '!' | '.' | ',' | ':' | '*' | '_' | '~') {
            e -= last.len_utf8();
            continue;
        }
        if last == ')' && closes > opens {
            closes -= 1;
            e -= 1;
            continue;
        }
        break;
    }
    if e <= k {
        None
    } else {
        Some(e)
    }
}

/// Writes `s` escaped like `text_out`, with each bare URL in an anchor
/// carrying the same scheme policy, escaping and `rel` as a markdown link.
fn linkify_text(s: &str, out: &mut String) {
    let mut plain = 0usize;
    let mut i = 0usize;
    while i < s.len() {
        let c = s[i..].chars().next().unwrap();
        if c.is_ascii_alphabetic() && url_boundary(&s[..i]) {
            if let Some(end) = bare_url_end(s, i) {
                let url = &s[i..end];
                if url_scheme_ok(url) && super::url::href_allowed(url) {
                    text_out(&s[plain..i], out);
                    out.push_str("<a href=\"");
                    attr_out(url, out);
                    out.push_str("\" rel=\"noopener noreferrer\">");
                    text_out(url, out);
                    out.push_str("</a>");
                    plain = end;
                    i = end;
                    continue;
                }
            }
        }
        i += c.len_utf8();
    }
    if plain < s.len() {
        text_out(&s[plain..], out);
    }
}

/// The old pipeline's pre-sanitizer scheme check on link and image URLs.
pub(super) fn url_scheme_ok(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if let Some(colon) = lower.find(':') {
        if colon < 8 {
            return matches!(&lower[..colon], "http" | "https" | "mailto" | "obsidian" | "file");
        }
    }
    !lower.starts_with("//")
}
