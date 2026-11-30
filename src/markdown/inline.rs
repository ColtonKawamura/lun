//! Inline parsing: code spans, emphasis and strikethrough (delimiter stack),
//! links and images (inline, full, collapsed and shortcut references),
//! autolinks, raw HTML (recognized, then dropped), character references,
//! backslash escapes and line breaks. Output is a flat event stream that the
//! renderer turns into HTML.
//!
//! Nodes live in an arena and form a doubly linked sequence; wrapper nodes
//! (emphasis, links) own a sub-sequence through `first`/`last`. Delimiter runs
//! form a second doubly linked list (`dprev`/`dnext`) in source order.

use super::scan;
use std::collections::HashMap;

pub(super) const NONE: usize = usize::MAX;

/// Events consumed by the HTML renderer.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Ev {
    Start(Tag),
    End(Tag),
    Text(String),
    Code(String),
    SoftBreak,
    HardBreak,
    Rule,
    TaskMarker(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Tag {
    Paragraph,
    Heading(u8),
    BlockQuote,
    /// Fenced info string (raw), or None for indented code.
    CodeBlock(Option<String>),
    /// None for bullets, Some(start) for ordered lists.
    List(Option<u64>),
    Item,
    Emphasis,
    Strong,
    Strike,
    Link(String, String),
    Image(String, String),
    Table,
    TableHead,
    TableBody,
    TableRow,
    TableCell,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Root,
    Text,
    Code,
    Break,
    Delim,
    Bracket,
    /// Straight quote candidate (`'` or `"`), resolved to curly quotes later.
    Quote,
    Emph,
    Strong,
    Strike,
    Link,
    Image,
    Dead,
}

#[derive(Clone, Debug)]
struct N {
    kind: Kind,
    text: String,
    prev: usize,
    next: usize,
    first: usize,
    last: usize,
    hard: bool,
    dest: String,
    title: String,
    /// Delimiter run: char, remaining count, original count, flanking.
    ch: u8,
    count: usize,
    orig: usize,
    can_open: bool,
    can_close: bool,
    dprev: usize,
    dnext: usize,
    /// Bracket: still eligible to open a link; source offset after `[`;
    /// delimiter-list tail when it was opened.
    active: bool,
    src_start: usize,
    delim_bottom: usize,
    image: bool,
}

impl N {
    fn new(kind: Kind) -> N {
        N {
            kind,
            text: String::new(),
            prev: NONE,
            next: NONE,
            first: NONE,
            last: NONE,
            hard: false,
            dest: String::new(),
            title: String::new(),
            ch: 0,
            count: 0,
            orig: 0,
            can_open: false,
            can_close: false,
            dprev: NONE,
            dnext: NONE,
            active: true,
            src_start: 0,
            delim_bottom: NONE,
            image: false,
        }
    }
}

struct P<'a> {
    s: &'a str,
    b: &'a [u8],
    pos: usize,
    arena: Vec<N>,
    dhead: usize,
    dtail: usize,
    brackets: Vec<usize>,
    refs: &'a HashMap<String, (String, String)>,
    /// Inside a table cell: `\|` in a code span is a literal pipe.
    in_table: bool,
}

/// Parses paragraph or heading content into events.
pub(super) fn parse(s: &str, refs: &HashMap<String, (String, String)>, in_table: bool) -> Vec<Ev> {
    let mut p = P {
        s,
        b: s.as_bytes(),
        pos: 0,
        arena: vec![N::new(Kind::Root)],
        dhead: NONE,
        dtail: NONE,
        brackets: Vec::new(),
        refs,
        in_table,
    };
    while p.pos < p.b.len() {
        p.parse_item();
    }
    p.process_emphasis(NONE);
    p.literalize_brackets();
    p.smart_quotes();
    let mut out = Vec::new();
    let first = p.arena[0].first;
    p.emit_seq(first, &mut out);
    out
}

impl<'a> P<'a> {
    fn alloc(&mut self, n: N) -> usize {
        self.arena.push(n);
        self.arena.len() - 1
    }

    fn root_tail(&self) -> usize {
        self.arena[0].last
    }

