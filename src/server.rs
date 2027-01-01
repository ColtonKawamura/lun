//! `lun serve`: the board's HTTP API, the embedded web app, and live events.
//!
//! Runs on the std-only HTTP layer in [`crate::http`]. Routes, extraction
//! order, status codes, error texts and bodies follow the server this replaced; each handler notes the old behaviour it keeps.

use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::db::{Attachment, DbError, LinkTarget, LogEntry, Lun, ProjectSpec, Task, TaskListSpec, TaskSort, TaskSpec, TaskUpdateSpec};
use crate::http::json_in::{self, Field, Rejection, Schema, Ty};
use crate::http::mime;
use crate::http::multipart::{self, Multipart};
use crate::http::{self, BodyError, Exchange, Found, Reply, Response, Router, StreamWriter};
use crate::json::{Map, Number, ToJson, Value};
use crate::markdown::{render_log_markdown, render_markdown, render_markdown_unit};
use crate::serving::{self, Serving};

/// The web app, embedded at build time. The list is explicit: a missing file
/// fails the build, and `tests/server_static.rs` checks every file in
/// `static/` is listed here and served.
const WEB_FILES: &[(&str, &[u8])] = &[
    ("icon-192.png", include_bytes!("../static/icon-192.png")),
    ("icon-512.png", include_bytes!("../static/icon-512.png")),
    ("icon.svg", include_bytes!("../static/icon.svg")),
    ("index.html", include_bytes!("../static/index.html")),
    ("manifest.json", include_bytes!("../static/manifest.json")),
    ("sw.js", include_bytes!("../static/sw.js")),
];

/// Live events kept for slow subscribers (the previous broadcast capacity was 256).
const BUS_CAPACITY: usize = 256;
/// Idle time before an SSE keep-alive comment (was `KeepAlive` 20s, text `ping`).
const KEEP_ALIVE: Duration = Duration::from_secs(20);
/// Most units one `/api/markdown/lines` request may render.
const MAX_MARKDOWN_UNITS: usize = 2000;

// ---------------------------------------------------------------------------
// State and live events
// ---------------------------------------------------------------------------

pub struct ServerState {
    pub lun: Arc<Mutex<Lun>>,
    pub data_dir: PathBuf,
    /// The board directory (parent of `.lun/`), full path and `~`-form.
    pub board_root: String,
    pub board_display: String,
    /// The address this server listens on.
    pub addr: SocketAddr,
    /// Where running servers list themselves (`None`: this one is unlisted
    /// and sees no others).
    pub serving_dir: Option<PathBuf>,
    /// Live board updates. Every successful write publishes one event here
    /// and `/api/events` streams them to every open tab.
    pub events: Arc<Bus>,
    /// Bumped once per event; a client that reconnects compares its last
    /// `rev` with the one it is handed on connect and resyncs if it fell
    /// behind.
    pub rev: AtomicU64,
}

/// Bounded broadcast ring with broadcast-channel lag semantics: a subscriber that
/// falls more than `BUS_CAPACITY` events behind gets `Lagged(n)` and resumes
/// at the oldest retained event. Senders never block.
pub struct Bus {
    ring: Mutex<Ring>,
    changed: Condvar,
}

struct Ring {
    /// Sequence number of `buf[0]`.
    head: u64,
    buf: std::collections::VecDeque<String>,
}

/// One subscriber's read position.
pub struct Subscriber {
    bus: Arc<Bus>,
    next: u64,
}

/// Result of waiting for the next event.
pub enum Recv {
    Msg(String),
    Lagged(u64),
    Idle,
}

impl Bus {
    pub fn new() -> Bus {
        Bus {
            ring: Mutex::new(Ring { head: 0, buf: std::collections::VecDeque::new() }),
            changed: Condvar::new(),
        }
    }

    pub fn send(&self, msg: String) {
        let mut r = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        if r.buf.len() == BUS_CAPACITY {
            r.buf.pop_front();
            r.head += 1;
        }
        r.buf.push_back(msg);
        drop(r);
        self.changed.notify_all();
    }

    /// A subscriber that sees only events sent after this call.
    pub fn subscribe(self: &Arc<Self>) -> Subscriber {
        let r = self.ring.lock().unwrap_or_else(|e| e.into_inner());
        let next = r.head + r.buf.len() as u64;
        drop(r);
        Subscriber { bus: Arc::clone(self), next }
    }
}

impl Subscriber {
    /// Next event, waiting at most `idle`.
    pub fn recv(&mut self, idle: Duration) -> Recv {
        let deadline = Instant::now() + idle;
        let mut r = self.bus.ring.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if self.next < r.head {
                let missed = r.head - self.next;
                self.next = r.head;
                return Recv::Lagged(missed);
            }
            let idx = (self.next - r.head) as usize;
            if idx < r.buf.len() {
                let msg = r.buf[idx].clone();
                self.next += 1;
                return Recv::Msg(msg);
            }
            let now = Instant::now();
            if now >= deadline {
                return Recv::Idle;
            }
            let (guard, _) = self
                .bus
                .changed
                .wait_timeout(r, deadline - now)
                .unwrap_or_else(|e| e.into_inner());
            r = guard;
        }
    }
}

// ---------------------------------------------------------------------------
// Startup
// ---------------------------------------------------------------------------

