//! HTTP layer over real loopback sockets: request parsing, body limits,
//! keep-alive and pipelining, the router, and the head/body error statuses.
//! No external crates and no network beyond 127.0.0.1.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use lun::http::{self, BodyError, Exchange, Found, Reply, Response, Router};

fn spawn<H>(handler: H) -> SocketAddr
where
    H: Fn(&mut Exchange<'_>) -> Reply + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    std::thread::spawn(move || {
        let _ = http::run(listener, handler);
    });
    addr
}

fn connect(addr: SocketAddr) -> TcpStream {
    let s = TcpStream::connect(addr).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(5))).expect("timeout");
    s
}

fn read_all(mut s: TcpStream) -> String {
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

/// Echo handler: `path query [body]`, with a 1024-byte body limit.
fn echo(ex: &mut Exchange<'_>) -> Reply {
    match ex.read_body(1024) {
        Ok(b) => {
            let text = format!("{} {} [{}]", ex.req.path, ex.req.query, String::from_utf8_lossy(&b));
            Reply::Full(Response::new(200).header("content-type", "text/plain").body(text))
        }
        Err(BodyError::TooLarge) => Reply::Full(Response::new(413)),
        Err(_) => Reply::Full(Response::new(400)),
    }
}

fn status_line(resp: &str) -> &str {
    resp.lines().next().unwrap_or("")
}

#[test]
fn path_and_query_are_passed_raw() {
    let addr = spawn(echo);
    let mut s = connect(addr);
    s.write_all(b"GET /a%20b?x=1+2&y=%41 HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n").unwrap();
    let resp = read_all(s);
    assert!(resp.ends_with("/a%20b x=1+2&y=%41 []"), "{resp}");
}

#[test]
fn content_length_body_is_read() {
    let addr = spawn(echo);
    let mut s = connect(addr);
    s.write_all(b"POST /p HTTP/1.1\r\nHost: t\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello").unwrap();
    assert!(read_all(s).ends_with("/p  [hello]"));
}

#[test]
fn chunked_request_body_is_decoded() {
    let addr = spawn(echo);
    let mut s = connect(addr);
    s.write_all(
        b"POST /c HTTP/1.1\r\nHost: t\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n\
          5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n",
    )
    .unwrap();
    assert!(read_all(s).ends_with("/c  [hello world]"));
}

#[test]
fn body_over_the_limit_is_refused_with_413() {
    let addr = spawn(echo);
    let body = vec![b'a'; 2000];
    let mut s = connect(addr);
    let head = format!("POST /big HTTP/1.1\r\nHost: t\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(&body).unwrap();
    assert_eq!(status_line(&read_all(s)), "HTTP/1.1 413 Payload Too Large");
}

#[test]
fn pipelined_requests_are_answered_in_order() {
    let addr = spawn(echo);
    let mut s = connect(addr);
    s.write_all(
        b"GET /one HTTP/1.1\r\nHost: t\r\n\r\nGET /two HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n",
    )
    .unwrap();
    let resp = read_all(s);
    let first = resp.find("/one  []").expect("first response");
    let second = resp.find("/two  []").expect("second response");
    assert!(first < second);
    assert_eq!(resp.matches("HTTP/1.1 200").count(), 2);
}

#[test]
fn http10_connection_closes_after_the_response() {
    let addr = spawn(echo);
    let mut s = connect(addr);
    s.write_all(b"GET /old HTTP/1.0\r\n\r\n").unwrap();
    let resp = read_all(s); // returns only because the server closed
    assert!(resp.starts_with("HTTP/1.0 200"), "{resp}");
}

#[test]
fn too_many_headers_is_431() {
    let addr = spawn(echo);
    let mut req = String::from("GET / HTTP/1.1\r\nHost: t\r\n");
    for i in 0..150 {
        req.push_str(&format!("X-{i}: v\r\n"));
    }
    req.push_str("Connection: close\r\n\r\n");
    let mut s = connect(addr);
    s.write_all(req.as_bytes()).unwrap();
    assert_eq!(status_line(&read_all(s)), "HTTP/1.1 431 Request Header Fields Too Large");
}

#[test]
fn oversized_head_is_431() {
    let addr = spawn(echo);
    let big = "v".repeat(http::HEAD_LIMIT + 10);
    let req = format!("GET / HTTP/1.1\r\nHost: t\r\nX: {big}\r\nConnection: close\r\n\r\n");
    let mut s = connect(addr);
    s.write_all(req.as_bytes()).unwrap();
    assert!(status_line(&read_all(s)).starts_with("HTTP/1.1 431"));
}

#[test]
fn a_stalled_client_does_not_block_others() {
    let addr = spawn(echo);
    // Half a request head, then silence on this connection.
    let mut stalled = connect(addr);
    stalled.write_all(b"GET /slow HTTP/1.1\r\nHost: t\r\n").unwrap();
    let t0 = Instant::now();
    let mut fast = connect(addr);
    fast.write_all(b"GET /fast HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n").unwrap();
    let resp = read_all(fast);
    assert!(resp.ends_with("/fast  []"));
    assert!(t0.elapsed() < Duration::from_secs(2));
    drop(stalled);
}

#[test]
fn malformed_request_line_is_400() {
    let addr = spawn(echo);
    let mut s = connect(addr);
    s.write_all(b"GARBAGE\r\n\r\n").unwrap();
    let resp = read_all(s);
    assert!(status_line(&resp).starts_with("HTTP/1.1 400"), "{resp}");
}

#[test]
fn head_sends_headers_without_a_body() {
    let addr = spawn(|_ex: &mut Exchange<'_>| {
        Reply::Full(Response::new(200).header("content-type", "text/plain").body("twelve bytes"))
    });
    let mut s = connect(addr);
    s.write_all(b"HEAD / HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n").unwrap();
    let resp = read_all(s);
    assert!(resp.contains("content-length: 12"), "{resp}");
    assert!(resp.ends_with("\r\n\r\n"), "no body after the head: {resp:?}");
}

#[test]
fn expect_continue_gets_100_before_the_body_is_sent() {
    let addr = spawn(echo);
    let mut s = connect(addr);
    s.write_all(b"POST /e HTTP/1.1\r\nHost: t\r\nExpect: 100-continue\r\nContent-Length: 2\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut first = [0u8; 25];
    s.read_exact(&mut first).unwrap();
    assert!(String::from_utf8_lossy(&first).starts_with("HTTP/1.1 100 Continue"));
    s.write_all(b"ok").unwrap();
    assert!(read_all(s).ends_with("/e  [ok]"));
}

#[test]
fn percent_decoding_and_form_parsing() {
    assert_eq!(http::decode_param("a%20b+c").as_deref(), Some("a b+c"));
    assert_eq!(http::decode_param("%FF"), None);
    assert_eq!(http::decode_param("100%zz").as_deref(), Some("100%zz"));
    assert_eq!(
        http::parse_form("a=1+2&b=%41&&c"),
        vec![("a".to_string(), "1 2".to_string()), ("b".to_string(), "A".to_string()), ("c".to_string(), String::new())]
    );
}

#[test]
fn router_matches_params_methods_and_precedence() {
    let router: Router<&'static str> = Router::new()
        .route("/x/{id}", "GET", "by-id")
        .route("/x/new", "GET", "new")
        .route("/x/{id}/del", "POST", "del");
    match router.lookup("GET", "/x/5") {
        Found::Route { handler, params } => {
            assert_eq!(*handler, "by-id");
            assert_eq!(params, vec![("id", "5".to_string())]);
        }
        _ => panic!("expected a route"),
    }
    match router.lookup("GET", "/x/new") {
        Found::Route { handler, .. } => assert_eq!(*handler, "new"),
        _ => panic!("literal segment should win"),
    }
    match router.lookup("HEAD", "/x/5") {
        Found::Route { handler, .. } => assert_eq!(*handler, "by-id"),
        _ => panic!("HEAD answers GET routes"),
    }
    match router.lookup("POST", "/x/5") {
        Found::MethodNotAllowed { allow } => assert_eq!(allow, "GET,HEAD"),
        _ => panic!("expected 405"),
    }
    assert!(matches!(router.lookup("GET", "/x/"), Found::NotFound));
    assert!(matches!(router.lookup("GET", "/y"), Found::NotFound));
}
