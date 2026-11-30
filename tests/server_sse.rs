//! Live events: the broadcast ring's lag semantics and the SSE framing a
//! browser sees on `/api/events` (hello, board, and an announced write).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use lun::db::Lun;
use lun::server::{serve_listener, Bus, Recv};

#[test]
fn a_slow_subscriber_gets_lagged_then_the_oldest_retained_events() {
    let bus = Arc::new(Bus::new());
    let mut sub = bus.subscribe();
    for i in 0..300 {
        bus.send(format!("m{i}"));
    }
    // Capacity is 256: 300 sends evict the first 44 (the previous broadcast rule).
    match sub.recv(Duration::from_millis(10)) {
        Recv::Lagged(n) => assert_eq!(n, 44),
        _ => panic!("expected Lagged(44)"),
    }
    for i in 44..300 {
        match sub.recv(Duration::from_millis(10)) {
            Recv::Msg(m) => assert_eq!(m, format!("m{i}")),
            _ => panic!("expected m{i}"),
        }
    }
    assert!(matches!(sub.recv(Duration::from_millis(10)), Recv::Idle));
}

#[test]
fn a_subscriber_sees_only_events_sent_after_it_subscribed() {
    let bus = Arc::new(Bus::new());
    bus.send("before".to_string());
    let mut sub = bus.subscribe();
    bus.send("after".to_string());
    match sub.recv(Duration::from_millis(10)) {
        Recv::Msg(m) => assert_eq!(m, "after"),
        _ => panic!("expected the later event"),
    }
}

#[test]
fn a_waiting_subscriber_wakes_on_send() {
    let bus = Arc::new(Bus::new());
    let mut sub = bus.subscribe();
    let sender = Arc::clone(&bus);
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        sender.send("late".to_string());
    });
    let t0 = Instant::now();
    match sub.recv(Duration::from_secs(5)) {
        Recv::Msg(m) => assert_eq!(m, "late"),
        _ => panic!("expected the event"),
    }
    assert!(t0.elapsed() < Duration::from_secs(4));
    t.join().unwrap();
}

fn start_board() -> (std::path::PathBuf, SocketAddr) {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("lun-sse-{}-{nanos}", std::process::id()));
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

fn read_until(s: &mut TcpStream, needle: &str, within: Duration) -> String {
    let mut got = Vec::new();
    let end = Instant::now() + within;
    let mut buf = [0u8; 4096];
    while Instant::now() < end {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => got.extend_from_slice(&buf[..n]),
            Err(_) => {}
        }
        if String::from_utf8_lossy(&got).contains(needle) {
            break;
        }
    }
    String::from_utf8_lossy(&got).into_owned()
}

#[test]
fn sse_sends_hello_then_announces_a_write() {
    let (_root, addr) = start_board();
    let mut events = TcpStream::connect(addr).unwrap();
    events.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
    events.write_all(b"GET /api/events HTTP/1.1\r\nHost: t\r\nAccept: text/event-stream\r\n\r\n").unwrap();
    let hello = read_until(&mut events, "event: hello", Duration::from_secs(5));
    assert!(hello.starts_with("HTTP/1.1 200"), "{hello}");
    assert!(hello.contains("content-type: text/event-stream"), "{hello}");
    assert!(hello.contains("cache-control: no-cache"), "{hello}");
    assert!(hello.contains("event: hello\r\ndata: {\"rev\":0}\n\n") || hello.contains("event: hello\ndata: {\"rev\":0}\n\n"), "{hello}");

    let mut post = TcpStream::connect(addr).unwrap();
    let body = b"{\"title\":\"Live task\"}";
    let req = format!(
        "POST /api/tasks HTTP/1.1\r\nHost: t\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    post.write_all(req.as_bytes()).unwrap();
    post.write_all(body).unwrap();
    let mut sink = Vec::new();
    post.read_to_end(&mut sink).unwrap();
    assert!(String::from_utf8_lossy(&sink).starts_with("HTTP/1.1 201"));

    let live = read_until(&mut events, "event: board", Duration::from_secs(5));
    assert!(live.contains("event: board\ndata: {\"rev\":1,\"kind\":\"task\""), "{live}");
    assert!(live.contains("\"action\":\"create\"}"), "{live}");
}
