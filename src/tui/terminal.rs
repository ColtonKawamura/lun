//! Full-screen terminal: double-buffered frames, diffed and written as escape
//! sequences. The behavior mirrors ratatui 0.26's `Terminal` with the
//! crossterm backend, step for step, so the byte stream and the final screen
//! are the same as the old binary produced.
//!
//! Per frame: `draw` runs the render closure into the back buffer, diffs it
//! against the front buffer, writes the changed cells (cursor moves only when
//! needed, SGR only when the style changes), resets the colors and attributes,
//! hides the cursor, and swaps the buffers. A resize (detected by comparing
//! the size on each frame) clears the screen and repaints everything.

use std::io::{self, Stdout, Write};

use super::ansi::{self, ColorSlot};
use super::buffer::{Buffer, Cell};
use super::layout::Rect;
use super::style::{Color, Modifier};
use super::tty;

/// Where a terminal sends its output and reads its size from.
pub trait Backend {
    /// Writes the changed cells, as (x, y, cell) in row-major order.
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>;
    fn hide_cursor(&mut self) -> io::Result<()>;
    fn show_cursor(&mut self) -> io::Result<()>;
    fn set_cursor(&mut self, x: u16, y: u16) -> io::Result<()>;
    /// Clears the whole screen.
    fn clear(&mut self) -> io::Result<()>;
    fn size(&self) -> io::Result<Rect>;
    fn flush(&mut self) -> io::Result<()>;
}

/// Where an `AnsiBackend` gets its size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeSource {
    /// The controlling terminal (`/dev/tty`, else stdout), queried on demand.
    Tty,
    /// A fixed size (used by tests that render to a byte buffer).
    Fixed(Rect),
}

/// The ANSI backend: writes escape sequences to `W`.
#[derive(Debug)]
pub struct AnsiBackend<W: Write> {
    writer: W,
    size: SizeSource,
}

impl AnsiBackend<Stdout> {
    /// The backend for the process's stdout, sized from the terminal.
    pub fn stdout() -> Self {
        AnsiBackend::new(io::stdout())
    }
}

impl<W: Write> AnsiBackend<W> {
    pub fn new(writer: W) -> Self {
        AnsiBackend {
            writer,
            size: SizeSource::Tty,
        }
    }

    pub fn with_size(writer: W, size: Rect) -> Self {
        AnsiBackend {
            writer,
            size: SizeSource::Fixed(size),
        }
    }

    pub fn writer_mut(&mut self) -> &mut W {
        &mut self.writer
    }

    /// Writes `bytes` and flushes, like crossterm's `execute!`.
    pub fn execute(&mut self, bytes: &[u8]) -> io::Result<()> {
        ansi::execute(&mut self.writer, bytes)
    }
}

impl<W: Write> Write for AnsiBackend<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.writer.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