    /// Appends node `id` at the end of the root sequence.
    fn append_root(&mut self, id: usize) {
        let tail = self.root_tail();
        self.arena[id].prev = tail;
        self.arena[id].next = NONE;
        if tail == NONE {
            self.arena[0].first = id;
        } else {
            self.arena[tail].next = id;
        }
        self.arena[0].last = id;
    }

    fn push_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let tail = self.root_tail();
        if tail != NONE && self.arena[tail].kind == Kind::Text {
            self.arena[tail].text.push_str(text);
            return;
        }
        let mut n = N::new(Kind::Text);
        n.text = text.to_string();
        let id = self.alloc(n);
        self.append_root(id);
    }

    fn peek(&self, i: usize) -> Option<u8> {
        self.b.get(i).copied()
    }

    fn char_before(&self, i: usize) -> Option<char> {
        self.s[..i].chars().next_back()
    }

    fn char_at(&self, i: usize) -> Option<char> {
        self.s[i..].chars().next()
    }

    fn is_special(&self, i: usize) -> bool {
        match self.b[i] {
            b'\n' | b'\\' | b'`' | b'*' | b'_' | b'~' | b'[' | b']' | b'<' | b'&' | b'\'' | b'"' | b'-' | b'.' | b'$' => true,
            b'!' => self.peek(i + 1) == Some(b'['),
            _ => false,
        }
    }

    fn parse_item(&mut self) {
        match self.b[self.pos] {
            b'\n' => self.parse_newline(),
            b'\\' => self.parse_backslash(),
            b'`' => self.parse_backticks(),
            b'$' => self.parse_math(),
            c @ (b'*' | b'_' | b'~') => self.parse_delim_run(c),
            b'[' => {
                self.pos += 1;
                self.push_bracket(false);
            }
            b'!' if self.peek(self.pos + 1) == Some(b'[') => {
                self.pos += 2;
                self.push_bracket(true);
            }
            b']' => self.parse_close_bracket(),
            b'<' => self.parse_lt(),
            b'&' => self.parse_amp(),
            b'\'' | b'"' => self.parse_quote(),
            b'-' => self.parse_dashes(),
            b'.' => self.parse_dots(),
            _ => {
                let start = self.pos;
                let mut i = start + 1;
                while i < self.b.len() && !self.is_special(i) {
                    i += 1;
                }
                self.pos = i;
                self.push_text(&self.s[start..i].to_string());
            }
        }
    }

    /// A `$` math delimiter, as the old parser reads them (`ENABLE_MATH`). A
    /// span opens at `$` (or `$$` for display) followed by a non-space, and
    /// closes at a `$` preceded by a non-space (`$$` for display), with braces
    /// balanced in between. Math is dropped from the output, so the span emits
    /// nothing. An opener that finds no closer is a literal `$`.
    fn parse_math(&mut self) {
        let at = self.pos;
        let display = self.peek(at + 1) == Some(b'$');
        let open_len = if display { 2 } else { 1 };
        let can_open = self.peek(at + 1).is_some_and(|c| !c.is_ascii_whitespace());
        if can_open {
            if let Some((close, len)) = self.math_close(at + open_len, display) {
                self.push_dead();
                self.pos = close + len;
                return;
            }
        }
        self.pos = at + 1;
        self.push_text("$");
    }

    /// The closing delimiter of a math span whose content starts at `body`:
    /// (position, length). Any other same-level `$` before it, or a `}` that
    /// closes a brace opened before `body`, means there is none.
    fn math_close(&self, body: usize, display: bool) -> Option<(usize, usize)> {
        let mut depth = 0i64;
        let mut j = body;
        while j < self.b.len() {
            match self.b[j] {
                b'{' => depth += 1,
                b'}' => {
                    depth -= 1;
                    if depth < 0 {
                        return None;
                    }
                }
                b'$' if depth == 0 => {
                    if display {
                        return if self.peek(j + 1) == Some(b'$') { Some((j, 2)) } else { None };
                    }
                    let can_close = j > 0 && !self.b[j - 1].is_ascii_whitespace();
                    return if can_close { Some((j, 1)) } else { None };
                }
                _ => {}
            }
            j += 1;
        }
        None
    }

    /// Appends an empty node: nothing is output, and text on either side stays
    /// apart (so line-break rules see the node, not the text before it).
    fn push_dead(&mut self) {
        let id = self.alloc(N::new(Kind::Dead));
        self.append_root(id);
    }

    fn parse_dashes(&mut self) {
        let start = self.pos;
        let count = self.b[start..].iter().take_while(|&&c| c == b'-').count();
        self.pos = start + count;
        if count == 1 {
            self.push_text("-");
            return;
        }
        let text: String = match count {
            2 => "\u{2013}".into(),
            3 => "\u{2014}".into(),
            _ => {
                let (ems, ens) = match count % 6 {
                    0 | 3 => (count / 3, 0),
                    2 | 4 => (0, count / 2),
                    1 => (count / 3 - 1, 2),
                    _ => (count / 3, 1),
                };
                let mut t = "\u{2014}".repeat(ems);
                t.push_str(&"\u{2013}".repeat(ens));
                t
            }
        };
        self.push_text(&text);
    }

    /// `...` is an ellipsis.
    fn parse_dots(&mut self) {
        if self.peek(self.pos + 1) == Some(b'.') && self.peek(self.pos + 2) == Some(b'.') {
            self.pos += 3;
            self.push_text("\u{2026}");
        } else {
            self.pos += 1;
            self.push_text(".");
        }
    }

    /// Straight quote: flags follow the delimiter-run rules; the curly form
    /// is chosen in `smart_quotes`.
    fn parse_quote(&mut self) {
        let at = self.pos;
        let ch = self.b[at];
        self.pos += 1;
        let prev = self.char_before(at);
        let next = self.char_at(at + 1);
        let (can_open, can_close) = quote_flags(ch, prev, next);
        let mut n = N::new(Kind::Quote);
        n.ch = ch;
        n.can_open = can_open;
        n.can_close = can_close;
        let id = self.alloc(n);
        self.append_root(id);
    }

    /// Resolves straight quotes into curly quotes in document order.
    fn smart_quotes(&mut self) {
        let mut single_open = NONE;
        let mut double_open = false;
        let mut stack: Vec<usize> = Vec::new();
        let mut cur = self.arena[0].first;
        loop {
            if cur == NONE {
                match stack.pop() {
                    Some(w) => {
                        cur = self.arena[w].next;
                        continue;
                    }
                    None => break,
                }
            }
            let kind = self.arena[cur].kind;
            match kind {
                Kind::Quote => {
                    let (ch, can_open, can_close) = {
                        let n = &self.arena[cur];
                        (n.ch, n.can_open, n.can_close)
                    };
                    if ch == b'\'' {
                        if single_open != NONE && can_close {
                            self.arena[single_open].text = "\u{2018}".into();
                            single_open = NONE;
                        } else if can_open {
                            single_open = cur;
                        }
                        self.arena[cur].text = "\u{2019}".into();
                    } else {
                        let text = if can_close && double_open {
                            double_open = false;
                            "\u{201D}"
                        } else {
                            if can_open && !double_open {
                                double_open = true;
                            }
                            "\u{201C}"
                        };
                        self.arena[cur].text = text.into();
                    }
                    self.arena[cur].kind = Kind::Text;
                }
                Kind::Emph | Kind::Strong | Kind::Strike | Kind::Link | Kind::Image => {
                    let first = self.arena[cur].first;
                    if first != NONE {
                        stack.push(cur);
                        cur = first;
                        continue;
                    }
                }
                _ => {}
            }
            cur = self.arena[cur].next;
        }
    }

    fn parse_newline(&mut self) {
        self.pos += 1;
        let mut hard = false;
        let tail = self.root_tail();
        if tail != NONE && self.arena[tail].kind == Kind::Text {
            let t = &mut self.arena[tail].text;
            let trimmed_len = t.trim_end_matches([' ', '\t']).len();
            if t.len() - trimmed_len >= 2 {
                hard = true;
            }
            t.truncate(trimmed_len);
        }
        while matches!(self.peek(self.pos), Some(b' ') | Some(b'\t')) {
            self.pos += 1;
        }
        let mut n = N::new(Kind::Break);
        n.hard = hard;
        let id = self.alloc(n);
        self.append_root(id);
    }

    fn parse_backslash(&mut self) {
        match self.peek(self.pos + 1) {
            Some(b'\n') => {
                self.pos += 2;
                while matches!(self.peek(self.pos), Some(b' ') | Some(b'\t')) {
                    self.pos += 1;
                }
                let mut n = N::new(Kind::Break);
                n.hard = true;
                let id = self.alloc(n);
                self.append_root(id);
            }
            Some(c) if scan::is_punct(c) => {
                self.pos += 2;
                let t = (c as char).to_string();
                self.push_text(&t);
            }
            _ => {
                self.pos += 1;
                self.push_text("\\");
            }
        }
    }

    fn parse_backticks(&mut self) {
        let start = self.pos;
        let mut n = 0;
        while self.peek(start + n) == Some(b'`') {
            n += 1;
        }
        let mut i = start + n;
        while let Some(off) = self.s[i..].find('`') {
            let j = i + off;
            let mut m = 0;
            while self.peek(j + m) == Some(b'`') {
                m += 1;
            }
            if m == n {
                let raw = &self.s[start + n..j];
                let mut content: String = raw.replace('\n', " ");
                if self.in_table {
                    content = content.replace("\\|", "|");
                }
                let bytes = content.as_bytes();
                if bytes.len() >= 2
                    && bytes[0] == b' '
                    && bytes[bytes.len() - 1] == b' '
                    && bytes.iter().any(|&c| c != b' ')
                {
                    content = content[1..content.len() - 1].to_string();
                }
                self.pos = j + m;
                let mut node = N::new(Kind::Code);
                node.text = content;
                let id = self.alloc(node);
                self.append_root(id);
                return;
            }
            i = j + m;
        }
        self.pos = start + n;
        let t = "`".repeat(n);
        self.push_text(&t);
    }

    fn parse_delim_run(&mut self, c: u8) {
        let start = self.pos;
        let mut n = 0;
        while self.peek(start + n) == Some(c) {
            n += 1;
        }
        self.pos = start + n;
        // Tilde runs longer than two are not delimiters.
        if c == b'~' && n > 2 {
            let t = "~".repeat(n);
            self.push_text(&t);
            return;
        }
        let before = self.char_before(start).unwrap_or('\n');
        let after = self.char_at(start + n).unwrap_or('\n');
        let (can_open, can_close) = if c == b'~' {
            tilde_flags(n, self.char_before(start), self.char_at(start + n))
        } else {
            let left = !is_unicode_ws(after) && (!is_unicode_punct(after) || is_unicode_ws(before) || is_unicode_punct(before));
            let right = !is_unicode_ws(before) && (!is_unicode_punct(before) || is_unicode_ws(after) || is_unicode_punct(after));
            if c == b'*' {
                (left, right)
            } else {
                (left && (!right || is_unicode_punct(before)), right && (!left || is_unicode_punct(after)))
            }
        };
        let mut node = N::new(Kind::Delim);
        node.ch = c;
        node.count = n;
        node.orig = n;
        node.can_open = can_open;
        node.can_close = can_close;
        let id = self.alloc(node);
        self.append_root(id);
        // push onto the delimiter list
        self.arena[id].dprev = self.dtail;
        if self.dtail == NONE {
            self.dhead = id;
        } else {
            self.arena[self.dtail].dnext = id;
        }
        self.dtail = id;
    }

    fn push_bracket(&mut self, image: bool) {
        let mut n = N::new(Kind::Bracket);
        n.image = image;
        n.src_start = self.pos;
        n.delim_bottom = self.dtail;
        let id = self.alloc(n);
        self.append_root(id);
        self.brackets.push(id);
    }

    fn parse_close_bracket(&mut self) {
        let close = self.pos;
        self.pos += 1;
        let Some(&opener) = self.brackets.last() else {
            self.push_text("]");
            return;
        };
        if !self.arena[opener].active {
            self.brackets.pop();
            self.literalize(opener);
            self.push_text("]");
            return;
        }
        let image = self.arena[opener].image;
        let text_raw = &self.s[self.arena[opener].src_start..close];
        // 1. inline link
        if self.peek(self.pos) == Some(b'(') {
            if let Some((end, dest, title)) = self.scan_inline_tail(self.pos) {
                self.pos = end;
                self.finish_link(opener, image, dest, title);
                return;
            }
        }
        // 2. reference: full `[label]`, collapsed `[]`, or shortcut. A label
        // that reads as a footnote (`[^x]`) is not a full reference.
        let mut key = super::block::normalize_label(text_raw);
        let mut next = self.pos;
        let mut full = false;
        if self.peek(self.pos) == Some(b'[') {
            if self.peek(self.pos + 1) == Some(b']') {
                next = self.pos + 2;
            } else if let Some((end, label)) = self.scan_label(self.pos) {
                if !is_footnote_text(label) {
                    key = super::block::normalize_label(label);
                    next = end;
                    full = true;
                }
            }
        }
        // Footnote references (old syntax) are shortcut or collapsed only, and
        // they vanish from the output: the `[]` of a collapsed one stays text.
        if !full && is_footnote_text(text_raw) {
            self.footnote_ref(opener, image, close + 1);
            return;
        }
        self.pos = next;
        match self.refs.get(&key).cloned() {
            Some((dest, title)) if !key.is_empty() => self.finish_link(opener, image, dest, title),
            _ => {
                self.pos = close + 1;
                self.brackets.pop();
                self.literalize(opener);
                self.push_text("]");
            }
        }
    }

    /// Replaces the bracket `opener` and its label by nothing (a footnote
    /// reference). An image's `!` stays as text. Earlier brackets can no
    /// longer open a link, as in the old parser.
    fn footnote_ref(&mut self, opener: usize, image: bool, next_pos: usize) {
        for b in std::mem::take(&mut self.brackets) {
            if b != opener {
                self.literalize(b);
            }
        }
        self.arena[opener].next = NONE;
        self.arena[0].last = opener;
        let bottom = self.arena[opener].delim_bottom;
        if bottom == NONE {
            self.dhead = NONE;
        } else {
            self.arena[bottom].dnext = NONE;
        }
        self.dtail = bottom;
        if image {
            self.arena[opener].kind = Kind::Text;
            self.arena[opener].text = "!".into();
        } else {
            self.arena[opener].kind = Kind::Dead;
        }
        self.pos = next_pos;
    }


    /// Turns the bracket into a literal `[` or `![`.
    fn literalize(&mut self, opener: usize) {
        let image = self.arena[opener].image;
        self.arena[opener].kind = Kind::Text;
        self.arena[opener].text = if image { "![".into() } else { "[".into() };
    }

    /// Makes the link: the sequence after `opener` becomes its content.
    fn finish_link(&mut self, opener: usize, image: bool, dest: String, title: String) {
        self.brackets.pop();
        let bottom = self.arena[opener].delim_bottom;
        self.process_emphasis(bottom);
        let mut node = N::new(if image { Kind::Image } else { Kind::Link });
        node.dest = dest;
        node.title = title;
        let id = self.alloc(node);
        let first = self.arena[opener].next;
        let last = self.root_tail();
        let prev = self.arena[opener].prev;
        if first != NONE {
            self.arena[id].first = first;
            self.arena[id].last = last;
            self.arena[first].prev = NONE;
            self.arena[last].next = NONE;
        }
        // splice the wrapper in place of the opener
        self.arena[id].prev = prev;
        self.arena[id].next = NONE;
        if prev == NONE {
            self.arena[0].first = id;
        } else {
            self.arena[prev].next = id;
        }
        self.arena[0].last = id;
        self.arena[opener].kind = Kind::Dead;
        if !image {
            for &b in &self.brackets {
                if !self.arena[b].image {
                    self.arena[b].active = false;
                }
            }
        }
    }

    /// Scans `(dest "title")` at `at` (which holds `(`).
    fn scan_inline_tail(&self, at: usize) -> Option<(usize, String, String)> {
        let s = self.s;
        let b = self.b;
        let skip_ws = |mut j: usize| -> usize {
            let mut nl = false;
            while j < b.len() {
                match b[j] {
                    b' ' | b'\t' => j += 1,
                    b'\n' if !nl => {
                        nl = true;
                        j += 1
                    }
                    _ => break,
                }
            }
            j
        };
        let i = skip_ws(at + 1);
        let (dest, dest_end) = if self.peek(i) == Some(b')') {
            (String::new(), i)
        } else {
            let (end, raw) = scan::scan_link_dest(s, i, 32)?;
            if raw.is_empty() && end == i && self.peek(i) != Some(b'<') {
                return None;
            }
            (scan::unescape(raw), end)
        };
        let mut j = skip_ws(dest_end);
        let mut title = String::new();
        if j > dest_end && matches!(self.peek(j), Some(b'"' | b'\'' | b'(')) {
            let (tend, traw) = scan::scan_link_title(s, j)?;
            title = scan::unescape(traw);
            j = skip_ws(tend);
        }
        if self.peek(j) == Some(b')') {
            Some((j + 1, dest, title))
        } else {
            None
        }
    }

    /// Scans a `[label]` at `at`. Returns (end, raw label).
    fn scan_label(&self, at: usize) -> Option<(usize, &'a str)> {
        let mut i = at + 1;
        while i < self.b.len() {
            match self.b[i] {
                b'\\' if i + 1 < self.b.len() && scan::is_punct(self.b[i + 1]) => i += 2,
                b'[' => return None,
                b']' => {
                    let label = &self.s[at + 1..i];
                    if label.chars().count() > 999 {
                        return None;
                    }
                    return Some((i + 1, label));
                }
                _ => i += 1,
            }
        }
        None
    }

    fn parse_lt(&mut self) {
        let at = self.pos;
        if let Some((end, dest, _is_email)) = scan::scan_autolink(self.s, at) {
            self.pos = end;
            let href = dest.to_string();
            let mut link = N::new(Kind::Link);
            link.dest = href;
            let id = self.alloc(link);
            let mut t = N::new(Kind::Text);
            t.text = dest.to_string();
            let tid = self.alloc(t);
            self.arena[id].first = tid;
            self.arena[id].last = tid;
            self.append_root(id);
            return;
        }
        if let Some(end) = scan::scan_raw_html(self.s, at) {
            self.pos = end;
            // A node of its own, as the old parser's inline HTML is: text before
            // it keeps its trailing blanks.
            self.push_dead();
            return;
        }
        self.pos += 1;
        self.push_text("<");
    }

    fn parse_amp(&mut self) {
        let at = self.pos;
        if let Some((len, text)) = scan::scan_entity(self.s, at) {
            self.pos += len;
            self.push_text(&text);
        } else {
            self.pos += 1;
            self.push_text("&");
        }
    }

    /// Unmatched brackets left at the end become literal text.
    fn literalize_brackets(&mut self) {
        let list = std::mem::take(&mut self.brackets);
        for b in list {
            if self.arena[b].kind == Kind::Bracket {
                self.literalize(b);
            }
        }
    }

    /// CommonMark "process emphasis": matches delimiters after `bottom`
    /// (a delimiter id, or NONE for the whole paragraph).
    fn process_emphasis(&mut self, bottom: usize) {
        let mut openers_bottom = [[bottom; 3]; 3];
        let mut closer = if bottom == NONE { self.dhead } else { self.arena[bottom].dnext };
        while closer != NONE {
            let (ch, can_open, can_close, orig) = {
                let c = &self.arena[closer];
                (c.ch, c.can_open, c.can_close, c.orig)
            };
            if !can_close {
                closer = self.arena[closer].dnext;
                continue;
            }
            // `~` runs match only runs of the same length, so the mod-3 bounds
            // do not apply to them; every other kind uses them.
            let cc = match ch {
                b'*' => 0,
                b'_' => 1,
                _ => 2,
            };
            let ob = if ch == b'~' { bottom } else { openers_bottom[cc][orig % 3] };
            let mut opener = self.arena[closer].dprev;
            let mut found = NONE;
            while opener != NONE && opener != bottom && opener != ob {
                let o = &self.arena[opener];
                if o.ch == ch && o.can_open && (ch != b'~' || o.orig == orig) {
                    let odd = (can_open || o.can_close) && orig % 3 != 0 && (o.orig + orig) % 3 == 0;
                    if !odd {
                        found = opener;
                        break;
                    }
                }
                opener = self.arena[opener].dprev;
            }
            if found != NONE && ch == b'~' {
                // one <del> per pair of tildes, nested from the inside out
                let n = self.arena[closer].count;
                self.arena[found].count = 0;
                self.arena[closer].count = 0;
                for _ in 0..n.div_ceil(2) {
                    self.wrap_between(found, closer, Kind::Strike);
                }
                let nxt = self.arena[closer].dnext;
                self.remove_delim(closer);
                self.remove_delim(found);
                closer = nxt;
            } else if found != NONE {
                let use_n = if self.arena[closer].count >= 2 && self.arena[found].count >= 2 { 2 } else { 1 };
                self.arena[found].count -= use_n;
                self.arena[closer].count -= use_n;
                self.wrap_between(found, closer, if use_n == 2 { Kind::Strong } else { Kind::Emph });
                if self.arena[closer].count == 0 {
                    let nxt = self.arena[closer].dnext;
                    self.remove_delim(closer);
                    closer = nxt;
                }
                if self.arena[found].count == 0 {
                    self.remove_delim(found);
                }
            } else {
                openers_bottom[cc][orig % 3] = self.arena[closer].dprev;
                let nxt = self.arena[closer].dnext;
                if !can_open {
                    self.remove_delim(closer);
                    self.literalize_delim(closer);
                }
                closer = nxt;
            }
        }
        // everything left above `bottom` is literal
        let mut d = if bottom == NONE { self.dhead } else { self.arena[bottom].dnext };
        while d != NONE {
            let nd = self.arena[d].dnext;
            self.literalize_delim(d);
            d = nd;
        }
        if bottom == NONE {
            self.dhead = NONE;
            self.dtail = NONE;
        } else {
            self.arena[bottom].dnext = NONE;
            self.dtail = bottom;
        }
    }

    fn literalize_delim(&mut self, d: usize) {
        let ch = self.arena[d].ch;
        let n = self.arena[d].count;
        self.arena[d].kind = Kind::Text;
        self.arena[d].text = (ch as char).to_string().repeat(n);
        self.arena[d].dprev = NONE;
        self.arena[d].dnext = NONE;
    }

    /// Removes a delimiter from the delimiter list. Exhausted runs become
    /// empty text; partially used runs stay in the sequence.
    fn remove_delim(&mut self, id: usize) {
        let p = self.arena[id].dprev;
        let n = self.arena[id].dnext;
        if p == NONE {
            self.dhead = n;
        } else {
            self.arena[p].dnext = n;
        }
        if n == NONE {
            self.dtail = p;
        } else {
            self.arena[n].dprev = p;
        }
        self.arena[id].dprev = NONE;
        self.arena[id].dnext = NONE;
        if self.arena[id].count == 0 {
            self.arena[id].kind = Kind::Text;
            self.arena[id].text.clear();
        }
    }

    /// Wraps the sequence strictly between `opener` and `closer` in an
    /// emphasis node, and inserts it after `opener`.
    fn wrap_between(&mut self, opener: usize, closer: usize, kind: Kind) {
        let mut w = N::new(kind);
        let first = self.arena[opener].next;
        let last = self.arena[closer].prev;
        // delimiters between opener and closer are no longer in the list
        let mut d = self.arena[opener].dnext;
        while d != NONE && d != closer {
            let nd = self.arena[d].dnext;
            self.literalize_delim(d);
            d = nd;
        }
        self.arena[opener].dnext = closer;
        self.arena[closer].dprev = opener;
        if first != closer {
            w.first = first;
            w.last = last;
        }
        let wid = self.alloc(w);
        if first != closer {
            self.arena[first].prev = NONE;
            self.arena[last].next = NONE;
        }
        self.arena[wid].prev = opener;
        self.arena[wid].next = closer;
        self.arena[opener].next = wid;
        self.arena[closer].prev = wid;
    }

    /// Emits events for the sequence starting at `first`.
    fn emit_seq(&self, first: usize, out: &mut Vec<Ev>) {
        let mut stack: Vec<usize> = Vec::new();
        let mut cur = first;
        loop {
            if cur == NONE {
                match stack.pop() {
                    Some(w) => {
                        out.push(Ev::End(self.tag_of(w)));
                        cur = self.arena[w].next;
                        continue;
                    }
                    None => break,
                }
            }
            let n = &self.arena[cur];
            match n.kind {
                Kind::Text | Kind::Delim | Kind::Bracket => out.push(Ev::Text(n.text.clone())),
                Kind::Quote => out.push(Ev::Text((n.ch as char).to_string())),
                Kind::Code => out.push(Ev::Code(n.text.clone())),
                Kind::Break => out.push(if n.hard { Ev::HardBreak } else { Ev::SoftBreak }),
                Kind::Emph | Kind::Strong | Kind::Strike | Kind::Link | Kind::Image => {
                    out.push(Ev::Start(self.tag_of(cur)));
                    if n.first != NONE {
                        stack.push(cur);
                        cur = n.first;
                        continue;
                    }
                    out.push(Ev::End(self.tag_of(cur)));
                }
                Kind::Root | Kind::Dead => {}
            }
            cur = n.next;
        }
    }

    fn tag_of(&self, id: usize) -> Tag {
        let n = &self.arena[id];
        match n.kind {
            Kind::Emph => Tag::Emphasis,
            Kind::Strong => Tag::Strong,
            Kind::Strike => Tag::Strike,
            Kind::Link => Tag::Link(n.dest.clone(), n.title.clone()),
            Kind::Image => Tag::Image(n.dest.clone(), n.title.clone()),
            _ => Tag::Paragraph,
        }
    }
}

