//! Cell grid: the subset of the previous toolkit's buffer module the TUI uses.
//!
//! A `Buffer` is a rectangle of `Cell`s. Renders write into one buffer per
//! frame; `Buffer::diff` compares the new frame with the previous one and
//! yields only the cells that must be re-sent to the terminal. Its rules are
//! ratatui 0.26's (including how a wide symbol invalidates and skips the
//! cells it covers), because the escape stream that results is part of the
//! rendering contract.

use std::sync::Arc;

use super::layout::Rect;
use super::style::{Color, Modifier, Style};
use super::width::str_width;

/// One terminal cell: a symbol, colors, attributes, and an optional OSC 8
/// hyperlink (the URI the cell opens when clicked).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    symbol: String,
    pub fg: Color,
    pub bg: Color,
    pub underline_color: Color,
    pub modifier: Modifier,
    pub skip: bool,
    pub link: Option<Arc<str>>,
}

impl Default for Cell {
    fn default() -> Self {
        Cell {
            symbol: " ".to_string(),
            fg: Color::Reset,
            bg: Color::Reset,
            underline_color: Color::Reset,
            modifier: Modifier::empty(),
            skip: false,
            link: None,
        }
    }
}

impl Cell {
    pub fn symbol(&self) -> &str {
        &self.symbol
    }

    pub fn set_symbol(&mut self, symbol: &str) -> &mut Self {
        self.symbol.clear();
        self.symbol.push_str(symbol);
        self
    }

    pub fn set_char(&mut self, ch: char) -> &mut Self {
        self.symbol.clear();
        self.symbol.push(ch);
        self
    }

    pub fn set_fg(&mut self, color: Color) -> &mut Self {
        self.fg = color;
        self
    }

    pub fn set_bg(&mut self, color: Color) -> &mut Self {
        self.bg = color;
        self
    }

    /// Overwrites only the parts of the cell that `style` sets.
    pub fn set_style(&mut self, style: Style) -> &mut Self {
        if let Some(c) = style.fg {
            self.fg = c;
        }
        if let Some(c) = style.bg {
            self.bg = c;
        }
        self.modifier.insert(style.add_modifier);
        self.modifier.remove(style.sub_modifier);
        self
    }

    pub fn set_skip(&mut self, skip: bool) -> &mut Self {
        self.skip = skip;
        self
    }

    pub fn set_link(&mut self, link: Option<Arc<str>>) -> &mut Self {
        self.link = link;
        self
    }

    /// Back to a blank default cell.
    pub fn reset(&mut self) {
        self.symbol.clear();
        self.symbol.push(' ');
        self.fg = Color::Reset;
        self.bg = Color::Reset;
        self.underline_color = Color::Reset;
        self.modifier = Modifier::empty();
        self.skip = false;
        self.link = None;
    }
}

/// A rectangle of cells, stored row-major.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Buffer {
    pub area: Rect,
    pub content: Vec<Cell>,
}

impl Buffer {
    /// A buffer of blank cells covering `area`.
    pub fn empty(area: Rect) -> Buffer {
        let size = area.area() as usize;
        Buffer {
            area,
            content: vec![Cell::default(); size],
        }
    }

    pub fn content(&self) -> &[Cell] {
        &self.content
    }

    pub fn area(&self) -> &Rect {
        &self.area
    }

    /// The cell at (`x`, `y`). Panics outside the buffer area.
    pub fn get(&self, x: u16, y: u16) -> &Cell {
        let i = self.index_of(x, y);
        &self.content[i]
    }

    /// The cell at (`x`, `y`), mutably. Panics outside the buffer area.
    pub fn get_mut(&mut self, x: u16, y: u16) -> &mut Cell {
        let i = self.index_of(x, y);
        &mut self.content[i]
    }

    /// Index of (`x`, `y`) in `content`. Panics outside the buffer area.
    pub fn index_of(&self, x: u16, y: u16) -> usize {
        debug_assert!(
            x >= self.area.left() && x < self.area.right() && y >= self.area.top() && y < self.area.bottom(),
            "buffer position out of range: x={x}, y={y}, area={:?}",
            self.area
        );
        ((y - self.area.y) as usize) * (self.area.width as usize) + (x - self.area.x) as usize
    }

    /// Position of `content[i]`.
    pub fn pos_of(&self, i: usize) -> (u16, u16) {
        let w = self.area.width as usize;
        (self.area.x + (i % w) as u16, self.area.y + (i / w) as u16)
    }

    /// Sets the OSC 8 hyperlink of every cell in `area` inside the buffer.
    /// The terminal's own click handling opens the URI on the computer whose
    /// window it is, which is what makes a link usable over SSH.
    pub fn set_link(&mut self, area: Rect, uri: &str) {
        let uri: Arc<str> = Arc::from(uri);
        let area = self.area.intersection(area);
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                self.get_mut(x, y).set_link(Some(uri.clone()));
            }
        }
    }

    /// Applies `style` to every cell of `area` that lies inside the buffer.
    pub fn set_style(&mut self, area: Rect, style: Style) {
        let area = self.area.intersection(area);
        for y in area.top()..area.bottom() {
            for x in area.left()..area.right() {
                self.get_mut(x, y).set_style(style);
            }
        }
    }

    /// Changes the area, keeping cells in row-major order (extra cells are blank).
    pub fn resize(&mut self, area: Rect) {
        let length = area.area() as usize;
        if self.content.len() > length {
            self.content.truncate(length);
        } else {
            self.content.resize(length, Cell::default());
        }
        self.area = area;
    }

    pub fn reset(&mut self) {
        for c in &mut self.content {
            c.reset();
        }
    }

    /// The cells of `other` that differ from `self`, as (x, y, cell).
    ///
    /// A cell whose symbol is wider than one column covers the cells after
    /// it: those are skipped (the terminal draws the wide glyph over them).
    /// Any cell a wide glyph touches, old or new, is re-sent so no stale
    /// half-glyph survives.
    pub fn diff<'a>(&self, other: &'a Buffer) -> Vec<(u16, u16, &'a Cell)> {
        let previous_buffer = &self.content;
        let next_buffer = &other.content;
        let mut updates: Vec<(u16, u16, &Cell)> = Vec::new();
        // Cells invalidated by drawing or replacing a preceding wide symbol.
        let mut invalidated: usize = 0;
        // Cells of the new buffer covered by a preceding wide symbol.
        let mut to_skip: usize = 0;
        for (i, (current, previous)) in next_buffer.iter().zip(previous_buffer.iter()).enumerate() {
            if !current.skip && (current != previous || invalidated > 0) && to_skip == 0 {
                let (x, y) = self.pos_of(i);
                updates.push((x, y, &next_buffer[i]));
            }
            let current_width = str_width(current.symbol());
            to_skip = current_width.saturating_sub(1);
            let affected_width = current_width.max(str_width(previous.symbol()));
            invalidated = affected_width.max(invalidated).saturating_sub(1);
        }
        updates
    }
}
