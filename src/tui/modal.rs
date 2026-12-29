//! The task window: the terminal twin of the web board's task modal.
//!
//! Same header (`T-key — title`), the same sections in the same order —
//! Details, Links, Notes, Attachments, Logs, PRs — with the same collapsed
//! defaults, and the same footer actions (Save, Close task, Delete task).

use crate::db::Task;
use crate::tui::app::{App, ModalField, ModalSection, ModalStop};
use crate::tui::buffer::Buffer;
use crate::tui::cockpit::{draw_box, fill, put, truncate, wrap};
use crate::tui::layout::Rect;
use crate::tui::style::{Color, Modifier, Style};
use crate::tui::theme as t;
use crate::tui::width::str_width;

/// The section titles, in the web modal's order.
pub const SECTION_NAMES: [&str; 6] = [
    "Details",
    "Links",
    "Notes",
    "Attachments",
    "Logs",
    "PRs",
];

/// The web modal's collapsed defaults: Details, Links, Attachments and PRs
/// start collapsed; Notes and Logs stay open.
pub const DEFAULT_COLLAPSED: [bool; 6] = [true, true, false, true, false, true];

#[derive(Debug, Clone)]
pub enum RowKind {
    Section(usize),
    Field(ModalField),
    NoteLine(usize),
    LinkRow(usize),
    AddLinkLabel,
    AddLinkUri,
    AttachmentRow(usize),
    LogRow(usize),
    LogCompose,
    PrRow(usize),
    Blank,
}

#[derive(Debug, Clone)]
pub struct Row {
    pub kind: RowKind,
    /// Row offset from the top of the modal body.
    pub offset: u16,
}

#[derive(Debug, Clone)]
pub struct ModalLayout {
    pub rect: Rect,
    pub header: Rect,
    pub body: Rect,
    pub footer: Rect,
}

pub fn layout(area: Rect, _app: &App) -> ModalLayout {
    let w = 100u16
        .min(area.width.saturating_sub(2))
        .max(20)
        .min(area.width);
    let h = 46u16
        .min(area.height.saturating_sub(2))
        .max(8)
        .min(area.height);
    let rect = Rect::new(
        area.left() + (area.width.saturating_sub(w)) / 2,
        area.top() + (area.height.saturating_sub(h)) / 2,
        w,
        h,
    );
    let header = Rect::new(rect.left() + 1, rect.top() + 1, rect.width - 2, 1);
    let footer = Rect::new(rect.left() + 1, rect.bottom() - 2, rect.width - 2, 1);
    let body = Rect::new(
        rect.left() + 1,
        rect.top() + 3,
        rect.width - 2,
        rect.height.saturating_sub(5),
    );
    ModalLayout {
        rect,
        header,
        body,
        footer,
    }
}

