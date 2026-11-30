//! Block structure: a line-by-line container/leaf parser in the CommonMark
//! 0.31 style. Produces an arena of blocks; paragraph and heading text is
//! kept raw and inline-parsed later by the renderer.

use super::scan;
use std::collections::HashMap;

pub(super) const NONE: usize = usize::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Ty {
    Document,
    Quote,
    List,
    Item,
    Paragraph,
    Heading,
    Code,
    Html,
    Rule,
    /// YAML / plus-delimited metadata block: its lines are emitted as text.
    Meta,
    /// Old-syntax footnote definition: a container whose tags are dropped on
    /// output, so its content renders as ordinary blocks.
    Footnote,
    /// Definition list (the old parser's `ENABLE_DEFINITION_LIST`): children
    /// are titles (paragraphs flagged `def_title`) and `DefItem`s. `tight`
    /// unwraps the definitions' paragraphs. Tags are dropped on output.
    DefList,
    /// One definition, opened by a `:` marker; its content indent is
    /// `marker_offset + padding`.
    DefItem,
    /// GFM table: `content` is the header row; children are body rows.
    Table,
    /// One table body row (raw text; cells are split at render time).
    TableRow,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Blk {
    pub ty: Ty,
    pub parent: usize,
    pub children: Vec<usize>,
    pub open: bool,
    pub last_line_blank: bool,
    /// Paragraph/heading text, code literal, or raw HTML.
    pub content: String,
    pub level: u8,
    pub fenced: bool,
    pub fence_char: u8,
    pub fence_len: usize,
    pub fence_offset: usize,
    /// Fence info string (raw, before unescaping).
    pub info: String,
    pub html_type: u8,
    /// Leading indentation of an HTML block's first line (emitted as text).
    pub html_indent: usize,
    // list / item
    pub ordered: bool,
    pub start: u64,
    pub bullet: u8,
    pub delim: u8,
    pub tight: bool,
    pub marker_offset: usize,
    pub padding: usize,
    /// Task list state from the item's first line.
    pub task: Option<bool>,
    /// The task marker is followed by nothing on its line: the checkbox is
    /// the item's own, not a paragraph's.
    pub task_direct: bool,
    /// Paragraph that is a definition list title (rendered as inline text).
    pub def_title: bool,
    /// Table: number of columns (from the header).
    pub cols: usize,
    /// Line number on which an item was opened.
    pub marker_line: usize,
}

impl Default for Ty {
    fn default() -> Self {
        Ty::Document
    }
}

/// Parsed document: blocks in an arena (index 0 is the document root) plus
/// the link reference definitions, keyed by normalized label.
pub(super) struct Doc {
    pub blocks: Vec<Blk>,
    pub refs: HashMap<String, (String, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cont {
    Matched,
    NotMatched,
    /// Line consumed (closing fence).
    Consumed,
}

struct Parser<'a> {
    blocks: Vec<Blk>,
    refs: HashMap<String, (String, String)>,
    line: &'a [u8],
    offset: usize,
    column: usize,
    next_nonspace: usize,
    next_nonspace_column: usize,
    indent: usize,
    blank: bool,
    partially_consumed_tab: bool,
    tip: usize,
    oldtip: usize,
    last_matched: usize,
    all_closed: bool,
    line_number: usize,
    /// All lines of the document, and the index of the line being parsed.
    lines: Vec<&'a str>,
    line_index: usize,
    /// The document does not end with a newline: its final line is bare.
    bare_last: bool,
    /// Lines below this index were consumed by a metadata block.
    skip_until: usize,
    /// The line before the one being parsed is blank.
    prev_blank: bool,
}

const CODE_INDENT: usize = 4;

/// Parses a whole document (already free of math tokens).
pub(super) fn parse(text: &str) -> Doc {
    let normalized;
    let text = if text.contains('\r') {
        normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        normalized.as_str()
    } else {
        text
    };
    let mut p = Parser {
        blocks: vec![Blk { ty: Ty::Document, parent: NONE, open: true, ..Blk::default() }],
        refs: HashMap::new(),
        line: &[],
        offset: 0,
        column: 0,
        next_nonspace: 0,
        next_nonspace_column: 0,
        indent: 0,
        blank: false,
        partially_consumed_tab: false,
        tip: 0,
        oldtip: 0,
        last_matched: 0,
        all_closed: true,
        line_number: 0,
        lines: Vec::new(),
        bare_last: false,
        line_index: 0,
        skip_until: 0,
        prev_blank: false,
    };
    let mut lines: Vec<&str> = text.split('\n').collect();
    if text.ends_with('\n') || text.is_empty() {
        lines.pop();
    }
    p.bare_last = !text.is_empty() && !text.ends_with('\n');
    p.lines = lines;
    for i in 0..p.lines.len() {
        if i < p.skip_until {
            continue;
        }
        p.line_index = i;
        p.prev_blank = i > 0 && p.lines[i - 1].bytes().all(|c| c == b' ' || c == b'\t');
        let ln = p.lines[i];
        p.incorporate(ln.as_bytes());
    }
    // Close everything still open.
    while p.tip != NONE {
        let t = p.tip;
        p.finalize(t);
    }
    Doc { blocks: p.blocks, refs: p.refs }
}

fn is_space_or_tab(b: Option<u8>) -> bool {
    matches!(b, Some(b' ') | Some(b'\t'))
}

impl<'a> Parser<'a> {
    fn peek(&self, i: usize) -> Option<u8> {
        self.line.get(i).copied()
    }

    fn find_next_nonspace(&mut self) {
        let mut i = self.offset;
        let mut cols = self.column;
        loop {
            match self.peek(i) {
                Some(b' ') => {
                    i += 1;
                    cols += 1;
                }
                Some(b'\t') => {
                    i += 1;
                    cols += 4 - (cols % 4);
                }
                _ => break,
            }
        }
        self.blank = matches!(self.peek(i), None | Some(b'\n') | Some(b'\r'));
        self.next_nonspace = i;
        self.next_nonspace_column = cols;
        self.indent = self.next_nonspace_column - self.column;
    }

    fn advance_next_nonspace(&mut self) {
        self.offset = self.next_nonspace;
        self.column = self.next_nonspace_column;
        self.partially_consumed_tab = false;
    }

    fn advance_offset(&mut self, mut count: usize, columns: bool) {
        while count > 0 {
            let Some(c) = self.peek(self.offset) else { break };
            if c == b'\t' {
                let chars_to_tab = 4 - (self.column % 4);
                if columns {
                    self.partially_consumed_tab = chars_to_tab > count;
                    let chars_to_advance = chars_to_tab.min(count);
                    self.column += chars_to_advance;
                    if !self.partially_consumed_tab {
                        self.offset += 1;
                    }
                    count -= chars_to_advance;
                } else {
                    self.partially_consumed_tab = false;
                    self.column += chars_to_tab;
                    self.offset += 1;
                    count -= 1;
                }
            } else {
                self.partially_consumed_tab = false;
                // One column per character, not per byte.
                let len = utf8_len(c);
                self.offset += len;
                self.column += 1;
                count -= 1;
            }
        }
    }

    fn new_block(&mut self, ty: Ty, parent: usize) -> usize {
        let idx = self.blocks.len();
        self.blocks.push(Blk { ty, parent, open: true, ..Blk::default() });
        self.blocks[parent].children.push(idx);
        idx
    }

    fn last_child(&self, b: usize) -> Option<usize> {
        self.blocks[b].children.last().copied()
    }

    fn can_contain(&self, parent: usize, child: Ty) -> bool {
        match self.blocks[parent].ty {
            Ty::Document | Ty::Quote | Ty::Footnote | Ty::DefItem => child != Ty::Item,
            Ty::Item => child != Ty::Item,
            Ty::List => child == Ty::Item,
            Ty::DefList => matches!(child, Ty::DefItem | Ty::Paragraph),
            _ => false,
        }
    }

    /// A `:` definition marker: the paragraph before it (the open one, or the
    /// container's last child) becomes a title, and a new definition opens.
    /// `c` is the innermost matched container. Returns None when no title or
    /// definition list precedes the marker.
    fn start_definition(&mut self, c: usize) -> Option<Start> {
        let (cont, cand) = if self.blocks[c].ty == Ty::Paragraph {
            (self.blocks[c].parent, c)
        } else {
            (c, self.last_child(c)?)
        };
        match self.blocks[cont].ty {
            Ty::Document | Ty::Quote | Ty::Item | Ty::Footnote | Ty::DefItem | Ty::DefList => {}
            _ => return None,
        }
        let mut cont = cont;
        match self.blocks[cand].ty {
            Ty::Paragraph => {
                if self.blocks[cand].open {
                    self.finalize(cand);
                }
                // The paragraph may have been only link definitions.
                if self.blocks[cand].ty != Ty::Paragraph {
                    return None;
                }
                if self.blocks[cont].ty != Ty::DefList {
                    let d = self.new_block(Ty::DefList, cont);
                    self.blocks[d].tight = true;
                    self.blocks[cont].children.retain(|&x| x != cand);
                    self.blocks[d].children = vec![cand];
                    self.blocks[cand].parent = d;
                    cont = d;
                }
                self.blocks[cand].def_title = true;
            }
            Ty::DefItem if self.blocks[cont].ty == Ty::DefList => {}
            _ => return None,
        }
        if self.prev_blank && self.blocks[cont].ty == Ty::DefList {
            self.blocks[cont].tight = false;
        }
        self.close_unmatched();
        let outer = self.indent;
        self.advance_next_nonspace();
        self.advance_offset(1, false);
        let mut spaces = 0;
        while spaces < 3 - outer.min(3) && self.peek(self.offset) == Some(b' ') {
            self.advance_offset(1, false);
            spaces += 1;
        }
        let item = self.new_block(Ty::DefItem, cont);
        self.blocks[item].marker_offset = outer;
        self.blocks[item].padding = 1 + spaces;
        self.tip = item;
        Some(Start::Container)
    }

    /// Adds a child of `tip` (closing blocks that cannot contain it).
    fn add_child(&mut self, ty: Ty) -> usize {
        while !self.can_contain(self.tip, ty) {
            let t = self.tip;
            self.finalize(t);
        }
        let parent = self.tip;
        let idx = self.new_block(ty, parent);
        // A block that starts after a blank line inside a definition makes the
        // definition list loose (the old parser's finish_list).
        if self.blocks[parent].ty == Ty::DefItem && self.prev_blank {
            let list = self.blocks[parent].parent;
            if list != NONE && self.blocks[list].ty == Ty::DefList {
                self.blocks[list].tight = false;
            }
        }
        self.tip = idx;
        idx
    }

    fn close_unmatched(&mut self) {
        if !self.all_closed {
            while self.oldtip != self.last_matched {
                let parent = self.blocks[self.oldtip].parent;
                let t = self.oldtip;
                self.finalize(t);
                self.oldtip = parent;
            }
            self.all_closed = true;
        }
    }

    /// Closes block `b` (and sets `tip` to its parent).
    fn finalize(&mut self, b: usize) {
        self.blocks[b].open = false;
        self.tip = self.blocks[b].parent;
        match self.blocks[b].ty {
            Ty::Paragraph => {
                let content = std::mem::take(&mut self.blocks[b].content);
                let rest = self.extract_refdefs(content);
                if rest.trim_matches(|c| c == ' ' || c == '\t' || c == '\n').is_empty() {
                    // Paragraph consisted only of definitions: drop it.
                    self.blocks[b].ty = Ty::Html; // inert placeholder, renders nothing
                    self.blocks[b].content.clear();
                    self.blocks[b].html_type = 0;
                    self.detach(b);
                } else {
                    self.blocks[b].content = trim_paragraph(&rest);
                }
            }
            Ty::Code => {
                if self.blocks[b].fenced {
                    // The first line holds the info string.
                    let c = std::mem::take(&mut self.blocks[b].content);
                    let (first, rest) = match c.find('\n') {
                        Some(i) => (c[..i].to_string(), c[i + 1..].to_string()),
                        None => (c.clone(), String::new()),
                    };
                    self.blocks[b].info = first.trim().to_string();
                    self.blocks[b].content = rest;
                } else {
                    let c = std::mem::take(&mut self.blocks[b].content);
                    self.blocks[b].content = strip_trailing_blank_lines(&c);
                }
            }
            Ty::Item | Ty::List => {}
            _ => {}
        }
        if self.blocks[b].ty == Ty::List {
            self.blocks[b].tight = self.compute_tight(b);
        }
    }

    /// Removes a block from its parent's child list.
    fn detach(&mut self, b: usize) {
        let parent = self.blocks[b].parent;
        if parent != NONE {
            self.blocks[parent].children.retain(|&c| c != b);
        }
    }

    fn ends_with_blank_line(&self, b: usize) -> bool {
        let blk = &self.blocks[b];
        if blk.last_line_blank {
            return true;
        }
        if matches!(blk.ty, Ty::List | Ty::Item) {
            if let Some(&last) = blk.children.last() {
                return self.ends_with_blank_line(last);
            }
        }
        false
    }

    fn compute_tight(&self, list: usize) -> bool {
        let items = &self.blocks[list].children;
        for (i, &item) in items.iter().enumerate() {
            let is_last = i + 1 == items.len();
            if self.ends_with_blank_line(item) && !is_last {
                return false;
            }
            let subs = &self.blocks[item].children;
            for (j, &sub) in subs.iter().enumerate() {
                let sub_last = j + 1 == subs.len();
                if self.ends_with_blank_line(sub) && (!is_last || !sub_last) {
                    return false;
                }
            }
        }
        true
    }

    /// Strips leading link reference definitions from paragraph text,
    /// recording the first definition for each label. Returns the rest.
    fn extract_refdefs(&mut self, content: String) -> String {
        let mut rest: &str = &content;
        loop {
            let t = rest.trim_start_matches(|c| c == ' ' || c == '\t');
            if !t.starts_with('[') {
                break;
            }
            match scan_refdef(t) {
                Some((used, label, dest, title)) => {
                    let key = normalize_label(&label);
                    if !key.is_empty() {
                        self.refs.entry(key).or_insert((dest, title));
                    }
                    rest = &t[used..];
                }
                None => break,
            }
        }
        if rest.len() == content.len() {
            content
        } else {
            rest.to_string()
        }
    }

    /// Incorporates one line (no line ending).
    fn incorporate(&mut self, ln: &'a [u8]) {
        let mut all_matched = true;
        let mut container = 0usize;
        self.oldtip = self.tip;
        self.offset = 0;
        self.column = 0;
        self.blank = false;
        self.partially_consumed_tab = false;
        self.line_number += 1;
        self.line = ln;

        loop {
            let Some(last) = self.last_child(container) else { break };
            if !self.blocks[last].open {
                break;
            }
            container = last;
            self.find_next_nonspace();
            match self.continue_block(container) {
                Cont::Matched => {}
                Cont::Consumed => return,
                Cont::NotMatched => {
                    all_matched = false;
                }
            }
            if !all_matched {
                container = self.blocks[container].parent;
                break;
            }
        }

        self.all_closed = container == self.oldtip;
        self.last_matched = container;

        let mut matched_leaf = self.blocks[container].ty != Ty::Paragraph
            && matches!(self.blocks[container].ty, Ty::Code | Ty::Html);

        // A delimiter row under a paragraph line turns the paragraph into a
        // table (checked before block starts, as the table scan precedes
        // them in the paragraph parser).
        if container != 0 && self.blocks[container].ty == Ty::Paragraph && self.all_closed && !self.blank_at_offset() {
            if self.try_table_delim(container) {
                return;
            }
        }
        // A table body row is consumed whole.
        if self.blocks[container].ty == Ty::Table && self.all_closed {
            matched_leaf = true;
        }

        // Metadata block at the top level (cannot be indented, cannot
        // interrupt a paragraph).
        if !matched_leaf && container == 0 && self.blocks[self.tip].ty != Ty::Paragraph {
            self.find_next_nonspace();
            if self.indent == 0 && self.try_metadata() {
                return;
            }
        }

        while !matched_leaf {
            self.find_next_nonspace();
            // quick reject: nothing special can start here
            if self.indent < CODE_INDENT {
                let c = self.peek(self.next_nonspace);
                let special = matches!(
                    c,
                    Some(b'#' | b'`' | b'~' | b'<' | b'>' | b'*' | b'+' | b'-' | b'_' | b'=' | b'0'..=b'9' | b'|' | b'[' | b':' | b'$' | b'\\')
                );
                if !special {
                    // Not advanced: a paragraph continuation keeps its leading
                    // blanks (code spans see them, as in the old parser).
                    break;
                }
            }
            match self.try_block_starts(&mut container) {
                Start::Consumed => return,
                Start::Container => {
                    container = self.tip;
                }
                Start::Leaf => {
                    container = self.tip;
                    matched_leaf = true;
                }
                Start::None => {
                    break;
                }
            }
        }

        // A paragraph continues lazily unless the line is a `:` definition
        // marker (the old parser lets that interrupt the paragraph).
        if !self.all_closed && !self.blank && self.blocks[self.tip].ty == Ty::Paragraph && !self.def_marker_here() {
            // lazy paragraph continuation
            self.add_line();
        } else {
            self.close_unmatched();
            if self.blank {
                if let Some(last) = self.last_child(container) {
                    self.blocks[last].last_line_blank = true;
                }
            }
            let t = self.blocks[container].ty;
            let fenced = self.blocks[container].fenced;
            let empty_item = t == Ty::Item
                && self.blocks[container].children.is_empty()
                && self.blocks[container].marker_line == self.line_number;
            let last_line_blank = self.blank
                && !(t == Ty::Quote || (t == Ty::Code && fenced) || empty_item);
            let mut cont = container;
            while cont != NONE {
                self.blocks[cont].last_line_blank = last_line_blank;
                cont = self.blocks[cont].parent;
            }
            if t == Ty::Table && !self.blank {
                self.advance_next_nonspace();
                let rest = String::from_utf8_lossy(&self.line[self.offset..]).into_owned();
                let row = self.new_block(Ty::TableRow, container);
                self.blocks[row].content = rest;
                self.blocks[row].open = false;
            } else if matches!(t, Ty::Code | Ty::Html | Ty::Paragraph) {
                self.add_line();
                if t == Ty::Html {
                    let kind = self.blocks[container].html_type;
                    if (1..=5).contains(&kind) {
                        let tail = String::from_utf8_lossy(&self.line[self.offset.min(self.line.len())..]).into_owned();
                        if scan::html_block_ends(kind, &tail) {
                            self.finalize(container);
                        }
                    }
                }
            } else if self.offset < self.line.len() && !self.blank {
                container = self.add_child(Ty::Paragraph);
                self.blocks[container].marker_line = 0;
                self.advance_next_nonspace();
                self.add_line();
            }
        }
    }

    /// Whether the line, past up to three spaces, starts with a `:`.
    fn def_marker_here(&self) -> bool {
        let mut i = self.offset;
        while matches!(self.peek(i), Some(b' ') | Some(b'\t')) {
            i += 1;
        }
        self.peek(i) == Some(b':')
    }

    /// Whether the current line is blank from the current offset.
    fn blank_at_offset(&self) -> bool {
        let mut i = self.offset;
        while matches!(self.peek(i), Some(b' ') | Some(b'\t')) {
            i += 1;
        }
        matches!(self.peek(i), None | Some(b'\n') | Some(b'\r'))
    }

    /// Whether the current line (from the next non-space) starts a block that
    /// ends a table: a blank line, a thematic break, ATX heading, code fence,
    /// block quote, any list item, an HTML block (types 1-6), or a
    /// definition-list marker.
    fn row_interrupts(&self) -> bool {
        let rest = &self.line[self.next_nonspace.min(self.line.len())..];
        if rest.iter().all(|c| matches!(c, b' ' | b'\t')) {
            return true;
        }
        // A lone leading pipe has no cells, so it is not a row.
        if rest.first() == Some(&b'|') && rest[1..].iter().all(|c| matches!(c, b' ' | b'\t' | b'\r')) {
            return true;
        }
        if is_thematic_break(rest) || atx_start(rest).is_some() || fence_start(rest).is_some() {
            return true;
        }
        if rest.first() == Some(&b'>') || rest.first() == Some(&b':') {
            return true;
        }
        if parse_list_marker(rest, false).is_some() {
            return true;
        }
        if footnote_def_len(rest).is_some() {
            return true;
        }
        if rest.first() == Some(&b'<') {
            if let Ok(s) = std::str::from_utf8(rest) {
                if let Some(kind) = scan::html_block_start(s, false) {
                    return kind != 7;
                }
            }
        }
        false
    }

    /// Paragraph followed by a table delimiter row: convert the paragraph
    /// (or its last line, when that line starts with `|`) into a table.
    fn try_table_delim(&mut self, container: usize) -> bool {
        let data = &self.line[self.offset.min(self.line.len())..];
        let Some(ncols) = scan_table_head(data) else { return false };
        let content = self.blocks[container].content.clone();
        let body = content.strip_suffix('\n').unwrap_or(&content);
        let (before, last) = match body.rfind('\n') {
            Some(i) => (Some(&body[..i]), &body[i + 1..]),
            None => (None, body),
        };
        let last_bytes = last.as_bytes();
        let header_ok = match before {
            None => {
                // Scan mode: the paragraph's first line is the header.
                count_header_cols(last_bytes) == Some(ncols)
            }
            Some(_) => {
                // Interruption: the header line must start with `|`.
                let mut k = 0;
                while k < 3 && last_bytes.get(k) == Some(&b' ') {
                    k += 1;
                }
                last_bytes.get(k) == Some(&b'|') && count_header_cols(&last_bytes[k..]) == Some(ncols)
            }
        };
        if !header_ok {
            return false;
        }
        let header = last.to_string();
        match before {
            None => {
                self.blocks[container].content = String::new();
            }
            Some(rest) => {
                let mut keep = rest.to_string();
                keep.push('\n');
                self.blocks[container].content = keep;
            }
        }
        self.close_unmatched();
        let t = self.tip;
        if self.blocks[t].ty == Ty::Paragraph {
            self.finalize(t);
        }
        let table = self.add_child(Ty::Table);
        self.blocks[table].content = header;
        self.blocks[table].cols = ncols;
        self.blocks[table].open = true;
        self.advance_offset(self.line.len() - self.offset, false);
        true
    }

    /// Starts a metadata block if this line opens one and a closing line
    /// follows. Consumes the block's lines (through the closing line).
    fn try_metadata(&mut self) -> bool {
        let line = &self.line[self.next_nonspace..];
        let delim = match line.first() {
            Some(b'-') => b'-',
            Some(b'+') => b'+',
            _ => return false,
        };
        let n = line.iter().take_while(|&&c| c == delim).count();
        if n != 3 {
            return false;
        }
        if !line[n..].iter().all(|c| c.is_ascii_whitespace()) {
            return false;
        }
        let start = self.line_index + 1;
        let mut k = start;
        let mut first = true;
        while k < self.lines.len() {
            let l = self.lines[k].as_bytes();
            let closed = is_metadata_close(l, delim);
            if first {
                if closed || l.iter().all(|c| c.is_ascii_whitespace()) {
                    return false;
                }
                first = false;
            }
            if closed {
                break;
            }
            k += 1;
        }
        if k >= self.lines.len() {
            return false;
        }
        // Build the block: a leaf, closed immediately.
        self.close_unmatched();
        let b = self.add_child(Ty::Meta);
        let mut content = String::new();
        for l in &self.lines[start..k] {
            content.push_str(l);
            content.push('\n');
        }
        self.blocks[b].content = content;
        self.blocks[b].open = false;
        self.tip = self.blocks[b].parent;
        self.skip_until = k + 1;
        true
    }

    fn add_line(&mut self) {
        let tip = self.tip;
        if self.partially_consumed_tab {
            self.offset += 1;
            let chars_to_tab = 4 - (self.column % 4);
            for _ in 0..chars_to_tab {
                self.blocks[tip].content.push(' ');
            }
        }
        let rest = &self.line[self.offset.min(self.line.len())..];
        let s = String::from_utf8_lossy(rest);
        self.blocks[tip].content.push_str(&s);
        let bare = self.bare_last && self.line_index + 1 == self.lines.len();
        if !bare {
            self.blocks[tip].content.push('\n');
        }
    }

    /// Continuation test for an open block that is a candidate container.
    fn continue_block(&mut self, b: usize) -> Cont {
        match self.blocks[b].ty {
            Ty::Quote => {
                if self.indent <= 3 && self.peek(self.next_nonspace) == Some(b'>') {
                    self.advance_next_nonspace();
                    self.advance_offset(1, false);
                    if is_space_or_tab(self.peek(self.offset)) {
                        self.advance_offset(1, true);
                    }
                    Cont::Matched
                } else {
                    Cont::NotMatched
                }
            }
            Ty::Item => {
                if self.blank {
                    if self.blocks[b].children.is_empty() {
                        return Cont::NotMatched;
                    }
                    self.advance_next_nonspace();
                    Cont::Matched
                } else if self.indent >= self.blocks[b].marker_offset + self.blocks[b].padding {
                    let n = self.blocks[b].marker_offset + self.blocks[b].padding;
                    self.advance_offset(n, true);
                    Cont::Matched
                } else {
                    Cont::NotMatched
                }
            }
            Ty::Code => {
                if self.blocks[b].fenced {
                    let fc = self.blocks[b].fence_char;
                    let fl = self.blocks[b].fence_len;
                    let mut matched = false;
                    if self.indent <= 3 && self.peek(self.next_nonspace) == Some(fc) {
                        let mut n = 0;
                        while self.peek(self.next_nonspace + n) == Some(fc) {
                            n += 1;
                        }
                        let mut k = self.next_nonspace + n;
                        while matches!(self.peek(k), Some(b' ') | Some(b'\t')) {
                            k += 1;
                        }
                        if n >= fl && matches!(self.peek(k), None | Some(b'\n') | Some(b'\r')) {
                            matched = true;
                        }
                    }
                    if matched {
                        self.finalize(b);
                        return Cont::Consumed;
                    }
                    let mut i = self.blocks[b].fence_offset;
                    while i > 0 && is_space_or_tab(self.peek(self.offset)) {
                        self.advance_offset(1, true);
                        i -= 1;
                    }
                    Cont::Matched
                } else if self.indent >= CODE_INDENT {
                    self.advance_offset(CODE_INDENT, true);
                    Cont::Matched
                } else if self.blank {
                    self.advance_next_nonspace();
                    Cont::Matched
                } else {
                    Cont::NotMatched
                }
            }
            Ty::Html => {
                if self.blank && (self.blocks[b].html_type == 6 || self.blocks[b].html_type == 7) {
                    Cont::NotMatched
                } else {
                    Cont::Matched
                }
            }
            Ty::Paragraph => {
                if self.blank {
                    Cont::NotMatched
                } else {
                    Cont::Matched
                }
            }
            Ty::Heading | Ty::Rule | Ty::Meta | Ty::TableRow => Cont::NotMatched,
            Ty::Footnote => {
                // Closed by the first line after a blank line, unless an open
                // container inside it (a list, say) still wants the line.
                let inner_open = self.blocks[b].children.last().is_some_and(|&c| {
                    self.blocks[c].open && matches!(self.blocks[c].ty, Ty::List | Ty::Item | Ty::Quote | Ty::Footnote)
                });
                if self.blocks[b].last_line_blank && !inner_open {
                    Cont::NotMatched
                } else {
                    Cont::Matched
                }
            }
            Ty::Table => {
                if self.blank || self.row_interrupts() {
                    Cont::NotMatched
                } else {
                    Cont::Matched
                }
            }
            Ty::List | Ty::Document | Ty::DefList => Cont::Matched,
            Ty::DefItem => {
                // Definition content is indented by the marker's width; blank
                // lines always continue it (as in the old parser).
                if self.blank {
                    self.advance_next_nonspace();
                    Cont::Matched
                } else if self.indent >= self.blocks[b].marker_offset + self.blocks[b].padding {
                    let n = self.blocks[b].marker_offset + self.blocks[b].padding;
                    self.advance_offset(n, true);
                    Cont::Matched
                } else {
                    Cont::NotMatched
                }
            }
        }
    }

    fn try_block_starts(&mut self, container: &mut usize) -> Start {
        let c = *container;
        // 0. old-syntax footnote definition `[^label]:`. The innermost open
        // footnote closes first, so the new one is its sibling.
        if self.indent <= 3 {
            if let Some(n) = footnote_def_len(&self.line[self.next_nonspace..]) {
                let mut inner = self.tip;
                while inner != NONE && is_leaf_ty(self.blocks[inner].ty) {
                    inner = self.blocks[inner].parent;
                }
                if inner != NONE && self.blocks[inner].ty == Ty::Footnote {
                    while self.tip != inner {
                        let t = self.tip;
                        self.finalize(t);
                    }
                    self.finalize(inner);
                }
                let label_chars = std::str::from_utf8(&self.line[self.next_nonspace..self.next_nonspace + n]).map_or(n, |s| s.chars().count());
                self.advance_next_nonspace();
                self.advance_offset(label_chars, false);
                self.close_unmatched();
                self.add_child(Ty::Footnote);
                return Start::Container;
            }
        }
        // 0b. definition list `:` marker
        if self.indent <= 3 && self.peek(self.next_nonspace) == Some(b':') {
            if let Some(start) = self.start_definition(c) {
                return start;
            }
        }
        // 1. block quote
        if self.indent <= 3 && self.peek(self.next_nonspace) == Some(b'>') {
            self.advance_next_nonspace();
            self.advance_offset(1, false);
            if is_space_or_tab(self.peek(self.offset)) {
                self.advance_offset(1, true);
            }
            self.close_unmatched();
            self.add_child(Ty::Quote);
            // GFM alert tag on the quote's first line: the line is consumed,
            // and an empty paragraph stays open so the quote continues lazily.
            if alert_tag(&self.line[self.offset..]) {
                self.advance_offset(self.line.len() - self.offset, false);
                self.add_child(Ty::Paragraph);
                return Start::Consumed;
            }
            return Start::Container;
        }
        // 2. ATX heading
        if self.indent <= 3 {
            if let Some((level, n)) = atx_start(&self.line[self.next_nonspace..]) {
                self.advance_next_nonspace();
                self.advance_offset(n, false);
                self.close_unmatched();
                let h = self.add_child(Ty::Heading);
                self.blocks[h].level = level;
                let rest = String::from_utf8_lossy(&self.line[self.offset..]).into_owned();
                self.blocks[h].content = atx_content(strip_heading_attrs(&rest).unwrap_or(&rest));
                self.advance_offset(self.line.len() - self.offset, false);
                return Start::Leaf;
            }
        }
        // 3. fenced code block (the info string stays in the first content
        // line and is split off at finalize, as commonmark.js does)
        if self.indent <= 3 {
            if let Some((fc, n)) = fence_start(&self.line[self.next_nonspace..]) {
                let fence_offset = self.indent;
                self.close_unmatched();
                let b = self.add_child(Ty::Code);
                self.blocks[b].fenced = true;
                self.blocks[b].fence_char = fc;
                self.blocks[b].fence_len = n;
                self.blocks[b].fence_offset = fence_offset;
                self.advance_next_nonspace();
                self.advance_offset(n, false);
                return Start::Leaf;
            }
        }
        // 4. HTML block
        if self.indent <= 3 && self.peek(self.next_nonspace) == Some(b'<') {
            let rest = String::from_utf8_lossy(&self.line[self.next_nonspace..]).into_owned();
            let in_para = self.blocks[self.tip].ty == Ty::Paragraph;
            if let Some(kind) = scan::html_block_start(&rest, in_para) {
                self.close_unmatched();
                let b = self.add_child(Ty::Html);
                self.blocks[b].html_type = kind;
                self.blocks[b].html_indent = self.indent;
                return Start::Leaf;
            }
        }
        // 5. setext heading underline
        if self.indent <= 3 && self.blocks[c].ty == Ty::Paragraph {
            if let Some(level) = setext_underline(&self.line[self.next_nonspace..]) {
                self.close_unmatched();
                let content = std::mem::take(&mut self.blocks[c].content);
                let rest = self.extract_refdefs(content);
                if !rest.trim_matches(|c| c == ' ' || c == '\t' || c == '\n').is_empty() {
                    self.blocks[c].ty = Ty::Heading;
                    self.blocks[c].level = level;
                    self.blocks[c].content = setext_text(&rest);
                    self.tip = c;
                    self.advance_offset(self.line.len() - self.offset, false);
                    return Start::Leaf;
                }
                // Only definitions so far: the underline is not a heading.
                self.blocks[c].content = rest;
                return Start::None;
            }
        }
        // 6. thematic break
        if self.indent <= 3 && is_thematic_break(&self.line[self.next_nonspace..]) {
            self.close_unmatched();
            self.add_child(Ty::Rule);
            self.advance_offset(self.line.len() - self.offset, false);
            return Start::Leaf;
        }
        // 7. list item
        if self.indent <= 3 {
            if let Some(m) = parse_list_marker(&self.line[self.next_nonspace..], self.blocks[c].ty == Ty::Paragraph) {
                // Item markers cannot interrupt a paragraph unless they start
                // with a non-empty item (and an ordered item starts at 1).
                self.advance_next_nonspace();
                self.advance_offset(m.len, true);
                let spaces_start_col = self.column;
                let spaces_start_offset = self.offset;
                loop {
                    self.advance_offset(1, true);
                    let nc = self.peek(self.offset);
                    if !(self.column - spaces_start_col < 5 && is_space_or_tab(nc)) {
                        break;
                    }
                }
                let blank_item = matches!(self.peek(self.offset), None | Some(b'\n') | Some(b'\r'));
                let spaces_after = self.column - spaces_start_col;
                let padding;
                if spaces_after >= 5 || spaces_after < 1 || blank_item {
                    padding = m.len + 1;
                    self.offset = spaces_start_offset;
                    self.column = spaces_start_col;
                    if is_space_or_tab(self.peek(self.offset)) {
                        self.advance_offset(1, true);
                    }
                } else {
                    padding = m.len + spaces_after;
                }
                self.close_unmatched();
                // A new list starts unless the open list has the same marker type.
                let same_list = self.blocks[c].ty == Ty::List
                    && self.blocks[c].ordered == m.ordered
                    && self.blocks[c].bullet == m.bullet
                    && self.blocks[c].delim == m.delim;
                if self.blocks[self.tip].ty != Ty::List || !same_list {
                    let list = self.add_child(Ty::List);
                    self.blocks[list].ordered = m.ordered;
                    self.blocks[list].start = m.start;
                    self.blocks[list].bullet = m.bullet;
                    self.blocks[list].delim = m.delim;
                }
                let item = self.add_child(Ty::Item);
                self.blocks[item].marker_offset = self.indent;
                self.blocks[item].padding = padding;
                self.blocks[item].marker_line = self.line_number;
                // Task list marker on the item's first line.
                let after = &self.line[self.offset.min(self.line.len())..];
                if let Some((checked, used)) = task_marker(after) {
                    self.blocks[item].task = Some(checked);
                    self.advance_offset(used, false);
                    // A marker followed by nothing puts the checkbox straight in
                    // the item, not in a paragraph.
                    self.blocks[item].task_direct = self.line[self.offset.min(self.line.len())..].iter().all(|c| matches!(c, b' ' | b'\t'));
                }
                return Start::Container;
            }
        }
        // 8. indented code block
        if self.indent >= CODE_INDENT && self.blocks[self.tip].ty != Ty::Paragraph && !self.blank {
            self.advance_offset(CODE_INDENT, true);
            self.close_unmatched();
            let b = self.add_child(Ty::Code);
            self.blocks[b].fenced = false;
            return Start::Leaf;
        }
        Start::None
    }
}

enum Start {
    None,
    Container,
    Leaf,
    /// The whole line was consumed by the block start (GFM alert tag).
    Consumed,
}

/// Column count of a table header line (unescaped pipes,
/// minus a leading pipe, plus one unless the last pipe ends the line).
/// `None` when the line has no unescaped pipe.
fn count_header_cols(line: &[u8]) -> Option<usize> {
    let mut pipes = 0usize;
    let mut last_pipe = None;
    let mut esc = false;
    for (i, &c) in line.iter().enumerate() {
        match c {
            b'\\' => {
                esc = true;
                continue;
            }
            b'|' if !esc => {
                pipes += 1;
                last_pipe = Some(i);
            }
            b'\r' | b'\n' => break,
            _ => {}
        }
        esc = false;
    }
    let last = last_pipe?;
    let mut start = 0;
    while matches!(line.get(start), Some(b' ') | Some(b'\t')) {
        start += 1;
    }
    if line.get(start) == Some(&b'|') {
        pipes -= 1;
    }
    let trailing_blank = line[last + 1..].iter().all(|c| matches!(c, b' ' | b'\t' | b'\r' | b'\n'));
    Some(if trailing_blank { pipes } else { pipes + 1 })
}

/// Table delimiter row (`|:-:|---|` style): returns its column count when
/// valid. Indentation of at most three spaces; each column needs a hyphen;
/// at least one pipe and one hyphen.
fn scan_table_head(data: &[u8]) -> Option<usize> {
    let mut i = 0;
    while data.get(i) == Some(&b' ') {
        i += 1;
    }
    if i > 3 || i == data.len() {
        return None;
    }
    let mut cols = 0usize;
    let mut start_col = true;
    let mut found_pipe = false;
    let mut found_hyphen = false;
    let mut found_hyphen_in_col = false;
    if data[i] == b'|' {
        i += 1;
        found_pipe = true;
    }
    while i < data.len() {
        match data[i] {
            b'\n' | b'\r' => break,
            b' ' => {}
            b':' => start_col = false,
            b'-' => {
                start_col = false;
                found_hyphen = true;
                found_hyphen_in_col = true;
            }
            b'|' => {
                start_col = true;
                found_pipe = true;
                cols += 1;
                if !found_hyphen_in_col {
                    return None;
                }
                found_hyphen_in_col = false;
            }
            _ => return None,
        }
        i += 1;
    }
    if !start_col {
        cols += 1;
    }
    if !found_pipe || !found_hyphen {
        return None;
    }
    Some(cols)
}

/// Closing line of a metadata block: `---` (or `...` for YAML-style) or
/// `+++`, unindented, with optional trailing spaces.
fn is_metadata_close(l: &[u8], delim: u8) -> bool {
    let n = l.iter().take_while(|&&c| c == delim).count();
    let ok_delim = n == 3 || (delim == b'-' && l.len() >= 3 && l[..3].iter().all(|&c| c == b'.'));
    if !ok_delim {
        return false;
    }
    let m = if n == 3 { n } else { 3 };
    l[m..].iter().all(|&c| c == b' ')
}

fn utf8_len(first: u8) -> usize {
    match first {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => 1,
    }
}

/// ATX heading start at `s` (already at the first non-space byte): number of
/// hashes, if followed by a space, tab, or end of line.
fn atx_start(s: &[u8]) -> Option<(u8, usize)> {
    let n = s.iter().take_while(|&&c| c == b'#').count();
    if (1..=6).contains(&n) && matches!(s.get(n), None | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')) {
        Some((n as u8, n))
    } else {
        None
    }
}

/// Content of an ATX heading line (after the markers): leading blanks skipped,
/// trailing spaces and line breaks dropped, closing hashes removed. As in
/// the old parser, only spaces (not tabs) count as separators before the
/// closing sequence, and tabs at the end stay in the text.
fn atx_content(rest: &str) -> String {
    let t = rest.trim_start_matches([' ', '\t']).trim_end_matches([' ', '\n', '\r']);
    let without = t.trim_end_matches('#');
    if without.len() == t.len() {
        return t.to_string();
    }
    if without.is_empty() {
        return String::new();
    }
    if without.ends_with(' ') {
        without.trim_end_matches(' ').to_string()
    } else {
        t.to_string()
    }
}

/// GFM alert tag line: `[!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]` or
/// `[!CAUTION]` (case-insensitive) followed only by whitespace.
fn alert_tag(s: &[u8]) -> bool {
    if s.first() != Some(&b'[') || s.get(1) != Some(&b'!') {
        return false;
    }
    let rest = &s[2..];
    let lower: Vec<u8> = rest.iter().take(10).map(|c| c.to_ascii_lowercase()).collect();
    let names: [&[u8]; 5] = [b"note", b"tip", b"important", b"warning", b"caution"];
    for name in names {
        if lower.starts_with(name) && rest.get(name.len()) == Some(&b']') {
            return rest[name.len() + 1..].iter().all(|&c| c == b' ' || c == b'\t' || c == b'\n' || c == b'\r');
        }
    }
    false
}

/// Code fence start: (fence char, run length). Backtick fences may not have a
/// backtick in the info string.
fn fence_start(s: &[u8]) -> Option<(u8, usize)> {
    let c = *s.first()?;
    if c != b'`' && c != b'~' {
        return None;
    }
    let n = s.iter().take_while(|&&x| x == c).count();
    if n < 3 {
        return None;
    }
    if c == b'`' {
        let eol = s.iter().position(|&x| x == b'\n' || x == b'\r').unwrap_or(s.len());
        if s[n..eol].contains(&b'`') {
            return None;
        }
    }
    Some((c, n))
}

/// Setext underline: `=+` or `-+` with optional trailing spaces only.
fn setext_underline(s: &[u8]) -> Option<u8> {
    let c = *s.first()?;
    if c != b'=' && c != b'-' {
        return None;
    }
    let n = s.iter().take_while(|&&x| x == c).count();
    let rest = &s[n..];
    if rest.iter().all(|&x| x == b' ' || x == b'\t' || x == b'\n' || x == b'\r') {
        Some(if c == b'=' { 1 } else { 2 })
    } else {
        None
    }
}

/// Thematic break: three or more `*`, `-` or `_`, optionally spaced.
fn is_thematic_break(s: &[u8]) -> bool {
    let Some(&c) = s.first() else { return false };
    if !matches!(c, b'*' | b'-' | b'_') {
        return false;
    }
    let mut n = 0;
    for &x in s {
        if x == c {
            n += 1;
        } else if x == b' ' || x == b'\t' {
        } else if x == b'\n' || x == b'\r' {
            break;
        } else {
            return false;
        }
    }
    n >= 3
}

struct ListMarker {
    len: usize,
    ordered: bool,
    start: u64,
    bullet: u8,
    delim: u8,
}

/// List marker at `s` (first non-space byte). `in_paragraph` applies the
/// interrupt rules: ordered items must start at 1, and empty items cannot
/// interrupt a paragraph.
fn parse_list_marker(s: &[u8], in_paragraph: bool) -> Option<ListMarker> {
    let c = *s.first()?;
    let (m, ordered, start, delim) = match c {
        b'*' | b'+' | b'-' => (ListMarker { len: 1, ordered: false, start: 0, bullet: c, delim: 0 }, false, 0u64, 0u8),
        b'0'..=b'9' => {
            let n = s.iter().take_while(|x| x.is_ascii_digit()).count();
            if n > 9 {
                return None;
            }
            let d = *s.get(n)?;
            if d != b'.' && d != b')' {
                return None;
            }
            let v: u64 = std::str::from_utf8(&s[..n]).ok()?.parse().ok()?;
            (ListMarker { len: n + 1, ordered: true, start: v, bullet: 0, delim: d }, true, v, d)
        }
        _ => return None,
    };
    let _ = (start, delim);
    let after = s.get(m.len);
    if !matches!(after, None | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r')) {
        return None;
    }
    if in_paragraph {
        if ordered && m.start != 1 {
            return None;
        }
        // empty item cannot interrupt a paragraph
        let rest = &s[m.len..];
        if rest.iter().all(|&x| matches!(x, b' ' | b'\t' | b'\n' | b'\r')) {
            return None;
        }
    }
    Some(m)
}

/// Task list marker `[ ]`, `[x]`, `[X]` at the start of an item's text,
/// followed by whitespace or the end of the line. Returns (checked, length
/// including trailing spaces and tabs).
fn task_marker(s: &[u8]) -> Option<(bool, usize)> {
    if s.len() < 3 || s[0] != b'[' || s[2] != b']' {
        return None;
    }
    let checked = match s[1] {
        b' ' => false,
        b'x' | b'X' => true,
        _ => return None,
    };
    let after = s.get(3)?;
    if !matches!(after, b' ' | b'\t' | b'\n' | b'\r') {
        return None;
    }
    let mut n = 3;
    while matches!(s.get(n), Some(b' ') | Some(b'\t')) {
        n += 1;
    }
    Some((checked, n))
}

/// Drops trailing blank lines from indented code, keeping one final newline
/// (`(\n *)+$` replaced by `\n`).
fn strip_trailing_blank_lines(s: &str) -> String {
    let parts: Vec<&str> = s.split('\n').collect();
    let mut last = parts.len();
    while last > 0 && parts[last - 1].bytes().all(|c| c == b' ' || c == b'\t') {
        last -= 1;
    }
    if last == parts.len() {
        return s.to_string();
    }
    let mut out = parts[..last].join("\n");
    out.push('\n');
    out
}

/// Strips a trailing heading attribute block `{...}`, as the old parser does
/// with `ENABLE_HEADING_ATTRIBUTES`: trailing spaces, tabs and line breaks are
/// ignored, the block may be empty, and its interior may hold no `{ } < > \`
/// or line break. Returns the text before the opening brace, or None.
fn strip_heading_attrs(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    let mut end = b.len();
    while end > 0 && matches!(b[end - 1], b' ' | b'\t' | b'\n' | b'\r') {
        end -= 1;
    }
    if end == 0 || b[end - 1] != b'}' {
        return None;
    }
    let mut i = end - 1;
    while i > 0 && !matches!(b[i - 1], b'{' | b'}' | b'<' | b'>' | b'\\' | b'\n' | b'\r') {
        i -= 1;
    }
    if i == 0 || b[i - 1] != b'{' {
        return None;
    }
    Some(&s[..i - 1])
}

/// Setext heading text with its attribute block removed. The line break that
/// ends the line before the block stays; only the final line's trailing
/// blanks go (the old parser keeps that break inside the heading).
fn setext_text(rest: &str) -> String {
    let Some(pre) = strip_heading_attrs(rest) else {
        return trim_paragraph(rest);
    };
    let last_nl = pre.rfind('\n').map_or(0, |i| i + 1);
    let mut out = trim_paragraph(&pre[..last_nl]);
    if last_nl > 0 {
        out.push('\n');
    }
    out.push_str(pre[last_nl..].trim_matches([' ', '\t']));
    out
}

/// Strips leading whitespace from each line and trailing whitespace from the
/// whole paragraph (raw content for the inline parser).
fn trim_paragraph(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, line) in s.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
            out.push_str(line);
        } else {
            out.push_str(line.trim_start_matches([' ', '\t']));
        }
    }
    let t = out.trim_end_matches(['\n', ' ', '\t']).len();
    out.truncate(t);
    out
}