/// Flanking flags for a straight quote, as the delimiter-run rules give them
/// for a run of one. `None` is the start (or end) of the paragraph.
fn quote_flags(ch: u8, prev: Option<char>, next: Option<char>) -> (bool, bool) {
    let prev_c = prev.unwrap_or('\n');
    // can open: followed by a non-space; preceded by space, start, or punctuation
    let can_open = match next {
        None => false,
        Some(n) if is_unicode_ws(n) => false,
        Some(_) => match prev {
            None => true,
            Some(p) => {
                is_unicode_ws(p) || (is_unicode_punct(p) && (ch != b'\'' || !matches!(p, ']' | ')')))
            }
        },
    };
    // can close: preceded by a non-space; followed by space, end, or punctuation
    let can_close = match prev {
        None => false,
        Some(_) if is_unicode_ws(prev_c) => false,
        Some(_) => match next {
            None => true,
            Some(n) => is_unicode_ws(n) || is_unicode_punct(n),
        },
    };
    (can_open, can_close)
}

/// Flanking flags for a `~` run of length `n` (strikethrough rules).
fn tilde_flags(n: usize, prev: Option<char>, next: Option<char>) -> (bool, bool) {
    let can_open = match next {
        None => false,
        Some(c) if is_unicode_ws(c) => false,
        Some(_) => match prev {
            None => true,
            Some(_) if n > 1 => true,
            Some(p) => is_unicode_ws(p) || is_unicode_punct(p),
        },
    };
    let can_close = match prev {
        None => false,
        Some(p) if is_unicode_ws(p) => false,
        Some(p) => match next {
            None => true,
            Some(_) if (n > 1) && !is_unicode_punct(p) => true,
            Some(c) => is_unicode_ws(c) || is_unicode_punct(c),
        },
    };
    (can_open, can_close)
}

