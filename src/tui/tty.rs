//! Controlling-terminal support for macOS, std plus libSystem FFI only.
//!
//! What this module does:
//! - raw mode (`cfmakeraw` on the input tty, original termios saved and
//!   restored), window size (`TIOCGWINSZ`), and a read/poll fd;
//! - restoring the terminal on every exit path: normal return (term.rs calls
//!   [`disable_raw_mode`] and the leave sequences itself), error return, panic
//!   (a panic hook), and fatal signals (SIGHUP, SIGINT, SIGQUIT, SIGTERM: the
//!   handler restores, resets the signal to its default and re-raises it);
//! - SIGWINCH as an atomic flag that wakes the event poll.
//!
//! Unsafe code is limited to the FFI calls below. Each has the documented
//! libSystem signature and is called with a pointer to a live, correctly
//! sized value; the byte-for-byte struct layouts were checked against the C
//! headers on this machine (struct termios is 72 bytes with c_cc at 32 and
//! c_ispeed at 56; struct winsize is 8 bytes; struct sigaction is 16 bytes).

use std::cell::UnsafeCell;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::raw::{c_int, c_uint, c_ulong, c_void};
use std::os::unix::io::AsRawFd;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use super::ansi;

/// `struct termios` as libSystem defines it on 64-bit macOS.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Termios {
    c_iflag: u64,
    c_oflag: u64,
    c_cflag: u64,
    c_lflag: u64,
    c_cc: [u8; 20],
    c_ispeed: u64,
    c_ospeed: u64,
}

impl Termios {
    const ZERO: Termios = Termios {
        c_iflag: 0,
        c_oflag: 0,
        c_cflag: 0,
        c_lflag: 0,
        c_cc: [0; 20],
        c_ispeed: 0,
        c_ospeed: 0,
    };
}

/// `struct winsize`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Winsize {
    ws_row: u16,
    ws_col: u16,
    ws_xpixel: u16,
    ws_ypixel: u16,
}

/// `struct pollfd`.
#[repr(C)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

/// `struct sigaction` (macOS: handler, 32-bit mask, flags).
#[repr(C)]
#[derive(Clone, Copy)]
struct SigAction {
    handler: usize,
    mask: u32,
    flags: c_int,
}

const TCSANOW: c_int = 0;
const TIOCGWINSZ: c_ulong = 0x4008_7468;
const POLLIN: i16 = 0x0001;
const SIGHUP: c_int = 1;
const SIGINT: c_int = 2;
const SIGQUIT: c_int = 3;
const SIGTERM: c_int = 15;
const SIGWINCH: c_int = 28;
const SIG_DFL: usize = 0;
const SIG_IGN: usize = 1;
const FATAL_SIGNALS: [c_int; 4] = [SIGHUP, SIGINT, SIGQUIT, SIGTERM];

mod sys {
    use super::{c_int, c_uint, c_ulong, c_void, PollFd, SigAction, Termios, Winsize};

    extern "C" {
        pub fn tcgetattr(fd: c_int, termios: *mut Termios) -> c_int;
        pub fn tcsetattr(fd: c_int, action: c_int, termios: *const Termios) -> c_int;
        pub fn cfmakeraw(termios: *mut Termios);
        pub fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
        pub fn isatty(fd: c_int) -> c_int;
        pub fn poll(fds: *mut PollFd, nfds: c_uint, timeout_ms: c_int) -> c_int;
        pub fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
        pub fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        pub fn sigaction(sig: c_int, act: *const SigAction, old: *mut SigAction) -> c_int;
        pub fn raise(sig: c_int) -> c_int;
        pub fn __error() -> *mut c_int;
    }

    /// The `winsize` for `fd`, from `TIOCGWINSZ`.
    pub fn get_winsize(fd: c_int) -> std::io::Result<Winsize> {
        let mut ws = Winsize::default();
        // SAFETY: TIOCGWINSZ writes one `struct winsize` through the pointer; `ws` is that type.
        let rc = unsafe { ioctl(fd, super::TIOCGWINSZ, &mut ws as *mut Winsize) };
        if rc == -1 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(ws)
        }
    }
}

