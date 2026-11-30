//! No-panic and no-hang checks: deterministic random inputs composed from
//! markdown fragments and arbitrary unicode through both entry points.

use lun::markdown::{render_markdown, render_markdown_unit};
use std::time::{Duration, Instant};

const UNIT_KINDS: [&str; 7] = ["line", "code", "fence", "math", "thead", "trow", "tsep"];

const FRAGMENTS: &[&str] = &[
    "#", "##", " ", "\t", "\n", "\r\n", "\n\n", "> ", ">", "- ", "* ", "1. ", "2) ", "[ ] ", "[x] ",
    "```", "~~~", "    ", "*", "**", "_", "__", "~", "~~", "`", "``", "\\", "|", "---", "===", ":",
    "[", "]", "(", ")", "![", "[^", "^", "[[", "]]", "$", "$$", "{", "}", "<", ">", "</p>", "<b>",
    "&amp;", "&#x41;", "&nbsp;", "&", ";", "http://x.y/", "javascript:", "mailto:", "a@b.c", "<https://x>",
    "[ref]: /u \"t\"\n", "[ref]", "x", "lorem ipsum", "é", "日本語", "🙂", "\u{0}", "\u{feff}", "\"", "'",
    "--", "...", "+++", "<!-- ", " -->", "<div>", "</div>", "<script>", "\u{1F600}\u{200d}", "\u{301}",
];

struct XorShift(u64);

impl XorShift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn random_fragment_doc(rng: &mut XorShift) -> String {
    let parts = 1 + rng.below(60);
    let mut s = String::new();
    for _ in 0..parts {
        s.push_str(FRAGMENTS[rng.below(FRAGMENTS.len())]);
    }
    s
}

fn random_unicode_doc(rng: &mut XorShift) -> String {
    let n = rng.below(200);
    (0..n)
        .map(|_| {
            // Mix ASCII markup characters with arbitrary scalar values.
            let v = rng.next();
            if v % 2 == 0 {
                char::from(b" \n\t*_`[]()!<>|#-=:$~\\&;\"'^{}".iter().copied().nth((v % 33) as usize).unwrap_or(b'x'))
            } else {
                char::from_u32((v % 0x11_0000) as u32).unwrap_or('\u{FFFD}')
            }
        })
        .collect()
}

#[test]
fn random_fragment_documents_never_panic_or_hang() {
    let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
    let start = Instant::now();
    let mut cases = 0usize;
    while cases < 20_000 {
        let doc = if cases % 2 == 0 { random_fragment_doc(&mut rng) } else { random_unicode_doc(&mut rng) };
        let t = Instant::now();
        let _ = render_markdown(&doc);
        for kind in UNIT_KINDS {
            let _ = render_markdown_unit(&doc, kind);
        }
        assert!(t.elapsed() < Duration::from_secs(2), "slow case: {doc:?}");
        cases += 1;
    }
    assert!(start.elapsed() < Duration::from_secs(120), "fuzz run too slow: {:?}", start.elapsed());
}

#[test]
fn empty_and_degenerate_inputs_do_not_panic() {
    for doc in ["", "\n", "\r\n", "\t", "#", "> ", "- ", "```", "$", "$$", "[", "![", "|", "\u{0}", "\u{feff}"] {
        let _ = render_markdown(doc);
        for kind in UNIT_KINDS {
            let _ = render_markdown_unit(doc, kind);
        }
    }
}
