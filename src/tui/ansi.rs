//! Escape sequences the TUI writes.
//!
//! Each function emits the same bytes the crossterm commands it replaces did
//! (crossterm 0.27 via ratatui 0.26's backend, and crossterm 0.28 for the
//! mode switches in `term.rs`). The differential tests in the report compare
//! the rendered screens against the old binary, so these are kept literal.

use std::io::{self, Write};
use std::sync::OnceLock;

use super::style::Color;

pub const HIDE_CURSOR: &[u8] = b"\x1b[?25l";
pub const SHOW_CURSOR: &[u8] = b"\x1b[?25h";
pub const CLEAR_ALL: &[u8] = b"\x1b[2J";
pub const ENTER_ALTERNATE_SCREEN: &[u8] = b"\x1b[?1049h";
pub const LEAVE_ALTERNATE_SCREEN: &[u8] = b"\x1b[?1049l";
pub const ENABLE_BRACKETED_PASTE: &[u8] = b"\x1b[?2004h";
pub const DISABLE_BRACKETED_PASTE: &[u8] = b"\x1b[?2004l";
/// Mouse reporting: button events, drag while held, SGR encoding.
pub const ENABLE_MOUSE: &[u8] = b"\x1b[?1000h\x1b[?1002h\x1b[?1006h";
pub const DISABLE_MOUSE: &[u8] = b"\x1b[?1006l\x1b[?1002l\x1b[?1000l";
/// OSC 8: open a hyperlink for the following cells; an empty URI closes it.
pub fn hyperlink_open(uri: &str) -> String {
    format!("\x1b]8;;{uri}\x1b\\")
}

pub const HYPERLINK_CLOSE: &[u8] = b"\x1b]8;;\x1b\\";

pub const POP_KEYBOARD_FLAGS: &[u8] = b"\x1b[<1u";
/// Kitty keyboard-protocol query (`CSI ? u`) followed by a primary device
/// attributes request (`CSI c`). Terminals that support the protocol answer
/// with their flags, and every terminal answers DA1.
pub const QUERY_KEYBOARD_FLAGS_AND_DA1: &[u8] = b"\x1b[?u\x1b[c";

/// `CSI > flags u`: push keyboard-enhancement flags.
pub fn push_keyboard_flags(bits: u8) -> Vec<u8> {
    format!("\x1b[>{bits}u").into_bytes()
}

/// `CSI row;col H` for the zero-based cell (x, y).
pub fn move_to(x: u16, y: u16) -> String {
    format!("\x1b[{};{}H", y + 1, x + 1)
}

/// Which color slot an SGR color sets.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ColorSlot {
    Foreground,
    Background,
    Underline,
}

/// Whether `NO_COLOR` (non-empty) turns color output off. Like crossterm, a
/// color command then writes an empty SGR parameter list, which the terminal
/// reads as "reset all attributes"; the old binary behaved this way too.
fn color_output_disabled() -> bool {
    static DISABLED: OnceLock<bool> = OnceLock::new();
    *DISABLED.get_or_init(|| !std::env::var("NO_COLOR").unwrap_or_default().is_empty())
}

/// The SGR sequence that sets `color` in `slot`.
pub fn set_color(slot: ColorSlot, color: Color) -> String {
    if color_output_disabled() {
        return "\x1b[m".to_string();
    }
    let base = match slot {
        ColorSlot::Foreground => "38",
        ColorSlot::Background => "48",
        ColorSlot::Underline => "58",
    };
    let reset = match slot {
        ColorSlot::Foreground => "39",
        ColorSlot::Background => "49",
        ColorSlot::Underline => "59",
    };
    match color {
        Color::Reset => format!("\x1b[{reset}m"),
        Color::Rgb(r, g, b) => format!("\x1b[{base};2;{r};{g};{b}m"),
        Color::Indexed(n) => format!("\x1b[{base};5;{n}m"),
        named => format!("\x1b[{base};5;{}m", named_index(named)),
    }
}

/// 256-color index for the 16 named colors, in the order crossterm's
/// `Color` -> ANSI mapping used (ratatui `Red` is ANSI 1, `LightRed` is 9, ...).
fn named_index(color: Color) -> u8 {
    match color {
        Color::Black => 0,
        Color::Red => 1,
        Color::Green => 2,
        Color::Yellow => 3,
        Color::Blue => 4,
        Color::Magenta => 5,
        Color::Cyan => 6,
        Color::Gray => 7,
        Color::DarkGray => 8,
        Color::LightRed => 9,
        Color::LightGreen => 10,
        Color::LightYellow => 11,
        Color::LightBlue => 12,
        Color::LightMagenta => 13,
        Color::LightCyan => 14,
        Color::White => 15,
        // Reset and Indexed/Rgb are handled by the caller.
        _ => 0,
    }
}

/// An SGR attribute sequence with the given numeric parameter.
pub fn sgr(param: &str) -> String {
    format!("\x1b[{param}m")
}

/// Writes `bytes` and flushes, like crossterm's `execute!`.
pub fn execute<W: Write>(w: &mut W, bytes: &[u8]) -> io::Result<()> {
    w.write_all(bytes)?;
    w.flush()
}
