//! Byte stream to input events, following crossterm 0.28's unix parser.
//!
//! The rules are crossterm's, reproduced on purpose so that every key the
//! old binary understood produces the same event, and every sequence it
//! dropped is dropped the same way:
//! - bytes are accumulated one at a time and re-parsed, so a sequence can
//!   span reads; a parse error discards the whole pending buffer;
//! - a lone ESC is `Esc` as soon as the read that carried it has no more
//!   bytes (there is no escape-sequence timeout);
//! - `CSI ? u` / `CSI ? … c` replies and cursor-position reports are internal
//!   events, never keys;
//! - in raw mode (the only mode the TUI uses) LF is Ctrl+J, CR is Enter.
//!
//! The parser is public so the tests can drive it byte by byte.

use std::collections::VecDeque;

use super::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, KeyboardEnhancementFlags,
    MediaKeyCode, ModifierKeyCode, MouseButton, MouseEvent, MouseEventKind,
};

/// What the parser yields: a user event or a reply to one of our queries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InternalEvent {
    Event(Event),
    /// Cursor-position report (`CSI row ; col R`), zero-based (x, y).
    CursorPosition(u16, u16),
    KeyboardEnhancementFlags(KeyboardEnhancementFlags),
    PrimaryDeviceAttributes,
}

/// Accumulates bytes and yields the events they complete.
#[derive(Debug)]
pub struct Parser {
    buffer: Vec<u8>,
    events: VecDeque<InternalEvent>,
    raw_mode: bool,
}

impl Parser {
    /// `raw_mode` decides whether LF is Ctrl+J (raw) or Enter (cooked).
    pub fn new(raw_mode: bool) -> Parser {
        Parser {
            buffer: Vec::with_capacity(256),
            events: VecDeque::with_capacity(128),
            raw_mode,
        }
    }

    /// Feeds `bytes`, as one read. `more` says whether the reader may still
    /// have bytes after them (a full read buffer does); it decides whether a
    /// lone ESC is an Esc key or the start of a sequence.
    pub fn advance(&mut self, bytes: &[u8], more: bool) {
        for (idx, byte) in bytes.iter().enumerate() {
            let more = idx + 1 < bytes.len() || more;
            self.buffer.push(*byte);
            match parse_event(&self.buffer, more, self.raw_mode) {
                Ok(Some(event)) => {
                    self.events.push_back(event);
                    self.buffer.clear();
                }
                Ok(None) => {}
                Err(()) => self.buffer.clear(),
            }
        }
    }

    /// Sets whether LF is read as Ctrl+J (raw mode) or Enter (cooked).
    pub fn set_raw_mode(&mut self, raw_mode: bool) {
        self.raw_mode = raw_mode;
    }

    /// The next completed event, if any.
    pub fn next_event(&mut self) -> Option<InternalEvent> {
        self.events.pop_front()
    }
}

/// Parse errors carry no detail: the caller drops the buffer.
type ParseResult = Result<Option<InternalEvent>, ()>;

fn key(code: KeyCode) -> InternalEvent {
    InternalEvent::Event(Event::Key(KeyEvent::from(code)))
}

fn key_event(event: KeyEvent) -> InternalEvent {
    InternalEvent::Event(Event::Key(event))
}

