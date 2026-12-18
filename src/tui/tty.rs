//! Controlling-terminal support for macOS and Linux, std plus the platform's
//! own C library FFI only (`libSystem` on macOS, `libc` on Linux).
//!
//! What this module does:
//! - raw mode (`cfmakeraw` on the input tty, original termios saved and
//!   restored), window size (`TIOCGWINSZ`), and a read/poll fd;
//! - restoring the terminal on every exit path: normal return (term.rs calls
//!   [`disable_raw_mode`] and the leave sequences itself), error return, panic
//!   (a panic hook), and fatal signals (SIGHUP, SIGINT, SIGQUIT, SIGTERM: the
//!   handler restores, resets the signal to its default and re-raises it);
//! - SIGWINCH as an atomic flag that wakes the event poll;
//! - who owns the terminal (`fstat` through std's `File::metadata`) and which
//!   account the process runs as (`getuid`), so the TUI can tell a terminal
//!   another account opened (`su -l`, `sudo`) from its own.
//!
//! Unsafe code is limited to the FFI calls below. Each has the documented C
//! signature and is called with a pointer to a live, correctly sized value.
//! The two struct layouts that differ by platform are `cfg`-gated and their
//! sizes are asserted in the tests at the bottom of this file:
//!
//! | | macOS | Linux |
//! |---|---|---|
//! | `struct termios` | 72 bytes, `u64` flags, `c_cc[20]` | 60 bytes, `u32` flags, `c_line`, `c_cc[32]` |
//! | signals | `sigaction` (handler, 32-bit mask, flags) = 16 bytes | `signal(2)`, no struct |
//! | `TIOCGWINSZ` | `0x40087468` | `0x5413` |
//!
//! `struct winsize` (8 bytes) and `struct pollfd` (8 bytes) are the same on
//! both.

use std::cell::UnsafeCell;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::raw::{c_int, c_uint, c_ulong, c_void};
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::io::AsRawFd;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use super::ansi;

/// `struct termios` as libSystem defines it on 64-bit macOS: four `u64`
/// flag words, 20 control bytes, two 64-bit speeds (72 bytes).
#[cfg(target_os = "macos")]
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

/// `struct termios` as glibc and musl define it on 64-bit Linux: four `u32`
/// flag words, a line byte, 32 control bytes (`NCCS`), two `u32` speeds
/// (60 bytes). `bits/termios-struct.h`.
#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Termios {
    c_iflag: u32,
    c_oflag: u32,
    c_cflag: u32,
    c_lflag: u32,
    c_line: u8,
    c_cc: [u8; 32],
    c_ispeed: u32,
    c_ospeed: u32,
}

impl Termios {
    #[cfg(target_os = "macos")]
    const ZERO: Termios = Termios {
        c_iflag: 0,
        c_oflag: 0,
        c_cflag: 0,
        c_lflag: 0,
        c_cc: [0; 20],
        c_ispeed: 0,
        c_ospeed: 0,
    };

