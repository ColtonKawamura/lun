//! Phase 5: terminal driver for the TUI.
//!
//! Owns the two things that cannot be tested headlessly: raw mode +
//! alternate screen setup/teardown and the crossterm event loop. All
//! decisions (which key does what) live in [`handle_key`], which is a
//! pure state transition on `App` — tests/phase5.rs exercise the same
//! transitions by driving `App` directly and rendering headlessly with
//! `render::paint`.
//!
//! `launch` is what `main` calls when stdout is a TTY; piped output
//! keeps the plain banner (see src/main.rs).

use std::io::{self, Stdout};
use std::path::Path;
use std::time::Duration;

use super::ansi;
use super::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags};
use super::terminal::{AnsiBackend, Terminal};
use super::tty;

use crate::db::Lun;

use super::app::{App, View};
use super::{data, render};

fn accepts_text_input(key: &KeyEvent) -> Option<char> {
    match key.code {
        KeyCode::Char(c)
            if key.modifiers == KeyModifiers::NONE || key.modifiers == KeyModifiers::SHIFT =>
        {
            Some(c)
        }
        _ => None,
    }
}

fn accepts_shifted_shortcut(key: &KeyEvent) -> bool {
    key.modifiers == KeyModifiers::NONE || key.modifiers == KeyModifiers::SHIFT
}

/// The keyboard-enhancement flags the TUI asks for when the terminal supports them.
fn keyboard_flags() -> KeyboardEnhancementFlags {
    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
        | KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES
        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
        | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
}

/// Run the TUI against `.lun/lun.db` in `root`. Restores the terminal on
/// the way out (normal return, error, panic, or a fatal signal); returns the
/// process exit code.
pub fn launch(root: &Path, version: &str) -> Result<i32, String> {
    let lun = Lun::open(root).map_err(|e| e.to_string())?;
    let data = data::load(
        &lun,
        version,
        &root.display().to_string(),
        git_branch(root),
        None,
    )
    .map_err(|e| e.to_string())?;
    let mut app = App::with_store(data, root.to_path_buf(), lun);

    let mut terminal = Terminal::new(AnsiBackend::stdout()).map_err(|e| e.to_string())?;

    tty::install_panic_restore();
    tty::enable_raw_mode().map_err(|e| e.to_string())?;
    let keyboard = matches!(event::supports_keyboard_enhancement(), Ok(true));
    let entered = if keyboard {
        terminal.backend_mut().execute(ansi::ENTER_ALTERNATE_SCREEN).and_then(|_| {
            terminal
                .backend_mut()
                .execute(&ansi::push_keyboard_flags(keyboard_flags().bits()))
        })
    } else {
        terminal.backend_mut().execute(ansi::ENTER_ALTERNATE_SCREEN)
    }
    .and_then(|_| terminal.backend_mut().execute(ansi::ENABLE_BRACKETED_PASTE))
    .and_then(|_| terminal.backend_mut().execute(ansi::ENABLE_MOUSE));
    if let Err(e) = entered {
        leave(&mut terminal, keyboard, false);
        return Err(e.to_string());
    }
    tty::note_session(true, true, keyboard);

    let code = run_loop(&mut terminal, &mut app);

    leave(&mut terminal, keyboard, true);
    Ok(code)
}

/// Switches the terminal back: raw mode off, then the mode-exit sequences
/// (keyboard flags, bracketed paste, alternate screen), then whatever the
/// last frame left unsent.
fn leave(terminal: &mut Terminal<AnsiBackend<Stdout>>, keyboard: bool, flush_frame: bool) {
    tty::disable_raw_mode().ok();
    let backend = terminal.backend_mut();
    if keyboard {
        backend.execute(ansi::POP_KEYBOARD_FLAGS).ok();
    }
    backend.execute(ansi::DISABLE_MOUSE).ok();
    backend.execute(ansi::DISABLE_BRACKETED_PASTE).ok();
    backend.execute(ansi::LEAVE_ALTERNATE_SCREEN).ok();
    tty::note_session(false, false, false);
    if flush_frame {
        let _ = terminal.flush();
    }
}

