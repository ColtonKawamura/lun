//! Phase 5: full-screen TUI skeleton (purple theme, read-only).
//!
//! `lun` (no subcommand) launches the TUI when stdout is a TTY; piped
//! output keeps the plain banner. Rendering is split into pure functions
//! that write into a [`buffer::Buffer`] (headlessly testable in
//! tests/phase5.rs), while [`term::launch`] owns the event loop.
//!
//! The terminal layer is std-only (no external crates): [`style`],
//! [`layout`], [`buffer`], [`widgets`] and [`terminal`] form a small
//! double-buffered renderer; [`event`], [`parser`] and [`width`] handle input
//! and character widths; `tty`, `reader`, `ansi` and `width_data` are the
//! private platform and data layers (macOS/Linux termios and signals, escape
//! sequences, generated width tables).
//!
//! Views: initial screen (banner, context, board preview, hint bar),
//! slash command palette (`/`), `/status`, `/board`, `/project`, `/help`,
//! plus task/log/detail flows and forms like `/new-task`, `/new proj`,
//! and `/move` in later phases.

pub mod app;
pub mod buffer;
pub mod cockpit;
pub mod data;
pub mod modal;
pub mod event;
pub mod layout;
pub mod parser;
pub mod render;
pub mod style;
pub mod term;
pub mod terminal;
pub mod theme;
pub mod widgets;
pub mod width;

mod ansi;
mod reader;
mod tty;
mod width_data;