/// Termios and signal state the restore paths need. Written only by
/// `enable_raw_mode` before `RAW_ACTIVE` is set, and read only while it is
/// set, so the signal handler never sees a half-written value.
struct SavedTermios(UnsafeCell<Termios>);
// SAFETY: access follows the RAW_ACTIVE protocol described above; the process
// runs the TUI on one thread.
unsafe impl Sync for SavedTermios {}

static SAVED: SavedTermios = SavedTermios(UnsafeCell::new(Termios::ZERO));
static RAW_ACTIVE: AtomicBool = AtomicBool::new(false);
static TTY_FD: AtomicI32 = AtomicI32::new(-1);
/// Which leave sequences are owed: set by term.rs as it enters each mode.
static ALT_SCREEN: AtomicBool = AtomicBool::new(false);
static BRACKETED_PASTE: AtomicBool = AtomicBool::new(false);
static KEYBOARD_FLAGS: AtomicBool = AtomicBool::new(false);
static WINCH: AtomicBool = AtomicBool::new(false);
/// `/dev/tty` opened for the process when stdin is not a terminal.
static TTY_FILE: Mutex<Option<File>> = Mutex::new(None);
/// Old dispositions of the signals we took over, restored on disable.
static OLD_ACTIONS: Mutex<Vec<(c_int, SigAction)>> = Mutex::new(Vec::new());

/// The file descriptor of the controlling terminal used for input, raw mode
/// and queries: stdin when it is a terminal, else `/dev/tty`.
pub(crate) fn tty_fd() -> io::Result<c_int> {
    // SAFETY: isatty only inspects the descriptor number it is given.
    if unsafe { sys::isatty(0) } == 1 {
        return Ok(0);
    }
    let mut guard = TTY_FILE.lock().unwrap_or_else(|p| p.into_inner());
    if guard.is_none() {
        *guard = Some(OpenOptions::new().read(true).write(true).open("/dev/tty")?);
    }
    Ok(guard.as_ref().map(|f| f.as_raw_fd()).unwrap_or(-1))
}

/// Whether the terminal is in raw mode (set by `enable_raw_mode`).
pub fn is_raw_mode_enabled() -> bool {
    RAW_ACTIVE.load(Ordering::Acquire)
}