fn parse_event(buffer: &[u8], input_available: bool, raw_mode: bool) -> ParseResult {
    if buffer.is_empty() {
        return Ok(None);
    }
    match buffer[0] {
        0x1B => {
            if buffer.len() == 1 {
                if input_available {
                    // Could be the start of a sequence: wait for the next byte.
                    Ok(None)
                } else {
                    Ok(Some(key(KeyCode::Esc)))
                }
            } else {
                match buffer[1] {
                    b'O' => {
                        if buffer.len() == 2 {
                            Ok(None)
                        } else {
                            match buffer[2] {
                                b'D' => Ok(Some(key(KeyCode::Left))),
                                b'C' => Ok(Some(key(KeyCode::Right))),
                                b'A' => Ok(Some(key(KeyCode::Up))),
                                b'B' => Ok(Some(key(KeyCode::Down))),
                                b'H' => Ok(Some(key(KeyCode::Home))),
                                b'F' => Ok(Some(key(KeyCode::End))),
                                v @ b'P'..=b'S' => Ok(Some(key(KeyCode::F(1 + v - b'P')))),
                                _ => Err(()),
                            }
                        }
                    }
                    b'[' => parse_csi(buffer, raw_mode),
                    0x1B => Ok(Some(key(KeyCode::Esc))),
                    // Alt-prefixed: parse the rest, then add ALT to a key result.
                    _ => parse_event(&buffer[1..], input_available, raw_mode).map(|event| {
                        event.map(|event| match event {
                            InternalEvent::Event(Event::Key(mut k)) => {
                                k.modifiers |= KeyModifiers::ALT;
                                InternalEvent::Event(Event::Key(k))
                            }
                            other => other,
                        })
                    }),
                }
            }
        }
        b'\r' => Ok(Some(key(KeyCode::Enter))),
        // With raw mode off the terminal turns CR into LF, which is then Enter.
        b'\n' if !raw_mode => Ok(Some(key(KeyCode::Enter))),
        b'\t' => Ok(Some(key(KeyCode::Tab))),
        0x7F => Ok(Some(key(KeyCode::Backspace))),
        c @ 0x01..=0x1A => Ok(Some(key_event(KeyEvent::new(
            KeyCode::Char((c - 0x1 + b'a') as char),
            KeyModifiers::CONTROL,
        )))),
        c @ 0x1C..=0x1F => Ok(Some(key_event(KeyEvent::new(
            KeyCode::Char((c - 0x1C + b'4') as char),
            KeyModifiers::CONTROL,
        )))),
        0x00 => Ok(Some(key_event(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL)))),
        _ => parse_utf8_char(buffer).map(|maybe| maybe.map(|c| key_event(char_code_to_event(c)))),
    }
}

/// A character key: SHIFT is set for an uppercase character.
fn char_code_to_event(c: char) -> KeyEvent {
    let modifiers = if c.is_uppercase() {
        KeyModifiers::SHIFT
    } else {
        KeyModifiers::empty()
    };
    KeyEvent::new(KeyCode::Char(c), modifiers)
}

fn parse_csi(buffer: &[u8], raw_mode: bool) -> ParseResult {
    debug_assert!(buffer.starts_with(&[0x1B, b'[']));
    if buffer.len() == 2 {
        return Ok(None);
    }
    let event = match buffer[2] {
        b'[' => {
            if buffer.len() == 3 {
                None
            } else {
                match buffer[3] {
                    v @ b'A'..=b'E' => Some(Event::Key(KeyEvent::from(KeyCode::F(1 + v - b'A')))),
                    _ => return Err(()),
                }
            }
        }
        b'D' => Some(Event::Key(KeyEvent::from(KeyCode::Left))),
        b'C' => Some(Event::Key(KeyEvent::from(KeyCode::Right))),
        b'A' => Some(Event::Key(KeyEvent::from(KeyCode::Up))),
        b'B' => Some(Event::Key(KeyEvent::from(KeyCode::Down))),
        b'H' => Some(Event::Key(KeyEvent::from(KeyCode::Home))),
        b'F' => Some(Event::Key(KeyEvent::from(KeyCode::End))),
        b'Z' => Some(Event::Key(KeyEvent::new_with_kind(
            KeyCode::BackTab,
            KeyModifiers::SHIFT,
            KeyEventKind::Press,
        ))),
        b'M' => return parse_csi_normal_mouse(buffer),
        b'<' => return parse_csi_sgr_mouse(buffer),
        b'I' => Some(Event::FocusGained),
        b'O' => Some(Event::FocusLost),
        b';' => return parse_csi_modifier_key_code(buffer),
        // P, Q and S are the kitty protocol's F1, F2, F4 without a modifier.
        b'P' => Some(Event::Key(KeyEvent::from(KeyCode::F(1)))),
        b'Q' => Some(Event::Key(KeyEvent::from(KeyCode::F(2)))),
        b'S' => Some(Event::Key(KeyEvent::from(KeyCode::F(4)))),
        b'?' => match buffer[buffer.len() - 1] {
            b'u' => return parse_csi_keyboard_enhancement_flags(buffer),
            b'c' => return parse_csi_primary_device_attributes(buffer),
            _ => None,
        },
        b'0'..=b'9' => {
            // Numbered sequence: keep reading until a final byte (64..=126).
            if buffer.len() == 3 {
                None
            } else {
                let last_byte = buffer[buffer.len() - 1];
                if !(64..=126).contains(&last_byte) {
                    None
                } else {
                    if buffer.starts_with(b"\x1B[200~") {
                        return parse_csi_bracketed_paste(buffer);
                    }
                    return match last_byte {
                        b'M' => parse_csi_rxvt_mouse(buffer),
                        b'~' => parse_csi_special_key_code(buffer),
                        b'u' => parse_csi_u_encoded_key_code(buffer, raw_mode),
                        b'R' => parse_csi_cursor_position(buffer),
                        _ => parse_csi_modifier_key_code(buffer),
                    };
                }
            }
        }
        _ => return Err(()),
    };
    Ok(event.map(InternalEvent::Event))
}