impl<W: Write> Backend for AnsiBackend<W> {
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let mut out: Vec<u8> = Vec::new();
        let mut fg = Color::Reset;
        let mut bg = Color::Reset;
        let mut underline = Color::Reset;
        let mut modifier = Modifier::empty();
        let mut link: Option<String> = None;
        let mut last_pos: Option<(u16, u16)> = None;
        for (x, y, cell) in content {
            // Move the cursor unless the previous cell was the one just left of this one.
            if !matches!(last_pos, Some(p) if x == p.0 + 1 && y == p.1) {
                out.extend_from_slice(ansi::move_to(x, y).as_bytes());
            }
            last_pos = Some((x, y));
            // OSC 8 hyperlinks: close the old one, open the new one.
            let wanted = cell.link.as_deref();
            if link.as_deref() != wanted {
                if link.is_some() {
                    out.extend_from_slice(ansi::HYPERLINK_CLOSE);
                }
                if let Some(uri) = wanted {
                    out.extend_from_slice(ansi::hyperlink_open(uri).as_bytes());
                }
                link = wanted.map(|s| s.to_string());
            }
            if cell.modifier != modifier {
                push_modifier_diff(&mut out, modifier, cell.modifier);
                modifier = cell.modifier;
            }
            if cell.fg != fg || cell.bg != bg {
                out.extend_from_slice(ansi::set_color(ColorSlot::Foreground, cell.fg).as_bytes());
                out.extend_from_slice(ansi::set_color(ColorSlot::Background, cell.bg).as_bytes());
                fg = cell.fg;
                bg = cell.bg;
            }
            if cell.underline_color != underline {
                out.extend_from_slice(ansi::set_color(ColorSlot::Underline, cell.underline_color).as_bytes());
                underline = cell.underline_color;
            }
            out.extend_from_slice(cell.symbol().as_bytes());
        }
        if link.is_some() {
            out.extend_from_slice(ansi::HYPERLINK_CLOSE);
        }
        // Leave the terminal in its default colors and attributes after every frame.
        out.extend_from_slice(ansi::set_color(ColorSlot::Foreground, Color::Reset).as_bytes());
        out.extend_from_slice(ansi::set_color(ColorSlot::Background, Color::Reset).as_bytes());
        out.extend_from_slice(ansi::set_color(ColorSlot::Underline, Color::Reset).as_bytes());
        out.extend_from_slice(ansi::sgr("0").as_bytes());
        self.writer.write_all(&out)
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.execute(ansi::HIDE_CURSOR)
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.execute(ansi::SHOW_CURSOR)
    }

    fn set_cursor(&mut self, x: u16, y: u16) -> io::Result<()> {
        self.execute(ansi::move_to(x, y).as_bytes())
    }

    fn clear(&mut self) -> io::Result<()> {
        self.execute(ansi::CLEAR_ALL)
    }

    fn size(&self) -> io::Result<Rect> {
        match self.size {
            SizeSource::Tty => {
                let (width, height) = tty::size()?;
                Ok(Rect::new(0, 0, width, height))
            }
            SizeSource::Fixed(rect) => Ok(rect),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

/// The SGR sequences that turn `from` into `to`: removals first (a removal
/// that also clears intensity re-adds DIM), then additions.
fn push_modifier_diff(out: &mut Vec<u8>, from: Modifier, to: Modifier) {
    let removed = from - to;
    let mut emit = |param: &str| out.extend_from_slice(ansi::sgr(param).as_bytes());
    if removed.contains(Modifier::REVERSED) {
        emit("27");
    }
    if removed.contains(Modifier::BOLD) {
        emit("22");
        if to.contains(Modifier::DIM) {
            emit("2");
        }
    }
    if removed.contains(Modifier::ITALIC) {
        emit("23");
    }
    if removed.contains(Modifier::UNDERLINED) {
        emit("24");
    }
    if removed.contains(Modifier::DIM) {
        emit("22");
    }
    if removed.contains(Modifier::CROSSED_OUT) {
        emit("29");
    }
    if removed.contains(Modifier::SLOW_BLINK) || removed.contains(Modifier::RAPID_BLINK) {
        emit("25");
    }
    let added = to - from;
    if added.contains(Modifier::REVERSED) {
        emit("7");
    }
    if added.contains(Modifier::BOLD) {
        emit("1");
    }
    if added.contains(Modifier::ITALIC) {
        emit("3");
    }
    if added.contains(Modifier::UNDERLINED) {
        emit("4");
    }
    if added.contains(Modifier::DIM) {
        emit("2");
    }
    if added.contains(Modifier::CROSSED_OUT) {
        emit("9");
    }
    if added.contains(Modifier::SLOW_BLINK) {
        emit("5");
    }
    if added.contains(Modifier::RAPID_BLINK) {
        emit("6");
    }
}

/// The frame a `draw` closure paints into.
pub struct Frame<'a> {
    viewport_area: Rect,
    buffer: &'a mut Buffer,
    cursor_position: Option<(u16, u16)>,
}

impl Frame<'_> {
    /// The whole terminal area.
    pub fn size(&self) -> Rect {
        self.viewport_area
    }

    pub fn buffer_mut(&mut self) -> &mut Buffer {
        self.buffer
    }

    /// Shows the cursor at (x, y) after this frame is drawn.
    pub fn set_cursor_position(&mut self, x: u16, y: u16) {
        self.cursor_position = Some((x, y));
    }
}