/// Unicode whitespace as used by CommonMark flanking rules.
pub(super) fn is_unicode_ws(c: char) -> bool {
    c.is_whitespace()
}

/// Whether `text` (a link label's content, with the brackets removed) reads as
/// an old-syntax footnote label: `^` followed by a valid label.
pub(super) fn is_footnote_text(text: &str) -> bool {
    text.starts_with('^') && footnote_label_ok(&text[1..])
}

/// A footnote label: not all whitespace, no unescaped brackets, under 1000
/// characters (the old parser's link label rules).
pub(super) fn footnote_label_ok(label: &str) -> bool {
    let cs: Vec<char> = label.chars().collect();
    let mut any = false;
    let mut i = 0;
    while i < cs.len() {
        match cs[i] {
            '[' | ']' => return false,
            '\\' if cs.get(i + 1).is_some_and(|c| c.is_ascii_punctuation()) => {
                i += 1;
                any = true;
            }
            ' ' | '\t' | '\n' | '\r' => {}
            _ => any = true,
        }
        i += 1;
    }
    any && cs.len() < 1000
}

/// Punctuation for flanking rules: ASCII punctuation, or a Unicode
/// punctuation or symbol character.
pub(super) fn is_unicode_punct(c: char) -> bool {
    if c.is_ascii() {
        return scan::is_punct(c as u8);
    }
    super::puncttable::is_punct(c)
}
