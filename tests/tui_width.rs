//! Spot checks for `lun::tui::width` against the values of the reference width
//! implementation (unicode-width 0.1.14, the version the previous renderer used).
//! The full sweep over every Unicode scalar value and about 21 million multi-scalar
//! strings was run out of tree; these are the committed spot checks.

use lun::tui::width::{char_width, str_width};

#[test]
fn char_widths_match_reference() {
    // (char, reference width). None means the reference reports no width (controls).
    let cases: &[(char, Option<usize>)] = &[
        ('a', Some(1)),
        ('Z', Some(1)),
        ('~', Some(1)),
        (' ', Some(1)),
        ('\t', None),
        ('\n', None),
        ('\u{1}', None),
        ('\u{7f}', None),
        ('\u{80}', None),
        ('\u{9f}', None),
        ('\u{e9}', Some(1)),
        ('\u{df}', Some(1)),
        ('\u{301}', Some(0)),
        ('\u{200d}', Some(0)),
        ('\u{fe0f}', Some(0)),
        ('\u{ad}', Some(0)),
        ('\u{4e2d}', Some(2)),
        ('\u{65e5}', Some(2)),
        ('\u{ac00}', Some(2)),
        ('\u{ff21}', Some(2)),
        ('\u{ff5e}', Some(2)),
        ('\u{3000}', Some(2)),
        ('\u{ff61}', Some(1)),
        ('\u{1f600}', Some(2)),
        ('\u{1f468}', Some(2)),
        ('\u{1f44d}', Some(2)),
        ('\u{1f1fa}', Some(1)),
        ('\u{2764}', Some(1)),
        ('\u{2705}', Some(2)),
        ('\u{203c}', Some(1)),
        ('\u{231a}', Some(2)),
        ('\u{20e3}', Some(0)),
        ('\u{300}', Some(0)),
        ('\u{1ab0}', Some(0)),
        ('\u{10ffff}', Some(1)),
        ('\u{e000}', Some(1)),
        ('\u{f0000}', Some(1)),
        ('\u{590}', Some(1)),
        ('\u{e01}', Some(1)),
        ('\u{1100}', Some(2)),
    ];
    for &(c, want) in cases {
        assert_eq!(char_width(c), want, "char_width({c:?})");
    }
}

#[test]
fn str_widths_match_reference() {
    let cases: &[(&str, usize)] = &[
        ("", 0),
        ("abc", 3),
        ("\u{4e2d}\u{6587}", 4),
        ("e\u{301}", 1),
        ("\u{1f44d}\u{1f3fd}", 2),
        ("\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}", 2),
        ("a\u{0}b", 3),
        ("\u{1b}[31m", 5),
        ("\u{1f1fa}\u{1f1f8}\u{1f1eb}\u{1f1f7}", 4),
        ("ab\u{fe0f}", 2),
        ("\u{2764}\u{fe0f}", 2),
        ("\u{65e5}\u{672c}\u{8a9e}\u{30c6}\u{30ad}\u{30b9}\u{30c8}", 14),
        ("x\ty", 3),
        ("\u{1f600}\u{1f600}", 4),
        ("\u{ff48}\u{ff45}\u{ff4c}\u{ff4c}\u{ff4f}", 10),
    ];
    for &(s, want) in cases {
        assert_eq!(str_width(s), want, "str_width({s:?})");
    }
}

#[test]
fn str_width_is_sum_of_parts_for_plain_text() {
    let s = "lun board: \u{4e2d}\u{6587} done";
    let by_char: usize = s.chars().map(|c| char_width(c).unwrap_or(1)).sum();
    assert_eq!(str_width(s), by_char);
}
