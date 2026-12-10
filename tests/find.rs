//! Finder tests: `db::find_card_text` (one row per card, best snippet),
//! `GET /api/tasks/find`, and the TUI's `Space f f` / `Space f g` pickers.
//!
//! The matching rules themselves are unit-tested in `src/textfind.rs`; this
//! file proves the DB assembly, the endpoint contract (including that
//! `/api/tasks/{key}` does not swallow `/api/tasks/find`) and that the two
//! TUI chords open a live picker that lands on the card.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;

use lun::db::{LinkTarget, Lun, ProjectSpec, TaskSpec, TaskUpdateSpec};
use lun::server::serve_listener;
use lun::tui::app::{App, PickerKind, View};
use lun::tui::buffer::Buffer;
use lun::tui::data;
use lun::tui::event::{KeyCode, KeyEvent, KeyModifiers};
use lun::tui::layout::Rect;
use lun::tui::{render, term};

struct Resp {
    status: u16,
    body: Vec<u8>,
}

impl Resp {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

fn send(addr: SocketAddr, method: &str, path: &str) -> Resp {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    let req = format!("{method} {path} HTTP/1.1\r\nHost: t\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
    s.write_all(req.as_bytes()).unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("head end");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let status: u16 = head
        .lines()
        .next()
        .unwrap()
        .split(' ')
        .nth(1)
        .unwrap()
        .parse()
        .unwrap();
    Resp { status, body: raw[split + 4..].to_vec() }
}

fn temp_root(name: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "lun-find-{name}-{}-{}",
        std::process::id(),
        n
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// One card per source of a text hit, plus an archived card that must never
/// appear. Returns their keys.
struct Seeded {
    notes: String,
    log: String,
    link: String,
    attachment: String,
    archived: String,
    title: String,
}

fn seed(lun: &Lun) -> Seeded {
    let p = lun
        .create_project(ProjectSpec {
            name: "finder demo".to_string(),
            ..Default::default()
        })
        .unwrap();
    let mk = |title: &str| {
        lun.create_task(TaskSpec {
            title: title.to_string(),
            project: Some(p.id),
            ..Default::default()
        })
        .unwrap()
    };

    let notes = mk("telescope finder overlay");
    lun.update_task(
        notes.id,
        TaskUpdateSpec {
            notes: Some("## Notes\nthe notes mention a purple kestrel".to_string()),
            message: Some("notes".to_string()),
            ..Default::default()
        },
    )
    .unwrap();

    let log = mk("unrelated card");
    lun.log(
        "task",
        log.id,
        "COMMIT",
        "worked on the kestrel today",
        "{}",
        Some("test"),
    )
    .unwrap();

    let link = mk("linked card");
    lun.add_link(
        LinkTarget::Task(link.id),
        "kestrel docs",
        "https://example.com/kestrel",
        Some("link"),
        Some("test"),
    )
    .unwrap();

    let attachment = mk("attachment card");
    lun.add_attachment(
        attachment.id,
        "kestrel.png",
        "/tmp/kestrel.png",
        Some("attach"),
        Some("test"),
    )
    .unwrap();

    let archived = mk("archived kestrel");
    lun.archive_task(archived.id, Some("archive"), Some("test")).unwrap();

    let title = mk("kestrel in title");

    Seeded {
        notes: notes.task_key,
        log: log.task_key,
        link: link.task_key,
        attachment: attachment.task_key,
        archived: archived.task_key,
        title: title.task_key,
    }
}

#[test]
fn find_card_text_returns_one_row_per_card_best_field_first() {
    let root = temp_root("db");
    let lun = Lun::init(&root).unwrap();
    let keys = seed(&lun);

    let hits = lun.find_card_text("kestrel").unwrap();
    let order: Vec<&str> = hits.iter().map(|h| h.task_key.as_str()).collect();
    assert_eq!(
        order,
        vec![
            keys.title.as_str(),
            keys.notes.as_str(),
            keys.link.as_str(),
            keys.attachment.as_str(),
            keys.log.as_str(),
        ],
        "title < notes < link < attachment < log, archived excluded"
    );
    assert!(!order.contains(&keys.archived.as_str()), "archived card matched");

    let by_key = |key: &str| hits.iter().find(|h| h.task_key == key).unwrap();
    assert_eq!(by_key(&keys.title).field, "title");
    assert_eq!(by_key(&keys.notes).field, "notes");
    assert!(by_key(&keys.notes).snippet.contains("kestrel"));
    assert_eq!(by_key(&keys.notes).hits, 1);
    assert_eq!(by_key(&keys.link).field, "link");
    assert!(by_key(&keys.link).snippet.contains("kestrel docs"));
    assert_eq!(by_key(&keys.attachment).field, "attachment");
    assert_eq!(by_key(&keys.log).field, "log");
    assert!(by_key(&keys.log).snippet.contains("kestrel"));

    // Case-insensitive, and an empty query matches nothing.
    assert_eq!(lun.find_card_text("KESTREL").unwrap().len(), hits.len());
    assert!(lun.find_card_text("").unwrap().is_empty());
    assert!(lun.find_card_text("no such text").unwrap().is_empty());
}

#[test]
fn find_endpoint_answers_before_the_task_key_route() {
    let root = temp_root("http");
    let lun = Lun::init(&root).unwrap();
    let keys = seed(&lun);
    let data_dir = root.join(".lun");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let _ = serve_listener(lun, data_dir, listener);
    });

    let res = send(addr, "GET", "/api/tasks/find?q=kestrel");
    assert_eq!(res.status, 200, "{}", res.text());
    let body = res.text();
    assert!(body.starts_with('['), "{body}");
    assert!(body.contains("\"task_key\"") && body.contains("\"field\"") && body.contains("\"snippet\""));
    assert!(body.contains(&keys.title) && body.contains(&keys.notes));
    assert!(!body.contains(&keys.archived), "archived card leaked: {body}");
    // Shape order: the title hit is the first element.
    let title_at = body.find(&keys.title).unwrap();
    let notes_at = body.find(&keys.notes).unwrap();
    assert!(title_at < notes_at, "title hit should come first: {body}");

    let empty = send(addr, "GET", "/api/tasks/find?q=");
    assert_eq!((empty.status, empty.text().as_str()), (200, "[]"));

    // The old search kept its shape (a task array without `field`).
    let search = send(addr, "GET", "/api/tasks/search?q=kestrel");
    assert_eq!(search.status, 200);
    assert!(search.text().starts_with('['));
    assert!(!search.text().contains("\"field\""), "search shape changed");
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn app_for(root: &std::path::Path, lun: Lun) -> App {
    let data = data::load(&lun, "test", "/tmp", "main".to_string(), None).unwrap();
    App::with_store(data, root.to_path_buf(), lun)
}

fn type_text(app: &mut App, text: &str) {
    for ch in text.chars() {
        term::handle_key(app, &key(KeyCode::Char(ch)));
    }
}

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

#[test]
fn the_finder_paints_its_query_and_matches() {
    let root = temp_root("tui-paint");
    let lun = Lun::init(&root).unwrap();
    seed(&lun);
    let mut app = app_for(&root, lun);
    term::handle_key(&mut app, &key(KeyCode::Char(' ')));
    term::handle_key(&mut app, &key(KeyCode::Char('f')));
    term::handle_key(&mut app, &key(KeyCode::Char('f')));
    type_text(&mut app, "kestrel");
    let text = screen(&app, 100, 30);
    assert!(text.contains("Find card by title"), "{text}");
    assert!(text.contains("> kestrel"), "{text}");
    assert!(text.contains("kestrel in title"), "{text}");
}

#[test]
fn tui_space_f_f_opens_a_live_title_picker_and_enter_opens_the_card() {
    let root = temp_root("tui-ff");
    let lun = Lun::init(&root).unwrap();
    let keys = seed(&lun);
    let mut app = app_for(&root, lun);

    term::handle_key(&mut app, &key(KeyCode::Char(' ')));
    term::handle_key(&mut app, &key(KeyCode::Char('f')));
    term::handle_key(&mut app, &key(KeyCode::Char('f')));
    let picker = app.picker.as_ref().expect("Space f f opens a picker");
    assert_eq!(picker.kind, PickerKind::TaskFinder);
    assert!(app.picker_items().len() >= 5, "empty query lists the cards");

    type_text(&mut app, "kestrel");
    let items = app.picker_items();
    assert!(!items.is_empty());
    assert_eq!(items[0].1.as_deref(), Some(keys.title.as_str()), "{items:?}");

    // j and k are letters in a finder query, not navigation.
    type_text(&mut app, "j");
    assert_eq!(app.picker.as_ref().unwrap().query, "kestrelj");
    term::handle_key(&mut app, &key(KeyCode::Backspace));
    assert_eq!(app.picker.as_ref().unwrap().query, "kestrel");

    term::handle_key(&mut app, &key(KeyCode::Enter));
    assert!(app.picker.is_none());
    assert_eq!(app.view, View::Task);
    assert_eq!(app.modal.as_ref().unwrap().key, keys.title);
}

#[test]
fn tui_space_f_g_searches_inside_cards() {
    let root = temp_root("tui-fg");
    let lun = Lun::init(&root).unwrap();
    let keys = seed(&lun);
    let mut app = app_for(&root, lun);

    term::handle_key(&mut app, &key(KeyCode::Char(' ')));
    term::handle_key(&mut app, &key(KeyCode::Char('f')));
    term::handle_key(&mut app, &key(KeyCode::Char('g')));
    assert_eq!(app.picker.as_ref().unwrap().kind, PickerKind::TextFinder);
    assert!(app.picker_items().is_empty(), "nothing searched before a query");

    type_text(&mut app, "purple kestrel");
    let items = app.picker_items();
    assert!(!items.is_empty(), "notes hit should be listed");
    assert_eq!(items[0].1.as_deref(), Some(keys.notes.as_str()), "{items:?}");
    assert!(items[0].0.contains("notes"), "{items:?}");

    term::handle_key(&mut app, &key(KeyCode::Enter));
    assert_eq!(app.view, View::Task);
    assert_eq!(app.modal.as_ref().unwrap().key, keys.notes);

    // Back on the board, Esc closes a finder without changing the view.
    term::handle_key(&mut app, &key(KeyCode::Esc));
    assert_eq!(app.view, View::Board);
    term::handle_key(&mut app, &key(KeyCode::Char(' ')));
    term::handle_key(&mut app, &key(KeyCode::Char('f')));
    term::handle_key(&mut app, &key(KeyCode::Char('g')));
    assert!(app.picker.is_some());
    term::handle_key(&mut app, &key(KeyCode::Esc));
    assert!(app.picker.is_none());
    assert_eq!(app.view, View::Board);
}
