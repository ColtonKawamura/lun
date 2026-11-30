//! Input events: the subset of the previous terminal library's event module the TUI uses, with the same
//! names, variants and key semantics (`KeyEvent` equality ignores the case of
//! ASCII letters, as crossterm's does).
//!
//! `poll` and `read` are the blocking/timeout entry points; the byte parsing
//! lives in `parser` and the fd handling in `reader`.

use std::hash::{Hash, Hasher};
use std::io;
use std::time::Duration;

use super::parser::InternalEvent;
use super::reader;

/// Modifier keys held with a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct KeyModifiers(u8);

impl KeyModifiers {
    pub const NONE: KeyModifiers = KeyModifiers(0);
    pub const SHIFT: KeyModifiers = KeyModifiers(0b0000_0001);
    pub const CONTROL: KeyModifiers = KeyModifiers(0b0000_0010);
    pub const ALT: KeyModifiers = KeyModifiers(0b0000_0100);
    pub const SUPER: KeyModifiers = KeyModifiers(0b0000_1000);
    pub const HYPER: KeyModifiers = KeyModifiers(0b0001_0000);
    pub const META: KeyModifiers = KeyModifiers(0b0010_0000);

    pub const fn empty() -> KeyModifiers {
        KeyModifiers(0)
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn contains(self, other: KeyModifiers) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn insert(&mut self, other: KeyModifiers) {
        self.0 |= other.0;
    }

    pub fn remove(&mut self, other: KeyModifiers) {
        self.0 &= !other.0;
    }

    pub fn set(&mut self, other: KeyModifiers, on: bool) {
        if on {
            self.insert(other);
        } else {
            self.remove(other);
        }
    }
}

impl std::ops::BitOr for KeyModifiers {
    type Output = KeyModifiers;
    fn bitor(self, rhs: KeyModifiers) -> KeyModifiers {
        KeyModifiers(self.0 | rhs.0)
    }
}

impl std::ops::BitOrAssign for KeyModifiers {
    fn bitor_assign(&mut self, rhs: KeyModifiers) {
        self.0 |= rhs.0;
    }
}

impl std::ops::BitAnd for KeyModifiers {
    type Output = KeyModifiers;
    fn bitand(self, rhs: KeyModifiers) -> KeyModifiers {
        KeyModifiers(self.0 & rhs.0)
    }
}

impl std::ops::Sub for KeyModifiers {
    type Output = KeyModifiers;
    fn sub(self, rhs: KeyModifiers) -> KeyModifiers {
        KeyModifiers(self.0 & !rhs.0)
    }
}

/// Whether a key report is a press, an autorepeat, or a release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyEventKind {
    Press,
    Repeat,
    Release,
}

/// Keypad / lock-key state bits reported with a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct KeyEventState(u8);

impl KeyEventState {
    pub const NONE: KeyEventState = KeyEventState(0);
    pub const KEYPAD: KeyEventState = KeyEventState(0b0000_0001);
    pub const CAPS_LOCK: KeyEventState = KeyEventState(0b0000_0010);
    pub const NUM_LOCK: KeyEventState = KeyEventState(0b0000_0100);

    pub const fn empty() -> KeyEventState {
        KeyEventState(0)
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn contains(self, other: KeyEventState) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for KeyEventState {
    type Output = KeyEventState;
    fn bitor(self, rhs: KeyEventState) -> KeyEventState {
        KeyEventState(self.0 | rhs.0)
    }
}

/// A media key (from the kitty protocol's functional key table).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MediaKeyCode {
    Play,
    Pause,
    PlayPause,
    Reverse,
    Stop,
    FastForward,
    Rewind,
    TrackNext,
    TrackPrevious,
    Record,
    LowerVolume,
    RaiseVolume,
    MuteVolume,
}

/// A modifier key pressed on its own (kitty protocol).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ModifierKeyCode {
    LeftShift,
    LeftControl,
    LeftAlt,
    LeftSuper,
    LeftHyper,
    LeftMeta,
    RightShift,
    RightControl,
    RightAlt,
    RightSuper,
    RightHyper,
    RightMeta,
    IsoLevel3Shift,
    IsoLevel5Shift,
}

/// The key that was pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyCode {
    Backspace,
    Enter,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Tab,
    BackTab,
    Delete,
    Insert,
    F(u8),
    Char(char),
    Null,
    Esc,
    CapsLock,
    ScrollLock,
    NumLock,
    PrintScreen,
    Pause,
    Menu,
    KeypadBegin,
    Media(MediaKeyCode),
    Modifier(ModifierKeyCode),
}

/// A key press, repeat or release, with its modifiers.
#[derive(Debug, Clone, Copy)]
pub struct KeyEvent {
    pub code: KeyCode,
    pub modifiers: KeyModifiers,
    pub kind: KeyEventKind,
    pub state: KeyEventState,
}