/// The list of rows the modal body shows for the current state.
pub fn rows(app: &App, task: &Task) -> Vec<Row> {
    let Some(modal) = app.modal.as_ref() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut push = |kind: RowKind, out: &mut Vec<Row>| {
        let offset = out.len() as u16;
        out.push(Row { kind, offset });
    };
    // Details
    push(RowKind::Section(ModalSection::Details as usize), &mut out);
    if !modal.collapsed[ModalSection::Details as usize] {
        for f in ModalField::ALL {
            push(RowKind::Field(f), &mut out);
        }
    }
    // Links
    push(RowKind::Section(ModalSection::Links as usize), &mut out);
    if !modal.collapsed[ModalSection::Links as usize] {
        for (i, _) in app.data.links_for_task(task.id).iter().enumerate() {
            push(RowKind::LinkRow(i), &mut out);
        }
        if app.data.links_for_task(task.id).is_empty() {
            push(RowKind::Blank, &mut out);
        }
        push(RowKind::AddLinkLabel, &mut out);
        push(RowKind::AddLinkUri, &mut out);
    }
    // Notes (always open)
    push(RowKind::Section(ModalSection::Notes as usize), &mut out);
    let notes: Vec<&str> = if app.mode == crate::tui::app::Mode::Insert
        && app.modal.as_ref().is_some_and(|m| m.notes_edit)
    {
        app.notes_draft.lines().collect()
    } else {
        task.notes.lines().collect()
    };
    if notes.is_empty() || (notes.len() == 1 && notes[0].is_empty()) {
        push(RowKind::Blank, &mut out);
    } else {
        for (i, _) in notes.iter().enumerate() {
            push(RowKind::NoteLine(i), &mut out);
        }
    }
    // Attachments
    push(RowKind::Section(ModalSection::Attachments as usize), &mut out);
    if !modal.collapsed[ModalSection::Attachments as usize] {
        let atts = app.data.attachments_for_task(task.id);
        if atts.is_empty() {
            push(RowKind::Blank, &mut out);
        } else {
            for (i, _) in atts.iter().enumerate() {
                push(RowKind::AttachmentRow(i), &mut out);
            }
        }
    }
    // Logs (always open): composer first, then newest-first history.
    push(RowKind::Section(ModalSection::Logs as usize), &mut out);
    push(RowKind::LogCompose, &mut out);
    let logs = app.data.logs_for_task(task.id);
    if logs.is_empty() {
        push(RowKind::Blank, &mut out);
    } else {
        for (i, _) in logs.iter().enumerate().take(60) {
            push(RowKind::LogRow(i), &mut out);
        }
    }
    // PRs
    push(RowKind::Section(ModalSection::Prs as usize), &mut out);
    if !modal.collapsed[ModalSection::Prs as usize] {
        let prs = app.data.prs_for_task(task.id);
        if prs.is_empty() {
            push(RowKind::Blank, &mut out);
        } else {
            for (i, _) in prs.iter().enumerate() {
                push(RowKind::PrRow(i), &mut out);
            }
        }
    }
    out
}

pub fn body_rows_height(app: &App) -> u16 {
    app.current_task()
        .map(|task| rows(app, task).len() as u16)
        .unwrap_or(0)
}

pub fn paint_modal(buf: &mut Buffer, area: Rect, app: &App) {
    let Some(task) = app.current_task() else {
        return;
    };
    let Some(modal) = app.modal.as_ref() else {
        return;
    };
    let l = layout(area, app);
    // Scrim: darken the board behind the modal (no alpha in a terminal; a
    // faint fill on the rows just outside the box keeps focus on the modal).
    fill(buf, l.rect, Style::default().bg(t::BG_CARD));
    draw_box(buf, l.rect, t::BORDER_BRIGHT, t::BG_CARD);
    // Header: `T-key — title`, close glyph at the right.
    let title = format!("{} — {}", task.task_key, task.title);
    put(
        buf,
        l.header,
        l.header.left() + 2,
        l.header.top(),
        &truncate(&title, l.header.width.saturating_sub(4)),
        Style::default()
            .fg(t::TEXT)
            .bg(t::BG_CARD)
            .add_modifier(Modifier::BOLD),
    );
    put(
        buf,
        l.header,
        l.header.right().saturating_sub(2),
        l.header.top(),
        "✕",
        Style::default().fg(t::MUTED).bg(t::BG_CARD),
    );
    // A hairline under the header (the row between it and the body).
    for x in l.rect.left() + 1..l.rect.right() - 1 {
        put(
            buf,
            l.rect,
            x,
            l.header.bottom(),
            "─",
            Style::default().fg(t::BORDER).bg(t::BG_CARD),
        );
    }
    // Body.
    fill(buf, l.body, Style::default().bg(t::BG_CARD));
    let rows = rows(app, task);
    let scroll = modal.scroll;
    for row in &rows {
        let y = l.body.top() as i32 + row.offset as i32 - scroll as i32;
        if y < l.body.top() as i32 || y >= l.body.bottom() as i32 {
            continue;
        }
        let y = y as u16;
        let focused = app.modal_stop_on_row(row);
        paint_row(buf, l.body, y, row, focused, app, task);
    }
    // Footer: Save / Close task / Delete task, right aligned.
    fill(buf, l.footer, Style::default().bg(t::BG_CARD));
    let footer_y = l.footer.top();
    let mut right = l.rect.right().saturating_sub(2);
    let mut button = |text: &str, style: Style, right: &mut u16, buf: &mut Buffer| {
        let w = str_width(text) as u16 + 2;
        if *right < l.rect.left() + 3 + w {
            return;
        }
        *right = right.saturating_sub(w);
        let r = Rect::new(*right, footer_y, w, 1);
        fill(buf, r, style);
        put(buf, l.rect, *right + 1, footer_y, text, style);
        *right = right.saturating_sub(1);
    };
    button("Delete task", t::button_danger_style(), &mut right, buf);
    button("Close task", t::button_secondary_style(), &mut right, buf);
    button("Save", t::button_style(), &mut right, buf);
    // The key hint only gets the room left of the buttons, so it can never
    // print over their labels on a narrow terminal.
    let hint = "ctrl-s save · c close · ctrl-d delete · esc close";
    let avail = right.saturating_sub(l.rect.left() + 3);
    if avail >= 8 {
        put(
            buf,
            l.rect,
            l.rect.left() + 2,
            footer_y,
            &truncate(hint, avail),
            Style::default().fg(t::MUTED).bg(t::BG_CARD),
        );
    }
}

