//! Phase 6 tests: TUI task view, vim keybindings, and logs.
//!
//! Same two-layer approach as tests/phase5.rs:
//! - `term::handle_key` — the pure key dispatcher (normal/insert modes,
//!   statusline, task navigation, palette command lines).
//! - `render::paint` — headless rendering into a `tui::buffer::Buffer`,
//!   asserting the task view, log view, and mode-aware hint bar.
//! - `tui::data` — snapshot loading (logs, attachments, links) and the
//!   `:status` / `/log` query resolver against a real DB fixture.

use lun::tui::app::{App, Mode, PickerKind, TaskFocus, View};
use lun::tui::data;
use lun::tui::render;
use lun::tui::term;
use lun::{Lun, ProjectSpec, TaskSpec};
use lun::tui::buffer::Buffer;
use lun::tui::layout::Rect;

use lun::tui::event::{KeyCode, KeyEvent, KeyModifiers};

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn key_with_modifiers(code: KeyCode, modifiers: KeyModifiers) -> KeyEvent {
    KeyEvent::new(code, modifiers)
}

/// Render one frame of `app` at w×h and return the screen as lines of text.
fn screen(app: &App, w: u16, h: u16) -> String {
    let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
    render::paint(&mut buf, Rect::new(0, 0, w, h), app);
    let content = buf.content();
    let mut out = String::new();
    for y in 0..h {
        for x in 0..w {
            out.push_str(content[y as usize * w as usize + x as usize].symbol());
        }
        out.push('\n');
    }
    out
}

fn temp_root(name: &str) -> std::path::PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("lun-p6-test-{name}-{}-{}", std::process::id(), n));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Fixture: project "webapp" (P-001) with four tasks, one attachment
/// and one link on T-001, plus a COMMENT log entry on T-001 so the log
/// view has something to show per task.
fn fixture() -> (std::path::PathBuf, Lun) {
    let root = temp_root("fx6");
    let lun = Lun::init(&root).unwrap();
    let p1 = lun
        .create_project(ProjectSpec {
            name: "webapp".into(),
            ..Default::default()
        })
        .unwrap();
    for (title, status, priority) in [
        ("set up sim", "planning", "med"),
        ("tune cache", "review", "high"),
        ("write methods", "waiting-on", "low"),
        ("implement latency", "closed", "med"),
    ] {
        lun.create_task(TaskSpec {
            title: title.into(),
            project: Some(p1.id),
            status: Some(status.into()),
            priority: Some(priority.into()),
            assignee: Some("me".into()),
            branch: None,
            labels: None,
            message: None,
            scope: None,
            user: None,
        })
        .unwrap();
    }
    // T-001 = "set up sim" (first real task, row id 1).
    lun.add_attachment(1, "mock.png", "/tmp/mock.png", None, None)
        .unwrap();
    lun.add_link(
        lun::LinkTarget::Task(1),
        "obsidian",
        "obsidian://open?vault=personal&file=ball-bounce",
        None,
        None,
    )
    .unwrap();
    lun.log(
        "task",
        1,
        "COMMENT",
        "",
        "{\"note\": \"watch cache\"}",
        None,
    )
    .unwrap();
    (root, lun)
}

fn app_for(root: &std::path::Path) -> App {
    let lun = Lun::open(root).unwrap();
    // Use the actual project key generated for "webapp" when it exists;
    // some tests load an empty board with no such project.
    let p_key = lun.project_by_name("webapp").ok().map(|p| p.project_key);
    let d = data::load(&lun, "0.1.0", "repo-path", "main".into(), p_key.as_deref()).unwrap();
    App::with_store(d, root.to_path_buf(), lun)
}

fn app_with_store(root: &std::path::Path) -> App {
    app_for(root)
}

// ---------------------------------------------------------------------------
// Data layer (Phase 6 additions)
// ---------------------------------------------------------------------------

#[test]
fn data_load_snapshots_logs_attachments_links() {
    let (root, lun) = fixture();
    let d = data::load(&lun, "0.1.0", "p", "b".into(), None).unwrap();
    // T-001..T-004 each have a CREATE log; T-001 adds ATTACH + LINK + COMMENT.
    assert_eq!(d.logs.len(), 4 + 3);
    assert_eq!(d.attachments.len(), 1);
    assert_eq!(d.links.len(), 1);
    assert_eq!(d.logs_for_task(1).len(), 4); // CREATE, ATTACH, LINK, COMMENT
    assert_eq!(d.attachments_for_task(1).len(), 1);
    assert_eq!(d.links_for_task(1).len(), 1);
    assert_eq!(d.attachments_for_task(2).len(), 0);
    // Task logs come back newest first per task (DB order).
    let newest = d.logs_for_task(1)[0];
    assert_eq!(newest.action, "COMMENT");
    drop(lun);
    drop(root);
}