type Params = Vec<(&'static str, String)>;
type Handler = fn(&ServerState, &mut Exchange<'_>, &Params) -> Reply;

struct App {
    state: Arc<ServerState>,
    router: Router<Handler>,
}

/// Serve the board until the process is stopped. Bind failures are returned
/// with the OS error text (the same text the old server printed).
pub fn serve(lun: Lun, data_dir: PathBuf, bind: &str) -> io::Result<()> {
    let listener = http::bind(bind)?;
    // Same line, same shape, as the log output the LaunchAgent logs hold.
    eprintln!("{}  INFO lun::server: lun serve: listening on {}", log_stamp(SystemTime::now()), bind);
    // List this board for the other boards' switchers. Failing to is not a
    // reason to refuse to serve it.
    let serving_dir = crate::root::home_dir().map(|h| serving::dir(&h));
    let _listed = match (&serving_dir, listener.local_addr()) {
        (Some(dir), Ok(addr)) => {
            let entry = Serving { root: board_root(&data_dir).display().to_string(), addr };
            serving::register(dir, &entry)
                .map_err(|e| eprintln!("lun serve: warning: other boards cannot list this one: {e}"))
                .ok()
        }
        _ => None,
    };
    run(lun, data_dir, listener, serving_dir)
}

fn board_root(data_dir: &Path) -> PathBuf {
    data_dir.parent().map(PathBuf::from).unwrap_or_else(|| data_dir.to_path_buf())
}

/// Serve on an already-bound listener (tests bind port 0 and pass it in).
/// The server is not listed for other boards.
pub fn serve_listener(lun: Lun, data_dir: PathBuf, listener: std::net::TcpListener) -> io::Result<()> {
    run(lun, data_dir, listener, None)
}

fn run(
    lun: Lun,
    data_dir: PathBuf,
    listener: std::net::TcpListener,
    serving_dir: Option<PathBuf>,
) -> io::Result<()> {
    let board_root = board_root(&data_dir);
    let state = Arc::new(ServerState {
        lun: Arc::new(Mutex::new(lun)),
        board_display: crate::root::display_path(&board_root, crate::root::home_dir().as_deref()),
        board_root: board_root.display().to_string(),
        addr: listener.local_addr()?,
        serving_dir,
        data_dir,
        events: Arc::new(Bus::new()),
        rev: AtomicU64::new(0),
    });
    watch_external_writes(Arc::clone(&state));
    let app = Arc::new(App { state, router: build_router() });
    http::run(listener, move |ex: &mut Exchange<'_>| dispatch(&app, ex))
}

fn build_router() -> Router<Handler> {
    let routes: &[(&'static str, &'static str, Handler)] = &[
        ("/api/board", "GET", board_info as Handler),
        ("/api/boards", "GET", list_boards as Handler),
        ("/api/projects", "GET", list_projects as Handler),
        ("/api/projects", "POST", create_project as Handler),
        ("/api/projects/{key}", "GET", project_by_key as Handler),
        ("/api/projects/{key}/delete", "POST", delete_project as Handler),
        ("/api/events", "GET", board_events as Handler),
        ("/api/tasks", "GET", list_tasks as Handler),
        ("/api/tasks", "POST", create_task as Handler),
        ("/api/tasks/search", "GET", search_tasks as Handler),
        ("/api/tasks/find", "GET", find_tasks as Handler),
        ("/api/tasks/commits", "GET", all_last_commits as Handler),
        ("/api/tasks/{key}/last_commit", "GET", task_last_commit as Handler),
        ("/api/tasks/{key}", "GET", task_by_key as Handler),
        ("/api/tasks/{key}", "POST", update_task as Handler),
        ("/api/tasks/{key}/reorder", "POST", reorder_task as Handler),
        ("/api/tasks/{key}/delete", "POST", delete_task as Handler),
        ("/api/tasks/{key}/archive", "POST", archive_task as Handler),
        ("/api/tasks/{key}/unarchive", "POST", unarchive_task as Handler),
        ("/api/tasks/{key}/logs", "GET", task_logs as Handler),
        ("/api/tasks/{key}/logs", "POST", add_task_log as Handler),
        ("/api/tasks/{key}/logs/{hash}", "POST", amend_task_log as Handler),
        ("/api/tasks/{key}/logs/{hash}/tag", "POST", tag_task_log as Handler),
        ("/api/tasks/{key}/logs/{hash}/delete", "POST", delete_task_log as Handler),
        ("/api/tasks/{key}/diffs", "GET", task_diffs as Handler),
        ("/api/projects/{key}/logs", "GET", project_logs as Handler),
        ("/api/projects/{key}/logs", "POST", add_project_log as Handler),
        ("/api/tasks/{key}/attachments", "GET", task_attachments as Handler),
        ("/api/tasks/{key}/attachments", "POST", upload_attachment as Handler),
        ("/api/tasks/{key}/attachments/{id}/delete", "POST", delete_task_attachment as Handler),
        ("/api/tasks/{key}/links", "GET", task_links as Handler),
        ("/api/tasks/{key}/links", "POST", add_task_link as Handler),
        ("/api/links", "GET", all_task_links as Handler),
        ("/api/tasks/{key}/links/restore", "POST", restore_task_link as Handler),
        ("/api/tasks/{key}/links/{id}/delete", "POST", delete_task_link as Handler),
        ("/api/tasks/{key}/prs", "GET", task_prs as Handler),
        ("/api/scopes", "GET", list_scopes as Handler),
        ("/api/markdown/preview", "POST", markdown_preview as Handler),
        ("/api/markdown/lines", "POST", markdown_lines as Handler),
        ("/api/attach/{id}", "GET", serve_attachment as Handler),
        ("/manifest.json", "GET", serve_manifest as Handler),
        ("/favicon.ico", "GET", serve_favicon as Handler),
    ];
    routes.iter().fold(Router::new(), |r, &(pattern, method, handler)| r.route(pattern, method, handler))
}

/// Route one request. Unmatched paths fall through to the web app for every
/// method (the old router's fallback); a matched path with the wrong method
/// is 405 with an `Allow` header and no body.
fn dispatch(app: &App, ex: &mut Exchange<'_>) -> Reply {
    let method = ex.req.method.clone();
    let path = ex.req.path.clone();
    match app.router.lookup(&method, &path) {
        Found::Route { handler, params } => (*handler)(&app.state, ex, &params),
        Found::MethodNotAllowed { allow } => Reply::Full(Response::new(405).header("allow", allow)),
        Found::NotFound => static_handler(&app.state, ex, &Vec::new()),
    }
}

/// Tell every open tab that the board changed. `key` is the task or project
/// the change is about; the browser refetches and re-renders.
fn announce(st: &ServerState, kind: &str, key: Option<&str>, action: &str) {
    let rev = st.rev.fetch_add(1, Ordering::Relaxed) + 1;
    let payload = obj(vec![
        ("rev", int(rev as i64)),
        ("kind", Value::String(kind.to_string())),
        ("key", key.map_or(Value::Null, |k| Value::String(k.to_string()))),
        ("action", Value::String(action.to_string())),
    ]);
    // No subscribers is the normal case (nobody has the board open).
    st.events.send(payload.to_string());
}

/// Watch for writes made by *other* processes (an agent's `lun` CLI, the TUI)
/// and announce them. `PRAGMA data_version` only changes when another
/// connection commits, so the server's own writes are not announced twice.
fn watch_external_writes(state: Arc<ServerState>) {
    let spawned = std::thread::Builder::new().name("lun-watch".to_string()).spawn(move || {
        let mut seen = lock(&state).data_version().unwrap_or(0);
        loop {
            std::thread::sleep(Duration::from_millis(1000));
            let version = lock(&state).data_version().unwrap_or(seen);
            if version != seen {
                seen = version;
                announce(&state, "board", None, "external");
            }
        }
    });
    if let Err(e) = spawned {
        eprintln!("lun serve: cannot start the change watcher: {e}");
    }
}

fn lock(st: &ServerState) -> MutexGuard<'_, Lun> {
    st.lun.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------
// Responses and extraction helpers
// ---------------------------------------------------------------------------

fn obj(pairs: Vec<(&str, Value)>) -> Value {
    let mut m = Map::new();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    Value::Object(m)
}

fn int(n: i64) -> Value {
    Value::Number(Number::Int(n))
}

fn json_value(status: u16, v: Value) -> Reply {
    Reply::Full(Response::new(status).header("content-type", "application/json").body(v.to_string()))
}

fn json_reply<T: ToJson + ?Sized>(status: u16, v: &T) -> Reply {
    json_value(status, v.to_json())
}

fn api_err(status: u16, msg: &str) -> Reply {
    json_value(status, obj(vec![("error", Value::String(msg.to_string()))]))
}

/// A `text/plain` rejection, as the previous extractor rejections were sent.
fn text_reply(status: u16, body: &str) -> Reply {
    Reply::Full(http::plain_response(status, body))
}

fn empty(status: u16) -> Reply {
    Reply::Full(Response::new(status))
}

/// `Path` parameter by name, still percent-encoded (as the router holds it).
fn raw_param<'a>(p: &'a Params, name: &str) -> &'a str {
    p.iter().find(|(k, _)| *k == name).map(|(_, v)| v.as_str()).unwrap_or("")
}

/// `Path<String>` for `{key}`: percent-decoded; not UTF-8 is a 400.
fn key_param(p: &Params) -> Result<String, Reply> {
    http::decode_param(raw_param(p, "key")).ok_or_else(|| text_reply(400, "Invalid URL: Invalid UTF-8 in `key`"))
}

/// `Path<i64>` for a single parameter.
fn id_param(p: &Params, name: &'static str) -> Result<i64, Reply> {
    let raw = raw_param(p, name);
    let v = http::decode_param(raw).ok_or_else(|| text_reply(400, &format!("Invalid URL: Invalid UTF-8 in `{name}`")))?;
    v.parse::<i64>()
        .map_err(|_| text_reply(400, &format!("Invalid URL: Cannot parse `{v}` to a `i64`")))
}

/// `Path<(String, i64)>`: the i64 is element 1 of the tuple.
fn id_param_at_index(p: &Params, name: &'static str, index: usize) -> Result<i64, Reply> {
    let raw = raw_param(p, name);
    let v = http::decode_param(raw).ok_or_else(|| text_reply(400, &format!("Invalid URL: Invalid UTF-8 in `{name}`")))?;
    v.parse::<i64>().map_err(|_| {
        text_reply(
            400,
            &format!("Invalid URL: Cannot parse value at index {index} with value `{v}` to a `i64`"),
        )
    })
}

fn json_content_type(ex: &Exchange<'_>) -> bool {
    ex.req
        .headers
        .get("content-type")
        .and_then(mime::parse_content_type)
        .map(|ct| ct.type_ == "application" && (ct.subtype == "json" || ct.suffix.as_deref() == Some("json")))
        .unwrap_or(false)
}

/// Read the whole body, up to `limit` bytes (the previous `Bytes` extractor).
fn read_body(ex: &mut Exchange<'_>, limit: usize) -> Result<Vec<u8>, Reply> {
    ex.read_body(limit).map_err(|e| match e {
        BodyError::TooLarge => text_reply(413, "Failed to buffer the request body: length limit exceeded"),
        BodyError::Broken(_) => text_reply(400, "Failed to buffer the request body: error reading a body from connection"),
    })
}

/// `Json<T>`: content type first (415 without a JSON type), then the body,
/// then the schema. Returns the struct as an object with defaults filled in.
fn json_body(ex: &mut Exchange<'_>, schema: &'static Schema) -> Result<Map, Reply> {
    if !json_content_type(ex) {
        return Err(text_reply(415, "Expected request with `Content-Type: application/json`"));
    }
    let bytes = read_body(ex, http::BODY_LIMIT)?;
    match json_in::from_body(&bytes, schema) {
        Ok(Value::Object(m)) => Ok(m),
        Ok(_) => Ok(Map::new()),
        Err(Rejection { status, body }) => Err(text_reply(status, &body)),
    }
}

/// `Option<Json<T>>`: no Content-Type header means no body; any other
/// non-JSON type is 415.
fn optional_json_body(ex: &mut Exchange<'_>, schema: &'static Schema) -> Result<Option<Map>, Reply> {
    if ex.req.headers.get("content-type").is_none() {
        return Ok(None);
    }
    json_body(ex, schema).map(Some)
}

fn opt_str(m: &Map, k: &str) -> Option<String> {
    m.opt_string(k).ok().flatten()
}

fn opt_int(m: &Map, k: &str) -> Option<i64> {
    m.opt_i64(k).ok().flatten()
}

fn opt_bool(m: &Map, k: &str) -> Option<bool> {
    m.opt_bool(k).ok().flatten()
}

/// A `String` field that has a default: absent reads as "".
fn str_or_empty(m: &Map, k: &str) -> String {
    opt_str(m, k).unwrap_or_default()
}

/// Remove managed attachment copies (inside `<board>/.lun/attachments/`).
fn remove_managed<P: AsRef<Path>>(st: &ServerState, paths: &[P]) {
    let managed = st.data_dir.join("attachments");
    for p in paths {
        let path = p.as_ref();
        let abs = if path.is_absolute() {
            path.to_path_buf()
        } else {
            st.data_dir.parent().map(|b| b.join(path)).unwrap_or_else(|| path.to_path_buf())
        };
        if abs.starts_with(&managed) {
            let _ = std::fs::remove_file(&abs);
        }
    }
}

// --- query strings (serde_urlencoded + serde_path_to_error rules) ----------

#[derive(Clone, Copy)]
enum Kind {
    Str,
    Int,
    Bool,
}

enum Val {
    Str(String),
    Int(i64),
    Bool(bool),
}

/// Bind a query string to one struct. Pairs are read in order: a repeated
/// known key is `duplicate field`, a bad value is `key: <reason>`, unknown
/// keys are ignored, and a missing required field is reported after all pairs.
fn bind_query(query: &str, spec: &[(&str, Kind, bool)]) -> Result<Vec<Option<Val>>, String> {
    let mut out: Vec<Option<Val>> = spec.iter().map(|_| None).collect();
    for (k, v) in http::parse_form(query) {
        let i = match spec.iter().position(|(n, _, _)| *n == k.as_str()) {
            Some(i) => i,
            None => continue,
        };
        if out[i].is_some() {
            return Err(format!("duplicate field `{k}`"));
        }
        let val = match spec[i].1 {
            Kind::Str => Val::Str(v),
            Kind::Int => Val::Int(v.parse::<i64>().map_err(|e| format!("{k}: {e}"))?),
            Kind::Bool => match v.as_str() {
                "true" => Val::Bool(true),
                "false" => Val::Bool(false),
                _ => return Err(format!("{k}: provided string was not `true` or `false`")),
            },
        };
        out[i] = Some(val);
    }
    for (i, (name, _, required)) in spec.iter().enumerate() {
        if *required && out[i].is_none() {
            return Err(format!("missing field `{name}`"));
        }
    }
    Ok(out)
}

fn query_error(msg: String) -> Reply {
    text_reply(400, &format!("Failed to deserialize query string: {msg}"))
}

fn q_str(v: &[Option<Val>], i: usize) -> Option<String> {
    match &v[i] {
        Some(Val::Str(s)) => Some(s.clone()),
        _ => None,
    }
}

fn q_int(v: &[Option<Val>], i: usize) -> Option<i64> {
    match &v[i] {
        Some(Val::Int(n)) => Some(*n),
        _ => None,
    }
}

fn q_bool(v: &[Option<Val>], i: usize) -> Option<bool> {
    match &v[i] {
        Some(Val::Bool(b)) => Some(*b),
        _ => None,
    }
}

const TASK_QUERY: &[(&str, Kind, bool)] = &[
    ("project_id", Kind::Int, false),
    ("status", Kind::Str, false),
    ("priority", Kind::Str, false),
    ("assignee", Kind::Str, false),
    ("scope", Kind::Str, false),
    ("archived", Kind::Bool, false),
    ("sort", Kind::Str, false),
];

const SEARCH_QUERY: &[(&str, Kind, bool)] = &[("q", Kind::Str, true)];

// --- request schemas (serde derive field rules) -----------------------------

static CREATE_PROJECT: Schema = Schema {
    name: "CreateProjectRequest",
    fields: &[
        Field { name: "name", required: true, ty: Ty::Str },
        Field { name: "status", required: false, ty: Ty::OptStr },
        Field { name: "message", required: false, ty: Ty::OptStr },
    ],
};

static DELETE_PROJECT: Schema = Schema {
    name: "DeleteProjectRequest",
    fields: &[
        Field { name: "move_to", required: false, ty: Ty::OptStr },
        Field { name: "cascade", required: false, ty: Ty::Bool },
        Field { name: "message", required: false, ty: Ty::OptStr },
    ],
};

static CREATE_TASK: Schema = Schema {
    name: "CreateTaskRequest",
    fields: &[
        Field { name: "title", required: true, ty: Ty::Str },
        Field { name: "project_id", required: false, ty: Ty::OptI64 },
        Field { name: "status", required: false, ty: Ty::OptStr },
        Field { name: "priority", required: false, ty: Ty::OptStr },
        Field { name: "assignee", required: false, ty: Ty::OptStr },
        Field { name: "branch", required: false, ty: Ty::OptStr },
        Field { name: "scope", required: false, ty: Ty::OptStr },
        Field { name: "labels", required: false, ty: Ty::OptStr },
        Field { name: "message", required: false, ty: Ty::OptStr },
        Field { name: "tag", required: false, ty: Ty::OptStr },
    ],
};

static UPDATE_TASK: Schema = Schema {
    name: "UpdateTaskRequest",
    fields: &[
        Field { name: "title", required: false, ty: Ty::OptStr },
        Field { name: "project_id", required: false, ty: Ty::OptI64 },
        Field { name: "status", required: false, ty: Ty::OptStr },
        Field { name: "priority", required: false, ty: Ty::OptStr },
        Field { name: "assignee", required: false, ty: Ty::OptStr },
        Field { name: "branch", required: false, ty: Ty::OptStr },
        Field { name: "scope", required: false, ty: Ty::OptStr },
        Field { name: "labels", required: false, ty: Ty::OptStr },
        Field { name: "notes", required: false, ty: Ty::OptStr },
        Field { name: "message", required: false, ty: Ty::OptStr },
        Field { name: "tag", required: false, ty: Ty::OptStr },
    ],
};

static REORDER: Schema = Schema {
    name: "ReorderBody",
    fields: &[Field { name: "dir", required: true, ty: Ty::I64 }],
};

static LOG_MESSAGE: Schema = Schema {
    name: "LogMessage",
    fields: &[
        Field { name: "message", required: true, ty: Ty::Str },
        Field { name: "tag", required: false, ty: Ty::OptStr },
    ],
};

static LOG_TAG: Schema = Schema {
    name: "LogTag",
    fields: &[
        Field { name: "name", required: true, ty: Ty::Str },
        Field { name: "old", required: false, ty: Ty::OptStr },
    ],
};

static ADD_LINK: Schema = Schema {
    name: "AddLinkRequest",
    fields: &[
        Field { name: "label", required: false, ty: Ty::Str },
        Field { name: "uri", required: true, ty: Ty::Str },
    ],
};

static MARKDOWN_PREVIEW: Schema = Schema {
    name: "MarkdownPreviewRequest",
    fields: &[Field { name: "text", required: false, ty: Ty::Str }],
};

static MARKDOWN_UNIT: Schema = Schema {
    name: "MarkdownUnit",
    fields: &[
        Field { name: "t", required: false, ty: Ty::Str },
        Field { name: "k", required: false, ty: Ty::Str },
    ],
};

static MARKDOWN_LINES: Schema = Schema {
    name: "MarkdownLinesRequest",
    fields: &[Field { name: "items", required: false, ty: Ty::Seq(&MARKDOWN_UNIT) }],
};

// ---------------------------------------------------------------------------
// Projects
// ---------------------------------------------------------------------------

fn board_info(st: &ServerState, _ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    json_value(
        200,
        obj(vec![
            ("root", Value::String(st.board_root.clone())),
            ("display", Value::String(st.board_display.clone())),
        ]),
    )
}

/// Every board being served on this machine, this one last: the switcher
/// starts on the first row, so `Space c b`, `Enter` goes to the other board.
fn list_boards(st: &ServerState, _ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let home = crate::root::home_dir();
    let mut boards: Vec<(String, Serving)> = st
        .serving_dir
        .as_deref()
        .map(serving::running)
        .unwrap_or_default()
        .into_iter()
        .filter(|s| s.addr != st.addr)
        .map(|s| (crate::root::display_path(Path::new(&s.root), home.as_deref()), s))
        .collect();
    boards.sort_by(|a, b| a.0.cmp(&b.0));
    boards.push((st.board_display.clone(), Serving { root: st.board_root.clone(), addr: st.addr }));
    let rows = boards
        .into_iter()
        .map(|(display, s)| {
            obj(vec![
                ("root", Value::String(s.root)),
                ("display", Value::String(display)),
                ("address", Value::String(s.addr.to_string())),
                ("host", link_host(st.addr, s.addr).map_or(Value::Null, Value::String)),
                ("port", int(i64::from(s.addr.port()))),
                ("current", Value::Bool(s.addr == st.addr)),
            ])
        })
        .collect();
    json_value(200, Value::Array(rows))
}

/// The host to put in a link from the board at `here` to the one at `there`.
/// `None` means the name already in the address bar: it reaches `there` too
/// when both listen on one address or `there` listens on all of them, and it
/// keeps a hostname a hostname.
fn link_host(here: SocketAddr, there: SocketAddr) -> Option<String> {
    if there.ip() == here.ip() || there.ip().is_unspecified() {
        return None;
    }
    Some(match there {
        SocketAddr::V4(a) => a.ip().to_string(),
        SocketAddr::V6(a) => format!("[{}]", a.ip()),
    })
}

fn list_projects(st: &ServerState, _ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let lun = lock(st);
    match lun.list_all_projects() {
        Ok(p) => json_reply(200, &p),
        Err(e) => api_err(500, &e.to_string()),
    }
}

fn create_project(st: &ServerState, ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let body = match json_body(ex, &CREATE_PROJECT) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let lun = lock(st);
    let spec = ProjectSpec {
        name: str_or_empty(&body, "name"),
        status: opt_str(&body, "status"),
        message: opt_str(&body, "message"),
        user: Some("web".to_string()),
    };
    match lun.create_project(spec) {
        Ok(p) => {
            announce(st, "project", Some(&p.project_key), "create");
            json_reply(201, &p)
        }
        Err(e) => api_err(400, &e.to_string()),
    }
}

fn project_by_key(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let lun = lock(st);
    match lun.project_by_key(&key) {
        Ok(proj) => {
            let n = lun.project_task_count(proj.id).unwrap_or(0);
            let mut v = proj.to_json();
            if let Value::Object(m) = &mut v {
                m.insert("task_count".to_string(), int(n));
            }
            json_value(200, v)
        }
        Err(e) => api_err(404, &e.to_string()),
    }
}

fn delete_project(st: &ServerState, ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let body = match optional_json_body(ex, &DELETE_PROJECT) {
        Ok(b) => b.unwrap_or_default(),
        Err(r) => return r,
    };
    let move_to = opt_str(&body, "move_to");
    let cascade = opt_bool(&body, "cascade").unwrap_or(false);
    let message = opt_str(&body, "message");
    let lun = lock(st);
    let project = match lun.project_by_key(&key) {
        Ok(p) => p,
        Err(e) => return api_err(404, &e.to_string()),
    };
    if cascade && move_to.is_some() {
        return api_err(400, "move_to and cascade are mutually exclusive");
    }
    let mode = if let Some(target_key) = &move_to {
        match lun.project_by_key(target_key) {
            Ok(t) => crate::db::ProjectDeleteMode::MoveTo(t.id),
            Err(e) => return api_err(404, &e.to_string()),
        }
    } else if cascade {
        crate::db::ProjectDeleteMode::Cascade
    } else {
        crate::db::ProjectDeleteMode::RefuseIfNotEmpty
    };
    match lun.delete_project(project.id, mode, message.as_deref(), Some("web")) {
        Ok(done) => {
            remove_managed(st, &done.attachment_paths);
            announce(st, "project", Some(&project.project_key), "delete");
            json_value(
                200,
                obj(vec![
                    ("deleted", done.project.to_json()),
                    ("tasks_moved", done.tasks_moved.to_json()),
                    ("tasks_deleted", done.tasks_deleted.to_json()),
                    ("moved_to", done.moved_to.to_json()),
                ]),
            )
        }
        Err(e) => {
            let status = match e.kind() {
                "not-found" => 404,
                "invalid" => 409,
                _ => 400,
            };
            api_err(status, &e.to_string())
        }
    }
}

fn project_logs(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let lun = lock(st);
    let project = match lun.project_by_key(&key) {
        Ok(p) => p,
        Err(e) => return api_err(404, &e.to_string()),
    };
    match lun.project_logs(project.id) {
        Ok(l) => logs_reply(l),
        Err(e) => api_err(500, &e.to_string()),
    }
}

fn add_project_log(st: &ServerState, ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let body = match json_body(ex, &LOG_MESSAGE) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let lun = lock(st);
    let project = match lun.project_by_key(&key) {
        Ok(p) => p,
        Err(e) => return api_err(404, &e.to_string()),
    };
    let message = str_or_empty(&body, "message");
    if message.trim().is_empty() {
        return api_err(400, "message is empty");
    }
    let id = match lun.log("project", project.id, "COMMIT", &message, "{}", Some("web")) {
        Ok(id) => id,
        Err(e) => return api_err(500, &e.to_string()),
    };
    announce(st, "project", Some(&project.project_key), "log");
    json_value(201, obj(vec![("id", int(id))]))
}

// ---------------------------------------------------------------------------
// Tasks
// ---------------------------------------------------------------------------

fn list_tasks(st: &ServerState, ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let v = match bind_query(&ex.req.query, TASK_QUERY) {
        Ok(v) => v,
        Err(m) => return query_error(m),
    };
    let lun = lock(st);
    let spec = TaskListSpec {
        project_id: q_int(&v, 0),
        status: q_str(&v, 1),
        priority: q_str(&v, 2),
        assignee: q_str(&v, 3),
        scope: q_str(&v, 4),
        include_archived: q_bool(&v, 5).unwrap_or(false),
        sort: match q_str(&v, 6).as_deref() {
            Some("key") => TaskSort::Key,
            Some("title") => TaskSort::Title,
            Some("status") => TaskSort::Status,
            Some("priority") => TaskSort::Priority,
            Some("updated") => TaskSort::Updated,
            _ => TaskSort::Board,
        },
    };
    match lun.list_tasks_with(&spec) {
        Ok(t) => json_reply(200, &t),
        Err(e) => api_err(500, &e.to_string()),
    }
}

fn search_tasks(st: &ServerState, ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let v = match bind_query(&ex.req.query, SEARCH_QUERY) {
        Ok(v) => v,
        Err(m) => return query_error(m),
    };
    let q = q_str(&v, 0).unwrap_or_default();
    if q.is_empty() {
        return json_value(200, Value::Array(Vec::new()));
    }
    let lun = lock(st);
    let all = match lun.list_tasks_with(&TaskListSpec {
        project_id: None,
        status: None,
        priority: None,
        assignee: None,
        scope: None,
        include_archived: false,
        sort: TaskSort::Key,
    }) {
        Ok(t) => t,
        Err(e) => return api_err(500, &e.to_string()),
    };
    let ql = q.to_lowercase();
    let matched: Vec<_> = all
        .into_iter()
        .filter(|t| {
            t.title.to_lowercase().contains(&ql)
                || t.task_key.to_lowercase().contains(&ql)
                || t.notes.to_lowercase().contains(&ql)
        })
        .collect();
    json_reply(200, &matched)
}

/// `GET /api/tasks/find?q=<text>` — the web finder's `Space f g`: one row per
/// card whose title, notes, labels, branch, links, attachments or log
/// messages contain `q`, with the best snippet. An empty `q` answers `[]`.
fn find_tasks(st: &ServerState, ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let v = match bind_query(&ex.req.query, SEARCH_QUERY) {
        Ok(v) => v,
        Err(m) => return query_error(m),
    };
    let q = q_str(&v, 0).unwrap_or_default();
    let lun = lock(st);
    match lun.find_card_text(&q) {
        Ok(hits) => json_reply(200, &hits),
        Err(e) => api_err(500, &e.to_string()),
    }
}

fn create_task(st: &ServerState, ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let body = match json_body(ex, &CREATE_TASK) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let lun = lock(st);
    let spec = TaskSpec {
        title: str_or_empty(&body, "title"),
        project: opt_int(&body, "project_id"),
        status: opt_str(&body, "status"),
        priority: opt_str(&body, "priority"),
        assignee: opt_str(&body, "assignee"),
        branch: opt_str(&body, "branch"),
        scope: opt_str(&body, "scope"),
        labels: opt_str(&body, "labels"),
        message: opt_str(&body, "message"),
        user: Some("web".to_string()),
    };
    match lun.create_task(spec) {
        Ok(t) => {
            announce(st, "task", Some(&t.task_key), "create");
            tagged_reply(&lun, 201, &t, None, opt_str(&body, "tag"))
        }
        Err(e) => api_err(400, &e.to_string()),
    }
}

fn task_by_key(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let lun = lock(st);
    match lun.task_by_key(&key) {
        Ok(t) => json_reply(200, &t),
        Err(e) => api_err(404, &e.to_string()),
    }
}

fn update_task(st: &ServerState, ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let body = match json_body(ex, &UPDATE_TASK) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let lun = lock(st);
    let task = match lun.task_by_key(&key) {
        Ok(t) => t,
        Err(e) => return api_err(404, &e.to_string()),
    };
    // `Option<Option<String>>` fields: absent and null both read as "no
    // change"; a string sets it (an empty string clears it downstream).
    let spec = TaskUpdateSpec {
        title: opt_str(&body, "title"),
        project_id: opt_int(&body, "project_id"),
        status: opt_str(&body, "status"),
        priority: opt_str(&body, "priority"),
        assignee: opt_str(&body, "assignee").map(Some),
        branch: opt_str(&body, "branch").map(Some),
        scope: opt_str(&body, "scope").map(Some),
        labels: opt_str(&body, "labels"),
        notes: opt_str(&body, "notes"),
        message: opt_str(&body, "message"),
        user: Some("web".to_string()),
    };
    let before = lun.last_task_log(task.id).ok().flatten().map(|e| e.id);
    match lun.update_task(task.id, spec) {
        Ok(t) => {
            announce(st, "task", Some(&t.task_key), "update");
            tagged_reply(&lun, 200, &t, before, opt_str(&body, "tag"))
        }
        Err(e) => api_err(400, &e.to_string()),
    }
}

/// Put a request's `/tag` name on the entry it just logged: the card's newest,
/// while this server holds the board. `before` is the newest entry ahead of the
/// write, so a write that logged nothing does not tag an older entry.
fn tag_newest(lun: &Lun, task_id: i64, before: Option<i64>, name: &str) -> Result<(), DbError> {
    match lun.last_task_log(task_id)? {
        Some(e) if Some(e.id) != before => lun.tag_log(&e, name, false, Some("web")).map(|_| ()),
        _ => Err(DbError::new("invalid", "nothing changed, so there is no log entry to tag")),
    }
}

/// A card as JSON after a write, tagged as asked. The change stands when the
/// name is refused, like a commit whose `git tag` failed: the reply then
/// carries a `tag_error` for the page to show.
fn tagged_reply(lun: &Lun, status: u16, t: &Task, before: Option<i64>, tag: Option<String>) -> Reply {
    let refused = tag.and_then(|name| tag_newest(lun, t.id, before, &name).err());
    match (refused, t.to_json()) {
        (Some(e), Value::Object(mut m)) => {
            m.insert("tag_error".to_string(), Value::String(e.message().to_string()));
            json_value(status, Value::Object(m))
        }
        (_, card) => json_value(status, card),
    }
}

/// Move a card one row down (dir >= 0) or up (dir < 0) within its column.
fn reorder_task(st: &ServerState, ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let body = match json_body(ex, &REORDER) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let dir = body.get("dir").and_then(|v| v.as_i64()).unwrap_or(0);
    let lun = lock(st);
    let task = match lun.task_by_key(&key) {
        Ok(t) => t,
        Err(e) => return api_err(404, &e.to_string()),
    };
    match lun.reorder_task(task.id, if dir >= 0 { 1 } else { -1 }) {
        Ok(t) => {
            announce(st, "task", Some(&t.task_key), "reorder");
            json_reply(200, &t)
        }
        Err(e) => api_err(400, &e.to_string()),
    }
}

/// Permanently delete a task (`lun rm task`). Archive stays on `/archive`.
fn delete_task(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let lun = lock(st);
    let task = match lun.task_by_key(&key) {
        Ok(t) => t,
        Err(e) => return api_err(404, &e.to_string()),
    };
    match lun.delete_task(task.id, None, Some("web")) {
        Ok(done) => {
            remove_managed(st, &done.attachment_paths);
            announce(st, "task", Some(&task.task_key), "delete");
            json_value(
                200,
                obj(vec![
                    ("deleted", done.task.to_json()),
                    ("log_entries", done.log_entries.to_json()),
                    ("links", done.links.to_json()),
                    ("attachments", done.attachments.to_json()),
                    ("prs", done.prs.to_json()),
                ]),
            )
        }
        Err(e) => api_err(400, &e.to_string()),
    }
}

fn archive_task(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let lun = lock(st);
    let task = match lun.task_by_key(&key) {
        Ok(t) => t,
        Err(e) => return api_err(404, &e.to_string()),
    };
    match lun.archive_task(task.id, None, Some("web")) {
        Ok(t) => {
            announce(st, "task", Some(&t.task_key), "archive");
            json_reply(200, &t)
        }
        Err(e) => api_err(400, &e.to_string()),
    }
}

fn unarchive_task(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let lun = lock(st);
    let task = match lun.task_by_key(&key) {
        Ok(t) => t,
        Err(e) => return api_err(404, &e.to_string()),
    };
    match lun.unarchive_task(task.id, Some("web")) {
        Ok(t) => {
            announce(st, "task", Some(&t.task_key), "unarchive");
            json_reply(200, &t)
        }
        Err(e) => api_err(400, &e.to_string()),
    }
}

/// Log entries as JSON, each with `message_html` rendered from the message's
/// markdown (SPEC R19: notes and logs render markdown), with bare URLs turned
/// into links (SPEC R32). The raw `message` stays in the object, so agents and
/// scripts keep reading plain text.
fn logs_reply(entries: Vec<LogEntry>) -> Reply {
    let out: Vec<Value> = entries
        .into_iter()
        .map(|e| {
            let mut m = match e.to_json() {
                Value::Object(m) => m,
                _ => Map::new(),
            };
            m.insert(
                "message_html".to_string(),
                Value::String(render_log_markdown(&e.message)),
            );
            Value::Object(m)
        })
        .collect();
    json_reply(200, &out)
}

fn task_logs(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let lun = lock(st);
    let task = match lun.task_by_key(&key) {
        Ok(t) => t,
        Err(e) => return api_err(404, &e.to_string()),
    };
    match lun.task_logs(task.id) {
        Ok(l) => logs_reply(l),
        Err(e) => api_err(500, &e.to_string()),
    }
}

fn add_task_log(st: &ServerState, ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let body = match json_body(ex, &LOG_MESSAGE) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let lun = lock(st);
    let task = match lun.task_by_key(&key) {
        Ok(t) => t,
        Err(e) => return api_err(404, &e.to_string()),
    };
    let message = str_or_empty(&body, "message");
    if message.trim().is_empty() {
        return api_err(400, "message is empty");
    }
    // A refused tag refuses the line too: its text is still in the box, to fix.
    let tag = opt_str(&body, "tag");
    if let Some(Err(e)) = tag.as_deref().map(|name| lun.check_tag_free("task", task.id, name)) {
        return api_err(400, e.message());
    }
    let id = match lun.log("task", task.id, "COMMIT", &message, "{}", Some("web")) {
        Ok(id) => id,
        Err(e) => return api_err(500, &e.to_string()),
    };
    if let Some(Err(e)) = tag.map(|name| tag_newest(&lun, task.id, None, &name)) {
        return api_err(500, e.message());
    }
    announce(st, "task", Some(&task.task_key), "log");
    json_value(201, obj(vec![("id", int(id))]))
}

/// Reword one entry of this task's history (`e` on the web board). The same
/// rules as `lun log <hash> --amend`: see `Lun::amend_log`.
fn amend_task_log(st: &ServerState, ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let body = match json_body(ex, &LOG_MESSAGE) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let lun = lock(st);
    let entry = match entry_of_task(&lun, &key, p) {
        Ok(e) => e,
        Err(r) => return r,
    };
    let message = str_or_empty(&body, "message");
    if message.trim().is_empty() {
        return api_err(400, "message is empty");
    }
    let tag = opt_str(&body, "tag");
    if let Some(Err(e)) = tag.as_deref().map(|name| lun.tag_log(&entry, name, false, Some("web"))) {
        return api_err(400, e.message());
    }
    match lun.amend_log(&entry.hash, &message, Some("web")) {
        Ok((_, changed)) => {
            if changed || tag.is_some() {
                announce(st, "task", Some(&key), "log");
            }
            json_value(200, obj(vec![("changed", Value::Bool(changed))]))
        }
        Err(e) => api_err(500, &e.to_string()),
    }
}

/// Name one entry of this task's history (`Space t` on the web board): `name`
/// goes on and `old`, the tag it replaces, comes off. A blank `name` only
/// takes `old` off.
fn tag_task_log(st: &ServerState, ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let body = match json_body(ex, &LOG_TAG) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let lun = lock(st);
    let entry = match entry_of_task(&lun, &key, p) {
        Ok(e) => e,
        Err(r) => return r,
    };
    let (name, old) = (str_or_empty(&body, "name"), str_or_empty(&body, "old"));
    // The new name first: a refused one leaves the entry as it was.
    if !name.is_empty() || old.is_empty() {
        if let Err(e) = lun.tag_log(&entry, &name, false, Some("web")) {
            return api_err(400, e.message());
        }
    }
    if !old.is_empty() && old != name {
        if let Err(e) = lun.untag_log(&entry, &old, Some("web")) {
            return api_err(400, e.message());
        }
    }
    announce(st, "task", Some(&key), "log");
    json_value(200, obj(vec![("tag", Value::String(name))]))
}

/// The log entry a `/api/tasks/{key}/logs/{hash}...` path names. A hash from
/// another card is not found here.
fn entry_of_task(lun: &Lun, key: &str, p: &Params) -> Result<LogEntry, Reply> {
    let task = lun.task_by_key(key).map_err(|e| api_err(404, &e.to_string()))?;
    match lun.log_by_hash(raw_param(p, "hash")) {
        Ok(e) if e.entity_type == "task" && e.entity_id == task.id => Ok(e),
        Ok(_) => Err(api_err(404, "log entry not on this task")),
        Err(e) if e.kind() == "db" => Err(api_err(500, &e.to_string())),
        Err(e) => Err(api_err(404, &e.to_string())),
    }
}

/// Delete one entry of this task's history: the (×) on a History entry, or
/// `Space d` while one is highlighted. The row is not rewritten — a hidden
/// `LOGDEL` row names its hash and every log read hides the entry — so its
/// hash, time and place stay and the chain after it is still valid.
fn delete_task_log(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let lun = lock(st);
    let entry = match entry_of_task(&lun, &key, p) {
        Ok(e) => e,
        Err(r) => return r,
    };
    match lun.delete_log(&entry.hash, Some("web")) {
        Ok(e) => {
            announce(st, "task", Some(&key), "log-delete");
            json_reply(200, &e)
        }
        // A second delete of the same hash finds nothing, like any unknown one.
        Err(e) if e.kind() == "not-found" => api_err(404, &e.to_string()),
        Err(e) => api_err(500, &e.to_string()),
    }
}

fn task_diffs(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let lun = lock(st);
    let task = match lun.task_by_key(&key) {
        Ok(t) => t,
        Err(e) => return api_err(404, &e.to_string()),
    };
    match lun.get_note_diffs(task.id) {
        Ok(d) => json_reply(200, &d),
        Err(e) => api_err(500, &e.to_string()),
    }
}

fn task_attachments(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let lun = lock(st);
    let task = match lun.task_by_key(&key) {
        Ok(t) => t,
        Err(e) => return api_err(404, &e.to_string()),
    };
    match lun.task_attachments(task.id) {
        Ok(a) => json_reply(200, &a),
        Err(e) => api_err(500, &e.to_string()),
    }
}

/// Remove one attachment from a task: the (×) on the row, or `Space d` while
/// it is highlighted. The same rules as `lun attach rm`: the row goes, a `DETACH`
/// entry records it, and the copy inside `.lun/attachments/` is deleted with
/// it (the same managed copy a deleted task takes, `remove_managed`) — unless
/// another card still points at the same file. A path outside the board's
/// attachments directory is left where it is.
fn delete_task_attachment(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let id = match id_param_at_index(p, "id", 1) {
        Ok(i) => i,
        Err(r) => return r,
    };
    let removed = {
        let lun = lock(st);
        let task = match lun.task_by_key(&key) {
            Ok(t) => t,
            Err(e) => return api_err(404, &e.to_string()),
        };
        // An attachment id from another card is not found here.
        match lun.task_attachments(task.id) {
            Ok(list) if list.iter().any(|a| a.id == id) => {}
            Ok(_) => return api_err(404, "attachment not on this task"),
            Err(e) => return api_err(500, &e.to_string()),
        }
        match lun.remove_attachment(id, None, Some("web")) {
            Ok(a) => a,
            Err(e) => return api_err(500, &e.to_string()),
        }
    };
    // The file goes with the row, outside the board's lock: the upload path
    // holds the lock only for the DB work. Uploads name the file, so another
    // card may hold the same copy: the file stays while any row points at it.
    let shared = {
        let lun = lock(st);
        lun.attachment_shares_path(&removed.stored_path, removed.id).unwrap_or(false)
    };
    if !shared {
        remove_managed(st, &[&removed.stored_path]);
    }
    announce(st, "task", Some(&key), "attach-delete");
    json_reply(200, &removed)
}

/// `multipart/form-data` boundary, or `None` (previous text: "Invalid `boundary`").
fn multipart_boundary(ex: &Exchange<'_>) -> Option<String> {
    let ct = mime::parse_content_type(ex.req.headers.get("content-type")?)?;
    if ct.type_ != "multipart" || ct.subtype != "form-data" {
        return None;
    }
    let b = ct.param("boundary")?;
    Some(b.to_string())
}

/// Body chunks for the multipart reader, held to the default 2 MB limit.
struct UploadSource<'a, 'c> {
    ex: &'a mut Exchange<'c>,
    seen: usize,
}

impl multipart::Source for UploadSource<'_, '_> {
    fn next_chunk(&mut self) -> Result<Option<Vec<u8>>, multipart::Error> {
        match self.ex.read_body_chunk(64 * 1024) {
            Ok(Some(chunk)) => {
                self.seen += chunk.len();
                if self.seen > http::BODY_LIMIT {
                    Err(multipart::Error::Limit)
                } else {
                    Ok(Some(chunk))
                }
            }
            Ok(None) => Ok(None),
            Err(BodyError::TooLarge) => Err(multipart::Error::Limit),
            Err(BodyError::Broken(e)) => Err(multipart::Error::Io(e)),
        }
    }
}

/// Upload files to a task. Fields without a filename are skipped. A stream
/// that breaks part-way keeps the files already stored and answers 200 with
/// them, as the old handler did.
fn upload_attachment(st: &ServerState, ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let boundary = match multipart_boundary(ex) {
        Some(b) => b,
        None => return text_reply(400, "Invalid `boundary` for `multipart/form-data` request"),
    };
    // Look the task up, then drop the lock: the upload arrives over the
    // network, and holding the board's lock for that long stalls every other
    // request.
    let task = {
        let lun = lock(st);
        match lun.task_by_key(&key) {
            Ok(t) => t,
            Err(e) => return api_err(404, &e.to_string()),
        }
    };
    let attach_dir = st.data_dir.join("attachments");
    let _ = std::fs::create_dir_all(&attach_dir);
    let mut results: Vec<Attachment> = Vec::new();
    let mut parts = Multipart::new(UploadSource { ex, seen: 0 }, &boundary);
    loop {
        let field = match parts.next_field() {
            Ok(Some(f)) => f,
            _ => break,
        };
        let filename = match field.file_name {
            Some(n) => n,
            None => continue,
        };
        let data = match parts.field_bytes() {
            Ok(d) => d,
            Err(_) => break,
        };
        let stored_path = attach_dir.join(&filename);
        if std::fs::write(&stored_path, &data).is_err() {
            continue;
        }
        let sps = stored_path.to_string_lossy().to_string();
        let added = {
            let lun = lock(st);
            lun.add_attachment(task.id, &filename, &sps, Some("web upload"), Some("web"))
        };
        if let Ok(id) = added {
            results.push(Attachment {
                id,
                task_id: Some(task.id),
                project_id: None,
                filename,
                stored_path: sps,
                created_at: Lun::now(),
            });
        }
    }
    if !results.is_empty() {
        announce(st, "task", Some(&task.task_key), "attach");
    }
    json_reply(200, &results)
}

fn serve_attachment(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let id = match id_param(p, "id") {
        Ok(i) => i,
        Err(r) => return r,
    };
    let attach = {
        let lun = lock(st);
        match lun.attachment_by_id(id) {
            Ok(a) => a,
            Err(_) => return empty(404),
        }
    };
    let path = PathBuf::from(&attach.stored_path);
    if !path.exists() {
        return empty(404);
    }
    let data = match std::fs::read(&path) {
        Ok(d) => d,
        Err(_) => return empty(404),
    };
    Reply::Full(Response::new(200).header("content-type", mime::for_path(&attach.filename)).body(data))
}

fn task_links(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let lun = lock(st);
    let task = match lun.task_by_key(&key) {
        Ok(t) => t,
        Err(e) => return api_err(404, &e.to_string()),
    };
    match lun.task_links(task.id) {
        Ok(l) => json_reply(200, &l),
        Err(e) => api_err(500, &e.to_string()),
    }
}

fn delete_task_link(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let id = match id_param_at_index(p, "id", 1) {
        Ok(i) => i,
        Err(r) => return r,
    };
    let lun = lock(st);
    let task = match lun.task_by_key(&key) {
        Ok(t) => t,
        Err(e) => return api_err(404, &e.to_string()),
    };
    match lun.task_links(task.id) {
        Ok(l) if l.iter().any(|x| x.id == id) => {}
        Ok(_) => return api_err(404, "link not on this task"),
        Err(e) => return api_err(500, &e.to_string()),
    }
    match lun.delete_link(id, Some("web")) {
        Ok(l) => {
            announce(st, "task", Some(&task.task_key), "link-delete");
            json_reply(200, &l)
        }
        Err(e) => api_err(500, &e.to_string()),
    }
}

fn restore_task_link(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let lun = lock(st);
    let task = match lun.task_by_key(&key) {
        Ok(t) => t,
        Err(e) => return api_err(404, &e.to_string()),
    };
    match lun.restore_last_link(LinkTarget::Task(task.id), Some("web")) {
        Ok(Some(l)) => {
            announce(st, "task", Some(&task.task_key), "link-restore");
            json_reply(200, &l)
        }
        Ok(None) => api_err(404, "no deleted link to restore"),
        Err(e) => api_err(500, &e.to_string()),
    }
}

/// Add a link to a task (a dragged link, or the modal's add row).
fn add_task_link(st: &ServerState, ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let body = match json_body(ex, &ADD_LINK) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let lun = lock(st);
    let task = match lun.task_by_key(&key) {
        Ok(t) => t,
        Err(e) => return api_err(404, &e.to_string()),
    };
    let uri = str_or_empty(&body, "uri");
    let uri = uri.trim();
    if uri.is_empty() {
        return api_err(400, "uri is required");
    }
    let uri = uri.to_string();
    let label_in = str_or_empty(&body, "label");
    let label = match label_in.trim() {
        "" => uri.clone(),
        l => l.to_string(),
    };
    match lun.add_link(LinkTarget::Task(task.id), &label, &uri, None, Some("web")) {
        Ok(id) => match lun.task_links(task.id) {
            Ok(links) => match links.into_iter().find(|l| l.id == id) {
                Some(l) => {
                    announce(st, "task", Some(&task.task_key), "link-add");
                    json_reply(201, &l)
                }
                None => api_err(500, "link not found after insert"),
            },
            Err(e) => api_err(500, &e.to_string()),
        },
        Err(e) => api_err(400, &e.to_string()),
    }
}

/// Every task link on the board, oldest first, with its task key.
fn all_task_links(st: &ServerState, _ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let lun = lock(st);
    match lun.links_by_task() {
        Ok(rows) => {
            let out: Vec<Value> = rows
                .into_iter()
                .map(|(task_key, l)| {
                    obj(vec![
                        ("task_key", Value::String(task_key)),
                        ("id", l.id.to_json()),
                        ("label", l.label.to_json()),
                        ("uri", l.uri.to_json()),
                        ("created_at", l.created_at.to_json()),
                    ])
                })
                .collect();
            json_value(200, Value::Array(out))
        }
        Err(e) => api_err(500, &e.to_string()),
    }
}

fn task_prs(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let lun = lock(st);
    let task = match lun.task_by_key(&key) {
        Ok(t) => t,
        Err(e) => return api_err(404, &e.to_string()),
    };
    let mut prs = match lun.task_prs(task.id) {
        Ok(p) => p,
        Err(e) => return api_err(500, &e.to_string()),
    };
    prs.sort_by(|a, b| b.id.cmp(&a.id));
    json_reply(200, &prs)
}

/// Newest log message of one task (the preview needs only that entry).
fn task_last_commit(st: &ServerState, _ex: &mut Exchange<'_>, p: &Params) -> Reply {
    let key = match key_param(p) {
        Ok(k) => k,
        Err(r) => return r,
    };
    let lun = lock(st);
    let task = match lun.task_by_key(&key) {
        Ok(t) => t,
        Err(_) => return api_err(404, "task not found"),
    };
    let msg = lun.last_task_log(task.id).ok().flatten().map(|l| l.message);
    json_value(200, obj(vec![("message", msg.map_or(Value::Null, Value::String))]))
}

/// The log message every card shows, as `{"T-xxxx": "message"}`: its newest
/// tagged entry's, else its newest. The names on the tagged ones come under
/// `tags`, as `{"T-xxxx": ["name"]}`, beside the messages so that a page opened
/// before a server update still reads those.
fn all_last_commits(st: &ServerState, _ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let lun = lock(st);
    match lun.last_commit_messages().and_then(|rows| Ok((rows, lun.card_tags()?))) {
        Ok((rows, tagged)) => {
            let mut out = Map::new();
            for (key, message) in rows {
                out.insert(key, Value::String(message));
            }
            let mut tags = Map::new();
            for (key, names) in tagged {
                tags.insert(key, names.to_json());
            }
            out.insert("tags".to_string(), Value::Object(tags));
            json_value(200, Value::Object(out))
        }
        Err(e) => api_err(500, &e.to_string()),
    }
}

fn list_scopes(st: &ServerState, _ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let lun = lock(st);
    match lun.list_all_scopes() {
        Ok(s) => json_reply(200, &s),
        Err(e) => api_err(500, &e.to_string()),
    }
}

fn markdown_preview(_st: &ServerState, ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let body = match json_body(ex, &MARKDOWN_PREVIEW) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let html = render_markdown(&str_or_empty(&body, "text"));
    json_value(200, obj(vec![("html", Value::String(html))]))
}

/// Renders each unit on its own, so the client can show rendered lines next
/// to the one raw line being edited. One HTML fragment per item, in order.
fn markdown_lines(_st: &ServerState, ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let body = match json_body(ex, &MARKDOWN_LINES) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let items = match body.get("items") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    };
    let html: Vec<Value> = items
        .iter()
        .take(MAX_MARKDOWN_UNITS)
        .map(|u| {
            let t = u.as_object().map(|m| str_or_empty(m, "t")).unwrap_or_default();
            let k = u.as_object().map(|m| str_or_empty(m, "k")).unwrap_or_default();
            Value::String(render_markdown_unit(&t, &k))
        })
        .collect();
    json_value(200, obj(vec![("html", Value::Array(html))]))
}

