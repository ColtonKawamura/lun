//! Terminal display width of characters and strings.
//!
//! The TUI sizes its buffer cells with this (a cell's width decides how far
//! the diff skips the following cell), so it must agree with the widths the
//! renderer has always used: the non-CJK rules of Unicode Standard Annex #11
//! as implemented by the `unicode-width` crate 0.1.14 (Unicode 15.1).
//!
//! The per-scalar data (width classes and the emoji / text-presentation /
//! modifier / joining-type sets) lives in `width_data.rs` as inclusive
//! code-point ranges, generated from that crate's tables. The lookup and the
//! string-level rules below are written from the rules in that crate's
//! documentation. tests/tui_width.rs spot-checks them, and a full scan of
//! every scalar value plus randomized multi-scalar strings was run against
//! the crate itself (see the report that accompanies this module).

use super::width_data::{
    CLASS, EMOJI_MODIFIER_BASE, EMOJI_PRESENTATION, LIGATURE_TRANSPARENT, NON_TRANSPARENT_ZERO,
    TEXT_PRESENTATION,
};

/// Width of `c` in columns, or `None` for control characters.
///
/// Ambiguous-width characters are narrow (1), matching `UnicodeWidthChar::width`.
pub fn char_width(c: char) -> Option<usize> {
    let cp = c as u32;
    if cp < 0x7F {
        // Printable ASCII is one column; C0 controls and DEL have no width.
        return if cp >= 0x20 { Some(1) } else { None };
    }
    if cp < 0xA0 {
        // C1 controls.
        return None;
    }
    Some(usize::from(lookup_width(c).0))
}

/// Display width of `s` in columns.
///
/// This is not always the sum of `char_width`: `"\r\n"` is one column, ZWJ
/// emoji sequences and emoji modifier sequences are two, and several script
/// ligatures are one. Control characters other than `\n` count as one
/// column here, which is what the cell diff sees for them.
pub fn str_width(s: &str) -> usize {
    let mut sum: usize = 0;
    let mut next = Info::DEFAULT;
    // The rules look ahead (a character's width depends on the one after it),
    // so the string is walked from the end.
    for c in s.chars().rev() {
        let (add, info) = width_in_str(c, next);
        sum = sum.wrapping_add_signed(isize::from(add));
        next = info;
    }
    sum
}

// ---------------------------------------------------------------------------
// Lookup tables
// ---------------------------------------------------------------------------

/// Whether `cp` falls in one of the inclusive ranges of a sorted table.
fn in_ranges(cp: u32, table: &[(u32, u32)]) -> bool {
    let i = table.partition_point(|&(_, hi)| hi < cp);
    i < table.len() && table[i].0 <= cp
}

/// Raw width class of a scalar: 0, 1, 2 are widths; 3 means "look at the
/// special cases in `lookup_width`" (the table's own escape value).
fn class_of(cp: u32) -> u8 {
    let i = CLASS.partition_point(|&(_, hi, _)| hi < cp);
    if i < CLASS.len() && CLASS[i].0 <= cp {
        CLASS[i].2
    } else {
        1
    }
}

/// Width of a scalar plus the look-ahead state it leaves for the scalar
/// before it.
fn lookup_width(c: char) -> (u8, Info) {
    let cp = c as u32;
    let class = class_of(cp);
    if class < 3 {
        return (class, Info::DEFAULT);
    }
    match cp {
        0xA => (1, Info::LINE_FEED),
        0x5DC => (1, Info::HEBREW_LETTER_LAMED),
        0x622..=0x882 => (1, Info::JOINING_GROUP_ALEF),
        0x1780..=0x17AF => (1, Info::KHMER_COENG_ELIGIBLE_LETTER),
        0x17D8 => (3, Info::DEFAULT),
        0x1A10 => (1, Info::BUGINESE_LETTER_YA),
        0x2D31..=0x2D6F => (1, Info::TIFINAGH_CONSONANT),
        0xA4FC..=0xA4FD => (1, Info::LISU_TONE_LETTER_MYA_NA_JEU),
        0xFE0E => (0, Info::VARIATION_SELECTOR_15),
        0xFE0F => (0, Info::VARIATION_SELECTOR_16),
        0x10C03 => (1, Info::OLD_TURKIC_LETTER_ORKHON_I),
        0x1F1E6..=0x1F1FF => (1, Info::REGIONAL_INDICATOR),
        0x1F3FB..=0x1F3FF => (2, Info::EMOJI_MODIFIER),
        _ => (2, Info::EMOJI_PRESENTATION),
    }
}