#[test]
fn data_project_log_merges_task_entries_newest_first() {
    let (root, lun) = fixture();
    let d = data::load(&lun, "0.1.0", "p", "b".into(), None).unwrap();
    let p_id = d.projects[1].id; // webapp
    let entries = d.project_log_entries(p_id);
    // CREATE project + 4 task CREATEs + ATTACH + LINK + COMMENT = 8.
    assert_eq!(entries.len(), 8);
    // Newest id first.
    for w in entries.windows(2) {
        assert!(w[0].id > w[1].id);
    }
    drop(lun);
    drop(root);
}

#[test]
fn resolve_log_query_precedence_and_ambiguity() {
    let (root, lun) = fixture();
    let d = data::load(&lun, "0.1.0", "p", "b".into(), None).unwrap();

    // Capture generated keys for assertions.
    let t2_key = lun.task_by_id(2).unwrap().task_key;
    let p_key = lun.project_by_name("webapp").unwrap().project_key;

    // Task key.
    match data::resolve_log_query(&d, t2_key.as_str()).unwrap() {
        data::LogSubject::Task(i) => assert_eq!(d.tasks[i].task_key, t2_key),
        other => panic!("expected task subject, got {other:?}"),
    }
    // Project key.
    match data::resolve_log_query(&d, p_key.as_str()).unwrap() {
        data::LogSubject::Project(i) => assert_eq!(d.projects[i].name, "webapp"),
        other => panic!("expected project subject, got {other:?}"),
    }
    // Exact task title.
    match data::resolve_log_query(&d, "tune cache").unwrap() {
        data::LogSubject::Task(i) => assert_eq!(d.tasks[i].task_key, t2_key),
        other => panic!("expected task subject, got {other:?}"),
    }
    // Project name.
    assert!(matches!(
        data::resolve_log_query(&d, "webapp").unwrap(),
        data::LogSubject::Project(1)
    ));
    // No match / ambiguous / empty.
    assert!(data::resolve_log_query(&d, "nope").is_err());
    assert!(data::resolve_log_query(&d, "  ").is_err());
    drop(lun);
    drop(root);
}

#[test]
fn resolve_log_query_ambiguous_title_lists_keys() {
    let root = temp_root("amb");
    let lun = Lun::init(&root).unwrap();
    let p1 = lun
        .create_project(ProjectSpec {
            name: "proj".into(),
            ..Default::default()
        })
        .unwrap();
    for title in ["dup", "dup"] {
        lun.create_task(TaskSpec {
            title: title.into(),
            project: Some(p1.id),
            ..Default::default()
        })
        .unwrap();
    }
    let t1_key = lun.task_by_id(1).unwrap().task_key;
    let t2_key = lun.task_by_id(2).unwrap().task_key;
    let d = data::load(&lun, "0.1.0", "p", "b".into(), None).unwrap();
    let err = data::resolve_log_query(&d, "dup").unwrap_err();
    assert!(err.contains("ambiguous"), "got: {err}");
    assert!(err.contains(&t1_key) && err.contains(&t2_key));
    drop(lun);
    drop(root);
}

// ---------------------------------------------------------------------------
// Key dispatch: normal mode + vim navigation
// ---------------------------------------------------------------------------

#[test]
fn t_opens_current_task_and_j_k_moves_card_selection() {
    let (root, lun) = fixture();
    let mut app = app_for(&root);
    let t1_key = lun.task_by_id(1).unwrap().task_key;
    assert!(app.active_card.is_none());

    // j/k walk the visible cards (column by column); the selection is a key.
    term::handle_key(&mut app, &key(KeyCode::Char('j')));
    assert_eq!(app.active_card.as_deref(), Some(t1_key.as_str()));
    let first = app.active_card.clone().unwrap();
    term::handle_key(&mut app, &key(KeyCode::Char('j')));
    assert_ne!(app.active_card, Some(first));
    term::handle_key(&mut app, &key(KeyCode::Char('k')));
    assert_eq!(app.active_card.as_deref(), Some(t1_key.as_str()));

    // t opens the task window for the selected card.
    term::handle_key(&mut app, &key(KeyCode::Char('t')));
    assert_eq!(app.view, View::Task);
    assert!(app.modal.is_some());
    assert_eq!(app.modal.as_ref().unwrap().key, t1_key);
    assert_eq!(app.mode, Mode::Normal);
}