    #[cfg(target_os = "linux")]
    const ZERO: Termios = Termios {
        c_iflag: 0,
        c_oflag: 0,
        c_cflag: 0,
        c_lflag: 0,
        c_line: 0,
        c_cc: [0; 32],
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

/// `struct sigaction` (macOS: handler, 32-bit mask, flags). Linux's version
/// carries a 128-byte `sigset_t` and a restorer, so on Linux this module
/// drives the C library's simpler `signal(2)` wrapper and there is no struct.
#[cfg(target_os = "macos")]
#[repr(C)]
#[derive(Clone, Copy)]
struct SigAction {
    handler: usize,
    mask: u32,
    flags: c_int,
}

/// What a saved signal disposition is: the old `sigaction` on macOS, the old
/// handler address on Linux.
#[cfg(target_os = "macos")]
type Handler = SigAction;
#[cfg(target_os = "linux")]
type Handler = usize;

const TCSANOW: c_int = 0;
// TIOCGWINSZ is `_IOR('t', 104, struct winsize)`; the encoding differs
// between the platforms (sys/ttycom.h vs asm-generic/ioctls.h).
#[cfg(target_os = "macos")]
const TIOCGWINSZ: c_ulong = 0x4008_7468;
#[cfg(target_os = "linux")]
const TIOCGWINSZ: c_ulong = 0x5413;
const POLLIN: i16 = 0x0001;
// Same numbers in sys/signal.h (macOS) and asm-generic/signal.h (Linux).
const SIGHUP: c_int = 1;
const SIGINT: c_int = 2;
const SIGQUIT: c_int = 3;
const SIGTERM: c_int = 15;
const SIGWINCH: c_int = 28;
const SIG_DFL: usize = 0;
const SIG_IGN: usize = 1;
#[cfg(target_os = "linux")]
const SIG_ERR: usize = usize::MAX;
const FATAL_SIGNALS: [c_int; 4] = [SIGHUP, SIGINT, SIGQUIT, SIGTERM];

mod sys {
    use super::{c_int, c_uint, c_ulong, c_void, PollFd, Termios, Winsize};
    #[cfg(target_os = "macos")]
    use super::SigAction;

    extern "C" {
        pub fn tcgetattr(fd: c_int, termios: *mut Termios) -> c_int;
        pub fn tcsetattr(fd: c_int, action: c_int, termios: *const Termios) -> c_int;
        pub fn cfmakeraw(termios: *mut Termios);
        pub fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
        pub fn isatty(fd: c_int) -> c_int;
        pub fn poll(fds: *mut PollFd, nfds: c_uint, timeout_ms: c_int) -> c_int;
        pub fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
        pub fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        #[cfg(target_os = "macos")]
        pub fn sigaction(sig: c_int, act: *const SigAction, old: *mut SigAction) -> c_int;
        // Linux: the POSIX `signal(2)` wrapper (BSD semantics, returns the old
        // handler or SIG_ERR) plus `siginterrupt` so a SIGWINCH makes `poll`
        // return EINTR instead of restarting it.
        #[cfg(target_os = "linux")]
        pub fn signal(sig: c_int, handler: usize) -> usize;
        #[cfg(target_os = "linux")]
        pub fn siginterrupt(sig: c_int, flag: c_int) -> c_int;
        pub fn raise(sig: c_int) -> c_int;
        // `uid_t` is an unsigned 32-bit integer in both C libraries, and
        // getuid has no struct to lay out and cannot fail.
        pub fn getuid() -> u32;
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
static OLD_ACTIONS: Mutex<Vec<(c_int, Handler)>> = Mutex::new(Vec::new());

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

/// The account this process runs as.
pub(crate) fn current_uid() -> u32 {
    // SAFETY: getuid takes no arguments, touches no memory and cannot fail.
    unsafe { sys::getuid() }
}

/// The account that owns the file open on `fd` (`fstat` on a duplicate of
/// the descriptor, so the caller's descriptor is left alone).
pub(crate) fn owner_uid(fd: impl AsFd) -> io::Result<u32> {
    let file = File::from(fd.as_fd().try_clone_to_owned()?);
    Ok(file.metadata()?.uid())
}

/// The account that owns the terminal this process draws on: the first of
/// stdout, stdin and stderr that is a terminal, or `None` when none is.
///
/// A terminal belongs to the account that opened it, and `su -l other` (or
/// `sudo`) keeps it: the shell and everything started from it run as
/// `other` on a terminal the first account still owns. That first account is
/// the one whose desktop shows the window.
pub(crate) fn terminal_owner_uid() -> Option<u32> {
    let (out, inp, err) = (io::stdout(), io::stdin(), io::stderr());
    let owner = [out.as_fd(), inp.as_fd(), err.as_fd()]
        .into_iter()
        // SAFETY: isatty only inspects the descriptor number it is given.
        .find(|fd| unsafe { sys::isatty(fd.as_raw_fd()) } == 1)
        .and_then(|fd| owner_uid(fd).ok());
    owner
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

#[cfg(target_os = "macos")]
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

#[cfg(target_os = "linux")]
extern "C" fn on_fatal(sig: c_int) {
    restore_terminal_now();
    // SAFETY: signal and raise are async-signal-safe; SIG_DFL is a valid handler.
    unsafe {
        sys::signal(sig, SIG_DFL);
        sys::raise(sig);
    }
}

/// Installs `handler` for `sig` and returns the disposition it replaced.
#[cfg(target_os = "macos")]
fn replace_action(sig: c_int, handler: usize) -> Option<Handler> {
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

#[cfg(target_os = "linux")]
fn replace_action(sig: c_int, handler: usize) -> Option<Handler> {
    // SAFETY: `handler` is one of this module's `extern "C" fn(c_int)` items or
    // a handler the C library gave us back, never a Rust closure.
    let old = unsafe { sys::signal(sig, handler) };
    if old == SIG_ERR {
        None
    } else {
        Some(old)
    }
}

/// The current disposition of `sig`, without changing it. Linux's `signal(2)`
/// cannot query without installing, so there it is handled inside
/// [`replace_action`] instead.
#[cfg(target_os = "macos")]
fn query_action(sig: c_int) -> Option<Handler> {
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
#[cfg(target_os = "macos")]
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

/// Linux: same intent, through `signal(2)`. `replace_action` reports the old
/// handler, so an already-ignored fatal signal is put back rather than saved.
#[cfg(target_os = "linux")]
fn install_signal_handlers() {
    let mut saved = OLD_ACTIONS.lock().unwrap_or_else(|p| p.into_inner());
    saved.clear();
    if let Some(old) = replace_action(SIGWINCH, on_winch as extern "C" fn(c_int) as usize) {
        // Let the resize interrupt `poll` instead of restarting it.
        // SAFETY: SIGWINCH now has a handler; this only clears SA_RESTART.
        unsafe { sys::siginterrupt(SIGWINCH, 1) };
        saved.push((SIGWINCH, old));
    }
    for sig in FATAL_SIGNALS {
        match replace_action(sig, on_fatal as extern "C" fn(c_int) as usize) {
            Some(old) if old == SIG_IGN => {
                // SAFETY: put the ignored disposition back; we are not taking it over.
                unsafe { sys::signal(sig, SIG_IGN) };
            }
            Some(old) => saved.push((sig, old)),
            None => {}
        }
    }
}

/// Puts back the dispositions `install_signal_handlers` replaced.
#[cfg(target_os = "macos")]
fn restore_signal_handlers() {
    let mut saved = OLD_ACTIONS.lock().unwrap_or_else(|p| p.into_inner());
    for (sig, old) in saved.drain(..) {
        // SAFETY: `old` came from sigaction, so it is a valid disposition.
        unsafe { sys::sigaction(sig, &old, std::ptr::null_mut()) };
    }
}

#[cfg(target_os = "linux")]
fn restore_signal_handlers() {
    let mut saved = OLD_ACTIONS.lock().unwrap_or_else(|p| p.into_inner());
    for (sig, old) in saved.drain(..) {
        // SAFETY: `old` is a handler the C library returned from `signal(2)`.
        unsafe { sys::signal(sig, old) };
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The sizes the FFI relies on. A wrong size here is a corrupt terminal,
    /// so each platform states its own numbers from its C headers.
    #[test]
    fn struct_sizes_match_the_headers() {
        #[cfg(target_os = "macos")]
        assert_eq!(std::mem::size_of::<Termios>(), 72);
        #[cfg(target_os = "macos")]
        assert_eq!(std::mem::size_of::<SigAction>(), 16);
        #[cfg(target_os = "linux")]
        assert_eq!(std::mem::size_of::<Termios>(), 60);
        assert_eq!(std::mem::size_of::<Winsize>(), 8);
        assert_eq!(std::mem::size_of::<PollFd>(), 8);
    }

    /// The owner check reads the real `fstat` owner and compares it with the
    /// real `getuid`: a file this process made is its own, and `/` belongs to
    /// root, which is another account unless the tests run as root.
    #[test]
    fn owner_uid_reads_the_file_owner_and_getuid_the_account() {
        let path = std::env::temp_dir().join(format!("lun-tty-owner-{}", std::process::id()));
        std::fs::write(&path, b"x").unwrap();
        let mine = File::open(&path).unwrap();
        assert_eq!(owner_uid(&mine).unwrap(), current_uid());
        let _ = std::fs::remove_file(&path);

        let root_dir = File::open("/").unwrap();
        assert_eq!(owner_uid(&root_dir).unwrap(), 0);
        if current_uid() != 0 {
            assert_ne!(owner_uid(&root_dir).unwrap(), current_uid());
        }
    }

    /// No terminal on any of the three descriptors means there is no owner to
    /// compare, which keeps piped and scheduled runs on the local opener; a
    /// terminal on any of them yields its owner.
    #[test]
    fn terminal_owner_is_read_only_when_a_terminal_is_attached() {
        // SAFETY: isatty only inspects the descriptor number it is given.
        let any_tty = [0, 1, 2].iter().any(|&fd| unsafe { sys::isatty(fd) } == 1);
        match terminal_owner_uid() {
            None => assert!(!any_tty, "a terminal is attached but no owner was read"),
            Some(_) => assert!(any_tty),
        }
    }

    /// Differential check against the real C headers, so the hand-written
    /// layout above is never the only opinion. Skipped when no C compiler is
    /// installed; the test does not need one to pass.
    #[test]
    fn layout_agrees_with_the_c_headers() {
        let dir = std::env::temp_dir().join(format!("lun-tty-probe-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let c = dir.join("probe.c");
        let exe = dir.join("probe");
        let src = "#include <stdio.h>\n\
                   #include <termios.h>\n\
                   #include <sys/ioctl.h>\n\
                   int main(void) {\n\
                     printf(\"%zu %zu %lu\\n\", sizeof(struct termios), sizeof(struct winsize),\n\
                            (unsigned long)TIOCGWINSZ);\n\
                     return 0;\n\
                   }\n";
        if std::fs::write(&c, src).is_err() {
            return;
        }
        let built = std::process::Command::new("cc")
            .arg("-o")
            .arg(&exe)
            .arg(&c)
            .output();
        let output = match built {
            Ok(o) if o.status.success() => match std::process::Command::new(&exe).output() {
                Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
                _ => return,
            },
            // No C compiler: nothing to compare against.
            _ => return,
        };
        let _ = std::fs::remove_dir_all(&dir);
        let fields: Vec<&str> = output.split_whitespace().collect();
        assert_eq!(fields.len(), 3, "probe output: {output}");
        assert_eq!(
            fields[0].parse::<usize>().unwrap(),
            std::mem::size_of::<Termios>(),
            "struct termios size disagrees with the C header"
        );
        assert_eq!(
            fields[1].parse::<usize>().unwrap(),
            std::mem::size_of::<Winsize>(),
            "struct winsize size disagrees with the C header"
        );
        assert_eq!(
            fields[2].parse::<c_ulong>().unwrap(),
            TIOCGWINSZ,
            "TIOCGWINSZ disagrees with the C header"
        );
    }
}
