//! Line diff and unified-diff output for note history, std only.
//!
//! The edit script comes from Myers' O(ND) algorithm (E. Myers, "An O(ND)
//! Difference Algorithm and Its Variations", 1986) in its linear-space form
//! (middle snake, divide and conquer), followed by a clean-up pass that slides
//! inserted blocks up/down to merge neighbouring edits and then folds adjacent
//! delete+insert pairs into one replacement. The tie-breaking is kept the same
//! as the `similar` crate lun used before, so diffs recorded from now on read
//! the same as the ones already stored in `note_diffs`.

use std::ops::Range;

/// Split into lines, each keeping its terminator. `\r\n`, `\n` and a lone `\r`
/// all end a line. A final unterminated line is kept as is.
fn split_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == '\r' {
            if matches!(chars.peek(), Some((_, '\n'))) {
                chars.next();
                lines.push(&text[start..i + 2]);
                start = i + 2;
            } else {
                lines.push(&text[start..i + 1]);
                start = i + 1;
            }
        } else if c == '\n' {
            lines.push(&text[start..i + 1]);
            start = i + 1;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tag {
    Equal,
    Delete,
    Insert,
    Replace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Equal { old: usize, new: usize, len: usize },
    Delete { old: usize, len: usize, new: usize },
    Insert { old: usize, new: usize, len: usize },
    Replace { old: usize, old_len: usize, new: usize, new_len: usize },
}

impl Op {
    fn tag(&self) -> Tag {
        match self {
            Op::Equal { .. } => Tag::Equal,
            Op::Delete { .. } => Tag::Delete,
            Op::Insert { .. } => Tag::Insert,
            Op::Replace { .. } => Tag::Replace,
        }
    }

    fn old_range(&self) -> Range<usize> {
        match *self {
            Op::Equal { old, len, .. } => old..old + len,
            Op::Delete { old, len, .. } => old..old + len,
            Op::Insert { old, .. } => old..old,
            Op::Replace { old, old_len, .. } => old..old + old_len,
        }
    }

    fn new_range(&self) -> Range<usize> {
        match *self {
            Op::Equal { new, len, .. } => new..new + len,
            Op::Delete { new, .. } => new..new,
            Op::Insert { new, len, .. } => new..new + len,
            Op::Replace { new, new_len, .. } => new..new + new_len,
        }
    }

    fn is_empty(&self) -> bool {
        self.old_range().is_empty() && self.new_range().is_empty()
    }

    /// Move the op `n` positions toward the start of both sequences.
    fn shift_left(&mut self, n: usize) {
        self.adjust(n, true, 0, false);
    }
    fn shift_right(&mut self, n: usize) {
        self.adjust(n, false, 0, false);
    }
    /// Extend the op `n` toward the start (start moves back, length grows).
    fn grow_left(&mut self, n: usize) {
        self.adjust(n, true, n, false);
    }
    /// Extend the op `n` at its end.
    fn grow_right(&mut self, n: usize) {
        self.adjust(0, false, n, false);
    }
    /// Cut `n` from the end (start unchanged, length shrinks).
    fn shrink_left(&mut self, n: usize) {
        self.adjust(0, false, n, true);
    }
    /// Cut `n` from the start (start moves up, length shrinks).
    fn shrink_right(&mut self, n: usize) {
        self.adjust(n, false, n, true);
    }

    fn adjust(&mut self, offset: usize, offset_back: bool, len: usize, len_back: bool) {
        fn m(v: &mut usize, by: usize, back: bool) {
            if back {
                *v -= by;
            } else {
                *v += by;
            }
        }
        match self {
            Op::Equal { old, new, len: l } => {
                m(old, offset, offset_back);
                m(new, offset, offset_back);
                m(l, len, len_back);
            }
            Op::Delete { old, len: l, new } => {
                m(old, offset, offset_back);
                m(l, len, len_back);
                m(new, offset, offset_back);
            }
            Op::Insert { old, new, len: l } => {
                m(old, offset, offset_back);
                m(new, offset, offset_back);
                m(l, len, len_back);
            }
            Op::Replace { old, old_len, new, new_len } => {
                m(old, offset, offset_back);
                m(old_len, len, len_back);
                m(new, offset, offset_back);
                m(new_len, len, len_back);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Myers, linear space
// ---------------------------------------------------------------------------

struct Differ<'a> {
    old: &'a [&'a str],
    new: &'a [&'a str],
    ops: Vec<Op>,
}

/// Furthest-reaching endpoints per diagonal; `k` may be negative.
struct V {
    offset: isize,
    v: Vec<usize>,
}

impl V {
    fn new(max_d: usize) -> V {
        V { offset: max_d as isize, v: vec![0; 2 * max_d] }
    }
    fn get(&self, k: isize) -> usize {
        self.v[(k + self.offset) as usize]
    }
    fn set(&mut self, k: isize, x: usize) {
        self.v[(k + self.offset) as usize] = x;
    }
}

fn max_d(a: usize, b: usize) -> usize {
    (a + b + 1) / 2 + 1
}

impl Differ<'_> {
    fn prefix_len(&self, o: Range<usize>, n: Range<usize>) -> usize {
        if o.is_empty() || n.is_empty() {
            return 0;
        }
        n.zip(o).take_while(|&(j, i)| self.new[j] == self.old[i]).count()
    }

    fn suffix_len(&self, o: Range<usize>, n: Range<usize>) -> usize {
        if o.is_empty() || n.is_empty() {
            return 0;
        }
        n.rev().zip(o.rev()).take_while(|&(j, i)| self.new[j] == self.old[i]).count()
    }

    /// Find where an optimal path crosses the middle: simultaneous forward and
    /// backward searches until they overlap. Returns the (old, new) start of
    /// the middle snake.
    fn middle_snake(&self, o: Range<usize>, n: Range<usize>, vf: &mut V, vb: &mut V) -> Option<(usize, usize)> {
        let (len_o, len_n) = (o.len(), n.len());
        let delta = len_o as isize - len_n as isize;
        let odd = delta & 1 == 1;
        vf.set(1, 0);
        vb.set(1, 0);
        let d_max = max_d(len_o, len_n);
        assert!(vf.v.len() >= d_max && vb.v.len() >= d_max);

        for d in 0..d_max as isize {
            // forward
            let mut k = d;
            while k >= -d {
                let mut x = if k == -d || (k != d && vf.get(k - 1) < vf.get(k + 1)) {
                    vf.get(k + 1)
                } else {
                    vf.get(k - 1) + 1
                };
                let y = (x as isize - k) as usize;
                let (x0, y0) = (x, y);
                if x < len_o && y < len_n {
                    x += self.prefix_len(o.start + x..o.end, n.start + y..n.end);
                }
                vf.set(k, x);
                if odd && (k - delta).abs() <= d - 1 && vf.get(k) + vb.get(-(k - delta)) >= len_o {
                    return Some((x0 + o.start, y0 + n.start));
                }
                k -= 2;
            }
            // backward
            let mut k = d;
            while k >= -d {
                let mut x = if k == -d || (k != d && vb.get(k - 1) < vb.get(k + 1)) {
                    vb.get(k + 1)
                } else {
                    vb.get(k - 1) + 1
                };
                let mut y = (x as isize - k) as usize;
                if x < len_o && y < len_n {
                    let adv = self.suffix_len(o.start..o.start + len_o - x, n.start..n.start + len_n - y);
                    x += adv;
                    y += adv;
                }
                vb.set(k, x);
                if !odd && (k - delta).abs() <= d && vb.get(k) + vf.get(-(k - delta)) >= len_o {
                    return Some((len_o - x + o.start, len_n - y + n.start));
                }
                k -= 2;
            }
        }
        None
    }

    fn conquer(&mut self, mut o: Range<usize>, mut n: Range<usize>, vf: &mut V, vb: &mut V) {
        let pre = self.prefix_len(o.clone(), n.clone());
        if pre > 0 {
            self.ops.push(Op::Equal { old: o.start, new: n.start, len: pre });
        }
        o.start += pre;
        n.start += pre;

        let suf = self.suffix_len(o.clone(), n.clone());
        let tail = (o.end - suf, n.end - suf);
        o.end -= suf;
        n.end -= suf;

        if o.is_empty() && n.is_empty() {
            // identical in the middle
        } else if n.is_empty() {
            self.ops.push(Op::Delete { old: o.start, len: o.len(), new: n.start });
        } else if o.is_empty() {
            self.ops.push(Op::Insert { old: o.start, new: n.start, len: n.len() });
        } else if let Some((x, y)) = self.middle_snake(o.clone(), n.clone(), vf, vb) {
            self.conquer(o.start..x, n.start..y, vf, vb);
            self.conquer(x..o.end, y..n.end, vf, vb);
        } else {
            self.ops.push(Op::Delete { old: o.start, len: o.len(), new: n.start });
            self.ops.push(Op::Insert { old: o.start, new: n.start, len: n.len() });
        }

        if suf > 0 {
            self.ops.push(Op::Equal { old: tail.0, new: tail.1, len: suf });
        }
    }
}

// ---------------------------------------------------------------------------
// Clean-up: slide edits to merge neighbours
// ---------------------------------------------------------------------------

fn cleanup(d: &Differ<'_>, ops: &mut Vec<Op>) {
    for target in [Tag::Delete, Tag::Insert] {
        let mut p = 0;
        while let Some(&op) = ops.get(p) {
            if op.tag() == target {
                p = shift_up(d, ops, p);
                p = shift_down(d, ops, p);
            }
            p += 1;
        }
    }
}

fn shift_up(d: &Differ<'_>, ops: &mut Vec<Op>, mut p: usize) -> usize {
    while let Some(&prev) = p.checked_sub(1).and_then(|i| ops.get(i)) {
        let this = ops[p];
        match (this.tag(), prev.tag()) {
            (Tag::Insert, Tag::Equal) | (Tag::Delete, Tag::Equal) => {
                let suf = d.suffix_len(prev.old_range(), this.new_range());
                if suf > 0 {
                    if matches!(ops.get(p + 1).map(Op::tag), Some(Tag::Equal)) {
                        ops[p + 1].grow_left(suf);
                    } else {
                        let len = if this.tag() == Tag::Insert { suf } else { prev.old_range().len() - suf };
                        ops.insert(
                            p + 1,
                            Op::Equal { old: prev.old_range().end - suf, new: this.new_range().end - suf, len },
                        );
                    }
                    ops[p].shift_left(suf);
                    ops[p - 1].shrink_left(suf);
                    if ops[p - 1].is_empty() {
                        ops.remove(p - 1);
                        p -= 1;
                    }
                } else if ops[p - 1].is_empty() {
                    ops.remove(p - 1);
                    p -= 1;
                } else {
                    break;
                }
            }
            (Tag::Insert, Tag::Delete) | (Tag::Delete, Tag::Insert) => {
                ops.swap(p - 1, p);
                p -= 1;
            }
            (Tag::Insert, Tag::Insert) => {
                let n = this.new_range().len();
                ops[p - 1].grow_right(n);
                ops.remove(p);
                p -= 1;
            }
            (Tag::Delete, Tag::Delete) => {
                let n = this.old_range().len();
                ops[p - 1].grow_right(n);
                ops.remove(p);
                p -= 1;
            }
            _ => unreachable!("unexpected op pair"),
        }
    }
    p
}

fn shift_down(d: &Differ<'_>, ops: &mut Vec<Op>, mut p: usize) -> usize {
    while let Some(&next) = p.checked_add(1).and_then(|i| ops.get(i)) {
        let this = ops[p];
        match (this.tag(), next.tag()) {
            (Tag::Insert, Tag::Equal) | (Tag::Delete, Tag::Equal) => {
                let pre = d.prefix_len(next.old_range(), this.new_range());
                if pre > 0 {
                    if matches!(p.checked_sub(1).and_then(|i| ops.get(i)).map(Op::tag), Some(Tag::Equal)) {
                        ops[p - 1].grow_right(pre);
                    } else {
                        ops.insert(p, Op::Equal { old: next.old_range().start, new: this.new_range().start, len: pre });
                        p += 1;
                    }
                    ops[p].shift_right(pre);
                    ops[p + 1].shrink_right(pre);
                    if ops[p + 1].is_empty() {
                        ops.remove(p + 1);
                    }
                } else if ops[p + 1].is_empty() {
                    ops.remove(p + 1);
                } else {
                    break;
                }
            }
            (Tag::Insert, Tag::Delete) | (Tag::Delete, Tag::Insert) => {
                ops.swap(p, p + 1);
                p += 1;
            }
            (Tag::Insert, Tag::Insert) => {
                let n = next.new_range().len();
                ops[p].grow_right(n);
                ops.remove(p + 1);
            }
            (Tag::Delete, Tag::Delete) => {
                let n = next.old_range().len();
                ops[p].grow_right(n);
                ops.remove(p + 1);
            }
            _ => unreachable!("unexpected op pair"),
        }
    }
    p
}

/// Fold each run of Delete+Insert into one Replace (deletions print first).
fn fold_replacements(ops: Vec<Op>) -> Vec<Op> {
    let mut out = Vec::new();
    let mut eq: Option<(usize, usize, usize)> = None;
    let mut del: Option<(usize, usize, usize)> = None;
    let mut ins: Option<(usize, usize, usize)> = None;

    fn flush_eq(out: &mut Vec<Op>, eq: &mut Option<(usize, usize, usize)>) {
        if let Some((old, new, len)) = eq.take() {
            out.push(Op::Equal { old, new, len });
        }
    }
    fn flush_del_ins(out: &mut Vec<Op>, del: &mut Option<(usize, usize, usize)>, ins: &mut Option<(usize, usize, usize)>) {
        match (del.take(), ins.take()) {
            (Some((old, old_len, _)), Some((_, new, new_len))) => out.push(Op::Replace { old, old_len, new, new_len }),
            (Some((old, len, new)), None) => out.push(Op::Delete { old, len, new }),
            (None, Some((old, new, len))) => out.push(Op::Insert { old, new, len }),
            (None, None) => {}
        }
    }

    for op in ops {
        match op {
            Op::Equal { old, new, len } => {
                flush_del_ins(&mut out, &mut del, &mut ins);
                eq = Some(match eq {
                    Some((o, n, l)) => (o, n, l + len),
                    None => (old, new, len),
                });
            }
            Op::Delete { old, len, new } => {
                flush_eq(&mut out, &mut eq);
                del = Some(match del {
                    Some((o, l, n)) => (o, l + len, n),
                    None => (old, len, new),
                });
            }
            Op::Insert { old, new, len } => {
                flush_eq(&mut out, &mut eq);
                ins = Some(match ins {
                    Some((o, n, l)) => (o, n, l + len),
                    None => (old, new, len),
                });
            }
            Op::Replace { .. } => {
                flush_eq(&mut out, &mut eq);
                out.push(op);
            }
        }
    }
    flush_eq(&mut out, &mut eq);
    flush_del_ins(&mut out, &mut del, &mut ins);
    out
}

fn diff_ops(old: &[&str], new: &[&str]) -> Vec<Op> {
    let mut d = Differ { old, new, ops: Vec::new() };
    let md = max_d(old.len(), new.len());
    let (mut vf, mut vb) = (V::new(md), V::new(md));
    d.conquer(0..old.len(), 0..new.len(), &mut vf, &mut vb);
    let mut ops = std::mem::take(&mut d.ops);
    cleanup(&d, &mut ops);
    fold_replacements(ops)
}

// ---------------------------------------------------------------------------
// Unified output
// ---------------------------------------------------------------------------

/// Split ops into hunks with `n` lines of context, dropping long unchanged runs.
fn group_ops(mut ops: Vec<Op>, n: usize) -> Vec<Vec<Op>> {
    if ops.is_empty() {
        return vec![];
    }
    let mut groups = Vec::new();
    let mut pending: Vec<Op> = Vec::new();

    if let Some(Op::Equal { old, new, len }) = ops.first_mut() {
        let off = len.saturating_sub(n);
        *old += off;
        *new += off;
        *len -= off;
    }
    if let Some(Op::Equal { len, .. }) = ops.last_mut() {
        *len -= len.saturating_sub(n);
    }

    for op in ops {
        if let Op::Equal { old, new, len } = op {
            if len > n * 2 {
                pending.push(Op::Equal { old, new, len: n });
                groups.push(std::mem::take(&mut pending));
                let off = len.saturating_sub(n);
                pending = vec![Op::Equal { old: old + off, new: new + off, len: len - off }];
                continue;
            }
        }
        pending.push(op);
    }
    match &pending[..] {
        [] | [Op::Equal { .. }] => {}
        _ => groups.push(pending),
    }
    groups
}

fn hunk_range(start: usize, end: usize) -> String {
    let mut begin = start + 1;
    let len = end.saturating_sub(start);
    if len == 1 {
        begin.to_string()
    } else {
        if len == 0 {
            begin -= 1;
        }
        format!("{begin},{len}")
    }
}

/// `diff -u` style output for `old` -> `new` compared line by line, with
/// `context` lines around each change and `--- a` / `+++ b` headers. Empty
/// when the texts are identical.
pub fn unified_diff(old: &str, new: &str, context: usize, header: (&str, &str)) -> String {
    let old_lines = split_lines(old);
    let new_lines = split_lines(new);
    let ops = diff_ops(&old_lines, &new_lines);
    let mut out = String::new();
    let mut first = true;

    let emit = |out: &mut String, tag: char, line: &str| {
        out.push(tag);
        out.push_str(line);
        if !line.ends_with(['\r', '\n']) {
            out.push_str("\n\\ No newline at end of file\n");
        }
    };

    for hunk in group_ops(ops, context) {
        if hunk.is_empty() {
            continue;
        }
        if first {
            out.push_str(&format!("--- {}\n+++ {}\n", header.0, header.1));
            first = false;
        }
        let (a, b) = (hunk[0], hunk[hunk.len() - 1]);
        out.push_str(&format!(
            "@@ -{} +{} @@\n",
            hunk_range(a.old_range().start, b.old_range().end),
            hunk_range(a.new_range().start, b.new_range().end)
        ));
        for op in &hunk {
            match *op {
                Op::Equal { old, len, .. } => old_lines[old..old + len].iter().for_each(|l| emit(&mut out, ' ', l)),
                Op::Delete { old, len, .. } => old_lines[old..old + len].iter().for_each(|l| emit(&mut out, '-', l)),
                Op::Insert { new, len, .. } => new_lines[new..new + len].iter().for_each(|l| emit(&mut out, '+', l)),
                Op::Replace { old, old_len, new, new_len } => {
                    old_lines[old..old + old_len].iter().for_each(|l| emit(&mut out, '-', l));
                    new_lines[new..new + new_len].iter().for_each(|l| emit(&mut out, '+', l));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ud(a: &str, b: &str) -> String {
        unified_diff(a, b, 3, ("notes", "notes"))
    }

    #[test]
    fn identical_is_empty() {
        assert_eq!(ud("a\nb\n", "a\nb\n"), "");
        assert_eq!(ud("", ""), "");
    }

    #[test]
    fn simple_change() {
        assert_eq!(
            ud("one\ntwo\nthree\n", "one\n2\nthree\n"),
            "--- notes\n+++ notes\n@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n"
        );
    }

    #[test]
    fn pure_insert_and_delete_headers() {
        assert_eq!(ud("", "a\nb\n"), "--- notes\n+++ notes\n@@ -0,0 +1,2 @@\n+a\n+b\n");
        assert_eq!(ud("a\nb\n", ""), "--- notes\n+++ notes\n@@ -1,2 +0,0 @@\n-a\n-b\n");
    }

    #[test]
    fn context_is_limited_and_hunks_split() {
        let old: String = (1..=20).map(|i| format!("l{i}\n")).collect();
        let new = old.replace("l2\n", "L2\n").replace("l19\n", "L19\n");
        let out = ud(&old, &new);
        assert_eq!(out.matches("@@ -").count(), 2, "{out}");
        assert!(out.contains("@@ -1,5 +1,5 @@"), "{out}");
        assert!(out.contains("@@ -16,5 +16,5 @@"), "{out}");
    }

    #[test]
    fn missing_newline_marker() {
        assert_eq!(
            ud("a\nb", "a\nc"),
            "--- notes\n+++ notes\n@@ -1,2 +1,2 @@\n a\n-b\n\\ No newline at end of file\n+c\n\\ No newline at end of file\n"
        );
    }

    #[test]
    fn line_splitting_handles_all_terminators() {
        assert_eq!(split_lines("a\r\nb\rc\nd"), vec!["a\r\n", "b\r", "c\n", "d"]);
        assert_eq!(split_lines(""), Vec::<&str>::new());
        assert_eq!(split_lines("\n\n"), vec!["\n", "\n"]);
    }

    #[test]
    fn applying_the_edit_script_reproduces_the_new_text() {
        // Property check on pseudo-random inputs over a small alphabet (lots of ties).
        let mut x: u64 = 0x2545F4914F6CDD1D;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..500 {
            let mk = |n: u64, r: &mut dyn FnMut() -> u64| -> String {
                (0..n).map(|_| format!("{}\n", ["a", "b", "c", "d"][(r() % 4) as usize])).collect()
            };
            let (la, lb) = (next() % 30, next() % 30);
            let a = mk(la, &mut next);
            let b = mk(lb, &mut next);
            let (al, bl) = (split_lines(&a), split_lines(&b));
            let ops = diff_ops(&al, &bl);
            let mut rebuilt = String::new();
            for op in &ops {
                match *op {
                    Op::Equal { old, len, .. } => al[old..old + len].iter().for_each(|l| rebuilt.push_str(l)),
                    Op::Insert { new, len, .. } => bl[new..new + len].iter().for_each(|l| rebuilt.push_str(l)),
                    Op::Replace { new, new_len, .. } => bl[new..new + new_len].iter().for_each(|l| rebuilt.push_str(l)),
                    Op::Delete { .. } => {}
                }
            }
            assert_eq!(rebuilt, b, "a={a:?} b={b:?}");
        }
    }
}
