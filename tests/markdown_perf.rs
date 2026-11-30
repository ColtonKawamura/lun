//! Performance and nesting sanity checks. Limits are generous for debug
//! builds; the 2 s note budget is asserted in release builds only.

use lun::markdown::{render_markdown, render_markdown_unit};
use std::time::{Duration, Instant};

fn budget() -> Duration {
    if cfg!(debug_assertions) {
        Duration::from_secs(60)
    } else {
        Duration::from_secs(2)
    }
}

#[test]
fn one_megabyte_note_renders_within_budget() {
    let unit = "Some *emphasis*, **strong**, ~~gone~~ and [a link](https://example.com/x?y=1) with `code`, $x^2$, [[Wiki Page]] and a bare https://example.com/path.\n\n";
    let mut text = String::new();
    while text.len() < 1_000_000 {
        text.push_str(unit);
    }
    let t = Instant::now();
    let html = render_markdown(&text);
    let took = t.elapsed();
    assert!(!html.is_empty());
    assert!(took < budget(), "1 MB note took {took:?}");
}

#[test]
fn long_single_line_is_not_quadratic() {
    // Delimiter-heavy single line: a naive scanner is quadratic on these.
    for line in [
        "*".repeat(200_000),
        "_a ".repeat(60_000),
        "[".repeat(100_000) + &"](x)".repeat(20_000),
        "`".repeat(100_000) + "x",
        "a|".repeat(100_000),
        "&amp;".repeat(100_000),
        "<".repeat(100_000),
    ] {
        let t = Instant::now();
        let _ = render_markdown(&line);
        let _ = render_markdown_unit(&line, "line");
        assert!(t.elapsed() < budget(), "{:?}-byte line took {:?}", line.len(), t.elapsed());
    }
}

#[test]
fn deep_nesting_is_capped_without_stack_overflow() {
    let quotes = "> ".repeat(5_000) + "deep";
    let _ = render_markdown(&quotes);
    let lists: String = (0..3_000).map(|i| format!("{}- item\n", "  ".repeat(i % 400))).collect();
    let _ = render_markdown(&lists);
    let emph = "*".repeat(50_000) + "x" + &"*".repeat(50_000);
    let _ = render_markdown(&emph);
    let brackets = "[".repeat(20_000) + "x" + &"](u)".repeat(20_000);
    let _ = render_markdown(&brackets);
}
