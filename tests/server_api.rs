//! The board API over loopback against an in-process server on a temp board:
//! JSON and query error texts, method and fallback behaviour, the embedded web
//! app, and attachment upload/download with awkward filenames.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use lun::db::Lun;
use lun::server::serve_listener;

struct Resp {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Resp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

fn start_board(tag: &str) -> (PathBuf, SocketAddr) {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("lun-api-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let lun = Lun::init(&root).expect("init board");
    let data = root.join(".lun");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let _ = serve_listener(lun, data, listener);
    });
    (root, addr)
}

fn send(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Resp {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(std::time::Duration::from_secs(10))).unwrap();
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: t\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    s.write_all(body).unwrap();
    let mut raw = Vec::new();
    s.read_to_end(&mut raw).unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("head end");
    let head = String::from_utf8_lossy(&raw[..split]).into_owned();
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap();
    let status: u16 = status_line.split(' ').nth(1).unwrap().parse().unwrap();
    let headers = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    Resp { status, headers, body: raw[split + 4..].to_vec() }
}

fn json_post(addr: SocketAddr, path: &str, body: &str) -> Resp {
    send(addr, "POST", path, &[("Content-Type", "application/json")], body.as_bytes())
}

fn multipart(parts: &[(&[u8], Option<&[u8]>, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, filename, content) in parts {
        out.extend_from_slice(b"--XB\r\nContent-Disposition: form-data; name=\"");
        out.extend_from_slice(name);
        out.push(b'"');
        if let Some(f) = filename {
            out.extend_from_slice(b"; filename=\"");
            out.extend_from_slice(f);
            out.push(b'"');
        }
        out.extend_from_slice(b"\r\nContent-Type: application/octet-stream\r\n\r\n");
        out.extend_from_slice(content);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"--XB--\r\n");
    out
}

fn static_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("static")
}

#[test]
fn board_info_and_every_embedded_file_is_served() {
    let (_root, addr) = start_board("static");
    let info = send(addr, "GET", "/api/board", &[], b"");
    assert_eq!(info.status, 200);
    assert!(info.text().contains("\"display\":") && info.text().contains("\"root\":"));
    assert_eq!(info.header("content-type"), Some("application/json"));

    let mut seen = 0;
    for entry in std::fs::read_dir(static_dir()).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        let want = std::fs::read(static_dir().join(&name)).unwrap();
        let got = send(addr, "GET", &format!("/{name}"), &[], b"");
        assert_eq!(got.status, 200, "{name}");
        assert_eq!(got.body, want, "{name} bytes");
        // /manifest.json has its own route (old serve_manifest): its type is fixed.
        let want_type = if name == "manifest.json" {
            "application/manifest+json".to_string()
        } else {
            lun::http::mime::for_path(&name).to_string()
        };
        assert_eq!(got.header("content-type"), Some(want_type.as_str()), "{name}");
        // Only the static fallback sets CORS; the manifest route did not.
        let want_cors = if name == "manifest.json" { None } else { Some("*") };
        assert_eq!(got.header("access-control-allow-origin"), want_cors, "{name}");
        seen += 1;
    }
    assert_eq!(seen, 6, "static/ holds six files; update server.rs WEB_FILES if this changes");

    let index = std::fs::read(static_dir().join("index.html")).unwrap();
    let root = send(addr, "GET", "/", &[], b"");
    assert_eq!(root.body, index);
    assert_eq!(root.header("content-type"), Some("text/html"));
    // Unknown paths fall back to index.html, typed by the requested path.
    let unknown = send(addr, "GET", "/nope/x.css", &[], b"");
    assert_eq!(unknown.status, 200);
    assert_eq!(unknown.body, index);
    assert_eq!(unknown.header("content-type"), Some("text/css"));
    // The fallback answers every method.
    let posted = send(addr, "POST", "/index.html", &[], b"");
    assert_eq!((posted.status, posted.body.len()), (200, index.len()));
}

#[test]
fn json_body_errors_have_the_old_texts() {
    let (_root, addr) = start_board("json");
    let no_ct = send(addr, "POST", "/api/projects", &[], b"{\"name\":\"x\"}");
    assert_eq!(no_ct.status, 415);
    assert_eq!(no_ct.text(), "Expected request with `Content-Type: application/json`");
    assert_eq!(no_ct.header("content-type"), Some("text/plain; charset=utf-8"));

    let missing = json_post(addr, "/api/projects", "{}");
    assert_eq!(missing.status, 422);
    assert_eq!(
        missing.text(),
        "Failed to deserialize the JSON body into the target type: missing field `name` at line 1 column 2"
    );

    let array_trailing = json_post(addr, "/api/projects", "[\"x\",\"a\",\"b\",\"c\"]");
    assert_eq!(array_trailing.status, 400);
    assert_eq!(
        array_trailing.text(),
        "Failed to parse the request body as JSON: trailing characters at line 1 column 14"
    );

    let wrong_type = json_post(addr, "/api/projects", "{\"name\": 5}");
    assert_eq!(wrong_type.status, 422);
    assert_eq!(
        wrong_type.text(),
        "Failed to deserialize the JSON body into the target type: name: invalid type: integer `5`, expected a string at line 1 column 10"
    );

    let dup = json_post(addr, "/api/projects", "{\"name\":\"a\",\"name\":\"b\"}");
    assert_eq!(dup.status, 422);
    assert_eq!(dup.text(), "Failed to deserialize the JSON body into the target type: duplicate field `name` at line 1 column 18");

    let created = json_post(addr, "/api/projects", "{\"name\":\"Api Project\"}");
    assert_eq!(created.status, 201);
    assert_eq!(created.header("content-type"), Some("application/json"));
}

#[test]
fn query_and_routing_errors_have_the_old_texts() {
    let (_root, addr) = start_board("query");
    let bad = |path: &str| send(addr, "GET", path, &[], b"");
    let r = bad("/api/tasks?archived=maybe");
    assert_eq!(r.status, 400);
    assert_eq!(r.text(), "Failed to deserialize query string: archived: provided string was not `true` or `false`");
    assert_eq!(bad("/api/tasks?project_id=abc").text(), "Failed to deserialize query string: project_id: invalid digit found in string");
    assert_eq!(bad("/api/tasks?status=a&status=b").text(), "Failed to deserialize query string: duplicate field `status`");
    assert_eq!(bad("/api/tasks/search").text(), "Failed to deserialize query string: missing field `q`");
    assert_eq!(bad("/api/tasks/search?q=").status, 200);

    let m = send(addr, "POST", "/api/board", &[], b"");
    assert_eq!(m.status, 405);
    assert_eq!(m.header("allow"), Some("GET,HEAD"));
    assert!(m.body.is_empty());

    let head = send(addr, "HEAD", "/api/board", &[], b"");
    assert_eq!(head.status, 200);
    assert!(head.body.is_empty());
    assert!(head.header("content-length").is_some());
}