// ---------------------------------------------------------------------------
// Live events
// ---------------------------------------------------------------------------

/// `GET /api/events`: a `hello` event with the current rev, then one `board`
/// event per write (or `resync` with the count missed when the client fell
/// behind), and a `: ping` comment after 20 s of silence.
fn board_events(st: &ServerState, _ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let rev = st.rev.load(Ordering::Relaxed);
    let hello = sse_frame("hello", &obj(vec![("rev", int(rev as i64))]).to_string());
    let sub = st.events.subscribe();
    Reply::Stream {
        status: 200,
        headers: vec![
            ("content-type".to_string(), "text/event-stream".to_string()),
            ("cache-control".to_string(), "no-cache".to_string()),
        ],
        body: Box::new(move |w: &mut StreamWriter<'_>| stream_events(w, hello, sub)),
    }
}

fn sse_frame(event: &str, data: &str) -> String {
    format!("event: {event}\ndata: {data}\n\n")
}

/// Runs on the connection's thread. Ends when a write fails (the client is
/// gone), so a dropped client releases its thread within one keep-alive.
fn stream_events(w: &mut StreamWriter<'_>, hello: String, mut sub: Subscriber) {
    if w.write_bytes(hello.as_bytes()).is_err() {
        return;
    }
    loop {
        let frame = match sub.recv(KEEP_ALIVE) {
            Recv::Msg(data) => sse_frame("board", &data),
            Recv::Lagged(n) => sse_frame("resync", &obj(vec![("missed", int(n as i64))]).to_string()),
            Recv::Idle => ": ping\n\n".to_string(),
        };
        if w.write_bytes(frame.as_bytes()).is_err() {
            return;
        }
    }
}

// ---------------------------------------------------------------------------
// Static files
// ---------------------------------------------------------------------------

fn web_file(name: &str) -> Option<&'static [u8]> {
    WEB_FILES.iter().find(|(n, _)| *n == name).map(|(_, b)| *b)
}

