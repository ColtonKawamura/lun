//! Which boards are being served on this machine right now.
//!
//! Boards share nothing, so one `lun serve` cannot see another. Each running
//! server therefore leaves one small file in `~/.local/state/lun/boards/`
//! naming its board directory and address, and the web board's switcher
//! (`Space c b`) reads that directory.
//!
//! A server holds an exclusive lock on its file for as long as it runs. The
//! OS drops the lock however the process ends, so an unlocked file is a
//! server that is gone and is skipped: no pid to check, nothing to connect to,
//! no cleanup on exit. Stale files are left in place, because deleting one
//! could race the server that is about to reuse it (the name is its address).

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use crate::json::{self, Map, Value};

/// One running `lun serve`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Serving {
    /// The board directory (parent of `.lun/`).
    pub root: String,
    /// The address the server listens on.
    pub addr: SocketAddr,
}

/// This server's entry. The board is listed until this is dropped or the
/// process ends.
#[must_use]
pub struct Registration {
    _locked: File,
}

/// Where running servers are listed, under `home`.
pub fn dir(home: &Path) -> PathBuf {
    home.join(".local").join("state").join("lun").join("boards")
}

/// List a server that is listening on `addr`.
pub fn register(dir: &Path, entry: &Serving) -> io::Result<Registration> {
    fs::create_dir_all(dir)?;
    // Opened without truncating: the old contents may only go once the lock
    // is ours.
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(file_name(entry.addr)))?;
    file.lock()?;
    let mut body = Map::new();
    body.insert("root".to_string(), Value::String(entry.root.clone()));
    body.insert("addr".to_string(), Value::String(entry.addr.to_string()));
    file.set_len(0)?;
    file.seek(SeekFrom::Start(0))?;
    file.write_all(json::to_string(&Value::Object(body)).as_bytes())?;
    Ok(Registration { _locked: file })
}

/// Every server running now, by address. Unreadable or half-written files are
/// skipped: the list is a convenience and must never fail a request.
pub fn running(dir: &Path) -> Vec<Serving> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut found: Vec<Serving> = entries.flatten().filter_map(|e| read_running(&e.path())).collect();
    found.sort_by_key(|s| s.addr);
    found
}

fn read_running(path: &Path) -> Option<Serving> {
    if path.extension().and_then(|e| e.to_str()) != Some("json") {
        return None;
    }
    let mut file = File::open(path).ok()?;
    // A shared lock, so two readers never mistake each other for the server.
    match file.try_lock_shared() {
        Err(TryLockError::WouldBlock) => {}
        _ => return None,
    }
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    let v = json::from_str(&text).ok()?;
    Some(Serving {
        root: v.get("root")?.as_str()?.to_string(),
        addr: v.get("addr")?.as_str()?.parse().ok()?,
    })
}

fn file_name(addr: SocketAddr) -> String {
    let safe: String =
        addr.to_string().chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '_' }).collect();
    format!("{safe}.json")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lun-serving-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn entry(root: &str, addr: &str) -> Serving {
        Serving { root: root.to_string(), addr: addr.parse().unwrap() }
    }

    #[test]
    fn a_board_is_listed_only_while_its_server_holds_the_entry() {
        let d = scratch("held");
        assert_eq!(running(&d), vec![], "no directory yet");
        let work = entry("/h/repos", "127.0.0.1:9120");
        let home = entry("/h/personal \"board\"", "[::1]:9121");
        let a = register(&d, &work).unwrap();
        let b = register(&d, &home).unwrap();
        assert_eq!(running(&d), vec![work.clone(), home.clone()]);
        assert_eq!(running(&d).len(), 2, "reading does not disturb the locks");
        drop(b);
        assert_eq!(running(&d), vec![work], "a server that ended is not listed");
        drop(a);
        assert_eq!(running(&d), vec![]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_new_server_replaces_the_stale_entry_for_its_address() {
        let d = scratch("reuse");
        drop(register(&d, &entry("/h/a-much-longer-old-directory", "127.0.0.1:9120")).unwrap());
        let now = entry("/h/b", "127.0.0.1:9120");
        let _held = register(&d, &now).unwrap();
        assert_eq!(running(&d), vec![now]);
        fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn junk_in_the_directory_is_ignored() {
        let d = scratch("junk");
        fs::create_dir_all(&d).unwrap();
        fs::write(d.join("notes.txt"), "x").unwrap();
        let bad = File::create(d.join("bad.json")).unwrap();
        bad.lock().unwrap();
        assert_eq!(running(&d), vec![]);
        fs::remove_dir_all(&d).unwrap();
    }
}