/// The event loop: poll with a short timeout, dispatch, repaint.
fn run_loop(terminal: &mut Terminal<AnsiBackend<Stdout>>, app: &mut App) -> i32 {
    let repaint = |terminal: &mut Terminal<AnsiBackend<Stdout>>, app: &mut App| -> io::Result<()> {
        terminal.draw(|f| {
            let size = f.size();
            app.update_layout(size);
            render::paint(f.buffer_mut(), size, app);
        })
    };

    if repaint(terminal, app).is_err() {
        return 1;
    }

    while !app.quit {
        // Live board: poll `PRAGMA data_version` about once a second so an
        // agent's CLI write and the web board reach this screen too.
        app.live_tick();
        let has_event = event::poll(Duration::from_millis(50)).unwrap_or(false);
        if has_event {
            match event::read() {
                Ok(Event::Key(key)) if key.kind == KeyEventKind::Press => {
                    handle_key(app, &key);
                }
                // Phase 7: drag-and-drop. macOS terminals (and most
                // others) deliver a dropped file as a bracketed paste of
                // its absolute path — this is the drop event.
                Ok(Event::Paste(text)) => {
                    app.attach_dropped_file(&text);
                }
                Ok(Event::Mouse(m)) => {
                    app.handle_mouse(m.column, m.row, m.kind);
                }
                // Resize and everything else: the next repaint picks up
                // the new size.
                Ok(_) => {}
                Err(_) => return 1,
            }
        }
        // `Space c c` hands a task key to the system clipboard via OSC 52,
        // which Ghostty, iTerm2 and Terminal.app all honour.
        if let Some(key) = app.clipboard_request.take() {
            let payload = base64(key.as_bytes());
            let seq = format!("\x1b]52;c;{payload}\x07");
            let _ = terminal.backend_mut().execute(seq.as_bytes());
        }
        if !app.quit && repaint(terminal, app).is_err() {
            return 1;
        }
    }
    0
}