fn serve_manifest(_st: &ServerState, _ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let body = web_file("manifest.json").unwrap_or(b"{}");
    Reply::Full(Response::new(200).header("content-type", "application/manifest+json").body(body.to_vec()))
}

fn serve_favicon(_st: &ServerState, _ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 100 100\"><rect width=\"100\" height=\"100\" rx=\"20\" fill=\"#6c3baa\"/><text x=\"50\" y=\"68\" font-family=\"monospace\" font-size=\"60\" font-weight=\"bold\" fill=\"#ffffff\" text-anchor=\"middle\">l</text></svg>";
    Reply::Full(Response::new(200).header("content-type", "image/svg+xml").body(svg.as_bytes().to_vec()))
}

/// Everything else: the embedded file at the request path, or `index.html`.
/// The content type comes from the requested path even when `index.html` is
/// what is sent. The path is used as sent (not percent-decoded).
fn static_handler(_st: &ServerState, ex: &mut Exchange<'_>, _p: &Params) -> Reply {
    let trimmed = ex.req.path.trim_start_matches('/');
    let file_path = if trimmed.is_empty() { "index.html" } else { trimmed };
    let body = match web_file(file_path).or_else(|| web_file("index.html")) {
        Some(b) => b,
        None => return text_reply(404, "Not Found"),
    };
    Reply::Full(
        Response::new(200)
            .header("content-type", mime::for_path(file_path))
            .header("access-control-allow-origin", "*")
            .body(body.to_vec()),
    )
}

// ---------------------------------------------------------------------------
// Log timestamps
// ---------------------------------------------------------------------------

/// RFC 3339 UTC with microseconds (`2026-11-22T09:35:43.395891Z`), the stamp
/// the default log formatter put on the old server's log lines.
fn log_stamp(now: SystemTime) -> String {
    let d = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs() as i64;
    let micros = d.subsec_micros();
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant's algorithm), proleptic Gregorian.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        y += 1;
    }
    format!(
        "{y:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{micros:06}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_to_another_board_keeps_the_address_bar_name_when_it_can() {
        let host = |here: &str, there: &str| link_host(here.parse().unwrap(), there.parse().unwrap());
        assert_eq!(host("100.71.0.1:9120", "100.71.0.1:9121"), None, "same address, other port");
        assert_eq!(host("127.0.0.1:9120", "0.0.0.0:9121"), None, "it listens everywhere");
        assert_eq!(host("127.0.0.1:9120", "100.71.0.1:9121"), Some("100.71.0.1".to_string()));
        assert_eq!(host("127.0.0.1:9120", "[::1]:9121"), Some("[::1]".to_string()));
    }
}