/// The parameter after `split.next()`: "mask" or "mask:kind" (kind defaults to 1).
fn modifier_and_kind_parsed<'a, I>(iter: &mut I) -> Result<(u8, u8), ()>
where
    I: Iterator<Item = &'a str>,
{
    let mut sub_split = iter.next().ok_or(())?.split(':');
    let modifier_mask = next_parsed::<u8, _>(&mut sub_split)?;
    match next_parsed::<u8, _>(&mut sub_split) {
        Ok(kind_code) => Ok((modifier_mask, kind_code)),
        Err(()) => Ok((modifier_mask, 1)),
    }
}

fn next_parsed<'a, T, I>(iter: &mut I) -> Result<T, ()>
where
    T: std::str::FromStr,
    I: Iterator<Item = &'a str>,
{
    iter.next().ok_or(())?.parse::<T>().map_err(|_| ())
}

fn payload(buffer: &[u8]) -> Result<&str, ()> {
    std::str::from_utf8(&buffer[2..buffer.len() - 1]).map_err(|_| ())
}

fn parse_csi_cursor_position(buffer: &[u8]) -> ParseResult {
    // ESC [ row ; col R, both 1-based.
    let s = std::str::from_utf8(&buffer[2..buffer.len() - 1]).map_err(|_| ())?;
    let mut split = s.split(';');
    let y = next_parsed::<u16, _>(&mut split)?.wrapping_sub(1);
    let x = next_parsed::<u16, _>(&mut split)?.wrapping_sub(1);
    Ok(Some(InternalEvent::CursorPosition(x, y)))
}

fn parse_csi_keyboard_enhancement_flags(buffer: &[u8]) -> ParseResult {
    // ESC [ ? flags u. Only the byte at index 3 is read, as crossterm does.
    if buffer.len() < 5 {
        return Ok(None);
    }
    let bits = buffer[3];
    let mut flags = KeyboardEnhancementFlags::empty();
    if bits & 1 != 0 {
        flags = flags | KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES;
    }
    if bits & 2 != 0 {
        flags = flags | KeyboardEnhancementFlags::REPORT_EVENT_TYPES;
    }
    if bits & 4 != 0 {
        flags = flags | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS;
    }
    if bits & 8 != 0 {
        flags = flags | KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES;
    }
    Ok(Some(InternalEvent::KeyboardEnhancementFlags(flags)))
}

fn parse_csi_primary_device_attributes(buffer: &[u8]) -> ParseResult {
    // ESC [ ? … c. Its parameters are not used.
    debug_assert!(buffer.starts_with(&[0x1B, b'[', b'?']));
    Ok(Some(InternalEvent::PrimaryDeviceAttributes))
}

/// The modifier mask is 1 + the bits (SHIFT=1, ALT=2, CONTROL=4, SUPER=8, HYPER=16, META=32).
fn parse_modifiers(mask: u8) -> KeyModifiers {
    let modifier_mask = mask.saturating_sub(1);
    let mut modifiers = KeyModifiers::empty();
    if modifier_mask & 1 != 0 {
        modifiers |= KeyModifiers::SHIFT;
    }
    if modifier_mask & 2 != 0 {
        modifiers |= KeyModifiers::ALT;
    }
    if modifier_mask & 4 != 0 {
        modifiers |= KeyModifiers::CONTROL;
    }
    if modifier_mask & 8 != 0 {
        modifiers |= KeyModifiers::SUPER;
    }
    if modifier_mask & 16 != 0 {
        modifiers |= KeyModifiers::HYPER;
    }
    if modifier_mask & 32 != 0 {
        modifiers |= KeyModifiers::META;
    }
    modifiers
}

