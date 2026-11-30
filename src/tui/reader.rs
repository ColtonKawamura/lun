//! The input reader: a queue of parsed events plus the tty they come from.
//!
//! Semantics follow crossterm 0.28's `InternalEventReader` and its unix
//! source: `poll` returns as soon as an event matching the filter is queued,
//! non-matching events wait in the queue for a later `read` (or are kept and
//! re-queued when `poll` returns), and a SIGWINCH produces a `Resize` event.
//!
//! Two deliberate differences from crossterm, both about not blocking forever:
//! - a read that returns 0 bytes (the terminal went away) is an error, not a
//!   busy loop;
//! - the DA1 wait that follows a kitty-protocol reply is bounded by the same
//!   two seconds as the query, instead of waiting indefinitely.

use std::collections::VecDeque;
use std::io;
use std::os::raw::c_int;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::ansi;
use super::event::Event;
use super::parser::{InternalEvent, Parser};
use super::tty;

/// Bytes read from the terminal per `read(2)`.
const TTY_BUFFER_SIZE: usize = 1024;
/// How long the keyboard-protocol query waits for the terminal's reply.
const QUERY_TIMEOUT: Duration = Duration::from_millis(2000);

/// Which internal events a `poll`/`read` accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filter {
    /// Only user events (keys, paste, resize, mouse, focus).
    Events,
    /// The kitty-protocol flags reply or the DA1 reply (whichever comes first).
    KeyboardFlagsOrDa1,
    /// Only the DA1 reply.
    PrimaryDeviceAttributes,
}

impl Filter {
    fn accepts(self, event: &InternalEvent) -> bool {
        match self {
            Filter::Events => matches!(event, InternalEvent::Event(_)),
            Filter::KeyboardFlagsOrDa1 => matches!(
                event,
                InternalEvent::KeyboardEnhancementFlags(_) | InternalEvent::PrimaryDeviceAttributes
            ),
            Filter::PrimaryDeviceAttributes => matches!(event, InternalEvent::PrimaryDeviceAttributes),
        }
    }
}

/// A timeout that can report how much of it is left.
#[derive(Debug, Clone)]
struct PollTimeout {
    timeout: Option<Duration>,
    start: Instant,
}

impl PollTimeout {
    fn new(timeout: Option<Duration>) -> PollTimeout {
        PollTimeout {
            timeout,
            start: Instant::now(),
        }
    }

    fn elapsed(&self) -> bool {
        self.timeout.map(|t| self.start.elapsed() >= t).unwrap_or(false)
    }

    fn leftover(&self) -> Option<Duration> {
        self.timeout.map(|t| t.saturating_sub(self.start.elapsed()))
    }
}

/// The tty fd (owned by the tty module, open for the process lifetime) and
/// the parser that reads from it.
struct Source {
    fd: c_int,
    parser: Parser,
}

impl Source {
    fn new() -> io::Result<Source> {
        Ok(Source {
            fd: tty::tty_fd()?,
            parser: Parser::new(tty::is_raw_mode_enabled()),
        })
    }

    /// One event, waiting up to `timeout` for input. `Ok(None)` on timeout.
    fn try_read(&mut self, timeout: Option<Duration>) -> io::Result<Option<InternalEvent>> {
        if let Some(event) = self.parser.next_event() {
            return Ok(Some(event));
        }
        let timeout = PollTimeout::new(timeout);
        let mut buf = [0u8; TTY_BUFFER_SIZE];
        loop {
            if tty::take_winch() {
                return Ok(Some(resize_event()?));
            }
            if !tty::wait_readable(self.fd, timeout.leftover())? {
                if tty::take_winch() {
                    return Ok(Some(resize_event()?));
                }
                return Ok(None);
            }
            self.parser.set_raw_mode(tty::is_raw_mode_enabled());
            match tty::read_fd(self.fd, &mut buf) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "terminal input closed",
                    ))
                }
                Ok(n) => self.parser.advance(&buf[..n], n == TTY_BUFFER_SIZE),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
            if let Some(event) = self.parser.next_event() {
                return Ok(Some(event));
            }
            if timeout.elapsed() {
                return Ok(None);
            }
        }
    }
}