#[test]
fn t_does_nothing_when_no_tasks() {
    let root = temp_root("empty");
    let _lun = Lun::init(&root).unwrap();
    let mut app = app_for(&root);
    assert!(app.current_task().is_none());
    term::handle_key(&mut app, &key(KeyCode::Char('t')));
    assert_ne!(app.view, View::Task);
    assert!(app.modal.is_none());
}

#[test]
fn insert_mode_types_newlines_backspace_and_esc_returns() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    term::handle_key(&mut app, &key(KeyCode::Char('t'))); // task view
    term::handle_key(&mut app, &key(KeyCode::Char('i')));
    assert_eq!(app.mode, Mode::Insert);

    for c in "hello".chars() {
        term::handle_key(&mut app, &key(KeyCode::Char(c)));
    }
    assert_eq!(app.notes_draft, "hello");
    assert!(app.notes_dirty);
    assert!(app.notes_modified());

    term::handle_key(&mut app, &key(KeyCode::Enter));
    assert_eq!(app.notes_draft, "hello\n");

    term::handle_key(&mut app, &key(KeyCode::Backspace));
    assert_eq!(app.notes_draft, "hello");

    // Esc returns to normal mode; the draft is kept as an unsaved draft.
    term::handle_key(&mut app, &key(KeyCode::Esc));
    assert_eq!(app.mode, Mode::Normal);
    assert!(!app.notes_modified());
    assert_eq!(app.notes_draft, "hello");
}

#[test]
fn enter_notes_edit_only_in_task_view() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    app.view = View::Status;
    term::handle_key(&mut app, &key(KeyCode::Char('i')));
    assert_eq!(app.mode, Mode::Normal); // not in task view: no-op
    app.view = View::Task;
    term::handle_key(&mut app, &key(KeyCode::Char('i')));
    assert_eq!(app.mode, Mode::Insert);
}

#[test]
fn unsaved_note_blocks_view_switches_and_quit() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    term::handle_key(&mut app, &key(KeyCode::Char('t')));
    term::handle_key(&mut app, &key(KeyCode::Char('i')));
    term::handle_key(&mut app, &key(KeyCode::Char('x')));
    assert!(app.notes_modified());

    // Switching views is blocked.
    term::handle_key(&mut app, &key(KeyCode::Char('/')));
    assert!(!app.palette_open);

    // q is blocked by the palette-level guard: run /quit with the palette.
    app.open_palette();
    app.palette_query = "quit".into();
    term::handle_key(&mut app, &key(KeyCode::Enter));
    assert!(!app.quit);
    let (msg, is_err) = app.message.clone().unwrap();
    assert!(is_err);
    assert!(msg.contains("unsaved"));

    // Esc out of insert (keeping the draft) unblocks everything.
    app.mode = Mode::Insert;
    term::handle_key(&mut app, &key(KeyCode::Esc));
    app.open_palette();
    app.palette_query = "quit".into();
    term::handle_key(&mut app, &key(KeyCode::Enter));
    assert!(app.quit);
}

#[test]
fn h_l_move_column_focus() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    term::handle_key(&mut app, &key(KeyCode::Char('j')));
    let planning = app.active_card.clone().unwrap();
    assert_eq!(app.board_focus_col, 0);
    // l jumps to the nearest card in the next non-empty column.
    term::handle_key(&mut app, &key(KeyCode::Char('l')));
    assert!(app.board_focus_col > 0);
    assert_ne!(app.active_card, Some(planning));
    term::handle_key(&mut app, &key(KeyCode::Char('h')));
    assert_eq!(app.board_focus_col, 0);
    assert_eq!(app.view, View::Board);
}

#[test]
fn colon_opens_command_prompt_and_executes_status_query() {
    let (root, lun) = fixture();
    let mut app = app_for(&root);
    let t1_key = lun.task_by_id(1).unwrap().task_key;
    term::handle_key(&mut app, &key(KeyCode::Char(':')));
    assert!(app.palette_open);
    for c in format!("status {t1_key}").chars() {
        term::handle_key(&mut app, &key(KeyCode::Char(c)));
    }
    term::handle_key(&mut app, &key(KeyCode::Enter));
    assert!(!app.palette_open);
    assert_eq!(app.view, View::Output);
    let out = app.output.as_ref().unwrap();
    assert!(out.text.contains(&format!("**Task {t1_key}**")), "{}", out.text);
}