/// Caps-lock (64) and num-lock (128) in the same modifier mask.
fn parse_modifiers_to_state(mask: u8) -> KeyEventState {
    let modifier_mask = mask.saturating_sub(1);
    let mut state = KeyEventState::empty();
    if modifier_mask & 64 != 0 {
        state = state | KeyEventState::CAPS_LOCK;
    }
    if modifier_mask & 128 != 0 {
        state = state | KeyEventState::NUM_LOCK;
    }
    state
}

fn parse_key_event_kind(kind: u8) -> KeyEventKind {
    match kind {
        1 => KeyEventKind::Press,
        2 => KeyEventKind::Repeat,
        3 => KeyEventKind::Release,
        _ => KeyEventKind::Press,
    }
}

fn parse_csi_modifier_key_code(buffer: &[u8]) -> ParseResult {
    // ESC [ 1 ; mods[:kind] <A|B|C|D|F|H|P|Q|R|S>
    let s = std::str::from_utf8(&buffer[2..buffer.len() - 1]).map_err(|_| ())?;
    let mut split = s.split(';');
    split.next();
    let (modifiers, kind) = if let Ok((modifier_mask, kind_code)) = modifier_and_kind_parsed(&mut split) {
        (parse_modifiers(modifier_mask), parse_key_event_kind(kind_code))
    } else if buffer.len() > 3 {
        // No ';' parameter: the second-to-last byte is read as a single-digit mask.
        let digit = (buffer[buffer.len() - 2] as char).to_digit(10).ok_or(())?;
        (parse_modifiers(digit as u8), KeyEventKind::Press)
    } else {
        (KeyModifiers::NONE, KeyEventKind::Press)
    };
    let keycode = match buffer[buffer.len() - 1] {
        b'A' => KeyCode::Up,
        b'B' => KeyCode::Down,
        b'C' => KeyCode::Right,
        b'D' => KeyCode::Left,
        b'F' => KeyCode::End,
        b'H' => KeyCode::Home,
        b'P' => KeyCode::F(1),
        b'Q' => KeyCode::F(2),
        b'R' => KeyCode::F(3),
        b'S' => KeyCode::F(4),
        _ => return Err(()),
    };
    Ok(Some(key_event(KeyEvent::new_with_kind(keycode, modifiers, kind))))
}