/// Puts the input terminal in raw mode (`cfmakeraw`), remembering the
/// original settings, and installs the signal handlers. No-op if already on.
pub fn enable_raw_mode() -> io::Result<()> {
    if is_raw_mode_enabled() {
        return Ok(());
    }
    let fd = tty_fd()?;
    let mut current = Termios::ZERO;
    // SAFETY: tcgetattr fills the `termios` we point at.
    if unsafe { sys::tcgetattr(fd, &mut current) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let original = current;
    // SAFETY: cfmakeraw edits the struct we own in place.
    unsafe { sys::cfmakeraw(&mut current) };
    // SAFETY: tcsetattr reads the struct we pass.
    if unsafe { sys::tcsetattr(fd, TCSANOW, &current) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: nothing reads SAVED until RAW_ACTIVE is set below.
    unsafe { *SAVED.0.get() = original };
    TTY_FD.store(fd, Ordering::Release);
    install_signal_handlers();
    RAW_ACTIVE.store(true, Ordering::Release);
    Ok(())
}

/// Restores the original terminal settings. No-op if raw mode is off.
pub fn disable_raw_mode() -> io::Result<()> {
    if !is_raw_mode_enabled() {
        return Ok(());
    }
    let fd = TTY_FD.load(Ordering::Acquire);
    // SAFETY: RAW_ACTIVE is set, so SAVED holds the original settings and is not being written.
    let rc = unsafe { sys::tcsetattr(fd, TCSANOW, SAVED.0.get()) };
    if rc == -1 {
        return Err(io::Error::last_os_error());
    }
    RAW_ACTIVE.store(false, Ordering::Release);
    restore_signal_handlers();
    Ok(())
}

/// Records which modes the session has switched on, so that a fatal signal
/// or panic can switch them back off (in the same order as a normal exit).
pub fn note_session(alt_screen: bool, bracketed_paste: bool, keyboard_flags: bool) {
    ALT_SCREEN.store(alt_screen, Ordering::Release);
    BRACKETED_PASTE.store(bracketed_paste, Ordering::Release);
    KEYBOARD_FLAGS.store(keyboard_flags, Ordering::Release);
}

/// Undoes everything the session did to the terminal. Async-signal-safe: only
/// atomics, `tcsetattr`, `write` and the saved struct are used, and no
/// allocation or locking happens here.
pub(crate) fn restore_terminal_now() {
    if !RAW_ACTIVE.swap(false, Ordering::AcqRel) {
        return;
    }
    let fd = TTY_FD.load(Ordering::Acquire);
    // SAFETY: as in disable_raw_mode; the swap above means nothing else is using SAVED.
    unsafe { sys::tcsetattr(fd, TCSANOW, SAVED.0.get()) };
    let mut seq: [&[u8]; 4] = [&[]; 4];
    let mut n = 0;
    if KEYBOARD_FLAGS.swap(false, Ordering::AcqRel) {
        seq[n] = ansi::POP_KEYBOARD_FLAGS;
        n += 1;
    }
    if BRACKETED_PASTE.swap(false, Ordering::AcqRel) {
        seq[n] = ansi::DISABLE_BRACKETED_PASTE;
        n += 1;
    }
    if ALT_SCREEN.swap(false, Ordering::AcqRel) {
        seq[n] = ansi::LEAVE_ALTERNATE_SCREEN;
        n += 1;
    }
    seq[n] = ansi::SHOW_CURSOR;
    n += 1;
    for bytes in &seq[..n] {
        write_all_raw(fd, bytes);
    }
}

/// `write(2)` in a loop; errors are ignored (this runs while dying).
fn write_all_raw(fd: c_int, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        // SAFETY: the pointer and length describe a live slice.
        let n = unsafe { sys::write(fd, bytes.as_ptr() as *const c_void, bytes.len()) };
        if n <= 0 {
            return;
        }
        bytes = &bytes[n as usize..];
    }
}

extern "C" fn on_winch(_sig: c_int) {
    WINCH.store(true, Ordering::SeqCst);
}

extern "C" fn on_fatal(sig: c_int) {
    restore_terminal_now();
    let dfl = SigAction {
        handler: SIG_DFL,
        mask: 0,
        flags: 0,
    };
    // SAFETY: sigaction and raise are async-signal-safe; `dfl` is a valid struct.
    unsafe {
        sys::sigaction(sig, &dfl, std::ptr::null_mut());
        sys::raise(sig);
    }
}

/// Installs `handler` for `sig` and returns the disposition it replaced.
fn replace_action(sig: c_int, handler: usize) -> Option<SigAction> {
    let new = SigAction {
        handler,
        mask: 0,
        flags: 0,
    };
    let mut old = SigAction {
        handler: SIG_DFL,
        mask: 0,
        flags: 0,
    };
    // SAFETY: both pointers refer to live SigAction values.
    if unsafe { sys::sigaction(sig, &new, &mut old) } == -1 {
        return None;
    }
    Some(old)
}

/// The current disposition of `sig`, without changing it.
fn query_action(sig: c_int) -> Option<SigAction> {
    let mut old = SigAction {
        handler: SIG_DFL,
        mask: 0,
        flags: 0,
    };
    // SAFETY: a null `act` only queries; `old` is a live SigAction.
    if unsafe { sys::sigaction(sig, std::ptr::null(), &mut old) } == -1 {
        return None;
    }
    Some(old)
}

/// Installs SIGWINCH (flag only) and the fatal-signal restorers. A fatal
/// signal that was already ignored when we started stays ignored.
fn install_signal_handlers() {
    let mut saved = OLD_ACTIONS.lock().unwrap_or_else(|p| p.into_inner());
    saved.clear();
    if let Some(old) = replace_action(SIGWINCH, on_winch as extern "C" fn(c_int) as usize) {
        saved.push((SIGWINCH, old));
    }
    for sig in FATAL_SIGNALS {
        if let Some(old) = query_action(sig) {
            if old.handler == SIG_IGN {
                continue;
            }
            if replace_action(sig, on_fatal as extern "C" fn(c_int) as usize).is_some() {
                saved.push((sig, old));
            }
        }
    }
}

/// Puts back the dispositions `install_signal_handlers` replaced.
fn restore_signal_handlers() {
    let mut saved = OLD_ACTIONS.lock().unwrap_or_else(|p| p.into_inner());
    for (sig, old) in saved.drain(..) {
        // SAFETY: `old` came from sigaction, so it is a valid disposition.
        unsafe { sys::sigaction(sig, &old, std::ptr::null_mut()) };
    }
}

/// Whether a SIGWINCH arrived since the last call; clears the flag.
pub(crate) fn take_winch() -> bool {
    WINCH.swap(false, Ordering::SeqCst)
}

/// Terminal size as (columns, rows), like crossterm's `terminal::size`:
/// the ioctl on `/dev/tty` (else stdout), falling back to `tput` if that fails.
pub fn size() -> io::Result<(u16, u16)> {
    match window_size() {
        Ok(ws) => Ok((ws.ws_col, ws.ws_row)),
        Err(e) => tput_size().ok_or(e),
    }
}

fn window_size() -> io::Result<Winsize> {
    let file = File::open("/dev/tty");
    let fd = match &file {
        Ok(f) => f.as_raw_fd(),
        Err(_) => 1,
    };
    sys::get_winsize(fd)
}

fn tput_value(arg: &str) -> Option<u16> {
    let output = Command::new("tput").arg(arg).output().ok()?;
    let value = output
        .stdout
        .into_iter()
        .filter_map(|b| char::from(b).to_digit(10))
        .fold(0u16, |v, n| v.wrapping_mul(10).wrapping_add(n as u16));
    if value > 0 {
        Some(value)
    } else {
        None
    }
}

fn tput_size() -> Option<(u16, u16)> {
    match (tput_value("cols"), tput_value("lines")) {
        (Some(w), Some(h)) => Some((w, h)),
        _ => None,
    }
}

/// Waits up to `timeout` for `fd` to become readable. `Ok(true)` if it is
/// readable (or hung up, so a read will report why), `Ok(false)` on timeout.
/// A signal interrupting the wait returns `Ok(false)` early; the caller
/// checks [`take_winch`] and loops.
pub(crate) fn wait_readable(fd: c_int, timeout: Option<Duration>) -> io::Result<bool> {
    let mut pfd = PollFd {
        fd,
        events: POLLIN,
        revents: 0,
    };
    let ms: c_int = match timeout {
        None => -1,
        Some(d) => {
            let ms = d.as_micros().div_ceil(1000);
            ms.min(c_int::MAX as u128) as c_int
        }
    };
    // SAFETY: poll reads and writes exactly one pollfd, which `pfd` is.
    let rc = unsafe { sys::poll(&mut pfd, 1, ms) };
    if rc == -1 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            return Ok(false);
        }
        return Err(err);
    }
    Ok(rc > 0)
}

/// Reads up to `buf.len()` bytes from `fd`.
pub(crate) fn read_fd(fd: c_int, buf: &mut [u8]) -> io::Result<usize> {
    // SAFETY: read writes at most buf.len() bytes into the live slice.
    let n = unsafe { sys::read(fd, buf.as_mut_ptr() as *mut c_void, buf.len()) };
    if n < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(n as usize)
    }
}

/// Sets up the panic hook: restore the terminal, then run the previous hook
/// (so the panic message is printed on the restored screen).
pub fn install_panic_restore() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore_terminal_now();
            previous(info);
        }));
    });
}