/// Minimal base64 (standard alphabet, padded) for OSC 52.
fn base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// Pure key dispatch — the whole keyboard map of the TUI in one place.
///
/// Palette (open): printable chars filter, arrows move, Enter runs; Esc
/// enters vim-style prompt navigation (j/k cycle suggestions), Esc again
/// closes. Statusline (open): printable chars append, Backspace
/// removes, Enter runs, Esc closes. Insert mode: typing appends to the
/// notes draft, Enter is a newline, Esc returns to normal mode. Outside
/// all of that (normal mode): `/` opens the palette, `:` opens the
/// statusline, `<space> f f` opens the live title finder, `<space> f g` the
/// live text-inside-a-card finder, `q` quits, `t` opens the current task, and
/// in the project view j/k/Enter navigate and select.
pub fn handle_key(app: &mut App, key: &KeyEvent) {
    // Overlays first: help, delete dialog, picker, inline new card.
    if app.help_open {
        if matches!(
            key.code,
            KeyCode::Esc | KeyCode::Char('?') | KeyCode::Char('q')
        ) {
            app.help_open = false;
        }
        return;
    }
    if app.delete_dialog.is_some() {
        match key.code {
            KeyCode::Esc => app.dialog_cancel(),
            KeyCode::Char('j') | KeyCode::Down if key.modifiers == KeyModifiers::NONE => {
                app.dialog_move(1)
            }
            KeyCode::Char('k') | KeyCode::Up if key.modifiers == KeyModifiers::NONE => {
                app.dialog_move(-1)
            }
            KeyCode::Enter => app.dialog_confirm(),
            _ => {}
        }
        return;
    }
    if app.picker.is_some() {
        match key.code {
            KeyCode::Esc => app.picker_cancel(),
            KeyCode::Enter => app.picker_apply(),
            KeyCode::Up | KeyCode::BackTab => app.picker_move(-1),
            KeyCode::Down | KeyCode::Tab => app.picker_move(1),
            // A finder's query is a text box: j/k are letters there, and the
            // arrows are the only way to move the selection.
            KeyCode::Char('k') if key.modifiers == KeyModifiers::NONE && !app.picker_is_finder() => {
                app.picker_move(-1)
            }
            KeyCode::Char('j') if key.modifiers == KeyModifiers::NONE && !app.picker_is_finder() => {
                app.picker_move(1)
            }
            KeyCode::Backspace => app.picker_backspace(),
            _ if accepts_text_input(key).is_some() => {
                app.picker_type(accepts_text_input(key).unwrap())
            }
            _ => {}
        }
        return;
    }
    if app.new_card.is_some() {
        match key.code {
            KeyCode::Esc => app.new_card_cancel(),
            KeyCode::Enter => app.new_card_submit(),
            KeyCode::Backspace => app.new_card_backspace(),
            _ if accepts_text_input(key).is_some() => {
                app.new_card_type(accepts_text_input(key).unwrap())
            }
            _ => {}
        }
        return;
    }
    if app.form().is_some() {
        match key.code {
            KeyCode::Esc => app.form_escape(),
            KeyCode::Up => app.form_nav(-1),
            KeyCode::Down | KeyCode::Tab => app.form_nav(1),
            KeyCode::BackTab => app.form_nav(-1),
            KeyCode::Left => app.form_cycle(-1),
            KeyCode::Right => app.form_cycle(1),
            KeyCode::Char('j') if key.modifiers == KeyModifiers::NONE && app.form_vim_nav => {
                app.form_nav(1)
            }
            KeyCode::Char('k') if key.modifiers == KeyModifiers::NONE && app.form_vim_nav => {
                app.form_nav(-1)
            }
            KeyCode::Backspace => app.form_backspace(),
            KeyCode::Enter => app.submit_form(),
            _ if accepts_text_input(key).is_some() => {
                app.form_type(accepts_text_input(key).unwrap())
            }
            _ => {}
        }
        return;
    }

    if app.palette_open {
        app.clear_leader_sequence();
        if !matches!(key.code, KeyCode::Char('g')) {
            app.pending_g = false;
        }

        match key.code {
            KeyCode::Char('/') if key.modifiers == KeyModifiers::NONE && app.palette_vim_nav => {
                app.open_palette()
            }
            KeyCode::Esc => {
                if app.prompt_session.is_some()
                    || app.palette_vim_nav
                    || app.palette_query.is_empty()
                {
                    app.close_command_prompt()
                } else {
                    app.enter_palette_vim_nav()
                }
            }
            KeyCode::Enter => app.run_command(),
            KeyCode::Up if key.modifiers == KeyModifiers::NONE && app.prompt_session.is_none() => {
                app.history_prev()
            }
            KeyCode::Down
                if key.modifiers == KeyModifiers::NONE && app.prompt_session.is_none() =>
            {
                app.history_next()
            }
            KeyCode::Tab if key.modifiers == KeyModifiers::NONE => app.apply_selected_suggestion(),
            KeyCode::Backspace => app.palette_backspace(),
            KeyCode::Char('j') if key.modifiers == KeyModifiers::NONE && app.palette_vim_nav => {
                app.palette_down()
            }
            KeyCode::Char('k') if key.modifiers == KeyModifiers::NONE && app.palette_vim_nav => {
                app.palette_up()
            }
            _ if accepts_text_input(key).is_some() => {
                app.palette_type(accepts_text_input(key).unwrap())
            }
            _ => {}
        }
        return;
    }

    if app.mode == super::app::Mode::Insert {
        app.clear_leader_sequence();
        match key.code {
            KeyCode::Esc => app.exit_insert(),
            KeyCode::Enter => app.notes_newline(),
            KeyCode::Backspace => app.notes_backspace(),
            KeyCode::Left => app.notes_cursor_left(),
            KeyCode::Right => app.notes_cursor_right(),
            KeyCode::Up => app.notes_cursor_vertical(-1),
            KeyCode::Down => app.notes_cursor_vertical(1),
            KeyCode::Home => app.notes_cursor_home(),
            KeyCode::End => app.notes_cursor_end(),
            _ if accepts_text_input(key).is_some() => {
                app.notes_type(accepts_text_input(key).unwrap())
            }
            // Ctrl-S: save the notes draft to the DB (Phase 7), with the
            // default commit message filled in for the current task.
            KeyCode::Char('s') if key.modifiers == KeyModifiers::CONTROL => {
                let key = app.current_task().map(|t| t.task_key.clone());
                let msg = match key {
                    Some(k) => format!("save notes for {k}"),
                    None => "save notes".to_string(),
                };
                app.save_notes_draft(Some(&msg));
            }
            _ => {}
        }
        return;
    }

    // The filter bar has the keyboard.
    if let Some(focus) = app.filter_focus {
        match key.code {
            KeyCode::Esc => {
                if app.filters_active() {
                    app.clear_filters();
                } else {
                    app.filter_focus = None;
                }
            }
            KeyCode::Enter => match focus {
                super::app::FilterFocus::Search => {
                    app.filter_focus = Some(super::app::FilterFocus::Status)
                }
                super::app::FilterFocus::Status => {
                    app.open_picker(super::app::PickerKind::Status)
                }
                super::app::FilterFocus::Priority => {
                    app.open_picker(super::app::PickerKind::Priority)
                }
                super::app::FilterFocus::Scope => {
                    app.open_picker(super::app::PickerKind::Scope)
                }
                super::app::FilterFocus::Clear => app.clear_filters(),
            },
            KeyCode::Tab | KeyCode::Right => app.filter_focus = Some(focus.next()),
            KeyCode::Left | KeyCode::BackTab => app.filter_focus = Some(focus.prev()),
            KeyCode::Backspace if focus == super::app::FilterFocus::Search => {
                app.filter_search.pop();
            }
            KeyCode::Char(' ') if focus == super::app::FilterFocus::Search => {
                app.filter_search.push(' ');
            }
            _ if focus == super::app::FilterFocus::Search
                && accepts_text_input(key).is_some() =>
            {
                app.filter_search.push(accepts_text_input(key).unwrap());
            }
            _ => {}
        }
        return;
    }

    // The task window has the keyboard.
    if app.view == View::Task && app.modal.is_some() {
        handle_modal_key(app, key);
        return;
    }

    if key.modifiers != KeyModifiers::NONE {
        app.clear_leader_sequence();
        match key.code {
            KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.modal_save();
                return;
            }
            KeyCode::Char('l') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.open_first_link();
                return;
            }
            _ => {}
        }
    } else {
        if matches!(key.code, KeyCode::Char(' ')) {
            app.pending_space = true;
            app.pending_space_f = false;
            app.pending_space_c = false;
            app.pending_g = false;
            return;
        }
        if app.pending_space_c {
            app.pending_space_c = false;
            if matches!(key.code, KeyCode::Char('c')) {
                app.copy_selected_key();
            }
            return;
        }
        if app.pending_space {
            app.pending_space = false;
            match key.code {
                KeyCode::Char('h') => {
                    app.move_active(-1);
                    return;
                }
                KeyCode::Char('l') => {
                    app.move_active(1);
                    return;
                }
                KeyCode::Char('d') => {
                    app.close_active();
                    return;
                }
                KeyCode::Char('c') => {
                    app.pending_space_c = true;
                    return;
                }
                KeyCode::Char('f') => {
                    app.pending_space_f = true;
                    return;
                }
                _ => app.clear_leader_sequence(),
            }
        } else if app.pending_space_f {
            app.pending_space_f = false;
            match key.code {
                KeyCode::Char('f') => {
                    app.open_task_finder();
                    return;
                }
                KeyCode::Char('g') => {
                    app.open_text_finder();
                    return;
                }
                _ => app.clear_leader_sequence(),
            }
        }
        if app.pending_g {
            app.pending_g = false;
            match key.code {
                KeyCode::Char('g') => {
                    app.jump_top();
                    return;
                }
                KeyCode::Char('b') => {
                    app.set_list_view(false);
                    return;
                }
                KeyCode::Char('l') => {
                    app.set_list_view(true);
                    return;
                }
                KeyCode::Char('p') => {
                    app.open_picker(super::app::PickerKind::Project);
                    return;
                }
                KeyCode::Char('d') => {
                    app.open_delete_project_dialog();
                    return;
                }
                _ => {}
            }
        }
    }

    let in_board = matches!(app.view, View::Board | View::List);
    if in_board {
        match key.code {
            KeyCode::Char('/') if key.modifiers == KeyModifiers::NONE => app.open_palette(),
            KeyCode::Char(':') if accepts_shifted_shortcut(key) => app.open_palette(),
            KeyCode::Char('?') if accepts_shifted_shortcut(key) => app.help_open = true,
            KeyCode::Char('q') if key.modifiers == KeyModifiers::NONE => app.quit = true,
            KeyCode::Esc | KeyCode::Backspace if key.modifiers == KeyModifiers::NONE => {
                if app.filters_active() {
                    app.clear_filters();
                } else if app.filter_focus.is_some() {
                    app.filter_focus = None;
                } else if app.list_view {
                    app.set_list_view(false);
                }
            }
            KeyCode::Char('j') | KeyCode::Down if key.modifiers == KeyModifiers::NONE => {
                app.board_move(1)
            }
            KeyCode::Char('k') | KeyCode::Up if key.modifiers == KeyModifiers::NONE => {
                app.board_move(-1)
            }
            KeyCode::Char('h') | KeyCode::Left if key.modifiers == KeyModifiers::NONE => {
                app.board_column(-1)
            }
            KeyCode::Char('l') | KeyCode::Right if key.modifiers == KeyModifiers::NONE => {
                app.board_column(1)
            }
            KeyCode::PageDown => app.board_move(5),
            KeyCode::PageUp => app.board_move(-5),
            KeyCode::Home => app.jump_top(),
            KeyCode::End => app.jump_bottom(),
            KeyCode::Char('g') if key.modifiers == KeyModifiers::NONE => app.pending_g = true,
            KeyCode::Char('G') => app.jump_bottom(),
            KeyCode::Enter => app.open_selected_modal(),
            KeyCode::Char('a') if key.modifiers == KeyModifiers::NONE => app.begin_new_card(),
            KeyCode::Char('x') if key.modifiers == KeyModifiers::NONE => app.archive_active(),
            KeyCode::Char('u') if key.modifiers == KeyModifiers::NONE => app.undo_last(),
            KeyCode::Char('f') if key.modifiers == KeyModifiers::NONE => {
                app.filter_focus = Some(super::app::FilterFocus::Search)
            }
            KeyCode::Char('P') if accepts_shifted_shortcut(key) => {
                app.enter_view(View::NewProject, "")
            }
            KeyCode::Char('t') if key.modifiers == KeyModifiers::NONE => app.open_selected_modal(),
            KeyCode::Char('o') if key.modifiers == KeyModifiers::NONE => app.open_first_link(),
            KeyCode::Char('c') if key.modifiers == KeyModifiers::NONE => {
                app.toggle_complete_selected()
            }
            _ => {}
        }
        return;
    }

    // Legacy views (Output, Status, Project, Log, forms): the original keys.
    match key.code {
        KeyCode::Char('[')
            if key.modifiers == KeyModifiers::NONE
                || key.modifiers.contains(KeyModifiers::SUPER)
                || key.modifiers.contains(KeyModifiers::META) =>
        {
            app.go_view_back()
        }
        KeyCode::Char(']')
            if key.modifiers == KeyModifiers::NONE
                || key.modifiers.contains(KeyModifiers::SUPER)
                || key.modifiers.contains(KeyModifiers::META) =>
        {
            app.go_view_forward()
        }
        KeyCode::Char('/') if key.modifiers == KeyModifiers::NONE => app.open_palette(),
        KeyCode::Char('?') if accepts_shifted_shortcut(key) => app.enter_view(View::Help, ""),
        KeyCode::Char(':') if accepts_shifted_shortcut(key) => app.open_palette(),
        KeyCode::Esc | KeyCode::Backspace if key.modifiers == KeyModifiers::NONE => app.go_back(),
        KeyCode::Char('q') if key.modifiers == KeyModifiers::NONE => app.quit = true,
        KeyCode::Char('t') if key.modifiers == KeyModifiers::NONE => app.open_current_task(),
        KeyCode::Char('o') if key.modifiers == KeyModifiers::NONE && app.view == View::Task => {
            app.open_current_item()
        }
        KeyCode::Char('D') if app.view == View::Project && accepts_shifted_shortcut(key) => {
            app.delete_selected_project()
        }
        KeyCode::Char('c') if key.modifiers == KeyModifiers::NONE => {
            app.toggle_complete_current_task()
        }
        KeyCode::Char('e') if key.modifiers == KeyModifiers::NONE && app.view == View::Task => {
            app.enter_notes_edit()
        }
        KeyCode::Char('i') if key.modifiers == KeyModifiers::NONE && app.view == View::Task => {
            app.enter_notes_edit()
        }
        KeyCode::Char('h') | KeyCode::Left if key.modifiers == KeyModifiers::NONE => {
            if app.view == View::Task {
                app.task_focus_prev()
            }
        }
        KeyCode::Char('l') | KeyCode::Right if key.modifiers == KeyModifiers::NONE => {
            if app.view == View::Task {
                app.task_focus_next()
            }
        }
        KeyCode::Char('j') | KeyCode::Down if key.modifiers == KeyModifiers::NONE => {
            match app.view {
                View::Project => app.project_nav(1, false),
                View::Task => {
                    if !app.task_item_nav(1) {
                        app.task_nav(1);
                    }
                }
                _ => app.task_nav(1),
            }
        }
        KeyCode::Char('k') | KeyCode::Up if key.modifiers == KeyModifiers::NONE => match app.view {
            View::Project => app.project_nav(-1, false),
            View::Task => {
                if !app.task_item_nav(-1) {
                    app.task_nav(-1);
                }
            }
            _ => app.task_nav(-1),
        },
        KeyCode::PageDown if key.modifiers == KeyModifiers::NONE => app.page_nav(1),
        KeyCode::PageUp if key.modifiers == KeyModifiers::NONE => app.page_nav(-1),
        KeyCode::Home if key.modifiers == KeyModifiers::NONE => app.jump_top(),
        KeyCode::End if key.modifiers == KeyModifiers::NONE => app.jump_bottom(),
        KeyCode::Char('g') if key.modifiers == KeyModifiers::NONE => {
            if app.pending_g {
                app.jump_top();
                app.pending_g = false;
            } else {
                app.pending_g = true;
            }
        }
        KeyCode::Char('G')
            if key.modifiers == KeyModifiers::NONE || key.modifiers == KeyModifiers::SHIFT =>
        {
            app.jump_bottom()
        }
        KeyCode::Enter if app.view == View::Project => app.project_nav(0, true),
        KeyCode::Enter if app.view == View::Status => app.open_current_task(),
        KeyCode::Enter if app.view == View::Task => app.open_current_item(),
        _ => {}
    }
}