/// Kitty functional-key codepoints (the private-use range), with the
/// keypad flag where crossterm sets it.
fn translate_functional_key_code(codepoint: u32) -> Option<(KeyCode, KeyEventState)> {
    let keypad = match codepoint {
        57399..=57408 => Some(KeyCode::Char((b'0' + (codepoint - 57399) as u8) as char)),
        57409 => Some(KeyCode::Char('.')),
        57410 => Some(KeyCode::Char('/')),
        57411 => Some(KeyCode::Char('*')),
        57412 => Some(KeyCode::Char('-')),
        57413 => Some(KeyCode::Char('+')),
        57414 => Some(KeyCode::Enter),
        57415 => Some(KeyCode::Char('=')),
        57416 => Some(KeyCode::Char(',')),
        57417 => Some(KeyCode::Left),
        57418 => Some(KeyCode::Right),
        57419 => Some(KeyCode::Up),
        57420 => Some(KeyCode::Down),
        57421 => Some(KeyCode::PageUp),
        57422 => Some(KeyCode::PageDown),
        57423 => Some(KeyCode::Home),
        57424 => Some(KeyCode::End),
        57425 => Some(KeyCode::Insert),
        57426 => Some(KeyCode::Delete),
        57427 => Some(KeyCode::KeypadBegin),
        _ => None,
    };
    if let Some(code) = keypad {
        return Some((code, KeyEventState::KEYPAD));
    }
    let code = match codepoint {
        57358 => KeyCode::CapsLock,
        57359 => KeyCode::ScrollLock,
        57360 => KeyCode::NumLock,
        57361 => KeyCode::PrintScreen,
        57362 => KeyCode::Pause,
        57363 => KeyCode::Menu,
        57376..=57398 => KeyCode::F((13 + (codepoint - 57376)) as u8),
        57428 => KeyCode::Media(MediaKeyCode::Play),
        57429 => KeyCode::Media(MediaKeyCode::Pause),
        57430 => KeyCode::Media(MediaKeyCode::PlayPause),
        57431 => KeyCode::Media(MediaKeyCode::Reverse),
        57432 => KeyCode::Media(MediaKeyCode::Stop),
        57433 => KeyCode::Media(MediaKeyCode::FastForward),
        57434 => KeyCode::Media(MediaKeyCode::Rewind),
        57435 => KeyCode::Media(MediaKeyCode::TrackNext),
        57436 => KeyCode::Media(MediaKeyCode::TrackPrevious),
        57437 => KeyCode::Media(MediaKeyCode::Record),
        57438 => KeyCode::Media(MediaKeyCode::LowerVolume),
        57439 => KeyCode::Media(MediaKeyCode::RaiseVolume),
        57440 => KeyCode::Media(MediaKeyCode::MuteVolume),
        57441 => KeyCode::Modifier(ModifierKeyCode::LeftShift),
        57442 => KeyCode::Modifier(ModifierKeyCode::LeftControl),
        57443 => KeyCode::Modifier(ModifierKeyCode::LeftAlt),
        57444 => KeyCode::Modifier(ModifierKeyCode::LeftSuper),
        57445 => KeyCode::Modifier(ModifierKeyCode::LeftHyper),
        57446 => KeyCode::Modifier(ModifierKeyCode::LeftMeta),
        57447 => KeyCode::Modifier(ModifierKeyCode::RightShift),
        57448 => KeyCode::Modifier(ModifierKeyCode::RightControl),
        57449 => KeyCode::Modifier(ModifierKeyCode::RightAlt),
        57450 => KeyCode::Modifier(ModifierKeyCode::RightSuper),
        57451 => KeyCode::Modifier(ModifierKeyCode::RightHyper),
        57452 => KeyCode::Modifier(ModifierKeyCode::RightMeta),
        57453 => KeyCode::Modifier(ModifierKeyCode::IsoLevel3Shift),
        57454 => KeyCode::Modifier(ModifierKeyCode::IsoLevel5Shift),
        _ => return None,
    };
    Some((code, KeyEventState::empty()))
}

/// `CSI codepoint[:alternate] ; mods[:kind] ; text u` (kitty protocol and
/// the fixterms `CSI u` form).
fn parse_csi_u_encoded_key_code(buffer: &[u8], raw_mode: bool) -> ParseResult {
    let s = std::str::from_utf8(&buffer[2..buffer.len() - 1]).map_err(|_| ())?;
    let mut split = s.split(';');
    let mut codepoints = split.next().ok_or(())?.split(':');
    let codepoint = codepoints
        .next()
        .ok_or(())?
        .parse::<u32>()
        .map_err(|_| ())?;
    let (mut modifiers, kind, state_from_modifiers) = if let Ok((modifier_mask, kind_code)) =
        modifier_and_kind_parsed(&mut split)
    {
        (
            parse_modifiers(modifier_mask),
            parse_key_event_kind(kind_code),
            parse_modifiers_to_state(modifier_mask),
        )
    } else {
        (KeyModifiers::NONE, KeyEventKind::Press, KeyEventState::NONE)
    };
    let (mut keycode, state_from_keycode) = if let Some(translated) = translate_functional_key_code(codepoint) {
        translated
    } else if let Some(c) = char::from_u32(codepoint) {
        let code = match c {
            '\x1B' => KeyCode::Esc,
            '\r' => KeyCode::Enter,
            '\n' if !raw_mode => KeyCode::Enter,
            '\t' => {
                if modifiers.contains(KeyModifiers::SHIFT) {
                    KeyCode::BackTab
                } else {
                    KeyCode::Tab
                }
            }
            '\x7F' => KeyCode::Backspace,
            _ => KeyCode::Char(c),
        };
        (code, KeyEventState::empty())
    } else {
        return Err(());
    };
    if let KeyCode::Modifier(modifier) = keycode {
        match modifier {
            ModifierKeyCode::LeftAlt | ModifierKeyCode::RightAlt => modifiers.set(KeyModifiers::ALT, true),
            ModifierKeyCode::LeftControl | ModifierKeyCode::RightControl => {
                modifiers.set(KeyModifiers::CONTROL, true)
            }
            ModifierKeyCode::LeftShift | ModifierKeyCode::RightShift => modifiers.set(KeyModifiers::SHIFT, true),
            ModifierKeyCode::LeftSuper | ModifierKeyCode::RightSuper => modifiers.set(KeyModifiers::SUPER, true),
            ModifierKeyCode::LeftHyper | ModifierKeyCode::RightHyper => modifiers.set(KeyModifiers::HYPER, true),
            ModifierKeyCode::LeftMeta | ModifierKeyCode::RightMeta => modifiers.set(KeyModifiers::META, true),
            _ => {}
        }
    }
    // With "report alternate keys" the shifted character follows the base codepoint.
    if modifiers.contains(KeyModifiers::SHIFT) {
        if let Some(shifted) = codepoints
            .next()
            .and_then(|cp| cp.parse::<u32>().ok())
            .and_then(char::from_u32)
        {
            keycode = KeyCode::Char(shifted);
            modifiers.set(KeyModifiers::SHIFT, false);
        }
    }
    Ok(Some(key_event(KeyEvent::new_with_kind_and_state(
        keycode,
        modifiers,
        kind,
        state_from_keycode | state_from_modifiers,
    ))))
}