/// Zero-width scalars that do not transparently join a Joining_Type=Transparent
/// neighbourhood (they break the Arabic and Hebrew ligature look-ahead).
fn is_transparent_zero_width(c: char) -> bool {
    lookup_width(c).0 == 0 && !in_ranges(c as u32, NON_TRANSPARENT_ZERO)
}

/// Default-ignorable marks and ZWJ that do not interrupt non-Arabic ligatures.
fn is_ligature_transparent(c: char) -> bool {
    in_ranges(c as u32, LIGATURE_TRANSPARENT)
}

fn starts_emoji_presentation_seq(c: char) -> bool {
    in_ranges(c as u32, EMOJI_PRESENTATION)
}

fn starts_non_ideographic_text_presentation_seq(c: char) -> bool {
    in_ranges(c as u32, TEXT_PRESENTATION)
}

fn is_emoji_modifier_base(c: char) -> bool {
    in_ranges(c as u32, EMOJI_MODIFIER_BASE)
}

// ---------------------------------------------------------------------------
// Look-ahead state
// ---------------------------------------------------------------------------

/// The look-ahead state carried from one scalar to the one before it.
///
/// It is a 16-bit set of flags plus a base code. The bit layout is private to
/// this module: bit 15 means "an emoji presentation is pending", bit 14 means
/// "a text presentation selector is pending", bit 13 is "the pending sequence
/// is a variation-selector sequence", bit 11 means "the sequence is
/// ligature-transparent", bit 10 is the ZWJ mark, and the low bits hold the
/// base code (a script or emoji ligature family).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Info(u16);

impl Info {
    const DEFAULT: Self = Self(0);
    const LINE_FEED: Self = Self(0b0000_0000_0000_0001);
    const EMOJI_MODIFIER: Self = Self(0b0000_0000_0000_0010);
    const REGIONAL_INDICATOR: Self = Self(0b0000_0000_0000_0011);
    const SEVERAL_REGIONAL_INDICATOR: Self = Self(0b0000_0000_0000_0100);
    const EMOJI_PRESENTATION: Self = Self(0b0000_0000_0000_0101);
    const ZWJ_EMOJI_PRESENTATION: Self = Self(0b0001_0000_0000_0110);
    const VS16_ZWJ_EMOJI_PRESENTATION: Self = Self(0b1001_0000_0000_0110);
    const KEYCAP_ZWJ_EMOJI_PRESENTATION: Self = Self(0b0001_0000_0000_0111);
    const VS16_KEYCAP_ZWJ_EMOJI_PRESENTATION: Self = Self(0b1001_0000_0000_0111);
    const REGIONAL_INDICATOR_ZWJ_PRESENTATION: Self = Self(0b0000_0000_0000_1001);
    const EVEN_REGIONAL_INDICATOR_ZWJ_PRESENTATION: Self = Self(0b0000_0000_0000_1010);
    const ODD_REGIONAL_INDICATOR_ZWJ_PRESENTATION: Self = Self(0b0000_0000_0000_1011);
    const TAG_END_ZWJ_EMOJI_PRESENTATION: Self = Self(0b0000_0000_0001_0000);
    const TAG_D1_END_ZWJ_EMOJI_PRESENTATION: Self = Self(0b0000_0000_0001_0001);
    const TAG_D2_END_ZWJ_EMOJI_PRESENTATION: Self = Self(0b0000_0000_0001_0010);
    const TAG_D3_END_ZWJ_EMOJI_PRESENTATION: Self = Self(0b0000_0000_0001_0011);
    const TAG_A1_END_ZWJ_EMOJI_PRESENTATION: Self = Self(0b0000_0000_0001_1001);
    const TAG_A2_END_ZWJ_EMOJI_PRESENTATION: Self = Self(0b0000_0000_0001_1010);
    const TAG_A3_END_ZWJ_EMOJI_PRESENTATION: Self = Self(0b0000_0000_0001_1011);
    const TAG_A4_END_ZWJ_EMOJI_PRESENTATION: Self = Self(0b0000_0000_0001_1100);
    const TAG_A5_END_ZWJ_EMOJI_PRESENTATION: Self = Self(0b0000_0000_0001_1101);
    const TAG_A6_END_ZWJ_EMOJI_PRESENTATION: Self = Self(0b0000_0000_0001_1110);
    const VARIATION_SELECTOR_15: Self = Self(0b0100_0000_0000_0000);
    const VARIATION_SELECTOR_16: Self = Self(0b1000_0000_0000_0000);
    const JOINING_GROUP_ALEF: Self = Self(0b0011_0000_1111_1111);
    const HEBREW_LETTER_LAMED: Self = Self(0b0011_1000_0000_0000);
    const ZWJ_HEBREW_LETTER_LAMED: Self = Self(0b0011_1100_0000_0000);
    const BUGINESE_LETTER_YA: Self = Self(0b0011_1000_0000_0001);
    const ZWJ_BUGINESE_LETTER_YA: Self = Self(0b0011_1100_0000_0001);
    const BUGINESE_VOWEL_SIGN_I_ZWJ_LETTER_YA: Self = Self(0b0011_1100_0000_0010);
    const TIFINAGH_CONSONANT: Self = Self(0b0011_1000_0000_0011);
    const ZWJ_TIFINAGH_CONSONANT: Self = Self(0b0011_1100_0000_0011);
    const TIFINAGH_JOINER_CONSONANT: Self = Self(0b0011_1100_0000_0100);
    const LISU_TONE_LETTER_MYA_NA_JEU: Self = Self(0b0011_1100_0000_0101);
    const OLD_TURKIC_LETTER_ORKHON_I: Self = Self(0b0011_1000_0000_0110);
    const ZWJ_OLD_TURKIC_LETTER_ORKHON_I: Self = Self(0b0011_1100_0000_0110);
    const KHMER_COENG_ELIGIBLE_LETTER: Self = Self(0b0011_1100_0000_0111);

