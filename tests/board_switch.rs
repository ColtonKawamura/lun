//! The web board's switcher (`Space c b`): every running `lun serve` under one
//! `$HOME` is listed by `/api/boards`, and one that stopped is not.

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use lun::json::Value;

struct Server {
    child: Child,
    port: u16,
}

impl Server {
    fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn lun(home: &Path, cwd: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_lun"));
    c.current_dir(cwd).env("HOME", home).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c
}

fn get(port: u16, path: &str) -> Option<String> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    write!(s, "GET {path} HTTP/1.0\r\nHost: x\r\n\r\n").ok()?;
    let mut raw = String::new();
    s.read_to_string(&mut raw).ok()?;
    assert!(raw.starts_with("HTTP/1.1 200") || raw.starts_with("HTTP/1.0 200"), "{raw}");
    Some(raw.split_once("\r\n\r\n")?.1.to_string())
}

fn serve(home: &Path, board: &Path) -> Server {
    fs::create_dir_all(board).unwrap();
    assert!(lun(home, board).arg("init").status().unwrap().success());
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let child = lun(home, board).args(["serve", &format!("127.0.0.1:{port}")]).spawn().unwrap();
    let server = Server { child, port };
    for _ in 0..200 {
        if get(port, "/api/board").is_some() {
            return server;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("server never answered");
}

/// `(display, port, current)` for each row, in the order served.
fn boards(port: u16) -> Vec<(String, i64, bool)> {
    let body = get(port, "/api/boards").expect("no answer");
    let v: Value = lun::json::from_str(&body).unwrap();
    v.as_array()
        .unwrap()
        .iter()
        .map(|b| {
            assert!(b.get("host").unwrap().is_null(), "same address: the page keeps its own hostname");
            (
                b.get("display").unwrap().as_str().unwrap().to_string(),
                b.get("port").unwrap().as_i64().unwrap(),
                b.get("current").unwrap().as_bool().unwrap(),
            )
        })
        .collect()
}

#[test]
fn boards_lists_every_running_server_and_drops_the_stopped_ones() {
    let home: PathBuf = std::env::temp_dir().join(format!("lun-board-switch-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(&home).unwrap();
    let home = fs::canonicalize(&home).unwrap();

    let work = serve(&home, &home.join("repos"));
    let me = |s: &Server, d: &str, current: bool| (d.to_string(), i64::from(s.port), current);
    assert_eq!(boards(work.port), vec![me(&work, "~/repos/", true)], "alone, a board lists itself");

    let mut personal = serve(&home, &home.join("personal-board"));
    assert_eq!(
        boards(work.port),
        vec![me(&personal, "~/personal-board/", false), me(&work, "~/repos/", true)],
        "the other board comes first"
    );
    assert_eq!(
        boards(personal.port),
        vec![me(&work, "~/repos/", false), me(&personal, "~/personal-board/", true)]
    );

    // Killed, so it had no chance to clean up after itself.
    personal.stop();
    assert_eq!(boards(work.port), vec![me(&work, "~/repos/", true)]);

    drop(work);
    fs::remove_dir_all(&home).unwrap();
}
