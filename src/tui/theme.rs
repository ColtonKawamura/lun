//! The web board's palette, translated to the terminal.
//!
//! Every value here mirrors a CSS custom property in `static/index.html`
//! (`:root`): the same near-black page, card and border greys, the same
//! violet accent, and the same six status colors, so the TUI and the web
//! board read as one product.

use crate::tui::style::{Color, Modifier, Style};

/// Page background (`--bg`).
pub const BG: Color = Color::Rgb(10, 11, 14);
/// Header / panel background (`--bg-secondary`).
pub const BG_SECONDARY: Color = Color::Rgb(16, 17, 22);
/// Card background (`--bg-card`).
pub const BG_CARD: Color = Color::Rgb(23, 24, 29);
/// Hover / raised card and pill background (`--bg-tertiary`).
pub const BG_TERTIARY: Color = Color::Rgb(30, 31, 38);
/// Hairline border on the dark page.
pub const BORDER: Color = Color::Rgb(36, 37, 43);
/// Brighter border (card hover / focused card).
pub const BORDER_BRIGHT: Color = Color::Rgb(56, 57, 66);
/// Primary accent (`--accent`).
pub const ACCENT: Color = Color::Rgb(124, 92, 255);
/// Light accent (`--accent-light`).
pub const ACCENT_LIGHT: Color = Color::Rgb(167, 139, 250);
/// Body text (`--text`).
pub const TEXT: Color = Color::Rgb(231, 232, 236);
/// Muted text (`--text-muted`).
pub const MUTED: Color = Color::Rgb(138, 142, 153);
/// `--success`.
pub const SUCCESS: Color = Color::Rgb(52, 211, 153);
/// `--warning`.
pub const WARNING: Color = Color::Rgb(251, 191, 36);
/// `--danger`.
pub const DANGER: Color = Color::Rgb(248, 113, 113);
/// Tags on log entries (`--tag`).
pub const TAG: Color = Color::Rgb(251, 146, 60);
/// `planning` column color.
pub const PLANNING: Color = Color::Rgb(96, 165, 250);
/// `in-work` column color.
pub const IN_WORK: Color = Color::Rgb(56, 189, 248);
/// `review` column color.
pub const REVIEW: Color = Color::Rgb(192, 132, 252);
/// `waiting-on` column color.
pub const WAITING_ON: Color = WARNING;
/// `backlog` column color.
pub const BACKLOG: Color = Color::Rgb(148, 163, 184);
/// `closed` column color.
pub const CLOSED: Color = SUCCESS;

/// Violet accent — banner, section headers, prompt symbol.
pub const PURPLE: Color = ACCENT;
/// Light violet — separators and underlines.
pub const MAGENTA: Color = ACCENT_LIGHT;
/// Blue — command names and links.
pub const CYAN: Color = PLANNING;
/// Dim gray / muted white — hints and descriptions.
pub const DIM: Color = MUTED;
/// Soft lavender — IDs (T-00N, P-00N) and the scope badge.
pub const LAVENDER: Color = Color::Rgb(196, 181, 253);
/// Bright green — success and `done` tasks.
pub const DONE: Color = SUCCESS;
/// Bright red — errors.
pub const ERROR: Color = DANGER;
/// Teal-green — active projects.
pub const ACTIVE: Color = SUCCESS;
/// Muted slate — inactive projects.
pub const INACTIVE: Color = BACKLOG;
/// Amber — tasks waiting on people or an external process.
pub const WAITING: Color = WARNING;
/// Sky blue — an agent is working the card right now.
pub const WORKING: Color = IN_WORK;

/// The purple prompt symbol (`›`) used on the hint bar and palette prompt.
pub const PROMPT: &str = "\u{203a}";

/// Primary button: white text on the accent.
pub fn button_style() -> Style {
    Style::default().fg(Color::Rgb(255, 255, 255)).bg(ACCENT)
}

/// Quiet button (the web's `.btn-secondary`): light text on a raised grey.
pub fn button_secondary_style() -> Style {
    Style::default().fg(Color::Rgb(211, 213, 220)).bg(BG_TERTIARY)
}

/// Danger button (the web's `.btn-danger`): soft red on a dark red tint.
pub fn button_danger_style() -> Style {
    Style::default().fg(Color::Rgb(252, 165, 165)).bg(Color::Rgb(43, 27, 31))
}

/// The accent-tinted text used for the focused row or a selected tab.
pub fn accent_style() -> Style {
    Style::default().fg(ACCENT_LIGHT).add_modifier(Modifier::BOLD)
}

/// `planning` = blue, `in-work` = sky blue, `review` = violet, `waiting-on` =
/// amber, `backlog` = slate, `closed` = green. Accepts the column headings
/// ("Planning", ...) too.
pub fn status_color(status: &str) -> Color {
    match status.to_ascii_lowercase().as_str() {
        "planning" => PLANNING,
        "in-work" => WORKING,
        "review" => REVIEW,
        "waiting-on" => WAITING,
        "backlog" => INACTIVE,
        "closed" => DONE,
        _ => TEXT,
    }
}

/// Style for a status word in any view.
pub fn status_style(status: &str) -> Style {
    Style::default().fg(status_color(status))
}

/// `active` = teal-green, `inactive` = slate.
pub fn project_status_color(status: &str) -> Color {
    match status {
        "active" => ACTIVE,
        "inactive" => INACTIVE,
        _ => TEXT,
    }
}

/// Style for a project status word in any view.
pub fn project_status_style(status: &str) -> Style {
    Style::default().fg(project_status_color(status))
}

/// Section heading: bold violet.
pub fn heading_style() -> Style {
    Style::default().fg(PURPLE).add_modifier(Modifier::BOLD)
}

/// The selected row: the accent behind body text.
pub fn selected_style() -> Style {
    Style::default().bg(PURPLE).fg(TEXT)
}

/// The web card's priority badge colors: high = red, med = amber, low = grey.
pub fn priority_color(priority: &str) -> Color {
    match priority {
        "high" => DANGER,
        "med" => Color::Rgb(252, 211, 77),
        _ => MUTED,
    }
}

/// A 12% tint of `color` over `base`, for badge and pill fills.
pub fn tint(color: Color, base: Color) -> Color {
    let mix = |a: u8, b: u8| -> u8 { ((a as u16 * 12 + b as u16 * 88) / 100) as u8 };
    match (color, base) {
        (Color::Rgb(r, g, b), Color::Rgb(br, bg_, bb)) => {
            Color::Rgb(mix(r, br), mix(g, bg_), mix(b, bb))
        }
        _ => base,
    }
}

/// A deterministic color for a project's dot, mirroring the web board's
/// per-project hue: six hues keyed off the project key's hash.
pub fn project_color(key: &str) -> Color {
    const HUES: [Color; 6] = [
        Color::Rgb(96, 165, 250),  // blue
        Color::Rgb(52, 211, 153),  // green
        Color::Rgb(251, 191, 36),  // amber
        Color::Rgb(244, 114, 182), // pink
        Color::Rgb(167, 139, 250), // violet
        Color::Rgb(45, 212, 191),  // teal
    ];
    let mut h: u32 = 0;
    for b in key.bytes() {
        h = h.wrapping_mul(31).wrapping_add(b as u32);
    }
    HUES[(h as usize) % HUES.len()]
}