fn paint_row(
    buf: &mut Buffer,
    body: Rect,
    y: u16,
    row: &Row,
    focused: bool,
    app: &App,
    task: &Task,
) {
    let base = if focused {
        Style::default().bg(t::BG_TERTIARY)
    } else {
        Style::default().bg(t::BG_CARD)
    };
    if focused {
        fill(buf, Rect::new(body.left(), y, body.width, 1), base);
    }
    let x = body.left() + 2;
    let width = body.width.saturating_sub(4);
    match &row.kind {
        RowKind::Section(section) => {
            let Some(m) = app.modal.as_ref() else { return };
            let collapsed = m.collapsed[*section];
            let caret = if collapsed { "▸" } else { "▾" };
            let name = SECTION_NAMES[*section];
            let mut cx = put(
                buf,
                body,
                x,
                y,
                caret,
                Style::default().fg(t::MUTED).bg(base.bg.unwrap_or(t::BG_CARD)),
            );
            cx = put(
                buf,
                body,
                cx + 1,
                y,
                name,
                Style::default()
                    .fg(t::TEXT)
                    .bg(base.bg.unwrap_or(t::BG_CARD))
                    .add_modifier(Modifier::BOLD),
            );
            // Summary text, muted.
            let summary = section_summary(app, task, *section);
            if !summary.is_empty() {
                put(
                    buf,
                    body,
                    cx + 3,
                    y,
                    &truncate(&summary, width.saturating_sub(cx + 3 - x)),
                    Style::default().fg(t::MUTED).bg(base.bg.unwrap_or(t::BG_CARD)),
                );
            }
        }
        RowKind::Field(field) => {
            let bg = base.bg.unwrap_or(t::BG_CARD);
            put(
                buf,
                body,
                x,
                y,
                field.label(),
                Style::default().fg(t::MUTED).bg(bg),
            );
            let value_x = x + 11;
            let editing = app
                .modal
                .as_ref()
                .and_then(|m| m.field_edit.as_ref())
                .is_some_and(|e| e.field == *field);
            if editing {
                let m = app.modal.as_ref().unwrap();
                let e = m.field_edit.as_ref().unwrap();
                let text = format!(" {}▌ ", e.buffer);
                let avail = width.saturating_sub(11).max(1) as usize;
                // Keep the caret visible when the value outgrows the field.
                let text = tail_columns(&text, avail);
                let w = str_width(&text) as u16;
                let r = Rect::new(value_x, y, w, 1);
                fill(buf, r, Style::default().fg(t::TEXT).bg(t::BG_TERTIARY));
                put(
                    buf,
                    body,
                    value_x,
                    y,
                    &text,
                    Style::default()
                        .fg(t::TEXT)
                        .bg(t::BG_TERTIARY)
                        .add_modifier(Modifier::UNDERLINED),
                );
                return;
            }
            let (value, style) = field_value(app, task, *field, bg);
            put(
                buf,
                body,
                value_x,
                y,
                &truncate(&value, width.saturating_sub(11)),
                style,
            );
        }
        RowKind::LinkRow(i) => {
            let bg = base.bg.unwrap_or(t::BG_CARD);
            let links = app.data.links_for_task(task.id);
            if let Some(link) = links.get(*i) {
                let label = if link.label.trim().is_empty() {
                    link.uri.clone()
                } else {
                    link.label.clone()
                };
                put(
                    buf,
                    body,
                    x,
                    y,
                    &format!("↗ {}", truncate(&label, width.saturating_sub(14))),
                    Style::default().fg(t::CYAN).bg(bg),
                );
                put(
                    buf,
                    body,
                    x + width.saturating_sub(14),
                    y,
                    "o open · d del",
                    Style::default().fg(t::MUTED).bg(bg),
                );
            }
        }
        RowKind::AddLinkLabel | RowKind::AddLinkUri => {
            let bg = base.bg.unwrap_or(t::BG_CARD);
            let Some(m) = app.modal.as_ref() else { return };
            let (label, buffer, is_focused) = match &row.kind {
                RowKind::AddLinkLabel => (
                    "Label",
                    m.link_edit.as_ref().map(|l| l.label.as_str()).unwrap_or(""),
                    m.link_edit.as_ref().is_some_and(|l| l.field == 0),
                ),
                _ => (
                    "Link",
                    m.link_edit.as_ref().map(|l| l.uri.as_str()).unwrap_or(""),
                    m.link_edit.as_ref().is_some_and(|l| l.field == 1),
                ),
            };
            put(
                buf,
                body,
                x,
                y,
                &format!("{label:<6}"),
                Style::default().fg(t::MUTED).bg(bg),
            );
            let text = if buffer.is_empty() {
                if row_is_label(&row.kind) {
                    "Label (optional)".to_string()
                } else {
                    "Link (message://…, https://…)".to_string()
                }
            } else {
                buffer.to_string()
            };
            let r = Rect::new(x + 7, y, width.saturating_sub(7), 1);
            fill(
                buf,
                r,
                Style::default()
                    .fg(if is_focused { t::TEXT } else { t::MUTED })
                    .bg(t::BG_TERTIARY),
            );
            put(
                buf,
                body,
                x + 8,
                y,
                &truncate(&text, width.saturating_sub(9)),
                Style::default()
                    .fg(if buffer.is_empty() { t::MUTED } else { t::TEXT })
                    .bg(t::BG_TERTIARY),
            );
        }
        RowKind::NoteLine(i) => {
            let bg = base.bg.unwrap_or(t::BG_CARD);
            let lines: Vec<String> = if app.mode == crate::tui::app::Mode::Insert
                && app.modal.as_ref().is_some_and(|m| m.notes_edit)
            {
                app.notes_draft.lines().map(|s| s.to_string()).collect()
            } else {
                task.notes.lines().map(|s| s.to_string()).collect()
            };
            if let Some(line) = lines.get(*i) {
                let editing = app.mode == crate::tui::app::Mode::Insert
                    && app.modal.as_ref().is_some_and(|m| m.notes_edit);
                if editing {
                    paint_notes_line_editing(buf, body, x, y, *i, line, app, bg);
                } else {
                    paint_markdown_line(buf, body, x, y, line, bg);
                }
            }
        }
        RowKind::AttachmentRow(i) => {
            let bg = base.bg.unwrap_or(t::BG_CARD);
            let atts = app.data.attachments_for_task(task.id);
            if let Some(a) = atts.get(*i) {
                put(
                    buf,
                    body,
                    x,
                    y,
                    &format!("⏎ {}", truncate(&a.filename, width.saturating_sub(18))),
                    Style::default().fg(t::TEXT).bg(bg),
                );
                put(
                    buf,
                    body,
                    x + width.saturating_sub(14),
                    y,
                    "o open · d del",
                    Style::default().fg(t::MUTED).bg(bg),
                );
            }
        }
        RowKind::LogRow(i) => {
            let bg = base.bg.unwrap_or(t::BG_CARD);
            let logs = app.data.logs_for_task(task.id);
            if let Some(e) = logs.get(*i) {
                let hash = e.hash.chars().take(8).collect::<String>();
                put(
                    buf,
                    body,
                    x,
                    y,
                    &hash,
                    Style::default().fg(t::MUTED).bg(bg),
                );
                put(
                    buf,
                    body,
                    x + 10,
                    y,
                    &format!("{:<8}", e.action),
                    Style::default()
                        .fg(action_color(&e.action))
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                );
                let first = e.message.lines().next().unwrap_or("").trim();
                let tags = e.tags.join(" ");
                put(
                    buf,
                    body,
                    x + 20,
                    y,
                    &truncate(format!("{tags} {first}").trim(), width.saturating_sub(21)),
                    Style::default().fg(t::TEXT).bg(bg),
                );
                // The tags again, over the start of that line, in their orange.
                put(
                    buf,
                    body,
                    x + 20,
                    y,
                    &truncate(&tags, width.saturating_sub(21)),
                    Style::default().fg(t::TAG).bg(bg),
                );
            }
        }
        RowKind::LogCompose => {
            let bg = base.bg.unwrap_or(t::BG_CARD);
            let m = app.modal.as_ref().unwrap();
            if let Some(buffer) = m.log_edit.as_ref() {
                let text = format!(" {}▌ ", buffer);
                let r = Rect::new(x, y, width, 1);
                fill(buf, r, Style::default().fg(t::TEXT).bg(t::BG_TERTIARY));
                put(
                    buf,
                    body,
                    x + 1,
                    y,
                    &truncate(&text, width.saturating_sub(2)),
                    Style::default().fg(t::TEXT).bg(t::BG_TERTIARY),
                );
            } else {
                put(
                    buf,
                    body,
                    x,
                    y,
                    "＋ Add a log message (enter)",
                    Style::default().fg(t::MUTED).bg(bg),
                );
            }
        }
        RowKind::PrRow(i) => {
            let bg = base.bg.unwrap_or(t::BG_CARD);
            let prs = app.data.prs_for_task(task.id);
            if let Some(pr) = prs.get(*i) {
                put(
                    buf,
                    body,
                    x,
                    y,
                    &pr.pr_key,
                    Style::default().fg(t::LAVENDER).bg(bg),
                );
                put(
                    buf,
                    body,
                    x + 9,
                    y,
                    &truncate(
                        &format!("{} → {}", pr.source_branch, pr.target_branch),
                        width.saturating_sub(18),
                    ),
                    Style::default().fg(t::TEXT).bg(bg),
                );
                put(
                    buf,
                    body,
                    x + width.saturating_sub(8),
                    y,
                    &pr.status,
                    Style::default()
                        .fg(if pr.status == "merged" { t::SUCCESS } else { t::WARNING })
                        .bg(bg),
                );
            }
        }
        RowKind::Blank => {}
    }
}