#[test]
fn bare_log_command_uses_current_project_context() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    term::handle_key(&mut app, &key(KeyCode::Char('/')));
    for c in "log".chars() {
        term::handle_key(&mut app, &key(KeyCode::Char(c)));
    }
    term::handle_key(&mut app, &key(KeyCode::Enter));
    let out = app.output.as_ref().unwrap();
    assert!(out.text.contains("webapp"));
    assert!(out.text.contains("CREATE"));
}

#[test]
fn command_prompt_bad_target_shows_error() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    term::handle_key(&mut app, &key(KeyCode::Char(':')));
    for c in "bogus foo".chars() {
        term::handle_key(&mut app, &key(KeyCode::Char(c)));
    }
    term::handle_key(&mut app, &key(KeyCode::Enter));
    let out = app.output.as_ref().unwrap();
    assert!(out.is_error);
    assert!(out.text.contains("bogus"));
    assert_eq!(app.view, View::Output);

    // Bad target: stays put, error shown.
    term::handle_key(&mut app, &key(KeyCode::Char(':')));
    for c in "status no-such-task".chars() {
        term::handle_key(&mut app, &key(KeyCode::Char(c)));
    }
    term::handle_key(&mut app, &key(KeyCode::Enter));
    let out = app.output.as_ref().unwrap();
    assert!(out.is_error);
    assert!(out.text.contains("no-such-task"));
}

#[test]
fn command_prompt_esc_closes_without_running() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    term::handle_key(&mut app, &key(KeyCode::Char(':')));
    for c in "status T-001".chars() {
        term::handle_key(&mut app, &key(KeyCode::Char(c)));
    }
    term::handle_key(&mut app, &key(KeyCode::Esc));
    assert!(app.palette_open);
    assert!(app.palette_vim_nav);
    term::handle_key(&mut app, &key(KeyCode::Esc));
    assert!(!app.palette_open);
    assert_eq!(app.palette_query, "");
    assert_eq!(app.view, View::Board);
}

#[test]
fn leader_space_f_f_opens_the_title_finder() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    term::handle_key(&mut app, &key(KeyCode::Char(' ')));
    term::handle_key(&mut app, &key(KeyCode::Char('f')));
    term::handle_key(&mut app, &key(KeyCode::Char('f')));
    let picker = app.picker.as_ref().expect("Space f f opens a picker");
    assert_eq!(picker.kind, PickerKind::TaskFinder);
    assert!(picker.query.is_empty());
    assert!(!app.palette_open);
}

#[test]
fn leader_space_c_p_copies_the_selected_task_key() {
    let (root, lun) = fixture();
    let mut app = app_for(&root);
    let t1_key = lun.task_by_id(1).unwrap().task_key;

    // j selects the first card; Space c p hands its key to the clipboard request.
    term::handle_key(&mut app, &key(KeyCode::Char('j')));
    assert_eq!(app.active_card.as_deref(), Some(t1_key.as_str()));
    term::handle_key(&mut app, &key(KeyCode::Char(' ')));
    term::handle_key(&mut app, &key(KeyCode::Char('c')));
    term::handle_key(&mut app, &key(KeyCode::Char('p')));
    assert_eq!(app.clipboard_request.as_deref(), Some(t1_key.as_str()));

    // Space c c is no longer the copy chord.
    app.clipboard_request = None;
    term::handle_key(&mut app, &key(KeyCode::Char(' ')));
    term::handle_key(&mut app, &key(KeyCode::Char('c')));
    term::handle_key(&mut app, &key(KeyCode::Char('c')));
    assert!(app.clipboard_request.is_none(), "Space c c must not copy any more");
}

#[test]
fn leader_space_f_g_opens_the_text_finder() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    term::handle_key(&mut app, &key(KeyCode::Char(' ')));
    term::handle_key(&mut app, &key(KeyCode::Char('f')));
    term::handle_key(&mut app, &key(KeyCode::Char('g')));
    let picker = app.picker.as_ref().expect("Space f g opens a picker");
    assert_eq!(picker.kind, PickerKind::TextFinder);
    assert!(!app.palette_open);
}

#[test]
fn slash_prefixed_query_runs_status_in_tui_palette() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    open_palette_and_run(&mut app, "/webapp");
    let out = app.output.as_ref().unwrap();
    assert!(!out.is_error, "{}", out.text);
    assert!(out.text.contains("Project: webapp"), "{}", out.text);
}