fn resize_event() -> io::Result<InternalEvent> {
    let (columns, rows) = tty::size()?;
    Ok(InternalEvent::Event(Event::Resize(columns, rows)))
}

/// The queue plus the source. `source` is `None` if the tty could not be opened.
struct EventReader {
    events: VecDeque<InternalEvent>,
    source: Option<Source>,
    skipped: Vec<InternalEvent>,
}

impl EventReader {
    fn new() -> EventReader {
        EventReader {
            events: VecDeque::with_capacity(32),
            source: Source::new().ok(),
            skipped: Vec::with_capacity(32),
        }
    }

    /// Whether an event matching `filter` is available within `timeout`
    /// (`None` waits forever). Non-matching events stay queued.
    fn poll(&mut self, timeout: Option<Duration>, filter: Filter) -> io::Result<bool> {
        if self.events.iter().any(|e| filter.accepts(e)) {
            return Ok(true);
        }
        let source = self
            .source
            .as_mut()
            .ok_or_else(|| io::Error::other("Failed to initialize input reader"))?;
        let poll_timeout = PollTimeout::new(timeout);
        loop {
            let maybe_event = match source.try_read(poll_timeout.leftover())? {
                None => None,
                Some(event) => {
                    if filter.accepts(&event) {
                        Some(event)
                    } else {
                        self.skipped.push(event);
                        None
                    }
                }
            };
            if poll_timeout.elapsed() || maybe_event.is_some() {
                self.events.extend(self.skipped.drain(..));
                if let Some(event) = maybe_event {
                    self.events.push_front(event);
                    return Ok(true);
                }
                return Ok(false);
            }
        }
    }

    /// The next event matching `filter`, blocking until one arrives.
    fn read(&mut self, filter: Filter) -> io::Result<InternalEvent> {
        let mut skipped: VecDeque<InternalEvent> = VecDeque::new();
        loop {
            while let Some(event) = self.events.pop_front() {
                if filter.accepts(&event) {
                    while let Some(e) = skipped.pop_front() {
                        self.events.push_back(e);
                    }
                    return Ok(event);
                }
                skipped.push_back(event);
            }
            self.poll(None, filter)?;
        }
    }
}

static READER: Mutex<Option<EventReader>> = Mutex::new(None);

fn with_reader<T>(f: impl FnOnce(&mut EventReader) -> io::Result<T>) -> io::Result<T> {
    let mut guard = READER.lock().unwrap_or_else(|p| p.into_inner());
    let reader = guard.get_or_insert_with(EventReader::new);
    f(reader)
}

pub(crate) fn poll(timeout: Option<Duration>, filter: Filter) -> io::Result<bool> {
    with_reader(|r| r.poll(timeout, filter))
}

pub(crate) fn read(filter: Filter) -> io::Result<InternalEvent> {
    with_reader(|r| r.read(filter))
}

/// Sends the kitty-protocol query and reads the replies. See
/// [`super::event::supports_keyboard_enhancement`].
pub(crate) fn query_keyboard_enhancement() -> io::Result<bool> {
    if tty::is_raw_mode_enabled() {
        return query_raw();
    }
    tty::enable_raw_mode()?;
    let supported = query_raw();
    tty::disable_raw_mode()?;
    supported
}

fn query_raw() -> io::Result<bool> {
    use std::io::Write;
    {
        let mut out = io::stdout();
        out.write_all(ansi::QUERY_KEYBOARD_FLAGS_AND_DA1)?;
        out.flush()?;
    }
    loop {
        match poll(Some(QUERY_TIMEOUT), Filter::KeyboardFlagsOrDa1) {
            Ok(true) => {
                return match read(Filter::KeyboardFlagsOrDa1) {
                    Ok(InternalEvent::KeyboardEnhancementFlags(_flags)) => {
                        // Consume the DA1 reply that follows, bounded.
                        if poll(Some(QUERY_TIMEOUT), Filter::PrimaryDeviceAttributes).unwrap_or(false) {
                            let _ = read(Filter::PrimaryDeviceAttributes);
                        }
                        Ok(true)
                    }
                    _ => Ok(false),
                };
            }
            Ok(false) => {
                return Err(io::Error::other(
                    "The keyboard enhancement status could not be read within a normal duration",
                ))
            }
            Err(e) => return Err(e),
        }
    }
}