/// The last `width` columns of `text`, prefixed with an ellipsis when cut.
fn tail_columns(text: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    if str_width(text) <= width {
        return text.to_string();
    }
    let mut out: Vec<char> = Vec::new();
    let mut used = 0usize;
    for ch in text.chars().rev() {
        let cw = str_width(ch.encode_utf8(&mut [0u8; 4]));
        if used + cw + 1 > width {
            break;
        }
        out.push(ch);
        used += cw;
    }
    out.reverse();
    let mut s = String::from("…");
    s.extend(out);
    s
}

fn row_is_label(kind: &RowKind) -> bool {
    matches!(kind, RowKind::AddLinkLabel)
}

/// `planning · med · lun` under a collapsed section title, like the web's
/// `.section-summary`.
fn section_summary(app: &App, task: &Task, section: usize) -> String {
    match section {
        s if s == ModalSection::Details as usize => {
            let project = app
                .data
                .project_for_task(task)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "Unassigned".to_string());
            format!("{} · {} · {}", task.status, task.priority, project)
        }
        s if s == ModalSection::Links as usize => {
            let n = app.data.links_for_task(task.id).len();
            if n == 0 {
                "none".to_string()
            } else {
                format!("{n}")
            }
        }
        s if s == ModalSection::Notes as usize => {
            let n = task.notes.lines().count();
            format!("{n} line{}", if n == 1 { "" } else { "s" })
        }
        s if s == ModalSection::Attachments as usize => {
            let n = app.data.attachments_for_task(task.id).len();
            if n == 0 {
                "none".to_string()
            } else {
                format!("{n}")
            }
        }
        s if s == ModalSection::Logs as usize => {
            let n = app.data.logs_for_task(task.id).len();
            format!("{n} entries")
        }
        s if s == ModalSection::Prs as usize => {
            let n = app.data.prs_for_task(task.id).len();
            if n == 0 {
                "none".to_string()
            } else {
                format!("{n}")
            }
        }
        _ => String::new(),
    }
}

