//! The board cockpit: the TUI face of the web board.
//!
//! Same information architecture as `static/index.html`: a header bar (brand,
//! board directory, live dot, project picker, Board/List switch and the
//! New / Project buttons), the project title, the filter bar, six side-by-side
//! kanban columns of rounded cards, and the hint bar at the foot. The layout
//! is computed once per frame by [`layout`], which is also what hit-testing
//! uses, so the mouse and the painter can never disagree.

use crate::db::{Task, TASK_STATUSES};
use crate::tui::app::{App, FilterFocus, HeaderButton, Hit, HitAction, PickerKind};
use crate::tui::buffer::Buffer;
use crate::tui::layout::Rect;
use crate::tui::style::{Color, Modifier, Style};
use crate::tui::theme as t;
use crate::tui::width::str_width;

/// Column headings, left to right (the web board's `STATUS_LABELS`).
pub const COLUMN_NAMES: [&str; 6] = [
    "Planning",
    "In-Work",
    "Review",
    "Waiting-On",
    "Backlog",
    "Closed",
];

/// Gap between columns (the web board's 10px gap, one cell).
pub const GAP: u16 = 1;
/// Narrowest a column may get before the board scrolls sideways.
pub const MIN_COL: u16 = 24;

// ---------------------------------------------------------------------------
// Small painting helpers
// ---------------------------------------------------------------------------

/// Writes `text` at (`x`, `y`), clipped to `area`, and returns the column
/// after the last written cell.
pub fn put(buf: &mut Buffer, area: Rect, x: u16, y: u16, text: &str, style: Style) -> u16 {
    if y < area.top() || y >= area.bottom() {
        return x;
    }
    let mut cx = x;
    let mut used = 0usize;
    for ch in text.chars() {
        let w = str_width(ch.encode_utf8(&mut [0u8; 4]));
        if cx >= area.right() || cx + (w as u16) > area.right() {
            break;
        }
        if cx >= area.left() {
            let cell = buf.get_mut(cx, y);
            cell.set_char(ch).set_style(style);
            for k in 1..w as u16 {
                if cx + k < area.right() {
                    buf.get_mut(cx + k, y).set_skip(true);
                }
            }
        }
        cx += w as u16;
        used += w;
    }
    let _ = used;
    cx
}

/// Writes `text` and returns the column after it, ignoring the area (the
/// caller has already clipped it).
pub fn put_raw(buf: &mut Buffer, area: Rect, x: u16, y: u16, text: &str, style: Style) -> u16 {
    put(buf, area, x, y, text, style)
}

/// Fills `rect` with a style (background included).
pub fn fill(buf: &mut Buffer, rect: Rect, style: Style) {
    let clipped = buf.area().intersection(rect);
    for y in clipped.top()..clipped.bottom() {
        for x in clipped.left()..clipped.right() {
            buf.get_mut(x, y).set_symbol(" ").set_style(style);
        }
    }
}

/// A rounded box border around `rect`, with interior background `bg`.
pub fn draw_box(buf: &mut Buffer, rect: Rect, border: Color, bg: Color) {
    if rect.width < 2 || rect.height < 2 {
        return;
    }
    let style = Style::default().fg(border).bg(bg);
    let left = rect.left();
    let right = rect.right() - 1;
    let top = rect.top();
    let bottom = rect.bottom() - 1;
    put(buf, rect, left, top, "╭", style);
    for x in left + 1..right {
        put(buf, rect, x, top, "─", style);
    }
    put(buf, rect, right, top, "╮", style);
    put(buf, rect, left, bottom, "╰", style);
    for x in left + 1..right {
        put(buf, rect, x, bottom, "─", style);
    }
    put(buf, rect, right, bottom, "╯", style);
    for y in top + 1..bottom {
        put(buf, rect, left, y, "│", style);
        put(buf, rect, right, y, "│", style);
        for x in left + 1..right {
            buf.get_mut(x, y).set_symbol(" ").set_bg(bg);
        }
    }
}

/// Wraps `text` to `width` columns, at most `max_lines`; the last line gets
/// an ellipsis when the text did not fit.
pub fn wrap(text: &str, width: u16, max_lines: usize) -> Vec<String> {
    let width = width.max(1) as usize;
    if text.is_empty() || max_lines == 0 {
        return Vec::new();
    }
    let mut lines = wrap_all(text, width);
    if lines.len() > max_lines {
        // Only a real overflow gets the ellipsis; an exact fit is left alone.
        lines.truncate(max_lines);
        if let Some(last) = lines.last_mut() {
            while str_width(last) + 1 > width && last.pop().is_some() {}
            last.push('…');
        }
    }
    lines
}