/// `CSI n ; mods[:kind] ~` and the older `CSI n ~` function-key forms.
fn parse_csi_special_key_code(buffer: &[u8]) -> ParseResult {
    let s = payload(buffer)?;
    let mut split = s.split(';');
    let first = next_parsed::<u8, _>(&mut split)?;
    let (modifiers, kind, state) = if let Ok((modifier_mask, kind_code)) = modifier_and_kind_parsed(&mut split) {
        (
            parse_modifiers(modifier_mask),
            parse_key_event_kind(kind_code),
            parse_modifiers_to_state(modifier_mask),
        )
    } else {
        (KeyModifiers::NONE, KeyEventKind::Press, KeyEventState::NONE)
    };
    let keycode = match first {
        1 | 7 => KeyCode::Home,
        2 => KeyCode::Insert,
        3 => KeyCode::Delete,
        4 | 8 => KeyCode::End,
        5 => KeyCode::PageUp,
        6 => KeyCode::PageDown,
        v @ 11..=15 => KeyCode::F(v - 10),
        v @ 17..=21 => KeyCode::F(v - 11),
        v @ 23..=26 => KeyCode::F(v - 12),
        v @ 28..=29 => KeyCode::F(v - 15),
        v @ 31..=34 => KeyCode::F(v - 17),
        _ => return Err(()),
    };
    Ok(Some(key_event(KeyEvent::new_with_kind_and_state(keycode, modifiers, kind, state))))
}

/// The button, shift/alt/ctrl and drag bits of a mouse report's Cb byte.
fn parse_cb(cb: u8) -> Result<(MouseEventKind, KeyModifiers), ()> {
    let button_number = (cb & 0b0000_0011) | ((cb & 0b1100_0000) >> 4);
    let dragging = cb & 0b0010_0000 == 0b0010_0000;
    let kind = match (button_number, dragging) {
        (0, false) => MouseEventKind::Down(MouseButton::Left),
        (1, false) => MouseEventKind::Down(MouseButton::Middle),
        (2, false) => MouseEventKind::Down(MouseButton::Right),
        (0, true) => MouseEventKind::Drag(MouseButton::Left),
        (1, true) => MouseEventKind::Drag(MouseButton::Middle),
        (2, true) => MouseEventKind::Drag(MouseButton::Right),
        (3, false) => MouseEventKind::Up(MouseButton::Left),
        (3, true) | (4, true) | (5, true) => MouseEventKind::Moved,
        (4, false) => MouseEventKind::ScrollUp,
        (5, false) => MouseEventKind::ScrollDown,
        (6, false) => MouseEventKind::ScrollLeft,
        (7, false) => MouseEventKind::ScrollRight,
        _ => return Err(()),
    };
    let mut modifiers = KeyModifiers::empty();
    if cb & 0b0000_0100 == 0b0000_0100 {
        modifiers |= KeyModifiers::SHIFT;
    }
    if cb & 0b0000_1000 == 0b0000_1000 {
        modifiers |= KeyModifiers::ALT;
    }
    if cb & 0b0001_0000 == 0b0001_0000 {
        modifiers |= KeyModifiers::CONTROL;
    }
    Ok((kind, modifiers))
}