#[test]
fn log_messages_keep_line_breaks_and_render_markdown() {
    let (root, addr) = start_board("multiline-log");
    let created = json_post(addr, "/api/tasks", "{\"title\":\"Multi-line log\"}");
    assert_eq!(created.status, 201);
    let text = created.text();
    let start = text.find("\"task_key\":\"").expect("task_key") + "\"task_key\":\"".len();
    let key: String = text[start..].chars().take_while(|c| *c != '"').collect();

    let body = "{\"message\":\"Top line\\n\\nSomething else on this line\\n- a bullet\\n- Another bullet\\n\\nRaw text.\"}";
    let posted = json_post(addr, &format!("/api/tasks/{key}/logs"), body);
    assert_eq!(posted.status, 201, "{}", posted.text());

    let logs = send(addr, "GET", &format!("/api/tasks/{key}/logs"), &[], b"");
    assert_eq!(logs.status, 200);
    let json = logs.text();
    // The raw message keeps its line breaks for scripts.
    assert!(json.contains("Top line\\n\\nSomething else on this line"));
    // The web board gets sanitized HTML: paragraphs and a real bullet list.
    assert!(json.contains("\"message_html\":\"<p>Top line</p>"));
    assert!(json.contains("<ul><li>a bullet</li><li>Another bullet</li></ul>"));
    assert!(json.contains("<p>Raw text.</p>"));
    let _ = std::fs::remove_dir_all(&root);
}

/// The value of the first `"<field>":"..."` in a JSON reply.
fn first_string(json: &str, field: &str) -> String {
    let lead = format!("\"{field}\":\"");
    let start = json.find(&lead).unwrap_or_else(|| panic!("no {field} in {json}")) + lead.len();
    json[start..].chars().take_while(|c| *c != '"').collect()
}