impl KeyEvent {
    /// A press with no state bits.
    pub const fn new(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
        KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            state: KeyEventState(0),
        }
    }

    pub const fn new_with_kind(code: KeyCode, modifiers: KeyModifiers, kind: KeyEventKind) -> KeyEvent {
        KeyEvent {
            code,
            modifiers,
            kind,
            state: KeyEventState(0),
        }
    }

    pub const fn new_with_kind_and_state(
        code: KeyCode,
        modifiers: KeyModifiers,
        kind: KeyEventKind,
        state: KeyEventState,
    ) -> KeyEvent {
        KeyEvent {
            code,
            modifiers,
            kind,
            state,
        }
    }

    /// Adds SHIFT for an uppercase ASCII letter, and uppercases a shifted
    /// lowercase one, so that `A` and `shift+a` compare equal.
    fn normalize_case(mut self) -> KeyEvent {
        let c = match self.code {
            KeyCode::Char(c) => c,
            _ => return self,
        };
        if c.is_ascii_uppercase() {
            self.modifiers.insert(KeyModifiers::SHIFT);
        } else if self.modifiers.contains(KeyModifiers::SHIFT) {
            self.code = KeyCode::Char(c.to_ascii_uppercase());
        }
        self
    }
}

impl From<KeyCode> for KeyEvent {
    fn from(code: KeyCode) -> Self {
        KeyEvent::new(code, KeyModifiers::empty())
    }
}

impl PartialEq for KeyEvent {
    fn eq(&self, other: &KeyEvent) -> bool {
        let a = self.normalize_case();
        let b = other.normalize_case();
        a.code == b.code && a.modifiers == b.modifiers && a.kind == b.kind && a.state == b.state
    }
}

impl Eq for KeyEvent {}

impl Hash for KeyEvent {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let n = self.normalize_case();
        n.code.hash(state);
        n.modifiers.hash(state);
        n.kind.hash(state);
        n.state.hash(state);
    }
}

/// Mouse buttons (only reported if mouse capture is on, which the TUI never enables).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MouseEventKind {
    Down(MouseButton),
    Up(MouseButton),
    Drag(MouseButton),
    Moved,
    ScrollDown,
    ScrollUp,
    ScrollLeft,
    ScrollRight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MouseEvent {
    pub kind: MouseEventKind,
    pub column: u16,
    pub row: u16,
    pub modifiers: KeyModifiers,
}

/// Kitty keyboard-protocol enhancement flags (the terminal's reply to a query).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct KeyboardEnhancementFlags(u8);

impl KeyboardEnhancementFlags {
    pub const DISAMBIGUATE_ESCAPE_CODES: KeyboardEnhancementFlags = KeyboardEnhancementFlags(0b0000_0001);
    pub const REPORT_EVENT_TYPES: KeyboardEnhancementFlags = KeyboardEnhancementFlags(0b0000_0010);
    pub const REPORT_ALTERNATE_KEYS: KeyboardEnhancementFlags = KeyboardEnhancementFlags(0b0000_0100);
    pub const REPORT_ALL_KEYS_AS_ESCAPE_CODES: KeyboardEnhancementFlags = KeyboardEnhancementFlags(0b0000_1000);

    pub const fn empty() -> KeyboardEnhancementFlags {
        KeyboardEnhancementFlags(0)
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn contains(self, other: KeyboardEnhancementFlags) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for KeyboardEnhancementFlags {
    type Output = KeyboardEnhancementFlags;
    fn bitor(self, rhs: KeyboardEnhancementFlags) -> KeyboardEnhancementFlags {
        KeyboardEnhancementFlags(self.0 | rhs.0)
    }
}

/// An input event.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Event {
    FocusGained,
    FocusLost,
    Key(KeyEvent),
    Mouse(MouseEvent),
    Paste(String),
    Resize(u16, u16),
}

/// Waits up to `timeout` for an event. `Ok(true)` means `read` will return
/// without blocking.
pub fn poll(timeout: Duration) -> io::Result<bool> {
    reader::poll(Some(timeout), reader::Filter::Events)
}

/// Returns the next event, blocking until one is available.
pub fn read() -> io::Result<Event> {
    match reader::read(reader::Filter::Events)? {
        InternalEvent::Event(event) => Ok(event),
        other => Err(io::Error::other(format!("unexpected internal event {other:?}"))),
    }
}

/// Asks the terminal whether it supports the kitty keyboard protocol.
///
/// Sends `CSI ? u` and `CSI c` and waits up to two seconds for the answer.
/// `Ok(true)` if the protocol reply came back; `Ok(false)` if only the DA1
/// reply came back (no protocol support); `Err` on timeout.
pub fn supports_keyboard_enhancement() -> io::Result<bool> {
    reader::query_keyboard_enhancement()
}