/// A full-screen terminal with two buffers (the frame being painted and the
/// one last shown).
pub struct Terminal<B: Backend> {
    backend: B,
    buffers: [Buffer; 2],
    current: usize,
    hidden_cursor: bool,
    viewport_area: Rect,
    last_known_size: Rect,
}

impl<B: Backend> Terminal<B> {
    pub fn new(backend: B) -> io::Result<Self> {
        let size = backend.size()?;
        Ok(Terminal {
            backend,
            buffers: [Buffer::empty(size), Buffer::empty(size)],
            current: 0,
            hidden_cursor: false,
            viewport_area: size,
            last_known_size: size,
        })
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn size(&self) -> io::Result<Rect> {
        self.backend.size()
    }

    /// Paints one frame: runs `f` on the back buffer, writes the changes, and
    /// swaps the buffers. Resizes first if the terminal changed size.
    pub fn draw<F>(&mut self, f: F) -> io::Result<()>
    where
        F: FnOnce(&mut Frame),
    {
        self.autoresize()?;
        let cursor_position = {
            let mut frame = Frame {
                viewport_area: self.viewport_area,
                buffer: &mut self.buffers[self.current],
                cursor_position: None,
            };
            f(&mut frame);
            frame.cursor_position
        };
        self.flush()?;
        match cursor_position {
            None => self.hide_cursor()?,
            Some((x, y)) => {
                self.show_cursor()?;
                self.set_cursor(x, y)?;
            }
        }
        self.swap_buffers();
        self.backend.flush()
    }

    /// Writes the cells that differ between the shown frame and the back
    /// buffer. Used by `draw`; calling it on its own after `draw` writes the
    /// difference between the last frame and a blank back buffer.
    pub fn flush(&mut self) -> io::Result<()> {
        let previous_buffer = &self.buffers[1 - self.current];
        let current_buffer = &self.buffers[self.current];
        let updates = previous_buffer.diff(current_buffer);
        self.backend.draw(updates.into_iter())
    }

    pub fn resize(&mut self, size: Rect) -> io::Result<()> {
        self.set_viewport_area(size);
        self.clear()?;
        self.last_known_size = size;
        Ok(())
    }

    fn set_viewport_area(&mut self, area: Rect) {
        self.buffers[self.current].resize(area);
        self.buffers[1 - self.current].resize(area);
        self.viewport_area = area;
    }

    fn autoresize(&mut self) -> io::Result<()> {
        let size = self.size()?;
        if size != self.last_known_size {
            self.resize(size)?;
        }
        Ok(())
    }

    /// Clears the screen and forgets what was shown, so the next frame repaints everything.
    pub fn clear(&mut self) -> io::Result<()> {
        self.backend.clear()?;
        self.buffers[1 - self.current].reset();
        Ok(())
    }

    fn swap_buffers(&mut self) {
        self.buffers[1 - self.current].reset();
        self.current = 1 - self.current;
    }

    pub fn hide_cursor(&mut self) -> io::Result<()> {
        self.backend.hide_cursor()?;
        self.hidden_cursor = true;
        Ok(())
    }

    pub fn show_cursor(&mut self) -> io::Result<()> {
        self.backend.show_cursor()?;
        self.hidden_cursor = false;
        Ok(())
    }

    pub fn set_cursor(&mut self, x: u16, y: u16) -> io::Result<()> {
        self.backend.set_cursor(x, y)
    }
}

impl<B: Backend> Drop for Terminal<B> {
    fn drop(&mut self) {
        // Never leave the cursor hidden behind us.
        if self.hidden_cursor {
            if let Err(err) = self.show_cursor() {
                eprintln!("Failed to show the cursor: {err}");
            }
        }
    }
}