#[test]
fn a_log_entry_can_be_reworded_from_the_board() {
    let (root, addr) = start_board("amend-log");
    let new_card = |title: &str| {
        let created = json_post(addr, "/api/tasks", &format!("{{\"title\":\"{title}\"}}"));
        assert_eq!(created.status, 201);
        first_string(&created.text(), "task_key")
    };
    let (key, other) = (new_card("mine"), new_card("theirs"));
    let logs = format!("/api/tasks/{key}/logs");
    assert_eq!(json_post(addr, &logs, "{\"message\":\"fixd it\"}").status, 201);
    // Newest first, so the first hash is the entry just written.
    let hash = first_string(&send(addr, "GET", &logs, &[], b"").text(), "hash");
    let entry = format!("{logs}/{hash}");

    let saved = json_post(addr, &entry, "{\"message\":\"fixed **it**\"}");
    assert_eq!((saved.status, saved.text().as_str()), (200, "{\"changed\":true}"));
    let json = send(addr, "GET", &logs, &[], b"").text();
    assert!(json.contains("\"message\":\"fixed **it**\""), "{json}");
    assert!(json.contains("\"original\":\"fixd it\""), "{json}");
    assert!(json.contains("<strong>it</strong>"), "rendered from the new text: {json}");
    assert!(!json.contains("AMEND"), "{json}");
    assert_eq!(first_string(&json, "hash"), hash, "the entry keeps its hash");
    let card = send(addr, "GET", "/api/tasks/commits", &[], b"").text();
    assert!(card.contains("fixed **it**"), "{card}");

    let same = json_post(addr, &entry, "{\"message\":\"fixed **it**\"}");
    assert_eq!((same.status, same.text().as_str()), (200, "{\"changed\":false}"));
    assert_eq!(json_post(addr, &entry, "{\"message\":\"  \"}").status, 400);
    assert_eq!(json_post(addr, &format!("{logs}/deadbeef"), "{\"message\":\"x\"}").status, 404);
    // Another card's path cannot reach this entry.
    let across = format!("/api/tasks/{other}/logs/{hash}");
    assert_eq!(json_post(addr, &across, "{\"message\":\"x\"}").status, 404);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_log_entry_can_be_tagged_from_the_board() {
    let (root, addr) = start_board("tag-log");
    let get = |path: &str| send(addr, "GET", path, &[], b"").text();
    let new_card = |body: &str| first_string(&json_post(addr, "/api/tasks", body).text(), "task_key");
    let (key, other) = (new_card("{\"title\":\"mine\"}"), new_card("{\"title\":\"theirs\"}"));
    let (card, logs) = (format!("/api/tasks/{key}"), format!("/api/tasks/{key}/logs"));

    // `/tag v1` in a log box: the page sends the name beside the message.
    assert_eq!(json_post(addr, &logs, "{\"message\":\"print it\",\"tag\":\"v1\"}").status, 201);
    let json = get(&logs);
    assert!(json.contains("\"tags\":[\"v1\"]") && !json.contains("\"action\":\"TAG\""), "{json}");
    let hash = first_string(&json, "hash");

    // The card shows the tagged entry and its tag, not the newer one.
    assert_eq!(json_post(addr, &logs, "{\"message\":\"noise\"}").status, 201);
    let fronts = get("/api/tasks/commits");
    assert!(fronts.contains(&format!("\"{key}\":\"print it\"")), "{fronts}");
    assert!(fronts.contains(&format!("\"tags\":{{\"{key}\":[\"v1\"]}}")), "{fronts}");

    // A name in use, a missing one or an empty message logs nothing.
    let before = get(&logs);
    let taken = json_post(addr, &logs, "{\"message\":\"again\",\"tag\":\"v1\"}");
    assert_eq!(taken.status, 400);
    assert_eq!(taken.text(), format!("{{\"error\":\"tag 'v1' is already on {}\"}}", &hash[..7]));
    assert_eq!(json_post(addr, &logs, "{\"message\":\"again\",\"tag\":\"\"}").status, 400);
    assert_eq!(json_post(addr, &logs, "{\"message\":\"\",\"tag\":\"v2\"}").status, 400);
    assert_eq!(get(&logs), before);

    // `Space t`: rename, then remove. Another card's path cannot reach the entry.
    let tag = |path: &str, body: &str| json_post(addr, &format!("{path}/{hash}/tag"), body).status;
    assert_eq!(tag(&logs, "{\"name\":\"v2\",\"old\":\"v1\"}"), 200);
    assert!(get(&logs).contains("\"tags\":[\"v2\"]"));
    assert_eq!(tag(&logs, "{\"name\":\"two words\",\"old\":\"v2\"}"), 400);
    assert!(get(&logs).contains("\"tags\":[\"v2\"]"), "a refused rename keeps the old name");
    assert_eq!(tag(&format!("/api/tasks/{other}/logs"), "{\"name\":\"v3\"}"), 404);
    assert_eq!(tag(&logs, "{\"name\":\"\",\"old\":\"v2\"}"), 200);
    assert!(!get(&logs).contains("v2"));
    assert_eq!(tag(&logs, "{\"name\":\"\",\"old\":\"\"}"), 400);

    // `e` with `/tag`: the entry can be named without changing its text.
    let same = json_post(addr, &format!("{logs}/{hash}"), "{\"message\":\"print it\",\"tag\":\"v4\"}");
    assert_eq!(same.status, 200);
    assert!(get(&logs).contains("\"tags\":[\"v4\"]"));

    // The commit-message dialog: the tag goes on the entry the change logs. A
    // refused name does not undo the change.
    let moved = json_post(addr, &card, "{\"status\":\"review\",\"message\":\"move\",\"tag\":\"handed-over\"}");
    assert!(moved.status == 200 && !moved.text().contains("tag_error"), "{}", moved.text());
    assert!(get("/api/tasks/commits").contains(&format!("\"{key}\":\"move\"")));
    let refused = json_post(addr, &card, "{\"status\":\"closed\",\"message\":\"done\",\"tag\":\"v4\"}").text();
    assert!(refused.contains("\"status\":\"closed\""), "{refused}");
    assert!(refused.contains(&format!("\"tag_error\":\"tag 'v4' is already on {}\"", &hash[..7])), "{refused}");
    // Nothing changed, so nothing was logged: the last entry is not tagged instead.
    let idle = json_post(addr, &card, "{\"status\":\"closed\",\"tag\":\"idle\"}").text();
    assert!(idle.contains("tag_error") && !get(&logs).contains("idle"), "{idle}");
    let born = new_card("{\"title\":\"new\",\"message\":\"why\",\"tag\":\"start\"}");
    assert!(get(&format!("/api/tasks/{born}/logs")).contains("\"tags\":[\"start\"]"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn history_entries_are_keyboard_stops_and_e_edits_one() {
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    assert!(
        html.contains("'attachmentsSection', 'logsSection', 'prsSection'];"),
        "History is a j/k stop, in page order"
    );
    assert!(
        html.contains("if (onLogs && logIndex < nLogs - 1) { logIndex++;")
            && html.contains("if (onLogs && logIndex > 0) { logIndex--;"),
        "j and k walk the entries"
    );
    assert!(
        html.contains("(e.key === 'e' || e.key === 'Enter')") && html.contains("if (e.key === 'e') openLogEdit();"),
        "e edits the entry; Enter stays in the window"
    );
    assert!(
        html.contains("const url = `/api/tasks/${key}/logs${hash ? '/' + hash : ''}${old !== null ? '/tag' : ''}`;"),
        "the box saves an edit to the entry, a tag to the entry's tag and a new line to the log"
    );
    assert!(html.contains("<tr><td>e</td><td>Task window: edit the highlighted History entry"), "help names e");
    assert!(
        html.contains("else if (modalFields[modalFieldIndex] === 'logsSection') openCurrentLogCard();")
            && html.contains("logEntries()[logIndex]?.querySelector('a.card-ref')"),
        "Cmd+Shift+L opens the card the highlighted entry links"
    );
}

#[test]
fn log_tags_are_wired_on_the_page() {
    // Colton's ask (2026-12-29): the card's front shows its newest tagged
    // entry, history outlines tagged entries in orange, and a tag is given with
    // `/tag <name>` while writing or `Space t` on a highlighted entry.
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    let style = html.split_once("<style>").and_then(|(_, r)| r.split_once("</style>")).unwrap().0;
    assert!(style.contains("--tag: #fb923c;"), "the orange, mirrored in src/tui/theme.rs");
    assert!(
        css_rules_for(style, ".log-entry.tagged").iter().any(|b| b.contains("border: 1px solid var(--tag);")),
        "a tagged entry has an orange outline"
    );
    assert!(html.contains("msgEl.className = l.tags.length ? 'log-entry tagged' : 'log-entry';"));
    assert!(html.contains("el.innerHTML = logTagsHtml(tags[key]) + escapeHtml(lastCommits[key]);"));
    // `/tag` is read in one place for every box that writes a log line.
    assert_eq!(html.matches("splitTag(").count(), 4, "its definition, the log box, quick log and the commit dialog");
    assert!(html.contains("if (r) r(value === null ? null : splitTag(value));"));
    assert!(html.contains("if (leader && e.key === 't' && !e.ctrlKey && !e.metaKey && !e.altKey && !isInputFocused()) {"));
    assert!(html.contains("<tr><td>Space t</td><td>Task window: tag the highlighted History entry"));
    assert!(html.contains("<tr><td>/tag name</td>"));
}

#[test]
fn log_bare_urls_render_as_links() {
    let (root, addr) = start_board("log-links");
    let created = json_post(addr, "/api/tasks", "{\"title\":\"Log links\"}");
    assert_eq!(created.status, 201);
    let text = created.text();
    let start = text.find("\"task_key\":\"").expect("task_key") + "\"task_key\":\"".len();
    let key: String = text[start..].chars().take_while(|c| *c != '"').collect();

    let body = "{\"message\":\"working on (obsidian://open?vault=personal&file=a%20b) and https://example.com/x\"}";
    let posted = json_post(addr, &format!("/api/tasks/{key}/logs"), body);
    assert_eq!(posted.status, 201, "{}", posted.text());

    let logs = send(addr, "GET", &format!("/api/tasks/{key}/logs"), &[], b"");
    assert_eq!(logs.status, 200);
    let json = logs.text();
    assert!(
        json.contains("<a href=\\\"obsidian://open?vault=personal&amp;file=a%20b\\\" rel=\\\"noopener noreferrer\\\">obsidian://open?vault=personal&amp;file=a%20b</a>"),
        "obsidian link in message_html: {}",
        json
    );
    assert!(
        json.contains("<a href=\\\"https://example.com/x\\\""),
        "https link in message_html: {}",
        json
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn attachment_upload_and_download_keep_awkward_names() {
    let (root, addr) = start_board("upload");
    let created = json_post(addr, "/api/tasks", "{\"title\":\"Upload target\"}");
    assert_eq!(created.status, 201);
    let text = created.text();
    let start = text.find("\"task_key\":\"").expect("task_key") + "\"task_key\":\"".len();
    let key: String = text[start..].chars().take_while(|c| *c != '"').collect();

    let body = multipart(&[
        (b"file", Some(b"a b.txt"), b"spaces"),
        (b"file", Some("ünï.txt".as_bytes()), b"utf8"),
        (b"file", Some(b"q\\\"x.txt"), b"escaped quote"),
        (b"plain", None, b"no filename, skipped"),
        (b"file", Some(b"\xff.bin"), b"not utf-8, skipped"),
    ]);
    let up = send(addr, "POST", &format!("/api/tasks/{key}/attachments"),
        &[("Content-Type", "multipart/form-data; boundary=XB")], &body);
    assert_eq!(up.status, 200, "{}", up.text());
    let list = up.text();
    assert_eq!(list.matches("\"filename\":").count(), 3, "{list}");

    let dir = root.join(".lun").join("attachments");
    let mut names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    assert_eq!(names, vec!["a b.txt".to_string(), "q\"x.txt".to_string(), "ünï.txt".to_string()]);

    let id_start = list.find("\"id\":").unwrap() + 5;
    let id: String = list[id_start..].chars().take_while(|c| c.is_ascii_digit()).collect();
    let dl = send(addr, "GET", &format!("/api/attach/{id}"), &[], b"");
    assert_eq!(dl.status, 200);
    assert_eq!(dl.body, b"spaces");
    assert_eq!(dl.header("content-type"), Some("text/plain"));

    let wrong = send(addr, "POST", &format!("/api/tasks/{key}/attachments"),
        &[("Content-Type", "application/json")], b"{}");
    assert_eq!(wrong.status, 400);
    assert_eq!(wrong.text(), "Invalid `boundary` for `multipart/form-data` request");
    let bad_id = send(addr, "GET", "/api/attach/abc", &[], b"");
    assert_eq!(bad_id.text(), "Invalid URL: Cannot parse `abc` to a `i64`");
}

#[test]
fn modal_footer_copies_the_task_id() {
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    // The Copy Task ID button sits in the task modal footer, between Close and Delete task.
    let close = html.find("id=\"doneBtn\"").expect("Close button");
    let copy = html.find("id=\"copyTaskKeyBtn\"").expect("Copy Task ID button");
    let del = html.find("id=\"deleteTaskBtn\"").expect("Delete task button");
    assert!(close < copy && copy < del, "Copy Task ID must sit between Close and Delete task");
    assert!(html.contains(">Copy Task ID</button>"));
    assert!(html.contains("function copyTaskKey("));
    assert!(html.contains("function copyModalTaskKey("));
    assert!(html.contains("copyModalTaskKey();"));
}

/// The declaration bodies of every CSS rule whose selector names `class`.
fn css_rules_for<'a>(css: &'a str, class: &str) -> Vec<&'a str> {
    let mut bodies = Vec::new();
    let mut from = 0;
    while let Some(pos) = css[from..].find(class) {
        let at = from + pos;
        from = at + class.len();
        let tail = &css[at + class.len()..];
        // A class name may continue (`-foo`); only a standalone class can be
        // the selector we want.
        if tail.starts_with(|c: char| c.is_alphanumeric() || c == '-' || c == '_') {
            continue;
        }
        let Some(brace) = tail.find('{') else { continue };
        let before = &tail[..brace];
        // Text between a selector mention and its `{` holds no `}` or `;`;
        // anything else is a mention inside a declaration or a string.
        if before.contains('}') || before.contains(';') {
            continue;
        }
        let Some(end) = tail[brace..].find('}') else { continue };
        bodies.push(&tail[brace + 1..brace + end]);
    }
    bodies
}

#[test]
fn card_log_preview_shows_the_full_message() {
    // Colton's ask (T-bm33): a card shows ALL of its task's newest log text.
    // The preview rule must let the text take any height — no height cap, no
    // overflow clipping, no line clamp — and keep a multi-line message's
    // line breaks, so what is rendered is the whole stored message.
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    let style = html
        .split_once("<style>")
        .and_then(|(_, r)| r.split_once("</style>"))
        .expect("the page's style block")
        .0;
    let bodies = css_rules_for(style, ".commit-preview");
    assert!(!bodies.is_empty(), "no .commit-preview rule in the page");
    for body in bodies {
        let decls: Vec<(String, String)> = body
            .split(';')
            .filter_map(|d| d.split_once(':'))
            .map(|(p, v)| (p.trim().to_ascii_lowercase(), v.trim().to_ascii_lowercase()))
            .collect();
        let values = |name: &str| -> Vec<&str> {
            decls
                .iter()
                .filter(|(p, _)| p == name)
                .map(|(_, v)| v.as_str())
                .collect()
        };
        assert_eq!(
            values("white-space"),
            vec!["pre-wrap"],
            "a multi-line message keeps its line breaks: {body}"
        );
        assert!(
            values("height").is_empty() && values("max-height").is_empty(),
            "the preview must not cap its height: {body}"
        );
        for prop in ["overflow", "overflow-x", "overflow-y"] {
            for v in values(prop) {
                assert_eq!(v, "visible", "the preview must not clip its text: {body}");
            }
        }
        assert!(
            decls.iter().all(|(p, _)| !p.contains("line-clamp")),
            "the preview must not clamp lines: {body}"
        );
    }
}

#[test]
fn quick_log_box_takes_newlines_and_grows() {
    // Colton's ask (T-6nyx): the Space l l quick log pop-up takes Shift+Enter
    // for new lines, and its text box grows with the text.
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    // The box is a textarea: a single-line input cannot hold a newline.
    let id = html.find("id=\"quickLogInput\"").expect("the quick log box");
    assert_eq!(
        &html[html[..id].rfind('<').expect("tag start")..id],
        "<textarea ",
        "the quick log box must be a textarea"
    );
    assert!(html[id..].starts_with("id=\"quickLogInput\" rows=\"1\""), "one-row textarea that grows");
    // Shift+Enter in the box is left to the textarea's own newline; the
    // dialog's Enter branch does not `preventDefault` it, so it does not post.
    assert!(
        html.contains("if (e.shiftKey && document.activeElement && document.activeElement.id === 'quickLogInput') return;"),
        "Shift+Enter must stay the textarea's newline, not post the message"
    );
    // The box grows with its text: an input listener sizes it to scrollHeight,
    // capped at 180px, and opening the dialog resizes it for the empty box.
    assert!(html.contains("function growQuickLogInput()"));
    assert!(html.contains("document.getElementById('quickLogInput').addEventListener('input', growQuickLogInput);"));
    assert!(html.contains("input.style.height = Math.min(input.scrollHeight, 180) + 'px';"));
    let open = html.find("function openQuickLog(entry, tagging)").expect("openQuickLog");
    let open_body = &html[open..open + html[open..].find("\n}").unwrap()];
    assert!(open_body.contains("growQuickLogInput();"), "opening resets the box to fit its (empty) text");
    // The stylesheet sizes the textarea itself, caps it at 180px and scrolls
    // past the cap.
    let style = html
        .split_once("<style>")
        .and_then(|(_, r)| r.split_once("</style>"))
        .expect("the page's style block")
        .0;
    let bodies = css_rules_for(style, "#quickLogOverlay .palette.dp-box textarea#quickLogInput");
    assert!(!bodies.is_empty(), "no quick log textarea CSS rule in the page");
    for want in ["max-height: 180px", "overflow-y: auto", "resize: none", "min-height: 33px"] {
        assert!(
            bodies.iter().any(|b| b.to_ascii_lowercase().contains(want)),
            "the quick log textarea rule must declare `{want}`"
        );
    }
}

#[test]
fn copy_chord_is_space_c_p() {
    // Colton's ask (T-kekv): the copy-task-key chord moves from Space c c to
    // Space c p on the web board (the TUI side is in tests/phase6.rs).
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    assert!(
        html.contains("<tr><td>Space c p</td><td>Copy selected card's task key"),
        "the help overlay names Space c p"
    );
    assert!(!html.contains("<tr><td>Space c c</td>"), "the old Space c c help row is gone");
    assert!(
        html.contains("if (leaderC && e.key === 'p' && !e.ctrlKey && !e.metaKey && !e.altKey && !isInputFocused())"),
        "Space c p copies the selected card's task key"
    );
    assert!(
        html.contains("if (leader && e.key === 'c' && !e.ctrlKey && !e.metaKey && !e.altKey && !isInputFocused())"),
        "Space c is still the chord prefix"
    );
    assert!(!html.contains("leaderC && e.key === 'c'"), "Space c c no longer copies");
}

#[test]
fn slash_opens_the_project_picker() {
    // Colton's ask: "/" switches projects, with All Projects as a choice.
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    assert!(
        html.contains("if (e.key === '/' && !modal.classList.contains('active')) {"),
        "/ is bound on the board, not behind the task window"
    );
    assert!(
        html.contains("const allOpt = {id: '', name: 'All Projects'};"),
        "the picker offers All Projects"
    );
    assert!(
        html.contains("<tr><td>/</td><td>Switch project (or All Projects)</td></tr>"),
        "the help overlay names it"
    );
    assert!(!html.contains("openPalette"), "the empty command palette is gone");
}

#[test]
fn closed_column_has_a_days_window() {
    // Colton's ask (T-3256): the Closed column shows only cards updated in
    // the last N days. N is typed in the column header, defaults to 7, and
    // is remembered per browser; cards older than the window are named.
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    assert!(
        html.contains("id=\"closedDaysInput\""),
        "the Closed column header holds the days input"
    );
    assert!(
        html.contains("const CLOSED_DAYS_DEFAULT = 7;"),
        "the window defaults to 7 days"
    );
    assert!(
        html.contains("closedDaysInput.addEventListener('change'"),
        "typing a number re-renders the column"
    );
    assert!(
        html.contains("const cutoff = Date.now() - closedDays * 86400000;"),
        "renderBoard narrows the closed column by the window"
    );
    assert!(
        html.contains("Date.parse(t.updated_at)"),
        "the window is measured from each card's updated_at"
    );
    assert!(
        html.contains("id=\"closedNote\""),
        "cards older than the window are named, not silently gone"
    );
    assert!(
        html.contains("const CLOSED_DAYS_KEY = 'lun.closedDays';"),
        "the number is stored under the documented name"
    );
    assert!(
        html.contains("if (status === 'closed' && !searching) {"),
        "a typed search is not narrowed by the window"
    );
    assert!(
        html.contains("e.preventDefault(); e.stopPropagation(); closedDaysInput.blur();"),
        "Enter commits without also opening the selected card"
    );
}

#[test]
fn space_c_b_switches_board() {
    // Colton's ask (T-djqv): Space c b opens a finder over the boards being
    // served, searched like Space f f.
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    assert!(
        html.contains("if (leaderC && e.key === 'b' && !e.ctrlKey && !e.metaKey && !e.altKey && !isInputFocused())"),
        "Space c b is bound"
    );
    assert!(
        html.contains("if (!modal.classList.contains('active')) openFinder('board');"),
        "it opens the finder, and never leaves a task window with unsaved edits"
    );
    assert!(html.contains("fetch('/api/boards')"), "the rows are the running boards");
    assert!(html.contains("fuzzyMatch(board.display, q)"), "typing filters like the title finder");
    assert!(html.contains("<tr><td>Space c b</td><td>Switch board"), "the help overlay names it");
}

#[test]
fn clicking_the_board_directory_switches_board() {
    // Colton's ask (2026-12-28): a click on the directory in the header opens
    // the same picker as Space c b.
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    assert!(
        html.contains("<button type=\"button\" class=\"board-switch\" id=\"boardSwitch\""),
        "the directory sits in a button"
    );
    assert!(
        html.contains("document.getElementById('boardSwitch').addEventListener('click', openBoardSwitcher);"),
        "a click opens the switcher"
    );
    assert!(
        html.contains("clearTimeout(leaderTimer);\n    openBoardSwitcher();"),
        "Space c b opens the same one"
    );
}

#[test]
fn move_log_message_drops_the_task_key_prefix() {
    // Colton's ask (T-sbcr): a card move's automatic log line starts with what
    // changed, not the card's own key. The compose sites in the page and the
    // server fallback must agree.
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    assert!(
        html.contains("function statusMoveMessage(to, reason) {"),
        "the move message is composed from the new column alone"
    );
    assert!(
        html.contains("const base = `update status to ${STATUS_LABELS[to] || to}`;"),
        "a blank move logs `update status to <Column>`"
    );
    assert!(
        html.contains("updates.message = text || what.join('; ');"),
        "the task-window save logs the typed message or the changed fields without the key"
    );
    assert!(
        !html.contains("edit ${key}; update status") && !html.contains("edit ${editingTask}; "),
        "no web message still leads with `edit <key>; `"
    );
}

#[test]
fn edit_save_asks_for_its_log_message() {
    // Colton's ask (T-dc49): saving a card edit asks for the log line — the
    // text typed IS the message, blank logs the automatic wording, and the
    // same dialog serves the status move ("Why is it moving?", appended).
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    assert!(
        html.contains("function openCommitDialog(key, opts) {")
            && html.contains("function askEditMessage(key, what) {")
            && html.contains("function askCommitMessage(key, to) {"),
        "one dialog, two prompts: the status move and the card-edit save"
    );
    assert!(
        html.contains("const what = task ? changedFieldMessage(task, updates) : [];")
            && html.contains("if (what.length) {")
            && html.contains("const message = await askEditMessage(editingTask, what);")
            && html.contains("if (message === null) return;"),
        "a task-window save that changes any field asks first; cancel saves nothing"
    );
    assert!(
        html.contains("updates.message = text || what.join('; ');"),
        "typed text is the log line; blank falls back to the automatic wording"
    );
    assert!(
        html.contains("placeholder: 'What changed? (optional)',")
            && html.contains("okLabel: 'Save',")
            && html.contains("placeholder: 'Why is it moving?',")
            && html.contains("okLabel: 'Move',"),
        "each prompt keeps its own placeholder and button label"
    );
    let sw = std::fs::read_to_string(static_dir().join("sw.js")).unwrap();
    assert!(sw.contains("const CACHE = 'lun-v29';"), "the page change bumps the sw cache");
}

#[test]
fn hash_card_picker_and_links_are_wired() {
    // Colton's ask (2026-12-29): `#` links other cards in the web UI — a
    // picker by task key or title with a project filter, and a `#T-xxxx` link.
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    // The picker's markup and the four boxes that can open it.
    assert!(html.contains("<div id=\"hashPop\" role=\"listbox\" aria-label=\"Link a card\">"));
    assert!(
        html.contains("const HASH_FIELDS = ['editNotes', 'logMessageInput', 'quickLogInput', 'commitMsgInput'];"),
        "the picker works in notes, the log box, the quick log and the commit message"
    );
    assert!(html.contains("function setupHashPop() {"));
    assert!(html.contains("function refreshHashPop() {"));
    // Its keys come before every dialog branch, in the task window and in notes.
    assert!(html.contains("  if (hashPopKey(e)) return;\n  // The commit-message dialog owns the keyboard"), "handleKeyboard yields to the picker");
    assert!(
        html.contains("  // The `#` card picker takes its keys first (Esc closes only the list).\n  if (hashPopKey(e)) return;\n  const u = notesUnits[notesActive];"),
        "the notes editor yields to the picker"
    );
    // Enter in the log box with the picker open picks the card, it does not log.
    assert!(html.contains("if (e.key === 'Enter' && !e.shiftKey && !e.isComposing && !(hashPopOpen() && hashItems.length)) {"));
    // The project chips: All first, Tab / Shift+Tab cycles, a click picks.
    assert!(html.contains("const chips = [{id: null, name: 'All', n: pool.length}];"));
    assert!(html.contains("if (e.key === 'Tab') {\n    e.preventDefault();\n    const chips = hashChips();"));
    assert!(html.contains("const chip = e.target.closest ? e.target.closest('.hp-chip') : null;"));
    assert!(html.contains("if (!hashPop) { hashProj = null; hashIndex = 0; }"), "every opening starts on All");
    // Picking inserts `#T-xxxx ` and closes the picker; Esc closes only it.
    assert!(html.contains("const insert = '#' + key + ' ';"));
    assert!(html.contains("el.setSelectionRange(pos, pos);\n  closeHashPop();\n  el.dispatchEvent(new Event('input', {bubbles: true}));"));
    // The link: a text node of an existing key becomes a.card-ref, and a
    // click opens that card.
    assert!(html.contains("const CARD_REF_RE = /#([Tt]-[0-9a-z]{2,6})(?![0-9a-z-])/g;"));
    assert!(html.contains("function linkifyCardRefs(root) {"));
    assert!(html.contains("a.className = 'card-ref';"));
    assert!(html.contains("document.querySelectorAll('#logsList .log-message').forEach(el => { linkifyCardRefs(el); notesMath(el); });"));
    assert!(html.contains("      linkifyCardRefs(el);\n      notesMath(el);"), "notes units are linkified after rendering");
    assert!(html.contains("document.addEventListener('click', onCardRefClick);"));
    assert!(html.contains("async function jumpToCard(key) {"));
    let style = html
        .split_once("<style>")
        .and_then(|(_, r)| r.split_once("</style>"))
        .expect("the page's style block")
        .0;
    assert!(!css_rules_for(style, "#hashPop").is_empty(), "the picker is styled");
    assert!(!css_rules_for(style, "a.card-ref").is_empty(), "the card link is styled");
    // The help overlay names the key.
    assert!(html.contains("<tr><td>#</td><td>In notes, the log box, quick log or commit message: link a card"));
    // Review round 2: Enter with no matches goes through to the box (log /
    // commit / newline); Esc's dismissal sticks while the caret is in `#word`;
    // unassigned cards have a chip of their own.
    assert!(
        html.contains("if (!hashItems.length) {\n      // Nothing to pick: close the list and let Enter do what it normally"),
        "Enter with an empty picker closes the list and falls through"
    );
    assert!(html.contains("if (hashDismissed && q.field === hashDismissed.field && q.start === hashDismissed.start) { closeHashPop(); return; }"));
    assert!(html.contains("if (counts.has(null)) chips.push({id: 'none', name: 'Unassigned', n: counts.get(null)});"));
}

#[test]
fn new_card_form_replaces_the_inline_title_box() {
    // Colton's ask (2026-12-29): `a` opens the back of the card before it is
    // created, and saving asks for the initial log message.
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    assert!(html.contains("function openNewCard(preferredStatus) {"));
    assert!(html.contains("function commitNewCard() {"));
    assert!(html.contains("function askCreateMessage(title, defaultText) {"));
    assert!(html.contains("if (creatingCard) { await commitNewCard(); return; }"), "Save creates on the New card form");
    assert!(html.contains("okLabel: 'Create',"));
    assert!(html.contains("document.getElementById('saveBtn').textContent = on ? 'Create' : 'Save';"));
    assert!(html.contains("if (newCardOpen()) {"), "the live refresh leaves the board alone under the form");
    assert!(html.contains("<p class=\"dp-err\" id=\"newCardError\""), "an empty title shows an error");
    assert!(html.contains("if (!task || !task.task_key) {"), "a failed create keeps the form open");
    assert!(html.contains("await updateTaskOnServer(task.task_key, {notes, message: 'add notes'});"));
    assert!(html.contains("<tr><td>a</td><td>New card: the task window opens blank"), "the help overlay names the new a");
    // The old inline title box is gone (code, markup and CSS).
    assert!(!html.contains("new-card-form"), "the inline new-card box is removed");
    assert!(!html.contains("function handleNewCardForm"), "its key handler is removed");
    // Review round 2: one create at a time; a failed notes save keeps the card
    // and turns the form into its editor; a link click cannot drop the draft;
    // openModal resets the New card state; the picker list refreshes.
    assert!(html.contains("if (newCardBusy) return;"));
    assert!(html.contains(", but its notes were not saved. Save again to retry."));
    assert!(html.contains("'Create or cancel the new card first'"));
    assert!(html.contains("    creatingCard = false;\n    setNewCardFooter(false);\n    setNewCardFields(false);\n  }\n  editingTask = key;"));
    assert!(html.contains("  // The new card belongs in the picker and in the `#T-xxxx` link list now.\n  await loadAllCardTasks();"));
    assert!(html.contains("  // A renamed card shows its new title in the `#` picker and in links.\n  await loadAllCardTasks();"));
}

#[test]
fn commit_dialog_is_a_multiline_textarea() {
    // Colton 2026-12-29: Shift+Enter in the move / new-card pop-up committed
    // at once, because the commit-message box was a single-line input.
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    let id = html.find("id=\"commitMsgInput\"").expect("the commit message box");
    assert_eq!(
        &html[html[..id].rfind('<').expect("tag start")..id],
        "<textarea ",
        "the commit message box must be a textarea"
    );
    assert!(html[id..].starts_with("id=\"commitMsgInput\" rows=\"1\""), "one-row textarea that grows");
    assert!(
        html.contains("if (e.shiftKey && e.key === 'Enter' && document.activeElement && document.activeElement.id === 'commitMsgInput') return;"),
        "Shift+Enter in the commit box is the textarea's newline, not a commit"
    );
    assert!(html.contains("function growCommitMsgInput()"));
    assert!(html.contains("document.getElementById('commitMsgInput').addEventListener('input', growCommitMsgInput);"));
    assert!(html.contains("input.style.height = Math.min(input.scrollHeight, 180) + 'px';"));
    let style = html
        .split_once("<style>")
        .and_then(|(_, r)| r.split_once("</style>"))
        .expect("the page's style block")
        .0;
    let bodies = css_rules_for(style, "textarea#commitMsgInput");
    assert!(!bodies.is_empty(), "the commit textarea is styled");
    for want in ["max-height: 180px", "overflow-y: auto", "resize: none", "min-height: 33px"] {
        assert!(
            bodies.iter().any(|b| b.to_ascii_lowercase().contains(want)),
            "the commit textarea rule must declare `{want}`"
        );
    }
    // The help overlay says the dialog takes a second line.
    assert!(html.contains("Shift+Enter adds a line</td></tr>"));
    let sw = std::fs::read_to_string(static_dir().join("sw.js")).unwrap();
    assert!(sw.contains("const CACHE = 'lun-v29';"), "the page change bumps the sw cache");
}

#[test]
fn an_unlisted_server_still_lists_itself() {
    let (_root, addr) = start_board("boards");
    let got = send(addr, "GET", "/api/boards", &[], b"");
    assert_eq!(got.status, 200);
    let v = lun::json::from_str(&got.text()).unwrap();
    let rows = v.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get("current").unwrap().as_bool(), Some(true));
    assert_eq!(rows[0].get("address").unwrap().as_str(), Some(addr.to_string().as_str()));
}

/// The first `<field>` whose value is a JSON number.
fn first_number(json: &str, field: &str) -> i64 {
    let lead = format!("\"{field}\":");
    let start = json.find(&lead).unwrap_or_else(|| panic!("no {field} in {json}")) + lead.len();
    json[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap()
}

#[test]
fn a_link_attachment_and_log_entry_can_be_deleted_from_the_board() {
    // Colton 2027-01-01: the (×) on a link, an attachment or a History entry
    // (and Space d on the highlighted one) removes it from the card.
    let (root, addr) = start_board("item-delete");
    let new_card = |title: &str| {
        let created = json_post(addr, "/api/tasks", &format!("{{\"title\":\"{title}\"}}"));
        assert_eq!(created.status, 201);
        first_string(&created.text(), "task_key")
    };
    let key = new_card("delete me");
    let other = new_card("another card");
    let get = |path: &str| send(addr, "GET", path, &[], b"").text();
    let post = |path: &str| send(addr, "POST", path, &[], b"");
    let logs_of = |k: &str| get(&format!("/api/tasks/{k}/logs"));
    let links_of = |k: &str| get(&format!("/api/tasks/{k}/links"));

    // --- a link: the route the (×) and Space d call ---
    let added = json_post(
        addr,
        &format!("/api/tasks/{key}/links"),
        "{\"label\":\"merge-request note\",\"uri\":\"hermes://open/abc\"}",
    );
    assert_eq!(added.status, 201, "{}", added.text());
    let link_id = first_number(&links_of(&key), "id");
    let wrong = post(&format!("/api/tasks/{other}/links/{link_id}/delete"));
    assert_eq!(wrong.status, 404, "a link id from another card is not found");
    let del = post(&format!("/api/tasks/{key}/links/{link_id}/delete"));
    assert_eq!(del.status, 200, "{}", del.text());
    assert_eq!(links_of(&key), "[]");
    assert!(logs_of(&key).contains("UNLINK"), "the delete is logged");
    // u restores the last deleted link, as before.
    assert_eq!(post(&format!("/api/tasks/{key}/links/restore")).status, 200);
    assert!(links_of(&key).contains("merge-request note"));

    // --- an attachment: the row and the copy in .lun/attachments/ go ---
    let body = multipart(&[(b"file", Some(b"shot.txt"), b"text of the file")]);
    let up = send(
        addr,
        "POST",
        &format!("/api/tasks/{key}/attachments"),
        &[("Content-Type", "multipart/form-data; boundary=XB")],
        &body,
    );
    assert_eq!(up.status, 200, "{}", up.text());
    let att_id = first_number(&up.text(), "id");
    let stored = root.join(".lun").join("attachments").join("shot.txt");
    assert!(stored.exists());
    let wrong = post(&format!("/api/tasks/{other}/attachments/{att_id}/delete"));
    assert_eq!(wrong.status, 404, "an attachment from another card is not found");
    let del = post(&format!("/api/tasks/{key}/attachments/{att_id}/delete"));
    assert_eq!(del.status, 200, "{}", del.text());
    assert!(del.text().contains("\"filename\":\"shot.txt\""));
    assert_eq!(get(&format!("/api/tasks/{key}/attachments")), "[]");
    assert!(!stored.exists(), "the managed copy is deleted with the row");
    assert_eq!(post(&format!("/api/tasks/{key}/attachments/{att_id}/delete")).status, 404);
    assert!(logs_of(&key).contains("DETACH"), "the delete is logged");

    // --- a log entry: the history, the card's front and lun log drop it ---
    let posted = json_post(addr, &format!("/api/tasks/{key}/logs"), "{\"message\":\"temporary words\"}");
    assert_eq!(posted.status, 201, "{}", posted.text());
    let hash = first_string(&logs_of(&key), "hash");
    assert!(logs_of(&key).contains("temporary words"));
    assert!(get("/api/tasks/commits").contains("temporary words"));
    let del = post(&format!("/api/tasks/{key}/logs/{hash}/delete"));
    assert_eq!(del.status, 200, "{}", del.text());
    let after = logs_of(&key);
    assert!(!after.contains("temporary words"), "the entry is gone from History: {after}");
    assert!(!get("/api/tasks/commits").contains("temporary words"), "and from the card's front");
    assert!(after.contains("UNLINK") && after.contains("DETACH"), "the other entries stay");
    // Deleting twice, an unknown hash, and another card's hash are all 404s.
    assert_eq!(post(&format!("/api/tasks/{key}/logs/{hash}/delete")).status, 404);
    assert_eq!(post(&format!("/api/tasks/{key}/logs/deadbeef/delete")).status, 404);
    let other_post = json_post(addr, &format!("/api/tasks/{other}/logs"), "{\"message\":\"elsewhere\"}");
    assert_eq!(other_post.status, 201);
    let other_hash = first_string(&logs_of(&other), "hash");
    assert_eq!(post(&format!("/api/tasks/{key}/logs/{other_hash}/delete")).status, 404);
    assert!(logs_of(&other).contains("elsewhere"), "another card's entry is untouched");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn item_delete_controls_and_space_d_are_wired() {
    // Colton 2027-01-01: "(x) next to them ... pop up that says are you sure
    // you want to delete <asdf> ... if I highlight the note / attachment if I
    // do <leader>d it will be the same as clicking the (x) ... also make it so
    // I can delete lun log entries the same way".
    let html = std::fs::read_to_string(static_dir().join("index.html")).unwrap();
    // The (×) exists on all three rows, and the lists carry what it deletes.
    assert!(html.contains("class=\"item-del\" data-del=\"${kind}\" ${attrs}"));
    assert!(html.contains("${delButton('link', `data-id=\"${l.id}\"`, 'Delete this link')}"));
    assert!(html.contains("${delButton('attachment', `data-id=\"${a.id}\"`, 'Delete this attachment')}"));
    assert!(html.contains("${delButton('log', `data-hash=\"${escapeHtml(l.hash)}\"`, 'Delete this log entry')}"));
    assert!(html.contains("<div class=\"attachment-item\" data-id=\"${a.id}\">"), "an attachment row has an id to delete by");
    // The confirmation names the item and defaults to Cancel.
    assert!(html.contains("<div class=\"palette-overlay\" id=\"deleteItemOverlay\">"));
    assert!(html.contains("`Are you sure you want to delete ${item.what}?`"));
    assert!(html.contains("title: 'Delete link', what: `the link \"${name}\"`"));
    assert!(html.contains("title: 'Delete attachment', what: `the attachment \"${name}\"`"));
    assert!(html.contains("const what = line ? `the log entry \"${line}\"${short}` : `the log entry${short}`;"));
    assert!(html.contains("document.getElementById('diConfirm').focus();"), "Delete holds the focus, so Enter deletes");
    assert!(!html.contains("document.getElementById('diCancel').focus();"), "Cancel is reached with Tab, not the default");
    assert!(html.contains("document.getElementById('diConfirm').addEventListener('click', confirmDeleteItem);"));
    assert!(html.contains("document.getElementById('diCancel').addEventListener('click', closeDeleteItem);"));
    // The three routes: links keep their old one, attachments and logs are new.
    assert!(html.contains("`/api/tasks/${task}/links/${item.id}/delete`"));
    assert!(html.contains("`/api/tasks/${task}/attachments/${item.id}/delete`"));
    assert!(html.contains("`/api/tasks/${task}/logs/${encodeURIComponent(item.hash)}/delete`"));
    // The (×) click and Space d open the same dialog.
    assert!(html.contains("if (btn.dataset.del === 'link') askDeleteLink(Number(btn.dataset.id));"));
    assert!(html.contains("if (btn.dataset.del === 'attachment') askDeleteAttachment(Number(btn.dataset.id));"));
    assert!(html.contains("if (btn.dataset.del === 'log') askDeleteLog(btn.dataset.hash);"));
    assert!(html.contains("if (leader && e.key === 'd' && !e.ctrlKey && !e.metaKey && !e.altKey) {"));
    assert!(html.contains("      deleteHighlightedItem();\n      return;\n    }"));
    // ... and `dd` asks too, instead of deleting at once.
    assert!(!html.contains("deleteCurrentLink"), "the instant delete is gone");
    assert!(html.contains("        const row = document.querySelectorAll('#linksList .link-item')[linkIndex];\n        if (row) askDeleteLink(Number(row.dataset.id));"));
    // The dialog takes the keys first: Enter deletes, Esc cancels, Tab stays in it.
    let dialog = html.find("if (document.getElementById('deleteItemOverlay').classList.contains('active')) {").expect("the dialog branch");
    assert!(dialog < html.find("if (e.key === 'Escape') {\n    const help").expect("the global Esc branch"), "before the global Esc branch");
    assert!(html.contains("if (document.activeElement && document.activeElement.id === 'diCancel') closeDeleteItem();"));
    // j/k walk the attachment rows, like the links and the History entries.
    assert!(html.contains("if (attsOpen && attachmentIndex < nAtts - 1) { attachmentIndex++; updateAttachmentHighlight();"));
    assert!(html.contains("if (attsOpen && attachmentIndex > 0) { attachmentIndex--; updateAttachmentHighlight();"));
    assert!(html.contains("d.classList.toggle('attachment-active', active && i === attachmentIndex);"));
    // A collapsed section's rows are not walked: j/k leaves the section.
    assert!(html.contains("if (linksOpen && linkIndex < nLinks - 1) { linkIndex++;"));
    // The help overlay names the chord.
    assert!(html.contains("<tr><td>Space d</td><td>Task window: delete the highlighted link, attachment or History entry"));
}