/// Keys inside the task window.
fn handle_modal_key(app: &mut App, key: &KeyEvent) {
    // A field editor, link composer or log composer swallows typing first.
    let editing = app
        .modal
        .as_ref()
        .is_some_and(|m| m.editing_anything());
    if editing {
        let field_edit = app
            .modal
            .as_ref()
            .is_some_and(|m| m.field_edit.is_some());
        let link_edit = app
            .modal
            .as_ref()
            .is_some_and(|m| m.link_edit.is_some());
        match key.code {
            KeyCode::Esc => {
                if field_edit {
                    app.field_edit_cancel();
                } else if link_edit {
                    app.link_edit_cancel();
                } else {
                    app.log_compose_cancel();
                }
            }
            KeyCode::Enter => {
                if field_edit {
                    app.field_edit_commit();
                } else if link_edit {
                    app.link_edit_submit();
                } else {
                    app.log_compose_submit();
                }
            }
            KeyCode::Tab if link_edit => app.link_edit_tab(),
            KeyCode::Backspace => {
                if field_edit {
                    app.field_edit_backspace();
                } else if link_edit {
                    app.link_edit_backspace();
                } else {
                    app.log_compose_backspace();
                }
            }
            _ if accepts_text_input(key).is_some() => {
                let ch = accepts_text_input(key).unwrap();
                if field_edit {
                    app.field_edit_type(ch);
                } else if link_edit {
                    app.link_edit_type(ch);
                } else {
                    app.log_compose_type(ch);
                }
            }
            _ => {}
        }
        return;
    }
    match key.code {
        KeyCode::Esc => {
            // Esc collapses the focused section first, then closes the modal.
            let stop = app.modal.as_ref().and_then(|m| m.stop());
            if let Some(super::app::ModalStop::Section(s)) = stop {
                if let Some(m) = app.modal.as_ref() {
                    if !m.collapsed[s] {
                        app.modal_toggle_section(s);
                        return;
                    }
                }
            }
            if app.notes_modified() {
                app.exit_insert();
            }
            app.close_modal();
        }
        KeyCode::Char('/') if key.modifiers == KeyModifiers::NONE => app.open_palette(),
        KeyCode::Char('?') if accepts_shifted_shortcut(key) => app.help_open = true,
        KeyCode::Char('j') | KeyCode::Down if key.modifiers == KeyModifiers::NONE => {
            app.modal_move(1)
        }
        KeyCode::Char('k') | KeyCode::Up if key.modifiers == KeyModifiers::NONE => {
            app.modal_move(-1)
        }
        KeyCode::Tab => app.modal_move(1),
        KeyCode::BackTab => app.modal_move(-1),
        KeyCode::Enter => app.modal_enter(),
        KeyCode::Char('e') | KeyCode::Char('i') if key.modifiers == KeyModifiers::NONE => {
            app.modal_notes_begin()
        }
        KeyCode::Char('s') if key.modifiers.contains(KeyModifiers::CONTROL) => app.modal_save(),
        KeyCode::Char('c') if key.modifiers == KeyModifiers::NONE => app.modal_close_task(),
        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
            app.open_delete_task_dialog()
        }
        KeyCode::Char('d') if key.modifiers == KeyModifiers::NONE => {
            if let Some(super::app::ModalStop::LinkRow(i)) =
                app.modal.as_ref().and_then(|m| m.stop())
            {
                app.modal_delete_link(i);
            }
        }
        KeyCode::Char('o') if key.modifiers == KeyModifiers::NONE => {
            if let Some(super::app::ModalStop::LinkRow(i)) =
                app.modal.as_ref().and_then(|m| m.stop())
            {
                app.modal_open_link(i);
            }
        }
        KeyCode::Char('n') if key.modifiers == KeyModifiers::NONE => app.link_edit_begin(),
        KeyCode::Char('u') if key.modifiers == KeyModifiers::NONE => app.undo_link(),
        _ => {}
    }
}

/// Current git branch of `root`, or `<none>` outside a git repo / on
/// failure (the context block shows it verbatim).
pub fn git_branch(root: &Path) -> String {
    let ok = std::process::Command::new("git")
        .args(["-C", &root.to_string_lossy(), "branch", "--show-current"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());
    match ok {
        Some(b) => b,
        None => "<none>".to_string(),
    }
}