#[test]
fn command_bracket_shortcuts_navigate_screen_history() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    app.enter_view(View::Project, "");
    app.enter_view(View::Help, "");
    assert_eq!(app.view, View::Help);

    term::handle_key(
        &mut app,
        &key_with_modifiers(KeyCode::Char('['), KeyModifiers::SUPER),
    );
    assert_eq!(app.view, View::Project);

    term::handle_key(
        &mut app,
        &key_with_modifiers(KeyCode::Char(']'), KeyModifiers::SUPER),
    );
    assert_eq!(app.view, View::Help);

    term::handle_key(&mut app, &key(KeyCode::Char('[')));
    assert_eq!(app.view, View::Project);

    term::handle_key(&mut app, &key(KeyCode::Char(']')));
    assert_eq!(app.view, View::Help);
}

#[test]
fn backspace_in_command_prompt_edits_query() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    term::handle_key(&mut app, &key(KeyCode::Char(':')));
    for c in "status T-002".chars() {
        term::handle_key(&mut app, &key(KeyCode::Char(c)));
    }
    for _ in 0..5 {
        term::handle_key(&mut app, &key(KeyCode::Backspace));
    }
    assert_eq!(app.palette_query, "status ");
}

// ---------------------------------------------------------------------------
// Palette command lines (/task, /log)
// ---------------------------------------------------------------------------

fn open_palette_and_run(app: &mut App, query: &str) {
    term::handle_key(app, &key(KeyCode::Char('/')));
    for c in query.chars() {
        term::handle_key(app, &key(KeyCode::Char(c)));
    }
    term::handle_key(app, &key(KeyCode::Enter));
}

#[test]
fn palette_task_command_line_selects_task() {
    let (root, lun) = fixture();
    let mut app = app_for(&root);
    let t3_key = lun.task_by_id(3).unwrap().task_key;
    open_palette_and_run(&mut app, &format!("task {t3_key}"));
    assert_eq!(app.view, View::Output);
    assert!(app.current_task().unwrap().task_key == t3_key);
    assert!(app.output.as_ref().unwrap().text.contains(&format!("Task {t3_key}")));
}

#[test]
fn palette_task_by_title_selects_task() {
    let (root, lun) = fixture();
    let mut app = app_for(&root);
    let t3_key = lun.task_by_id(3).unwrap().task_key;
    open_palette_and_run(&mut app, "task \"write methods\"");
    assert_eq!(app.view, View::Output);
    assert!(app.current_task().unwrap().task_key == t3_key);
}

#[test]
fn palette_task_bad_key_shows_error_and_stays() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    open_palette_and_run(&mut app, "task T-999");
    assert_eq!(app.view, View::Output);
    let out = app.output.as_ref().unwrap();
    assert!(out.is_error);
    assert!(out.text.contains("T-999"));
}

#[test]
fn palette_log_command_line_selects_subject() {
    let (root, lun) = fixture();
    let mut app = app_for(&root);
    let t4_key = lun.task_by_id(4).unwrap().task_key;
    open_palette_and_run(&mut app, &format!("log {t4_key}"));
    assert_eq!(app.view, View::Output);
    assert!(app.output.as_ref().unwrap().text.contains("CREATE"));
    assert!(app.current_task().unwrap().task_key == t4_key);
}

#[test]
fn palette_log_default_is_current_project() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root); // current project: webapp (idx 1)
    open_palette_and_run(&mut app, "log");
    assert_eq!(app.view, View::Output);
    assert!(app.output.as_ref().unwrap().text.contains("webapp"));
}

#[test]
fn palette_task_command_with_spaces_between_words() {
    let (root, lun) = fixture();
    let mut app = app_for(&root);
    let t1_key = lun.task_by_id(1).unwrap().task_key;
    // "/task  T-001" (double space) still works: rest is trimmed.
    open_palette_and_run(&mut app, &format!("task  {t1_key}"));
    assert_eq!(app.view, View::Output);
    assert!(app.current_task().unwrap().task_key == t1_key);
}

// ---------------------------------------------------------------------------
// Headless rendering
// ---------------------------------------------------------------------------