fn mouse_event(kind: MouseEventKind, modifiers: KeyModifiers, column: u16, row: u16) -> InternalEvent {
    InternalEvent::Event(Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers,
    }))
}

/// `CSI Cb ; Cx ; Cy M` (rxvt encoding).
fn parse_csi_rxvt_mouse(buffer: &[u8]) -> ParseResult {
    let s = payload(buffer)?;
    let mut split = s.split(';');
    let cb = next_parsed::<u8, _>(&mut split)?
        .checked_sub(32)
        .ok_or(())?;
    let (kind, modifiers) = parse_cb(cb)?;
    let cx = next_parsed::<u16, _>(&mut split)?.wrapping_sub(1);
    let cy = next_parsed::<u16, _>(&mut split)?.wrapping_sub(1);
    Ok(Some(mouse_event(kind, modifiers, cx, cy)))
}

/// `CSI M Cb Cx Cy` (the 6-byte X10 encoding).
fn parse_csi_normal_mouse(buffer: &[u8]) -> ParseResult {
    if buffer.len() < 6 {
        return Ok(None);
    }
    let cb = buffer[3].checked_sub(32).ok_or(())?;
    let (kind, modifiers) = parse_cb(cb)?;
    let cx = u16::from(buffer[4].saturating_sub(32)).wrapping_sub(1);
    let cy = u16::from(buffer[5].saturating_sub(32)).wrapping_sub(1);
    Ok(Some(mouse_event(kind, modifiers, cx, cy)))
}

/// `CSI < Cb ; Cx ; Cy M|m` (SGR encoding; `m` is a release).
fn parse_csi_sgr_mouse(buffer: &[u8]) -> ParseResult {
    if !buffer.ends_with(b"m") && !buffer.ends_with(b"M") {
        return Ok(None);
    }
    let s = std::str::from_utf8(&buffer[3..buffer.len() - 1]).map_err(|_| ())?;
    let mut split = s.split(';');
    let cb = next_parsed::<u8, _>(&mut split)?;
    let (kind, modifiers) = parse_cb(cb)?;
    let cx = next_parsed::<u16, _>(&mut split)?.wrapping_sub(1);
    let cy = next_parsed::<u16, _>(&mut split)?.wrapping_sub(1);
    let kind = if buffer.last() == Some(&b'm') {
        match kind {
            MouseEventKind::Down(button) => MouseEventKind::Up(button),
            other => other,
        }
    } else {
        kind
    };
    Ok(Some(mouse_event(kind, modifiers, cx, cy)))
}

/// `ESC [ 200 ~ … ESC [ 201 ~`: the pasted text, between the markers.
fn parse_csi_bracketed_paste(buffer: &[u8]) -> ParseResult {
    if !buffer.ends_with(b"\x1b[201~") {
        Ok(None)
    } else {
        let paste = String::from_utf8_lossy(&buffer[6..buffer.len() - 6]).to_string();
        Ok(Some(InternalEvent::Event(Event::Paste(paste))))
    }
}

/// One UTF-8 scalar, if `buffer` holds a complete one. `Ok(None)` while it is
/// still incomplete; an error for bytes that cannot start or continue one.
fn parse_utf8_char(buffer: &[u8]) -> Result<Option<char>, ()> {
    match std::str::from_utf8(buffer) {
        Ok(s) => {
            let ch = s.chars().next().ok_or(())?;
            Ok(Some(ch))
        }
        Err(_) => {
            let required_bytes = match buffer[0] {
                0x00..=0x7F => 1,
                0xC0..=0xDF => 2,
                0xE0..=0xEF => 3,
                0xF0..=0xF7 => 4,
                0x80..=0xBF | 0xF8..=0xFF => return Err(()),
            };
            if required_bytes > 1 && buffer.len() > 1 {
                for byte in &buffer[1..] {
                    if byte & !0b0011_1111 != 0b1000_0000 {
                        return Err(());
                    }
                }
            }
            if buffer.len() < required_bytes {
                Ok(None)
            } else {
                Err(())
            }
        }
    }
}
