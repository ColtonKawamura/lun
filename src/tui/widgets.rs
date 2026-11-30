//! The `Widget` trait: the one piece of the previous toolkit's widgets module the TUI uses.

use super::buffer::Buffer;
use super::layout::Rect;

/// Something that paints itself into a region of a buffer.
pub trait Widget {
    fn render(self, area: Rect, buf: &mut Buffer);
}