fn field_value(app: &App, task: &Task, field: ModalField, bg: Color) -> (String, Style) {
    match field {
        ModalField::Status => (
            crate::cli::status_name(&task.status).to_string(),
            Style::default().fg(t::status_color(&task.status)).bg(bg),
        ),
        ModalField::Priority => (
            task.priority.clone(),
            Style::default().fg(t::priority_color(&task.priority)).bg(bg),
        ),
        ModalField::Project => (
            app.data
                .project_for_task(task)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "Unassigned".to_string()),
            Style::default().fg(t::TEXT).bg(bg),
        ),
        ModalField::Scope => (
            task.scope.clone().unwrap_or_default(),
            Style::default().fg(t::LAVENDER).bg(bg),
        ),
        ModalField::Assignee => (
            task.assignee.clone().unwrap_or_default(),
            Style::default().fg(t::TEXT).bg(bg),
        ),
        ModalField::Title => (task.title.clone(), Style::default().fg(t::TEXT).bg(bg)),
    }
}

fn action_color(action: &str) -> Color {
    let a = action.to_ascii_uppercase();
    if a.contains("DELETE") || a.contains("ARCHIVE") {
        t::DANGER
    } else if a.contains("CREATE") || a.contains("ADD") {
        t::SUCCESS
    } else if a.contains("UPDATE") || a.contains("MOVE") {
        t::PLANNING
    } else {
        t::ACCENT_LIGHT
    }
}

