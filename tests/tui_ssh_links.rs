//! Link opening from the TUI, including the SSH and `su` cases.
//!
//! Locally the TUI uses the OS opener (unchanged). Over SSH that opener would
//! run on the remote machine, and under `su -l` in the other account's login
//! session, so a link is painted as an OSC 8 hyperlink on the toast line (the
//! viewer's terminal opens it on the viewer's machine) and copied to the
//! viewer's clipboard with OSC 52.

use std::path::PathBuf;

use lun::db::LinkTarget;
use lun::tui::app::App;
use lun::tui::buffer::Buffer;
use lun::tui::data;
use lun::tui::layout::Rect;
use lun::tui::render;
use lun::tui::terminal::{AnsiBackend, Backend};
use lun::{Lun, ProjectSpec, TaskSpec};

fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "lun-tui-ssh-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

fn app_with_link(tag: &str) -> (App, String, String) {
    let root = temp_root(tag);
    let lun = Lun::init(&root).unwrap();
    lun.create_project(ProjectSpec {
        name: "demo".to_string(),
        status: Some("active".to_string()),
        message: Some("seed".to_string()),
        user: None,
    })
    .unwrap();
    let task = lun
        .create_task(TaskSpec {
            title: "linked task".to_string(),
            project: None,
            status: Some("planning".to_string()),
            priority: Some("med".to_string()),
            assignee: None,
            branch: None,
            scope: None,
            labels: None,
            message: Some("seed".to_string()),
            user: None,
        })
        .unwrap();
    let uri = "hermes://open/20261129_060923_27f488".to_string();
    lun.add_link(
        LinkTarget::Task(task.id),
        "chat session",
        &uri,
        Some("link"),
        None,
    )
    .unwrap();
    let d = data::load(&lun, "0.1.0", &root.display().to_string(), "<none>".into(), None).unwrap();
    let mut app = App::with_store(d, root, lun);
    app.active_card = Some(task.task_key.clone());
    (app, task.task_key, uri)
}

#[test]
fn ssh_link_is_copied_and_painted_as_an_osc8_hyperlink() {
    let (mut app, _key, uri) = app_with_link("paint");
    app.remote = true;
    app.update_layout(Rect::new(0, 0, 160, 45));
    app.open_first_link();
    assert_eq!(app.clipboard_request.as_deref(), Some(uri.as_str()));
    assert_eq!(app.link_hint.as_deref(), Some(uri.as_str()));

    let area = Rect::new(0, 0, 160, 45);
    let mut buf = Buffer::empty(area);
    render::paint(&mut buf, area, &app);
    let toast_y = 43u16;
    let linked = (1..159)
        .filter(|&x| buf.get(x, toast_y).link.is_some())
        .count();
    assert!(linked > 10, "toast row should be a hyperlink, got {linked}");
}

#[test]
fn local_open_does_not_paint_a_hyperlink() {
    let (mut app, _key, _uri) = app_with_link("local");
    app.remote = false;
    // The opener is not run here (that would launch an app); assert the
    // remote-only path is off by checking the hint stays empty after a
    // control-character refusal.
    app.open_link("hermes://bad\u{7}");
    assert!(app.link_hint.is_none());
}

#[test]
fn the_backend_writes_and_closes_osc8() {
    let mut backend = AnsiBackend::with_size(Vec::new(), Rect::new(0, 0, 20, 1));
    let mut cell = lun::tui::buffer::Cell::default();
    cell.set_char('x');
    cell.set_link(Some("hermes://open/abc".into()));
    backend.draw(std::iter::once((0, 0, &cell))).unwrap();
    let out = backend.writer_mut().clone();
    let text = String::from_utf8_lossy(&out);
    assert!(
        text.contains("\u{1b}]8;;hermes://open/abc\u{1b}\\"),
        "missing OSC 8 open in {text:?}"
    );
    assert!(
        text.contains("\u{1b}]8;;\u{1b}\\"),
        "missing OSC 8 close in {text:?}"
    );
}

/// `su -l hermes` from colton's terminal: the shell runs as hermes (502) on a
/// terminal colton (501) owns, colton (501) is the account at the screen, and
/// `su -l` has wiped every `SSH_*` variable. `open` would launch in hermes's
/// login session, which is not on screen, so the TUI must take the same path
/// as over SSH.
#[test]
fn a_terminal_owned_by_another_account_takes_the_ssh_link_path() {
    assert!(App::remote_from(false, Some(501), Some(501), 502));
    // Linux: no screen owner to ask, the terminal's owner alone decides.
    assert!(App::remote_from(false, Some(501), None, 502));
    // The terminal's own account at its own screen: local, the opener runs.
    assert!(!App::remote_from(false, Some(501), Some(501), 501));
    assert!(!App::remote_from(false, Some(501), None, 501));
    // No terminal and no screen owner (piped, scheduled, Linux): stay local.
    assert!(!App::remote_from(false, None, None, 502));
    // An SSH session decides on its own, with or without a terminal.
    assert!(App::remote_from(true, Some(502), Some(502), 502));
    assert!(App::remote_from(true, None, None, 502));

    // The flag that decision sets is the one `open_link` reads: copied and
    // painted, not opened.
    let (mut app, _key, uri) = app_with_link("su");
    app.remote = App::remote_from(false, Some(501), Some(501), 502);
    app.update_layout(Rect::new(0, 0, 160, 45));
    app.open_first_link();
    assert_eq!(app.clipboard_request.as_deref(), Some(uri.as_str()));
    assert_eq!(app.link_hint.as_deref(), Some(uri.as_str()));
}

/// `:Lun` inside nvim (or a `tmux` started) after `su -l hermes`: nvim's
/// terminal is a new one, owned by hermes, so the terminal check sees
/// nothing wrong. The account at the screen is still colton, and that is
/// what keeps the opener from launching in hermes's session.
#[test]
fn a_terminal_opened_after_su_is_caught_by_the_screen_owner() {
    assert!(App::remote_from(false, Some(502), Some(501), 502));
    // Colton's own terminal and screen, without su: local.
    assert!(!App::remote_from(false, Some(501), Some(501), 501));
}

/// On macOS the screen owner is the owner of `/dev/console`; where the
/// platform has no answer it is `None`.
#[test]
fn the_screen_owner_is_the_console_owner_when_the_platform_has_one() {
    use std::os::unix::fs::MetadataExt;
    if let Some(owner) = lun::cli::screen_owner_uid() {
        assert_eq!(owner, std::fs::metadata("/dev/console").unwrap().uid());
    }
}