fn wrap_all(text: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    let mut cur_w = 0usize;
    for word in text.split_whitespace() {
        let ww = str_width(word);
        let sep = usize::from(!cur.is_empty());
        if cur_w + sep + ww <= width {
            if sep == 1 {
                cur.push(' ');
                cur_w += 1;
            }
            cur.push_str(word);
            cur_w += ww;
        } else {
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
                cur_w = 0;
            }
            if ww > width {
                // Break a long token across lines.
                let mut rest = word.to_string();
                while !rest.is_empty() {
                    let mut take = String::new();
                    let mut take_w = 0usize;
                    for ch in rest.chars() {
                        let w = str_width(ch.encode_utf8(&mut [0u8; 4]));
                        if take_w + w > width {
                            break;
                        }
                        take.push(ch);
                        take_w += w;
                    }
                    if take.is_empty() {
                        break;
                    }
                    rest = rest[take.len()..].to_string();
                    if rest.is_empty() {
                        cur = take;
                        cur_w = take_w;
                    } else {
                        lines.push(take);
                    }
                }
            } else {
                cur = word.to_string();
                cur_w = ww;
            }
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// Truncates to `width` columns with an ellipsis.
pub fn truncate(text: &str, width: u16) -> String {
    let width = width as usize;
    if width == 0 {
        return String::new();
    }
    if str_width(text) <= width {
        return text.to_string();
    }
    let mut out = String::new();
    let mut w = 0usize;
    for ch in text.chars() {
        let cw = str_width(ch.encode_utf8(&mut [0u8; 4]));
        if w + cw + 1 > width {
            break;
        }
        out.push(ch);
        w += cw;
    }
    out.push('…');
    out
}

// ---------------------------------------------------------------------------
// Card content
// ---------------------------------------------------------------------------

/// One item of a card's meta row (key, badge or project dot).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaKind {
    Key,
    Priority,
    Scope,
    Project,
}

#[derive(Debug, Clone)]
pub struct MetaItem {
    pub text: String,
    pub kind: MetaKind,
    pub color: Color,
}

/// The lines painted inside one card, and their styles.
pub struct CardContent {
    pub title: Vec<String>,
    pub link: Option<String>,
    pub preview: Vec<String>,
    /// Width of the tag names that start the preview, painted in orange.
    pub preview_tags: u16,
    /// Meta items already wrapped into rows that fit the card.
    pub meta_rows: Vec<Vec<MetaItem>>,
    pub key: String,
    pub priority: String,
    pub scope: Option<String>,
    pub project: Option<(String, Color)>,
}

/// Everything a card shows: the title, the first link chip, the newest tagged
/// log line (or the newest one) as a commit preview, and the meta row (key,
/// priority, scope, project).
pub fn card_content(app: &App, task: &Task, inner_w: u16) -> CardContent {
    let title = wrap(&task.title, inner_w, 3);
    let mut link = None;
    if let Some(l) = app.data.links_for_task(task.id).first() {
        let label = if l.label.trim().is_empty() {
            l.uri.clone()
        } else {
            l.label.clone()
        };
        link = Some(format!("↗ {}", truncate(&label, inner_w.saturating_sub(4))));
    }
    let mut preview_tags = 0;
    let preview = match app.data.card_log_for_task(task.id) {
        Some(entry) => {
            let first = entry.message.lines().next().unwrap_or("").trim();
            let tags = entry.tags.join(" ");
            preview_tags = str_width(&tags) as u16;
            wrap(format!("{tags} {first}").trim(), inner_w, 2)
        }
        None => Vec::new(),
    };
    let project = app
        .data
        .project_for_task(task)
        .map(|p| (p.name.clone(), t::project_color(&p.project_key)));
    // Meta items, wrapped to the card width: key, priority, scope, project.
    let mut items: Vec<MetaItem> = Vec::new();
    items.push(MetaItem {
        text: task.task_key.clone(),
        kind: MetaKind::Key,
        color: t::MUTED,
    });
    items.push(MetaItem {
        text: format!(" {} ", task.priority),
        kind: MetaKind::Priority,
        color: t::priority_color(&task.priority),
    });
    if let Some(scope) = task.scope.clone().filter(|s| !s.trim().is_empty()) {
        items.push(MetaItem {
            text: format!(" {} ", truncate(&scope, 12)),
            kind: MetaKind::Scope,
            color: t::LAVENDER,
        });
    }
    if let Some((name, dot)) = &project {
        items.push(MetaItem {
            text: format!("● {}", truncate(name, 14)),
            kind: MetaKind::Project,
            color: *dot,
        });
    }
    let mut meta_rows: Vec<Vec<MetaItem>> = Vec::new();
    let mut row: Vec<MetaItem> = Vec::new();
    let mut used = 0u16;
    for item in items {
        let w = str_width(&item.text) as u16;
        let sep = if row.is_empty() { 0 } else { 1 };
        if !row.is_empty() && used + sep + w > inner_w {
            meta_rows.push(std::mem::take(&mut row));
            used = 0;
            if meta_rows.len() == 2 {
                break;
            }
        }
        used += if row.is_empty() { w } else { sep + w };
        row.push(item);
    }
    if !row.is_empty() && meta_rows.len() < 2 {
        meta_rows.push(row);
    }
    CardContent {
        title,
        link,
        preview,
        preview_tags,
        meta_rows,
        key: task.task_key.clone(),
        priority: task.priority.clone(),
        scope: task.scope.clone().filter(|s| !s.trim().is_empty()),
        project,
    }
}

/// The height of a card box for `content`.
pub fn card_height(content: &CardContent) -> u16 {
    let mut h = 2 + content.title.len() as u16; // borders + title
    if content.link.is_some() {
        h += 1;
    }
    h += content.preview.len() as u16;
    h += content.meta_rows.len().max(1) as u16;
    h.max(4)
}

// ---------------------------------------------------------------------------
// Layout
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CardGeom {
    /// Index into `app.data.tasks`.
    pub index: usize,
    pub key: String,
    /// The box's horizontal span and height; `top` is the (possibly
    /// negative, when scrolled past) first row.
    pub rect: Rect,
    pub top: i32,
}

#[derive(Debug, Clone)]
pub struct ColumnGeom {
    pub col: usize,
    pub rect: Rect,
    pub content: Rect,
    pub cards: Vec<CardGeom>,
}

#[derive(Debug, Clone)]
pub struct BoardLayout {
    pub area: Rect,
    pub header: Rect,
    pub rule_y: u16,
    pub title_y: u16,
    pub filter_y: u16,
    pub board: Rect,
    pub hint_y: u16,
    pub toast_y: u16,
    pub columns: Vec<ColumnGeom>,
    /// `(start, end)` of the visible column window.
    pub window: (usize, usize),
    pub scroll: [usize; 6],
}

/// Height of the chrome above the board (header, rule, title, filters, gap).
fn chrome_height(area: Rect) -> (bool, u16) {
    if area.height >= 16 {
        (true, 5)
    } else if area.height >= 9 {
        (false, 2)
    } else {
        (false, 1)
    }
}

/// The visible column window for `area` and the focused column.
pub fn visible_window(area: Rect, focus_col: usize) -> (usize, usize) {
    let n = 6usize;
    let w = area.width;
    let full = n as u16 * MIN_COL + (n as u16 - 1) * GAP;
    if w >= full {
        return (0, n);
    }
    let mut vis = ((w + GAP) / (MIN_COL + GAP)) as usize;
    vis = vis.clamp(1, n);
    let mut start = focus_col.saturating_sub(vis / 2);
    if start + vis > n {
        start = n - vis;
    }
    (start, start + vis)
}

/// Compute the cockpit geometry for one frame. `app.col_scroll` is the
/// per-column line offset; the caller keeps the active card visible before
/// painting (see `App::update_layout`).
pub fn layout(area: Rect, app: &App) -> BoardLayout {
    let (full_chrome, chrome) = chrome_height(area);
    let header = Rect::new(area.left(), area.top(), area.width, 1);
    let rule_y = area.top() + 1;
    let title_y = if full_chrome { area.top() + 2 } else { area.top() + 1 };
    let filter_y = if full_chrome { area.top() + 3 } else { rule_y };
    let board_top = area.top() + chrome;
    let hint_y = area.bottom().saturating_sub(1);
    let toast_y = hint_y.saturating_sub(1);
    let board_bottom = if area.height >= 6 { toast_y } else { hint_y };
    let board = Rect::new(
        area.left(),
        board_top.min(board_bottom),
        area.width,
        board_bottom.saturating_sub(board_top),
    );

    let (start, end) = visible_window(area, app.board_focus_col);
    let vis = end - start;
    let col_w = if vis == 0 {
        0
    } else {
        (area.width.saturating_sub((vis as u16 - 1) * GAP) / vis as u16).max(1)
    };

    let cols = app.column_tasks();
    let mut columns = Vec::new();
    for (i, col) in (start..end).enumerate() {
        let x = area.left() + i as u16 * (col_w + GAP);
        let rect = Rect::new(x, board.top(), col_w, board.height);
        let content = Rect::new(
            x + 1,
            board.top() + 1,
            col_w.saturating_sub(2),
            board.height.saturating_sub(2),
        );
        let inner_w = content.width.saturating_sub(4); // borders + one-cell side padding
        let mut cards = Vec::new();
        let mut y = content.top() as i32 - app.col_scroll[col] as i32;
        // The inline new-card box sits above the list, like the web's form.
        if app.new_card.as_ref().is_some_and(|n| n.status == col) {
            y += 3;
        }
        for &idx in &cols[col] {
            let Some(task) = app.data.tasks.get(idx) else {
                continue;
            };
            let c = card_content(app, task, inner_w);
            let h = card_height(&c);
            cards.push(CardGeom {
                index: idx,
                key: task.task_key.clone(),
                rect: Rect::new(content.left(), y.clamp(0, u16::MAX as i32) as u16, content.width, h),
                top: y,
            });
            y += h as i32;
        }
        columns.push(ColumnGeom {
            col,
            rect,
            content,
            cards,
        });
    }

    BoardLayout {
        area,
        header,
        rule_y,
        title_y,
        filter_y,
        board,
        hint_y,
        toast_y,
        columns,
        window: (start, end),
        scroll: app.col_scroll,
    }
}

/// Height in lines of one column's card stack (used to scroll).
pub fn column_stack_height(app: &App, col: usize, inner_w: u16) -> u16 {
    let cols = app.column_tasks();
    cols[col]
        .iter()
        .filter_map(|&idx| app.data.tasks.get(idx))
        .map(|task| card_height(&card_content(app, task, inner_w)))
        .sum()
}

// ---------------------------------------------------------------------------
// Painting: chrome
// ---------------------------------------------------------------------------

/// Paints the whole cockpit frame.
pub fn paint(buf: &mut Buffer, area: Rect, app: &App) {
    fill(buf, area, Style::default().bg(t::BG));
    let l = layout(area, app);
    paint_header(buf, &l, app);
    paint_rule(buf, &l, app);
    if l.title_y != area.top() + 1 {
        paint_title(buf, &l, app);
    }
    if l.filter_y > l.rule_y {
        paint_filters(buf, &l, app);
    }
    paint_board(buf, &l, app);
    paint_toast(buf, &l, app);
    paint_hints(buf, &l, app);
}

fn paint_rule(buf: &mut Buffer, l: &BoardLayout, _app: &App) {
    fill(
        buf,
        Rect::new(l.area.left(), l.rule_y, l.area.width, 1),
        Style::default().bg(t::BG),
    );
    for x in l.area.left()..l.area.right() {
        put(
            buf,
            l.area,
            x,
            l.rule_y,
            "─",
            Style::default().fg(t::BORDER).bg(t::BG),
        );
    }
}

fn paint_title(buf: &mut Buffer, l: &BoardLayout, app: &App) {
    fill(
        buf,
        Rect::new(l.area.left(), l.title_y, l.area.width, 1),
        Style::default().bg(t::BG),
    );
    let name = app.board_project_name();
    put(
        buf,
        l.area,
        l.area.left() + 1,
        l.title_y,
        &truncate(&name, l.area.width.saturating_sub(2)),
        Style::default()
            .fg(t::TEXT)
            .bg(t::BG)
            .add_modifier(Modifier::BOLD),
    );
}

fn paint_header(buf: &mut Buffer, l: &BoardLayout, app: &App) {
    let rect = l.header;
    fill(buf, rect, Style::default().bg(t::BG_SECONDARY));
    let mut x = rect.left() + 1;
    x = put(
        buf,
        rect,
        x,
        rect.top(),
        "●",
        Style::default().fg(t::ACCENT).bg(t::BG_SECONDARY),
    );
    x = put(
        buf,
        rect,
        x + 1,
        rect.top(),
        "lun",
        Style::default()
            .fg(t::TEXT)
            .bg(t::BG_SECONDARY)
            .add_modifier(Modifier::BOLD),
    );
    x += 1;
    // Board directory chip.
    let dir = app.data.repo_path.replace(
        std::env::var("HOME").as_deref().unwrap_or("~"),
        "~",
    );
    let chip = format!(" {} ", truncate(&dir, 30));
    x = paint_chip(
        buf,
        rect,
        x,
        rect.top(),
        &chip,
        Style::default().fg(t::MUTED).bg(t::BG_TERTIARY),
        false,
    );
    // Live dot.
    x += 1;
    let live_color = if app.live_fresh() {
        t::SUCCESS
    } else {
        t::WARNING
    };
    let _ = put(
        buf,
        rect,
        x,
        rect.top(),
        "●",
        Style::default().fg(live_color).bg(t::BG_SECONDARY),
    );

    // Right-aligned controls.
    let mut right = rect.right().saturating_sub(1);
    let btn = |width: u16, right: &mut u16, area: Rect, buf: &mut Buffer, text: &str, style: Style| {
        let w = str_width(text) as u16 + 2;
        if *right < area.left() + width {
            return;
        }
        *right = right.saturating_sub(w);
        let r = Rect::new(*right, area.top(), w, 1);
        fill(buf, r, style);
        put(buf, area, *right + 1, area.top(), text, style);
        *right = right.saturating_sub(1);
    };
    // Delete project (only with a project selected).
    if app.board_project.is_some() {
        btn(14, &mut right, rect, buf, "Delete project", t::button_danger_style());
    }
    btn(10, &mut right, rect, buf, "+ Project", t::button_secondary_style());
    btn(7, &mut right, rect, buf, "+ New", t::button_style());
    // Board / List segmented control.
    let list_active = app.list_view;
    let seg_w = 13u16.min(right.saturating_sub(rect.left()));
    if seg_w >= 13 {
        right = right.saturating_sub(seg_w + 1);
        let seg = Rect::new(right, rect.top(), seg_w, 1);
        fill(buf, seg, t::button_secondary_style());
        let board_style = if !list_active {
            Style::default().fg(t::TEXT).bg(t::BG_TERTIARY)
        } else {
            t::button_secondary_style()
        };
        put(buf, seg, seg.left(), seg.top(), " Board ", board_style);
        put(
            buf,
            seg,
            seg.left() + 7,
            seg.top(),
            " List ",
            if list_active { board_style } else { t::button_secondary_style() },
        );
    }
    // Project picker chip: `[ All Projects ▾ ]`, shrunk when tight.
    let name = app.board_project_name();
    let avail = right.saturating_sub(rect.left() + x + 2) as usize;
    let label = truncate(&name, avail.saturating_sub(5).max(4) as u16);
    let chip_text = format!(" {} ▾ ", label);
    paint_chip(
        buf,
        rect,
        x + 2,
        rect.top(),
        &chip_text,
        if app.picker.as_ref().is_some_and(|p| p.kind == PickerKind::Project) {
            t::button_style()
        } else {
            Style::default().fg(t::TEXT).bg(t::BG_TERTIARY)
        },
        false,
    );
}

fn paint_chip(
    buf: &mut Buffer,
    area: Rect,
    x: u16,
    y: u16,
    text: &str,
    style: Style,
    _focused: bool,
) -> u16 {
    let w = str_width(text) as u16;
    let rect = Rect::new(x, y, w, 1);
    fill(buf, rect, style);
    put(buf, area, x, y, text, style)
}

fn paint_filters(buf: &mut Buffer, l: &BoardLayout, app: &App) {
    let y = l.filter_y;
    fill(
        buf,
        Rect::new(l.area.left(), y, l.area.width, 1),
        Style::default().bg(t::BG),
    );
    let mut x = l.area.left() + 1;
    // Search box.
    let search_focus = app.filter_focus == Some(FilterFocus::Search);
    let search_w = 32u16.min(l.area.width.saturating_sub(20));
    if search_w >= 12 {
        let rect = Rect::new(x, y, search_w, 1);
        fill(
            buf,
            rect,
            if search_focus {
                Style::default().bg(t::BG_TERTIARY).fg(t::TEXT)
            } else {
                Style::default().bg(t::BG).fg(t::MUTED)
            },
        );
        let text = if app.filter_search.is_empty() {
            "⌕ Search tasks...".to_string()
        } else {
            format!("⌕ {}{}", app.filter_search, if search_focus { "▌" } else { "" })
        };
        put(
            buf,
            rect,
            x + 1,
            y,
            &truncate(&text, search_w.saturating_sub(2)),
            if search_focus {
                Style::default().fg(t::TEXT).bg(t::BG_TERTIARY)
            } else {
                Style::default().fg(t::MUTED).bg(t::BG)
            },
        );
        x += search_w + 1;
    }
    // Selects.
    let selects: [(FilterFocus, &str, &str); 3] = [
        (
            FilterFocus::Status,
            "All Statuses",
            app.filter_status.as_deref().unwrap_or("All Statuses"),
        ),
        (
            FilterFocus::Priority,
            "All Priorities",
            app.filter_priority.as_deref().unwrap_or("All Priorities"),
        ),
        (
            FilterFocus::Scope,
            "All Scopes",
            app.filter_scope.as_deref().unwrap_or("All Scopes"),
        ),
    ];
    for (focus, _all, value) in selects {
        let focused = app.filter_focus == Some(focus);
        let text = format!(" {} ▾ ", truncate(value, 14));
        let w = str_width(&text) as u16;
        if x + w > l.area.right() {
            break;
        }
        paint_chip(
            buf,
            l.area,
            x,
            y,
            &text,
            if focused {
                t::button_style()
            } else {
                Style::default().fg(t::TEXT).bg(t::BG_TERTIARY)
            },
            focused,
        );
        x += w + 1;
        if focused {
            // The filter focus ring: one accent rule under the chip.
        }
    }
    // Clear.
    if app.filters_active() {
        let text = " Clear (Esc) ";
        let w = str_width(text) as u16;
        if x + w <= l.area.right() {
            paint_chip(
                buf,
                l.area,
                x,
                y,
                text,
                t::button_secondary_style(),
                false,
            );
        }
    }
}

fn paint_toast(buf: &mut Buffer, l: &BoardLayout, app: &App) {
    // A live toast wins; otherwise the legacy `message` line still reaches
    // the board (palette commands set it), so nothing is silently dropped.
    let (text, is_error) = if let Some((text, _at)) = app.toast.as_ref() {
        if !app.toast_fresh() {
            return;
        }
        (text.clone(), false)
    } else if let Some((text, is_error)) = app.message.as_ref() {
        (text.clone(), *is_error)
    } else {
        return;
    };
    let y = l.toast_y;
    let rect = Rect::new(l.area.left() + 1, y, l.area.width.saturating_sub(2), 1);
    fill(buf, rect, Style::default().bg(t::BG_TERTIARY));
    put(
        buf,
        l.area,
        rect.left() + 1,
        y,
        &truncate(&text, rect.width.saturating_sub(2)),
        if is_error {
            Style::default().fg(t::ERROR).bg(t::BG_TERTIARY)
        } else {
            Style::default().fg(t::ACCENT_LIGHT).bg(t::BG_TERTIARY)
        },
    );
}

/// The hint bar: keys in accent, labels muted — the web board's footer.
pub fn hint_segments(list_view: bool) -> Vec<(&'static str, &'static str)> {
    if list_view {
        vec![
            ("j/k", "move"),
            ("Enter", "detail"),
            ("a", "new"),
            ("x", "archive"),
            ("f", "filter"),
            ("g b", "board"),
            ("/", "palette"),
            ("?", "help"),
        ]
    } else {
        vec![
            ("j/k", "move"),
            ("h/l", "columns"),
            ("space h/l", "status"),
            ("space d", "close"),
            ("u", "undo"),
            ("Enter", "detail"),
            ("a", "new"),
            ("x", "archive"),
            ("f", "filter"),
            ("/", "palette"),
            ("?", "help"),
        ]
    }
}

fn paint_hints(buf: &mut Buffer, l: &BoardLayout, app: &App) {
    let y = l.hint_y;
    let rect = Rect::new(l.area.left(), y, l.area.width, 1);
    fill(buf, rect, Style::default().bg(t::BG_SECONDARY));
    let mut x = l.area.left() + 1;
    for (key, label) in hint_segments(app.list_view) {
        if x >= l.area.right() {
            break;
        }
        let k = format!("{key}");
        let next = put(
            buf,
            l.area,
            x,
            y,
            &k,
            Style::default()
                .fg(t::ACCENT_LIGHT)
                .bg(t::BG_SECONDARY)
                .add_modifier(Modifier::BOLD),
        );
        x = next;
        if x >= l.area.right() {
            break;
        }
        x = put(
            buf,
            l.area,
            x,
            y,
            " ",
            Style::default().bg(t::BG_SECONDARY),
        );
        let next = put(
            buf,
            l.area,
            x,
            y,
            label,
            Style::default().fg(t::MUTED).bg(t::BG_SECONDARY),
        );
        x = next + 2;
    }
}

// ---------------------------------------------------------------------------
// Painting: the board
// ---------------------------------------------------------------------------

fn paint_board(buf: &mut Buffer, l: &BoardLayout, app: &App) {
    let cols = app.column_tasks();
    for column in &l.columns {
        let status = TASK_STATUSES[column.col];
        let color = t::status_color(status);
        draw_box(buf, column.rect, t::BORDER, t::BG_SECONDARY);
        // Header embedded in the top border: dot, name, count pill.
        let y = column.rect.top();
        let mut x = column.rect.left() + 1;
        x = put(
            buf,
            column.rect,
            x,
            y,
            " ",
            Style::default().bg(t::BG_SECONDARY),
        );
        x = put(
            buf,
            column.rect,
            x,
            y,
            "●",
            Style::default().fg(color).bg(t::BG_SECONDARY),
        );
        x = put(
            buf,
            column.rect,
            x,
            y,
            " ",
            Style::default().bg(t::BG_SECONDARY),
        );
        x = put(
            buf,
            column.rect,
            x,
            y,
            &COLUMN_NAMES[column.col].to_uppercase(),
            Style::default()
                .fg(t::MUTED)
                .bg(t::BG_SECONDARY)
                .add_modifier(Modifier::BOLD),
        );
        x = put(
            buf,
            column.rect,
            x,
            y,
            " ",
            Style::default().bg(t::BG_SECONDARY),
        );
        let count = cols[column.col].len();
        let pill = format!(" {count} ");
        let pill_w = str_width(&pill) as u16;
        if column.rect.width > pill_w + 4 {
            let px = column.rect.right().saturating_sub(pill_w + 2);
            if px > x + 1 {
                fill(
                    buf,
                    Rect::new(px, y, pill_w, 1),
                    Style::default().fg(t::MUTED).bg(t::BG_TERTIARY),
                );
                put(
                    buf,
                    column.rect,
                    px,
                    y,
                    &pill,
                    Style::default().fg(t::MUTED).bg(t::BG_TERTIARY),
                );
            }
        }
        // Empty state.
        if cols[column.col].is_empty()
            && !app
                .new_card
                .as_ref()
                .is_some_and(|n| n.status == column.col)
        {
            put(
                buf,
                column.rect,
                column.content.left() + 1,
                column.content.top(),
                "Nothing here",
                Style::default().fg(t::BORDER).bg(t::BG_SECONDARY),
            );
        }
        // Inline new-card box (the web's `a`): a card-shaped input at the top.
        if let Some(draft) = app
            .new_card
            .as_ref()
            .filter(|n| n.status == column.col)
        {
            let top = (column.content.top() as i32 - app.col_scroll[column.col] as i32)
                .clamp(column.content.top() as i32, column.content.bottom() as i32) as u16;
            let box_rect = Rect::new(
                column.content.left(),
                top,
                column.content.width,
                3.min(column.content.bottom().saturating_sub(top)),
            );
            draw_box(buf, box_rect, t::ACCENT, t::BG_CARD);
            let inner = Rect::new(
                box_rect.left() + 2,
                top + 1,
                box_rect.width.saturating_sub(4),
                1,
            );
            let text = if draft.title.is_empty() {
                "New task title…".to_string()
            } else {
                format!("{}▌", draft.title)
            };
            put(
                buf,
                inner,
                inner.left(),
                top + 1,
                &truncate(&text, inner.width.saturating_sub(1)),
                if draft.title.is_empty() {
                    Style::default().fg(t::MUTED).bg(t::BG_CARD)
                } else {
                    Style::default().fg(t::TEXT).bg(t::BG_CARD)
                },
            );
        }
        // Cards, clipped to the column's content area. The draft box owns its
        // three rows, so scrolled cards never paint over it.
        let draft_top = app
            .new_card
            .as_ref()
            .filter(|n| n.status == column.col)
            .map(|_| {
                (column.content.top() as i32 - app.col_scroll[column.col] as i32)
                    .clamp(column.content.top() as i32, column.content.bottom() as i32)
            });
        for card in &column.cards {
            let Some(task) = app.data.tasks.get(card.index) else {
                continue;
            };
            let inner_w = column.content.width.saturating_sub(4);
            let content = card_content(app, task, inner_w);
            for line in 0..card_height(&content) {
                let y = card.top + line as i32;
                if y < column.content.top() as i32 || y >= column.content.bottom() as i32 {
                    continue;
                }
                if draft_top.is_some_and(|top| y >= top && y < top + 3) {
                    continue;
                }
                let visible = Rect::new(column.content.left(), y as u16, column.content.width, 1);
                paint_card_row(buf, visible, card, &content, line, app);
            }
        }
    }
}

/// Paints one row of a card box.
fn paint_card_row(
    buf: &mut Buffer,
    row: Rect,
    card: &CardGeom,
    content: &CardContent,
    line: u16,
    app: &App,
) {
    let active = app.active_card.as_deref() == Some(card.key.as_str());
    let bg = if active { t::BG_TERTIARY } else { t::BG_CARD };
    let border = if active { t::ACCENT } else { t::BORDER };
    let h = card_height(content);
    let last = h.saturating_sub(1);
    let bstyle = Style::default().fg(border).bg(bg);
    if line == 0 {
        put(buf, row, row.left(), row.top(), "╭", bstyle);
        for x in row.left() + 1..row.right().saturating_sub(1) {
            put(buf, row, x, row.top(), "─", bstyle);
        }
        put(buf, row, row.right().saturating_sub(1), row.top(), "╮", bstyle);
        return;
    }
    if line == last {
        put(buf, row, row.left(), row.top(), "╰", bstyle);
        for x in row.left() + 1..row.right().saturating_sub(1) {
            put(buf, row, x, row.top(), "─", bstyle);
        }
        put(buf, row, row.right().saturating_sub(1), row.top(), "╯", bstyle);
        return;
    }
    // Side borders and interior background.
    put(buf, row, row.left(), row.top(), "│", bstyle);
    put(buf, row, row.right().saturating_sub(1), row.top(), "│", bstyle);
    for x in row.left() + 1..row.right().saturating_sub(1) {
        buf.get_mut(x, row.top()).set_symbol(" ").set_bg(bg);
    }
    let inner = Rect::new(
        row.left() + 1,
        row.top(),
        row.width.saturating_sub(2),
        1,
    );
    let x = inner.left() + 1;
    let width = inner.width.saturating_sub(2);
    let y = row.top();
    let mut cursor = 1u16; // content line index (after the top border)
    // Title.
    for title_line in &content.title {
        if cursor == line {
            put(
                buf,
                inner,
                x,
                y,
                &truncate(title_line, width),
                Style::default().fg(t::TEXT).bg(bg),
            );
            return;
        }
        cursor += 1;
    }
    // Link chip.
    if let Some(link) = &content.link {
        if cursor == line {
            let text = truncate(link, width);
            let w = str_width(&text) as u16;
            fill(
                buf,
                Rect::new(x, y, w.min(width), 1),
                Style::default().fg(t::MUTED).bg(t::tint(t::ACCENT_LIGHT, bg)),
            );
            put(
                buf,
                inner,
                x,
                y,
                &text,
                Style::default().fg(t::MUTED).bg(t::tint(t::ACCENT_LIGHT, bg)),
            );
            return;
        }
        cursor += 1;
    }
    // Commit preview.
    for (i, preview_line) in content.preview.iter().enumerate() {
        if cursor == line {
            put(
                buf,
                inner,
                x,
                y,
                &truncate(preview_line, width),
                Style::default().fg(t::MUTED).bg(bg),
            );
            if i == 0 {
                for tx in x..x + content.preview_tags.min(width) {
                    buf.get_mut(tx, y).set_fg(t::TAG);
                }
            }
            return;
        }
        cursor += 1;
    }
    // Meta rows: key, priority pill, scope pill, project dot + name,
    // wrapped one or two rows deep.
    let meta_start = cursor;
    for (ri, row) in content.meta_rows.iter().enumerate() {
        if cursor == line {
            let mut mx = x;
            for item in row {
                let w = str_width(&item.text) as u16;
                if mx + w > x + width {
                    break;
                }
                if item.kind == MetaKind::Priority {
                    fill(
                        buf,
                        Rect::new(mx, y, w, 1),
                        Style::default().fg(item.color).bg(t::tint(item.color, bg)),
                    );
                    put(
                        buf,
                        inner,
                        mx,
                        y,
                        &item.text,
                        Style::default().fg(item.color).bg(t::tint(item.color, bg)),
                    );
                } else if item.kind == MetaKind::Scope {
                    fill(
                        buf,
                        Rect::new(mx, y, w, 1),
                        Style::default().fg(item.color).bg(t::tint(t::ACCENT_LIGHT, bg)),
                    );
                    put(
                        buf,
                        inner,
                        mx,
                        y,
                        &item.text,
                        Style::default().fg(item.color).bg(t::tint(t::ACCENT_LIGHT, bg)),
                    );
                } else if item.kind == MetaKind::Project {
                    // The dot takes the project color, the name stays muted.
                    let (dot, name) = match item.text.split_once(' ') {
                        Some((d, n)) => (d, n),
                        None => ("●", item.text.as_str()),
                    };
                    mx = put(
                        buf,
                        inner,
                        mx,
                        y,
                        dot,
                        Style::default().fg(item.color).bg(bg),
                    );
                    put(
                        buf,
                        inner,
                        mx + 1,
                        y,
                        name,
                        Style::default().fg(t::MUTED).bg(bg),
                    );
                } else {
                    put(
                        buf,
                        inner,
                        mx,
                        y,
                        &item.text,
                        Style::default().fg(item.color).bg(bg),
                    );
                }
                mx += w + 1;
            }
            return;
        }
        cursor += 1;
    }
    let _ = meta_start;

}

// ---------------------------------------------------------------------------
// Painting: the list view
// ---------------------------------------------------------------------------

pub fn paint_list(buf: &mut Buffer, area: Rect, app: &App) {
    let l = layout(area, app);
    paint_header(buf, &l, app);
    paint_rule(buf, &l, app);
    if l.title_y != area.top() + 1 {
        paint_title(buf, &l, app);
    }
    if l.filter_y > l.rule_y {
        paint_filters(buf, &l, app);
    }
    let body = l.board;
    fill(buf, body, Style::default().bg(t::BG));
    if body.height >= 2 {
        let head = Rect::new(body.left(), body.top(), body.width, 1);
        fill(buf, head, Style::default().bg(t::BG_SECONDARY));
        let cols = list_columns(body.width);
        for (label, x, w) in [
            ("KEY", cols.0, 7u16),
            ("STATUS", cols.1, 11),
            ("PRI", cols.2, 5),
            ("TITLE", cols.3, cols.4),
            ("PROJECT", cols.4, 18),
            ("UPDATED", cols.5, 10),
        ] {
            put(
                buf,
                body,
                x,
                body.top(),
                &truncate(label, w),
                Style::default()
                    .fg(t::MUTED)
                    .bg(t::BG_SECONDARY)
                    .add_modifier(Modifier::BOLD),
            );
        }
        let rows = app.filtered_task_indices();
        let start = app.list_scroll;
        let mut y = body.top() + 1;
        for (n, &idx) in rows.iter().enumerate().skip(start) {
            if y >= body.bottom() {
                break;
            }
            let Some(task) = app.data.tasks.get(idx) else {
                continue;
            };
            let active = app.active_card.as_deref() == Some(task.task_key.as_str());
            let bg = if active { t::BG_TERTIARY } else if n % 2 == 0 { t::BG } else { t::BG_SECONDARY };
            let row = Rect::new(body.left(), y, body.width, 1);
            fill(buf, row, Style::default().bg(bg));
            if active {
                put(buf, body, body.left(), y, "▌", Style::default().fg(t::ACCENT).bg(bg));
            }
            let cols = list_columns(body.width);
            put(
                buf,
                body,
                cols.0,
                y,
                &task.task_key,
                Style::default().fg(t::LAVENDER).bg(bg),
            );
            put(
                buf,
                body,
                cols.1,
                y,
                &truncate(&crate::cli::status_name(&task.status), 11),
                Style::default().fg(t::status_color(&task.status)).bg(bg),
            );
            put(
                buf,
                body,
                cols.2,
                y,
                &truncate(&task.priority, 5),
                Style::default().fg(t::priority_color(&task.priority)).bg(bg),
            );
            put(
                buf,
                body,
                cols.3,
                y,
                &truncate(&task.title, cols.4.saturating_sub(cols.3 + 1)),
                Style::default().fg(t::TEXT).bg(bg),
            );
            let project = app
                .data
                .project_for_task(task)
                .map(|p| p.name.clone())
                .unwrap_or_default();
            put(
                buf,
                body,
                cols.4,
                y,
                &truncate(&project, 18),
                Style::default().fg(t::MUTED).bg(bg),
            );
            put(
                buf,
                body,
                cols.5,
                y,
                &truncate(&crate::cli::display_ts(&task.updated_at), 10),
                Style::default().fg(t::MUTED).bg(bg),
            );
            y += 1;
        }
        if rows.is_empty() {
            put(
                buf,
                body,
                body.left() + 2,
                body.top() + 1,
                "No tasks match the filters",
                Style::default().fg(t::MUTED).bg(t::BG),
            );
        }
    }
    paint_toast(buf, &l, app);
    paint_hints(buf, &l, app);
}

/// (key, status, priority, title, project, updated) x positions.
fn list_columns(width: u16) -> (u16, u16, u16, u16, u16, u16) {
    let x0 = 2u16;
    let key = x0;
    let status = key + 8;
    let pri = status + 12;
    let title = pri + 5;
    let project = width.saturating_sub(30);
    let updated = width.saturating_sub(11);
    (key, status, pri, title, project, updated)
}

// ---------------------------------------------------------------------------
// Hit testing
// ---------------------------------------------------------------------------

/// Recompute the clickable regions for the current frame.
pub fn hits(area: Rect, app: &App) -> Vec<Hit> {
    let mut out = Vec::new();
    let l = layout(area, app);
    // Header buttons, right-aligned exactly like paint_header.
    let rect = l.header;
    let mut right = rect.right().saturating_sub(1);
    if app.board_project.is_some() {
        let w = 16;
        if right >= rect.left() + w {
            right -= w;
            out.push(Hit {
                rect: Rect::new(right, rect.top(), w, 1),
                action: HitAction::Header(HeaderButton::DeleteProject),
            });
            right = right.saturating_sub(1);
        }
    }
    for (w, action) in [
        (12u16, HeaderButton::NewProject),
        (9, HeaderButton::NewCard),
        (13, HeaderButton::List),
    ] {
        if right >= rect.left() + w {
            right -= w;
            out.push(Hit {
                rect: Rect::new(right, rect.top(), w, 1),
                action: HitAction::Header(action),
            });
            right = right.saturating_sub(1);
        }
    }
    // The project chip, clipped so it never covers the buttons on narrow
    // terminals (the picker is pushed last and wins overlaps).
    let chip_left = rect.left() + 3;
    let chip_right = right.min(rect.right());
    if chip_right > chip_left + 1 {
        out.push(Hit {
            rect: Rect::new(chip_left, rect.top(), chip_right - chip_left, 1),
            action: HitAction::Header(HeaderButton::ProjectPicker),
        });
    }
    // Filter widgets.
    if l.filter_y > l.rule_y {
        let y = l.filter_y;
        let mut x = area.left() + 1;
        out.push(Hit {
            rect: Rect::new(x, y, 32, 1),
            action: HitAction::Filter(FilterFocus::Search),
        });
        x += 33;
        for (focus, w) in [
            (FilterFocus::Status, 16u16),
            (FilterFocus::Priority, 16),
            (FilterFocus::Scope, 14),
        ] {
            out.push(Hit {
                rect: Rect::new(x, y, w, 1),
                action: HitAction::Filter(focus),
            });
            x += w + 1;
        }
    }
    // Columns and cards.
    if app.list_view {
        let rows = app.filtered_task_indices();
        let body = l.board;
        let start = app.list_scroll;
        let mut y = body.top() + 1;
        for &idx in rows.iter().skip(start) {
            if y >= body.bottom() {
                break;
            }
            out.push(Hit {
                rect: Rect::new(body.left(), y, body.width, 1),
                action: HitAction::Task(idx),
            });
            y += 1;
        }
    } else {
        for column in &l.columns {
            out.push(Hit {
                rect: column.rect,
                action: HitAction::Column(column.col),
            });
            for card in &column.cards {
                // Measure against the card's true i32 top so a card scrolled
                // fully above the column cannot claim the top rows.
                let top = card.top.max(column.content.top() as i32);
                let bottom = (card.top + card.rect.height as i32)
                    .min(column.content.bottom() as i32);
                if bottom > top {
                    out.push(Hit {
                        rect: Rect::new(
                            column.content.left(),
                            top as u16,
                            column.content.width,
                            (bottom - top) as u16,
                        ),
                        action: HitAction::Task(card.index),
                    });
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Overlays: picker, help, delete dialog
// ---------------------------------------------------------------------------

/// A centered overlay box, at most the frame minus a one-cell margin.
pub fn overlay_rect(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width.saturating_sub(2)).max(4);
    let h = h.min(area.height.saturating_sub(2)).max(3);
    Rect::new(
        area.left() + (area.width.saturating_sub(w)) / 2,
        area.top() + (area.height.saturating_sub(h)) / 2,
        w,
        h,
    )
}

pub fn paint_picker(buf: &mut Buffer, area: Rect, app: &App) {
    let Some(p) = app.picker.as_ref() else {
        return;
    };
    let items = app.picker_items();
    let finder = matches!(
        p.kind,
        PickerKind::TaskFinder | PickerKind::TextFinder
    );
    let h = (items.len() as u16 + 5)
        .min(area.height.saturating_sub(2))
        .max(5);
    let rect = overlay_rect(area, if finder { 76 } else { 46 }, h);
    fill(buf, rect, Style::default().bg(t::BG_CARD));
    draw_box(buf, rect, t::BORDER_BRIGHT, t::BG_CARD);
    put(
        buf,
        rect,
        rect.left() + 2,
        rect.top(),
        &format!(" {} ", p.title),
        Style::default()
            .fg(t::TEXT)
            .bg(t::BG_CARD)
            .add_modifier(Modifier::BOLD),
    );
    // The typed query is always visible: a picker that filters unseen is a
    // guess. The block cursor marks the insertion point.
    let query_y = rect.top() + 1;
    let query_style = if p.query.is_empty() {
        Style::default().fg(t::MUTED).bg(t::BG_CARD)
    } else {
        Style::default().fg(t::TEXT).bg(t::BG_CARD)
    };
    let shown = if p.query.is_empty() {
        "type to filter".to_string()
    } else {
        p.query.clone()
    };
    put(
        buf,
        rect,
        rect.left() + 2,
        query_y,
        &truncate(&format!("> {shown}▌"), rect.width.saturating_sub(4)),
        query_style,
    );
    let body = Rect::new(rect.left() + 1, rect.top() + 2, rect.width - 2, rect.height - 4);
    let footer_y = rect.bottom() - 2;
    let scroll = if p.selected >= body.height as usize {
        p.selected - body.height as usize + 1
    } else {
        0
    };
    for (i, (label, _value)) in items.iter().enumerate().skip(scroll) {
        let y = body.top() + (i - scroll) as u16;
        if y >= body.bottom() {
            break;
        }
        let selected = i == p.selected;
        let row = Rect::new(body.left(), y, body.width, 1);
        fill(
            buf,
            row,
            if selected {
                Style::default().bg(t::BG_TERTIARY)
            } else {
                Style::default().bg(t::BG_CARD)
            },
        );
        put(
            buf,
            body,
            body.left() + 1,
            y,
            &truncate(label, body.width.saturating_sub(2)),
            if selected {
                Style::default()
                    .fg(t::ACCENT_LIGHT)
                    .bg(t::BG_TERTIARY)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(t::TEXT).bg(t::BG_CARD)
            },
        );
    }
    if items.is_empty() {
        let hint = match p.kind {
            PickerKind::TextFinder if p.query.trim().is_empty() => {
                "Type to search notes, logs, links and files"
            }
            PickerKind::TaskFinder | PickerKind::TextFinder => "No matching cards",
            _ => "",
        };
        if !hint.is_empty() {
            put(
                buf,
                body,
                body.left() + 1,
                body.top(),
                &truncate(hint, body.width.saturating_sub(2)),
                Style::default().fg(t::MUTED).bg(t::BG_CARD),
            );
        }
    }
    put(
        buf,
        rect,
        rect.left() + 2,
        footer_y,
        "enter select · esc cancel",
        Style::default().fg(t::MUTED).bg(t::BG_CARD),
    );
}

pub fn paint_help(buf: &mut Buffer, area: Rect, app: &App) {
    let rect = overlay_rect(area, 88, 32);
    fill(buf, rect, Style::default().bg(t::BG_CARD));
    draw_box(buf, rect, t::BORDER_BRIGHT, t::BG_CARD);
    put(
        buf,
        rect,
        rect.left() + 2,
        rect.top(),
        " Keyboard Shortcuts ",
        Style::default()
            .fg(t::TEXT)
            .bg(t::BG_CARD)
            .add_modifier(Modifier::BOLD),
    );
    let table: &[(&str, &str)] = &[
        ("j / ↓", "Move down (across board)"),
        ("k / ↑", "Move up (across board)"),
        ("h", "Focus previous column"),
        ("l", "Focus next column"),
        ("Space h / Space l", "Move card one column left / right"),
        ("Space d", "Move card straight to Closed"),
        ("u", "Undo the last card move"),
        ("Enter", "Open card detail · expand a section"),
        ("Ctrl+L", "Open first link on the selected card"),
        ("Space c p", "Copy the selected card's task key"),
        ("Space f f", "Find a card by title (live fuzzy picker)"),
        ("Space f g", "Find text inside a card (notes, logs, links, files)"),
        ("a", "New card in the focused column"),
        ("x", "Archive task (Undo toast)"),
        ("f", "Toggle filters"),
        ("g p", "Cycle projects"),
        ("g d", "Delete the selected project"),
        ("g b", "Board view"),
        ("g l", "List view"),
        ("gg / G", "First / last card"),
        ("/", "Command palette"),
        ("?", "Help (this)"),
        ("Esc", "Collapse · close modal · clear filters · exit input"),
        ("e / i", "Edit notes in the task window"),
        ("Ctrl+S", "Save the task (from the task window)"),
    ];
    let body = Rect::new(rect.left() + 2, rect.top() + 2, rect.width - 4, rect.height - 4);
    let mut y = body.top();
    for (key, label) in table {
        if y >= body.bottom() {
            break;
        }
        put(
            buf,
            body,
            body.left(),
            y,
            &format!("{key:<20}"),
            Style::default()
                .fg(t::ACCENT_LIGHT)
                .bg(t::BG_CARD)
                .add_modifier(Modifier::BOLD),
        );
        put(
            buf,
            body,
            body.left() + 20,
            y,
            label,
            Style::default().fg(t::TEXT).bg(t::BG_CARD),
        );
        y += 1;
    }
    put(
        buf,
        rect,
        rect.left() + 2,
        rect.bottom().saturating_sub(2),
        "esc close",
        Style::default().fg(t::MUTED).bg(t::BG_CARD),
    );
    let _ = app;
}

pub fn paint_delete_dialog(buf: &mut Buffer, area: Rect, app: &App) {
    let Some(d) = app.delete_dialog.as_ref() else {
        return;
    };
    let rect = overlay_rect(area, 70, 16);
    fill(buf, rect, Style::default().bg(t::BG_CARD));
    draw_box(buf, rect, t::BORDER_BRIGHT, t::BG_CARD);
    put(
        buf,
        rect,
        rect.left() + 2,
        rect.top(),
        &format!(" {} ", d.title),
        Style::default()
            .fg(t::TEXT)
            .bg(t::BG_CARD)
            .add_modifier(Modifier::BOLD),
    );
    let body = Rect::new(rect.left() + 2, rect.top() + 2, rect.width - 4, rect.height - 4);
    let mut y = body.top();
    for line in wrap(&d.summary, body.width, 4) {
        if y >= body.bottom() {
            break;
        }
        put(
            buf,
            body,
            body.left(),
            y,
            &line,
            Style::default().fg(t::TEXT).bg(t::BG_CARD),
        );
        y += 1;
    }
    y += 1;
    for (i, opt) in d.options.iter().enumerate() {
        if y >= body.bottom() {
            break;
        }
        let selected = i == d.selected;
        put(
            buf,
            body,
            body.left(),
            y,
            &if selected { "▸ " } else { "  " },
            Style::default().fg(t::ACCENT).bg(t::BG_CARD),
        );
        put(
            buf,
            body,
            body.left() + 2,
            y,
            &truncate(opt, body.width.saturating_sub(2)),
            if selected {
                Style::default()
                    .fg(t::ACCENT_LIGHT)
                    .bg(t::BG_CARD)
                    .add_modifier(Modifier::BOLD)
            } else if opt.starts_with("Delete") {
                Style::default().fg(t::DANGER).bg(t::BG_CARD)
            } else {
                Style::default().fg(t::TEXT).bg(t::BG_CARD)
            },
        );
        y += 1;
    }
    put(
        buf,
        rect,
        rect.left() + 2,
        rect.bottom().saturating_sub(2),
        "j/k choose · enter confirm · esc cancel",
        Style::default().fg(t::MUTED).bg(t::BG_CARD),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_exact_fit_keeps_every_character() {
        assert_eq!(wrap("hello world", 5, 2), vec!["hello", "world"]);
        assert_eq!(wrap("aa bb", 2, 2), vec!["aa", "bb"]);
        assert_eq!(wrap("one two", 7, 2), vec!["one two"]);
    }

    #[test]
    fn wrap_only_marks_a_real_overflow() {
        let lines = wrap("one two three four", 7, 2);
        assert_eq!(lines.len(), 2);
        assert!(lines[1].ends_with('…'), "{lines:?}");
        let long = wrap("abcdefghij", 4, 2);
        assert_eq!(long.len(), 2);
        assert!(long[1].ends_with('…'), "{long:?}");
    }

    #[test]
    fn card_text_fits_the_painted_width() {
        // A card's inner text area is its content width minus borders and the
        // one-cell side padding, in both wrapping and painting.
        for col_w in 12u16..60 {
            let content_w = col_w.saturating_sub(2);
            let text_w = content_w.saturating_sub(4);
            let line = wrap("a title made of several words", text_w, 3);
            for l in line {
                assert!(str_width(&l) <= text_w as usize, "col_w={col_w} l={l}");
                assert_eq!(truncate(&l, text_w), l, "col_w={col_w} l={l}");
            }
        }
    }
}