/// Paints one notes line as rendered markdown (headings, bullets, bold,
/// italic, inline code, links, task checkboxes).
fn paint_markdown_line(buf: &mut Buffer, body: Rect, x: u16, y: u16, line: &str, bg: Color) {
    let prefix_style = Style::default().fg(t::MUTED).bg(bg);
    let mut base = Style::default().fg(t::TEXT).bg(bg);
    let trimmed = line.trim_start();
    // Bullets and checkboxes.
    let (bullet, mut text): (Option<&str>, String) =
        if let Some(rest) = trimmed.strip_prefix("- [ ] ") {
            (Some("☐ "), rest.to_string())
        } else if let Some(rest) = trimmed.strip_prefix("- [x] ") {
            (Some("☑ "), rest.to_string())
        } else if let Some(rest) = trimmed.strip_prefix("- ") {
            (Some("• "), rest.to_string())
        } else if let Some(rest) = trimmed.strip_prefix("* ") {
            (Some("• "), rest.to_string())
        } else {
            (None, trimmed.to_string())
        };
    let mut cx = x;
    if let Some(glyph) = bullet {
        cx = put(buf, body, cx, y, glyph, prefix_style);
    }
    // Headings.
    if text.starts_with('#') {
        let level = text.chars().take_while(|c| *c == '#').count();
        let rest = text[level..].trim_start().to_string();
        base = Style::default()
            .fg(if level <= 2 { t::TEXT } else { t::ACCENT_LIGHT })
            .bg(bg)
            .add_modifier(Modifier::BOLD);
        text = rest;
    }
    if text.starts_with("```") {
        put(buf, body, cx, y, text.trim(), prefix_style);
        return;
    }
    paint_inline(buf, body, cx, y, &text, base);
}