    fn is_ligature_transparent(self) -> bool {
        self.0 & 0b0000_1000_0000_0000 != 0
    }

    fn with_zwj_bit(self) -> Self {
        Self(self.0 | 0b0000_0100_0000_0000)
    }

    fn is_emoji_presentation(self) -> bool {
        self.0 & 0b1000_0000_0000_0000 != 0
    }

    fn is_zwj_emoji_presentation(self) -> bool {
        self.0 & 0b1011_0000_0000_0000 == 0b1001_0000_0000_0000
    }

    fn with_emoji_presentation(self) -> Self {
        if self.0 & 0b0010_0000_0000_0000 != 0
            || self.0 & 0b1001_0000_0000_0000 == 0b0001_0000_0000_0000
        {
            Self(self.0 | 0b1000_0000_0000_0000)
        } else {
            Self::VARIATION_SELECTOR_16
        }
    }

    fn without_emoji_presentation(self) -> Self {
        if self.0 & 0b0010_0000_0000_0000 != 0 {
            Self(self.0 & 0b0111_1111_1111_1111)
        } else {
            Self::DEFAULT
        }
    }

    fn is_text_presentation(self) -> bool {
        self.0 & 0b0100_0000_0000_0000 != 0
    }

    fn with_text_presentation(self) -> Self {
        if self.0 & 0b0010_0000_0000_0000 != 0 {
            Self(self.0 | 0b0100_0000_0000_0000)
        } else {
            Self(0b0100_0000_0000_0000)
        }
    }

    fn without_text_presentation(self) -> Self {
        Self(self.0 & 0b1011_1111_1111_1111)
    }
}

/// Width contribution of `c` given the state `next` of the character after
/// it, and the state to pass to the character before it. The contribution can
/// be negative: a few ligature rules cancel the width of an earlier letter.
fn width_in_str(c: char, mut next: Info) -> (i8, Info) {
    if next.is_emoji_presentation() {
        if starts_emoji_presentation_seq(c) {
            let width = if next.is_zwj_emoji_presentation() { 0 } else { 2 };
            return (width, Info::EMOJI_PRESENTATION);
        }
        next = next.without_emoji_presentation();
    }

    if c <= '\u{A0}' {
        return match c {
            '\n' => (0, Info::LINE_FEED),
            '\r' if next == Info::LINE_FEED => (0, Info::DEFAULT),
            _ => (1, Info::DEFAULT),
        };
    }

    if next != Info::DEFAULT {
        if c == '\u{FE0F}' {
            return (0, next.with_emoji_presentation());
        }
        if c == '\u{FE0E}' {
            return (0, next.with_text_presentation());
        }
        if next.is_text_presentation() {
            if starts_non_ideographic_text_presentation_seq(c) {
                return (1, Info::DEFAULT);
            }
            next = next.without_text_presentation();
        }
        if next.is_ligature_transparent() {
            if c == '\u{200D}' {
                return (0, next.with_zwj_bit());
            } else if is_ligature_transparent(c) {
                return (0, next);
            }
        }
        if let Some(step) = ligature_step(next, c) {
            return step;
        }
    }

    let (w, info) = lookup_width(c);
    (i8::try_from(w).unwrap_or(0), info)
}