#[test]
fn task_window_renders_fields_notes_links_and_history() {
    let (root, lun) = fixture();
    let mut app = app_for(&root);
    let t1_key = lun.task_by_id(1).unwrap().task_key;
    app.open_modal_key(&t1_key); // T-001: attachment, link, COMMENT
    app.modal_toggle_section(0); // Details
    app.modal_toggle_section(1); // Links
    app.modal_toggle_section(3); // Attachments
    app.update_layout(Rect::new(0, 0, 100, 45));
    let s = screen(&app, 100, 45);

    assert!(s.contains(&format!("{t1_key} — set up sim")), "{s}");
    for label in ["Status", "Priority", "Project", "Scope", "Assignee", "Title"] {
        assert!(s.contains(label), "missing field {label}:\n{s}");
    }
    assert!(s.contains("webapp"));
    assert!(s.contains("set up sim"));
    assert!(s.contains("Notes"));
    assert!(s.contains("Attachments"));
    assert!(s.contains("mock.png"));
    assert!(s.contains("Links"));
    assert!(s.contains("obsidian"));
    assert!(s.contains("Logs"));
    assert!(s.contains("COMMENT"));
    // The web modal's log rows show the message only; a COMMENT's JSON
    // details stay in the CLI's own log views.
    assert!(!s.contains("\"note\""));
}

#[test]
fn task_view_without_a_modal_paints_the_board() {
    let root = temp_root("empty2");
    let _lun = Lun::init(&root).unwrap();
    let mut app = app_for(&root);
    app.view = View::Task;
    let s = screen(&app, 80, 24);
    assert!(s.contains("● lun"), "{s}");
    assert!(s.contains("PLANNING"));
}

#[test]
fn task_window_notes_edit_shows_the_draft() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    let key = app.data.tasks[0].task_key.clone();
    app.open_modal_key(&key);
    app.modal_notes_begin();
    app.notes_draft = "first line\nsecond line".into();
    app.notes_dirty = true;
    let s = screen(&app, 90, 40);
    assert!(s.contains("first line"), "{s}");
    assert!(s.contains("second line"));
    let last = s.lines().last().unwrap();
    assert!(last.contains("ctrl-s") || s.contains("ctrl-s save"), "{s}");
}

#[test]
fn log_view_task_renders_header_and_entries() {
    let (root, lun) = fixture();
    let mut app = app_for(&root);
    let t1_key = lun.task_by_id(1).unwrap().task_key;
    app.log_subject = Some(data::LogSubject::Task(0));
    app.view = View::Log;
    let s = screen(&app, 90, 40);
    assert!(s.contains(&format!("Log: Task {t1_key} \"set up sim\"")));
    assert!(s.contains("CREATE"));
    assert!(s.contains("ATTACH"));
    assert!(s.contains("LINK"));
    assert!(s.contains("COMMENT"));
    assert!(s.contains("Commit:"));
    assert!(s.contains("watch cache"));
}

#[test]
fn log_view_project_renders_merged_newest_first() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    app.log_subject = Some(data::LogSubject::Project(1));
    app.view = View::Log;
    let s = screen(&app, 90, 50);
    assert!(s.contains("Log: webapp"));
    // Project logs render the commit MESSAGE per line (not the action
    // word), newest first: the last task created ("implement latency",
    // highest id) must appear before the first ("set up sim").
    let newest = s
        .find("add task \"implement latency\"")
        .expect("newest task create");
    let oldest = s
        .find("add task \"set up sim\"")
        .expect("oldest task create");
    assert!(newest < oldest, "newest-first order violated");
    // The project's own CREATE entry (its commit message) is present.
    assert!(s.contains("create project \"webapp\""));
}

#[test]
fn log_view_without_subject_says_why() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    app.view = View::Log;
    let s = screen(&app, 80, 24);
    assert!(s.contains("no log subject"));
}

#[test]
fn statusline_renders_prompt_on_hint_bar() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    app.palette_open = true;
    app.palette_query = "status T-001".into();
    let s = screen(&app, 80, 24);
    let last = s.lines().last().unwrap();
    assert!(last.contains("status T-001"));
}

#[test]
fn help_view_lists_phase6_keys() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    app.view = View::Help;
    let s = screen(&app, 90, 30);
    assert!(s.contains("HELP"));
    assert!(s.contains(":status"));
    assert!(s.contains("open the current task"));
    assert!(s.contains("quit lun"));
}