/// Normalized link label: trimmed, whitespace runs collapsed, case folded.
pub(super) fn normalize_label(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut in_ws = false;
    let mut first = true;
    for c in label.chars() {
        if matches!(c, ' ' | '\t' | '\n' | '\r') {
            in_ws = true;
            continue;
        }
        if in_ws && !first {
            out.push(' ');
        }
        in_ws = false;
        first = false;
        super::casefold::push_folded(&mut out, c);
    }
    out
}

/// Length through the `:` of an old-syntax footnote definition start
/// `[^label]:` at the start of `s`. Single-line labels only.
fn footnote_def_len(s: &[u8]) -> Option<usize> {
    if !s.starts_with(b"[^") {
        return None;
    }
    let body = &s[2..];
    let mut i = 0;
    while i < body.len() {
        match body[i] {
            b'\\' if body.get(i + 1).is_some_and(|c| c.is_ascii_punctuation()) => i += 2,
            b'[' => return None,
            b']' => break,
            _ => i += 1,
        }
    }
    if i >= body.len() || body.get(i + 1) != Some(&b':') {
        return None;
    }
    let label = std::str::from_utf8(&body[..i]).ok()?;
    if !super::inline::footnote_label_ok(label) {
        return None;
    }
    Some(2 + i + 2)
}