/// Inline markdown: `**bold**`, `*italic*`, `` `code` ``, `[label](uri)`.
/// Math is left as text; the terminal has no typesetter.
fn paint_inline(buf: &mut Buffer, body: Rect, mut x: u16, y: u16, text: &str, base: Style) -> u16 {
    let mut rest = text;
    let mut style = base;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("**") {
            if let Some(end) = after.find("**") {
                x = put(
                    buf,
                    body,
                    x,
                    y,
                    &after[..end],
                    style.add_modifier(Modifier::BOLD),
                );
                rest = &after[end + 2..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("`") {
            if let Some(end) = after.find('`') {
                x = put(
                    buf,
                    body,
                    x,
                    y,
                    &after[..end],
                    Style::default().fg(t::CYAN).bg(base.bg.unwrap_or(t::BG_CARD)),
                );
                rest = &after[end + 1..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("[") {
            if let Some(mid) = after.find("](") {
                if let Some(end) = after[mid + 2..].find(')') {
                    let label = &after[..mid];
                    x = put(
                        buf,
                        body,
                        x,
                        y,
                        label,
                        style
                            .fg(t::CYAN)
                            .add_modifier(Modifier::UNDERLINED),
                    );
                    rest = &after[mid + 2 + end + 1..];
                    continue;
                }
            }
        }
        if let Some(after) = rest.strip_prefix("*") {
            if let Some(end) = after.find('*') {
                x = put(
                    buf,
                    body,
                    x,
                    y,
                    &after[..end],
                    style.add_modifier(Modifier::ITALIC),
                );
                rest = &after[end + 1..];
                continue;
            }
        }
        // Plain chunk up to the next marker.
        let next = rest
            .char_indices()
            .skip(1)
            .find(|(_, c)| matches!(c, '*' | '`' | '['))
            .map(|(i, _)| i)
            .unwrap_or(rest.len());
        x = put(buf, body, x, y, &rest[..next], style);
        rest = &rest[next..];
        if style != base {
            style = base;
        }
    }
    x
}

/// The notes line being edited: raw text with a block cursor at the byte
/// index stored on the modal.
fn paint_notes_line_editing(
    buf: &mut Buffer,
    body: Rect,
    x: u16,
    y: u16,
    line_index: usize,
    line: &str,
    app: &App,
    bg: Color,
) {
    let Some(m) = app.modal.as_ref() else { return };
    // Cursor is a byte index into the whole draft; find this line's range.
    let before: usize = app
        .notes_draft
        .lines()
        .take(line_index)
        .map(|l| l.len() + 1)
        .sum();
    let cur = m.notes_cursor.saturating_sub(before).min(line.len());
    let (left, right) = line.split_at(cur);
    let style = Style::default().fg(t::TEXT).bg(bg);
    let cx = put(buf, body, x, y, "› ", Style::default().fg(t::MUTED).bg(bg));
    let mut cx = put(buf, body, cx, y, left, style);
    let (cursor_char, after) = match right.chars().next() {
        Some(c) => (c.to_string(), &right[c.len_utf8()..]),
        None => (" ".to_string(), ""),
    };
    cx = put(
        buf,
        body,
        cx,
        y,
        &cursor_char,
        Style::default().fg(t::BG).bg(t::TEXT),
    );
    let _ = put(buf, body, cx, y, after, style);
}

/// Row index of the modal body to scroll so the focused stop stays visible.
pub fn focused_row_offset(app: &App) -> Option<u16> {
    let task = app.current_task()?;
    let rows = rows(app, task);
    let modal = app.modal.as_ref()?;
    rows.iter()
        .find(|r| matches_stop(app, modal, &r.kind))
        .map(|r| r.offset)
}

fn matches_stop(app: &App, modal: &crate::tui::app::TaskModal, kind: &RowKind) -> bool {
    match modal.stop() {
        Some(ModalStop::Section(s)) => matches!(kind, RowKind::Section(x) if *x == s),
        Some(ModalStop::Field(f)) => matches!(kind, RowKind::Field(g) if *g == f),
        Some(ModalStop::LinkRow(i)) => matches!(kind, RowKind::LinkRow(x) if *x == i),
        Some(ModalStop::Notes) => {
            let cursor = modal.notes_cursor.min(app.notes_draft.len());
            matches!(kind, RowKind::NoteLine(i) if *i == app.notes_draft[..cursor].matches('\n').count())
        }
        Some(ModalStop::LogComposer) => matches!(kind, RowKind::LogCompose),
        None => false,
    }
}

/// Wraps `text` for the modal body width.
pub fn modal_wrap(text: &str, width: u16) -> Vec<String> {
    wrap(text, width, 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_columns_keeps_the_caret_end() {
        assert_eq!(tail_columns("abc", 5), "abc");
        assert_eq!(tail_columns("abcdef", 5), "…cdef");
        assert_eq!(tail_columns("abcdef", 1), "…");
    }
}