#[test]
fn arrows_home_end_page_and_gg_g_navigate() {
    let (root, lun) = fixture();
    let mut app = app_for(&root);
    let keys: Vec<String> = (1i64..=4).map(|i| lun.task_by_id(i).unwrap().task_key).collect();
    app.view = View::Status;
    term::handle_key(&mut app, &key(KeyCode::Down));
    assert_eq!(app.current_task().unwrap().task_key, keys[1]);
    term::handle_key(&mut app, &key(KeyCode::End));
    assert_eq!(app.current_task().unwrap().task_key, keys[3]);
    term::handle_key(&mut app, &key(KeyCode::Home));
    assert_eq!(app.current_task().unwrap().task_key, keys[0]);
    term::handle_key(&mut app, &key(KeyCode::PageDown));
    assert_eq!(app.current_task().unwrap().task_key, keys[1]);
    term::handle_key(&mut app, &key(KeyCode::Char('G')));
    assert_eq!(app.current_task().unwrap().task_key, keys[3]);
    term::handle_key(&mut app, &key(KeyCode::Char('g')));
    term::handle_key(&mut app, &key(KeyCode::Char('g')));
    assert_eq!(app.current_task().unwrap().task_key, keys[0]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn question_mark_help_backspace_and_task_open_focus_behave() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    app.view = View::Status;
    term::handle_key(&mut app, &key(KeyCode::Char('?')));
    assert_eq!(app.view, View::Help);
    term::handle_key(&mut app, &key(KeyCode::Backspace));
    assert_eq!(app.view, View::Status);

    app.view = View::Task;
    assert_eq!(app.task_focus, TaskFocus::Summary);
    term::handle_key(&mut app, &key(KeyCode::Right));
    assert_eq!(app.task_focus, TaskFocus::Notes);
    term::handle_key(&mut app, &key(KeyCode::Right));
    assert_eq!(app.task_focus, TaskFocus::Attachments);
    term::handle_key(&mut app, &key(KeyCode::Backspace));
    assert_eq!(app.task_focus, TaskFocus::Summary);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ctrl_l_opens_the_first_link_and_c_toggles_completion_with_store() {
    let (root, _lun) = fixture();
    let mut app = app_with_store(&root);
    let task_key = app.data.tasks[0].task_key.clone();
    app.select_key(&task_key);
    // This test is about the local opener. `detect_remote` reads who runs
    // the suite (SSH, the terminal's owner, the account at the screen), so
    // pin the local path instead of inheriting it.
    app.remote = false;
    std::env::set_var("LUN_OPEN_BIN", "true");
    term::handle_key(
        &mut app,
        &KeyEvent::new(KeyCode::Char('l'), KeyModifiers::CONTROL),
    );
    let (msg, _) = app.toast.clone().unwrap();
    assert!(msg.contains("Opened"), "{msg}");

    term::handle_key(&mut app, &key(KeyCode::Char('c')));
    assert_eq!(app.data.tasks[0].status, "closed");
    term::handle_key(&mut app, &key(KeyCode::Char('c')));
    assert_eq!(app.data.tasks[0].status, "planning");
    std::env::remove_var("LUN_OPEN_BIN");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn new_task_form_creates_tasks_in_selected_projects() {
    let (root, _lun) = fixture();
    let mut app = app_with_store(&root);

    app.enter_view(View::NewTask, "task on project");
    for _ in 0..7 {
        app.form_nav(1);
    }
    app.submit_form();
    let t1 = app
        .lun
        .as_ref()
        .unwrap()
        .tasks_by_title("task on project")
        .unwrap()
        .remove(0);
    let p1 = app.lun.as_ref().unwrap().project_by_name("webapp").unwrap();
    assert_eq!(t1.project_id, Some(p1.id));

    app.enter_view(View::NewTask, "task on unassigned");
    app.form_nav(1); // Project field
    app.form_cycle(-1); // Project -> P-000
    for _ in 0..6 {
        app.form_nav(1);
    }
    app.submit_form();
    let t2 = app
        .lun
        .as_ref()
        .unwrap()
        .tasks_by_title("task on unassigned")
        .unwrap()
        .remove(0);
    let p0 = app.lun.as_ref().unwrap().project_by_key("P-000").unwrap();
    assert_eq!(t2.project_id, Some(p0.id));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn new_project_form_creates_project_and_selects_it() {
    let (root, _lun) = fixture();
    let mut app = app_with_store(&root);

    app.enter_view(View::NewProject, "");
    for ch in "infra".chars() {
        app.form_type(ch);
    }
    app.form_nav(1);
    app.form_cycle(1); // inactive
    app.form_nav(1);
    app.submit_form();

    let p = app.lun.as_ref().unwrap().project_by_name("infra").unwrap();
    assert_eq!(p.status, "inactive");
    assert_eq!(
        app.data.projects[app.data.current_project].project_key,
        p.project_key
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn new_task_form_esc_enters_vim_nav_and_double_esc_cancels() {
    let (root, _lun) = fixture();
    let mut app = app_with_store(&root);
    let starting_tasks = app.data.tasks.len();

    app.enter_view(View::NewTask, "");
    term::handle_key(
        &mut app,
        &key_with_modifiers(KeyCode::Char('A'), KeyModifiers::SHIFT),
    );
    term::handle_key(
        &mut app,
        &key_with_modifiers(KeyCode::Char('_'), KeyModifiers::SHIFT),
    );
    if let Some(lun::tui::app::FormState::NewTask(draft)) = app.form() {
        assert_eq!(draft.title, "A_");
    } else {
        panic!("expected new-task form");
    }

    term::handle_key(&mut app, &key(KeyCode::Esc));
    assert!(app.form().is_some());
    assert!(app.form_vim_nav);
    if let Some(lun::tui::app::FormState::NewTask(draft)) = app.form() {
        assert_eq!(draft.field, 0);
    } else {
        panic!("expected new-task form");
    }

    term::handle_key(&mut app, &key(KeyCode::Char('j')));
    if let Some(lun::tui::app::FormState::NewTask(draft)) = app.form() {
        assert_eq!(draft.field, 1);
    } else {
        panic!("expected new-task form");
    }

    term::handle_key(&mut app, &key(KeyCode::Esc));
    assert!(app.form().is_some());
    term::handle_key(&mut app, &key(KeyCode::Esc));
    assert!(app.form().is_none());
    assert_eq!(app.data.tasks.len(), starting_tasks);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn move_form_reassigns_task_and_writes_update_log() {
    let (root, _lun) = fixture();
    let mut app = app_with_store(&root);
    app.view = View::Task;
    let t1_key = app.current_task().unwrap().task_key.clone();

    app.enter_view(View::MoveTask, "");
    app.form_cycle(-1); // move to P-000 Unassigned
    app.form_nav(1);
    app.submit_form();

    let t = app.lun.as_ref().unwrap().task_by_key(&t1_key).unwrap();
    let p0 = app.lun.as_ref().unwrap().project_by_key("P-000").unwrap();
    assert_eq!(t.project_id, Some(p0.id));
    let logs = app.lun.as_ref().unwrap().logs_for("task", t.id).unwrap();
    assert!(logs
        .iter()
        .any(|e| e.message.contains(&format!("move {t1_key} to Unassigned"))));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn dropped_paths_support_escaped_quoted_and_file_uri_without_copy() {
    let (root, _lun) = fixture();
    let mut app = app_with_store(&root);
    app.view = View::Task;
    let t1_key = app.current_task().unwrap().task_key.clone();

    let spaced = root.join("My File.pdf");
    let plain = root.join("second.txt");
    let local = root.join("third.txt");
    std::fs::write(&spaced, "a").unwrap();
    std::fs::write(&plain, "b").unwrap();
    std::fs::write(&local, "c").unwrap();

    let escaped_spaced = spaced.display().to_string().replace(' ', "\\ ");
    let drop_text = format!(
        "{} file://{} file://localhost{}",
        escaped_spaced,
        plain.display(),
        local.display()
    );
    app.attach_dropped_file(&drop_text);

    let t = app.lun.as_ref().unwrap().task_by_key(&t1_key).unwrap();
    assert!(t.notes.contains("[My File.pdf](file://"));
    assert!(t.notes.contains("[second.txt](file://"));
    assert!(t.notes.contains("[third.txt](file://"));
    assert!(t.notes.contains("My%20File.pdf"));
    assert!(
        !root.join(".lun/attachments").join("My File.pdf").exists(),
        "drop linking must not copy into .lun/attachments"
    );
    let links = app.lun.as_ref().unwrap().links_for_task(t.id).unwrap();
    assert!(links.iter().any(|l| l.uri.starts_with("file://")));

    let _ = std::fs::remove_dir_all(&root);
}

// Rendering must never panic on tiny screens (saturating clamps everywhere).
#[test]
fn tiny_screen_does_not_panic() {
    let (root, _lun) = fixture();
    let mut app = app_for(&root);
    for view in [
        View::Initial,
        View::Status,
        View::Board,
        View::Project,
        View::Task,
        View::Log,
        View::Help,
        View::Placeholder,
    ] {
        app.view = view;
        let _ = screen(&app, 5, 3);
    }
    app.mode = Mode::Insert;
    app.notes_draft = "x".into();
    app.palette_open = true;
    app.palette_query = "status T-001".into();
    let _ = screen(&app, 5, 3);
}