/// Blocks that never hold other blocks (a table counts: its rows are not
/// containers either).
fn is_leaf_ty(ty: Ty) -> bool {
    matches!(ty, Ty::Paragraph | Ty::Heading | Ty::Code | Ty::Html | Ty::Rule | Ty::Meta | Ty::Table | Ty::TableRow)
}

/// Scans a link reference definition at the start of `s`. Returns
/// (bytes used including the line ending, label, destination, title).
pub(super) fn scan_refdef(s: &str) -> Option<(usize, String, String, String)> {
    let b = s.as_bytes();
    if b.first() != Some(&b'[') {
        return None;
    }
    // label: up to 999 characters, no unescaped brackets, not blank
    let mut i = 1;
    let mut has_text = false;
    loop {
        match *b.get(i)? {
            b'\\' if i + 1 < b.len() && scan::is_punct(b[i + 1]) => {
                i += 2;
                has_text = true;
            }
            b'[' => return None,
            b']' => break,
            c => {
                if !matches!(c, b' ' | b'\t' | b'\n' | b'\r') {
                    has_text = true;
                }
                i += 1;
            }
        }
        if i > 999 * 4 {
            return None;
        }
    }
    if !has_text || s[1..i].chars().count() > 999 {
        return None;
    }
    let label = s[1..i].to_string();
    if super::inline::is_footnote_text(&label) {
        return None;
    }
    i += 1;
    if b.get(i) != Some(&b':') {
        return None;
    }
    i += 1;
    let i = skip_ws_one_newline(b, i);
    let (dend, dest_raw) = scan::scan_link_dest(s, i, 32)?;
    if dest_raw.is_empty() && b.get(i) != Some(&b'<') {
        return None;
    }
    let dest = scan::unescape(dest_raw);
    // optional title, separated by whitespace, then only spaces to the end
    let j = skip_ws_one_newline(b, dend);
    if j > dend {
        if let Some((tend, traw)) = scan::scan_link_title(s, j) {
            if let Some(used) = end_of_line(b, tend) {
                return Some((used, label, dest, scan::unescape(traw)));
            }
        }
    }
    let used = end_of_line(b, dend)?;
    Some((used, label, dest, String::new()))
}

/// Skips spaces and tabs, and at most one line ending.
fn skip_ws_one_newline(b: &[u8], mut j: usize) -> usize {
    let mut nl = false;
    while j < b.len() {
        match b[j] {
            b' ' | b'\t' => j += 1,
            b'\n' | b'\r' if !nl => {
                nl = true;
                j += 1;
                if b[j - 1] == b'\r' && b.get(j) == Some(&b'\n') {
                    j += 1;
                }
            }
            _ => break,
        }
    }
    j
}

/// If only spaces and tabs precede the end of the line from `p`, returns the
/// offset just past the line ending (or the end of input).
fn end_of_line(b: &[u8], p: usize) -> Option<usize> {
    let mut k = p;
    while matches!(b.get(k), Some(b' ') | Some(b'\t')) {
        k += 1;
    }
    match b.get(k) {
        None => Some(k),
        Some(b'\n') => Some(k + 1),
        Some(b'\r') => Some(if b.get(k + 1) == Some(&b'\n') { k + 2 } else { k + 1 }),
        _ => None,
    }
}