/// The script-ligature and emoji-sequence rules that look at the pending
/// state. `None` means "no rule applies; use the scalar's own width".
fn ligature_step(next: Info, c: char) -> Option<(i8, Info)> {
    let cp = c as u32;
    let is_tag_letter = (0xE0061..=0xE007A).contains(&cp);
    let is_tag_digit = (0xE0030..=0xE0039).contains(&cp);
    Some(match (next, c) {
        // Arabic Lam-Alef ligature.
        (Info::JOINING_GROUP_ALEF, '\u{644}' | '\u{6B5}'..='\u{6B8}' | '\u{76A}' | '\u{8A6}' | '\u{8C7}') => {
            (0, Info::DEFAULT)
        }
        (Info::JOINING_GROUP_ALEF, _) if is_transparent_zero_width(c) => (0, Info::JOINING_GROUP_ALEF),

        // Hebrew Alef-ZWJ-Lamed ligature.
        (Info::ZWJ_HEBREW_LETTER_LAMED, '\u{05D0}') => (0, Info::DEFAULT),

        // Khmer coeng sign.
        (Info::KHMER_COENG_ELIGIBLE_LETTER, '\u{17D2}') => (-1, Info::DEFAULT),

        // Buginese <a, -i> ZWJ ya ligature.
        (Info::ZWJ_BUGINESE_LETTER_YA, '\u{1A17}') => (0, Info::BUGINESE_VOWEL_SIGN_I_ZWJ_LETTER_YA),
        (Info::BUGINESE_VOWEL_SIGN_I_ZWJ_LETTER_YA, '\u{1A15}') => (0, Info::DEFAULT),

        // Tifinagh bi-consonants.
        (Info::TIFINAGH_CONSONANT | Info::ZWJ_TIFINAGH_CONSONANT, '\u{2D7F}') => {
            (1, Info::TIFINAGH_JOINER_CONSONANT)
        }
        (Info::ZWJ_TIFINAGH_CONSONANT, '\u{2D31}'..='\u{2D65}' | '\u{2D6F}') => (0, Info::DEFAULT),
        (Info::TIFINAGH_JOINER_CONSONANT, '\u{2D31}'..='\u{2D65}' | '\u{2D6F}') => (-1, Info::DEFAULT),

        // Lisu tone letter combinations.
        (Info::LISU_TONE_LETTER_MYA_NA_JEU, '\u{A4F8}'..='\u{A4FB}') => (0, Info::DEFAULT),

        // Old Turkic ligature.
        (Info::ZWJ_OLD_TURKIC_LETTER_ORKHON_I, '\u{10C32}') => (0, Info::DEFAULT),

        // Emoji modifier applied to a modifier base.
        (Info::EMOJI_MODIFIER, _) if is_emoji_modifier_base(c) => (0, Info::EMOJI_PRESENTATION),

        // Regional indicator pairs.
        (Info::REGIONAL_INDICATOR | Info::SEVERAL_REGIONAL_INDICATOR, '\u{1F1E6}'..='\u{1F1FF}') => {
            (1, Info::SEVERAL_REGIONAL_INDICATOR)
        }

        // ZWJ emoji sequences.
        (
            Info::EMOJI_PRESENTATION
            | Info::SEVERAL_REGIONAL_INDICATOR
            | Info::EVEN_REGIONAL_INDICATOR_ZWJ_PRESENTATION
            | Info::ODD_REGIONAL_INDICATOR_ZWJ_PRESENTATION
            | Info::EMOJI_MODIFIER,
            '\u{200D}',
        ) => (0, Info::ZWJ_EMOJI_PRESENTATION),
        (Info::ZWJ_EMOJI_PRESENTATION, '\u{20E3}') => (0, Info::KEYCAP_ZWJ_EMOJI_PRESENTATION),
        (Info::VS16_ZWJ_EMOJI_PRESENTATION, _) if starts_emoji_presentation_seq(c) => {
            (0, Info::EMOJI_PRESENTATION)
        }
        (Info::VS16_KEYCAP_ZWJ_EMOJI_PRESENTATION, '0'..='9' | '#' | '*') => (0, Info::EMOJI_PRESENTATION),
        (Info::ZWJ_EMOJI_PRESENTATION, '\u{1F1E6}'..='\u{1F1FF}') => {
            (1, Info::REGIONAL_INDICATOR_ZWJ_PRESENTATION)
        }
        (Info::REGIONAL_INDICATOR_ZWJ_PRESENTATION | Info::ODD_REGIONAL_INDICATOR_ZWJ_PRESENTATION, '\u{1F1E6}'..='\u{1F1FF}') => {
            (-1, Info::EVEN_REGIONAL_INDICATOR_ZWJ_PRESENTATION)
        }
        (Info::EVEN_REGIONAL_INDICATOR_ZWJ_PRESENTATION, '\u{1F1E6}'..='\u{1F1FF}') => {
            (3, Info::ODD_REGIONAL_INDICATOR_ZWJ_PRESENTATION)
        }
        (Info::ZWJ_EMOJI_PRESENTATION, '\u{1F3FB}'..='\u{1F3FF}') => (0, Info::EMOJI_MODIFIER),
        (Info::ZWJ_EMOJI_PRESENTATION, '\u{E007F}') => (0, Info::TAG_END_ZWJ_EMOJI_PRESENTATION),
        (Info::TAG_END_ZWJ_EMOJI_PRESENTATION, _) if is_tag_letter => (0, Info::TAG_A1_END_ZWJ_EMOJI_PRESENTATION),
        (Info::TAG_A1_END_ZWJ_EMOJI_PRESENTATION, _) if is_tag_letter => (0, Info::TAG_A2_END_ZWJ_EMOJI_PRESENTATION),
        (Info::TAG_A2_END_ZWJ_EMOJI_PRESENTATION, _) if is_tag_letter => (0, Info::TAG_A3_END_ZWJ_EMOJI_PRESENTATION),
        (Info::TAG_A3_END_ZWJ_EMOJI_PRESENTATION, _) if is_tag_letter => (0, Info::TAG_A4_END_ZWJ_EMOJI_PRESENTATION),
        (Info::TAG_A4_END_ZWJ_EMOJI_PRESENTATION, _) if is_tag_letter => (0, Info::TAG_A5_END_ZWJ_EMOJI_PRESENTATION),
        (Info::TAG_A5_END_ZWJ_EMOJI_PRESENTATION, _) if is_tag_letter => (0, Info::TAG_A6_END_ZWJ_EMOJI_PRESENTATION),
        (
            Info::TAG_END_ZWJ_EMOJI_PRESENTATION
            | Info::TAG_A1_END_ZWJ_EMOJI_PRESENTATION
            | Info::TAG_A2_END_ZWJ_EMOJI_PRESENTATION
            | Info::TAG_A3_END_ZWJ_EMOJI_PRESENTATION
            | Info::TAG_A4_END_ZWJ_EMOJI_PRESENTATION,
            _,
        ) if is_tag_digit => (0, Info::TAG_D1_END_ZWJ_EMOJI_PRESENTATION),
        (Info::TAG_D1_END_ZWJ_EMOJI_PRESENTATION, _) if is_tag_digit => (0, Info::TAG_D2_END_ZWJ_EMOJI_PRESENTATION),
        (Info::TAG_D2_END_ZWJ_EMOJI_PRESENTATION, _) if is_tag_digit => (0, Info::TAG_D3_END_ZWJ_EMOJI_PRESENTATION),
        (
            Info::TAG_A3_END_ZWJ_EMOJI_PRESENTATION
            | Info::TAG_A4_END_ZWJ_EMOJI_PRESENTATION
            | Info::TAG_A5_END_ZWJ_EMOJI_PRESENTATION
            | Info::TAG_A6_END_ZWJ_EMOJI_PRESENTATION
            | Info::TAG_D3_END_ZWJ_EMOJI_PRESENTATION,
            '\u{1F3F4}',
        ) => (0, Info::EMOJI_PRESENTATION),
        (Info::ZWJ_EMOJI_PRESENTATION, _) if lookup_width(c).1 == Info::EMOJI_PRESENTATION => {
            (0, Info::EMOJI_PRESENTATION)
        }

        _ => return None,
    })
}
