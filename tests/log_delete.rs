//! Deleting a log entry from the web board: a hidden `LOGDEL` row names the
//! entry's hash, every log read hides the entry, and its row, hash and chain
//! stay on record (no migration, an older binary still opens the board).

use lun::{Lun, LogEntry, ProjectSpec, TaskSpec};
use std::path::{Path, PathBuf};

fn temp_root(name: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("lun-logdel-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn board(name: &str) -> (PathBuf, Lun, lun::Project, lun::Task) {
    let root = temp_root(name);
    let lun = Lun::init(&root).unwrap();
    let project = lun
        .create_project(ProjectSpec {
            name: "demo".into(),
            ..Default::default()
        })
        .unwrap();
    let task = lun
        .create_task(TaskSpec {
            title: "probe".into(),
            project: Some(project.id),
            ..Default::default()
        })
        .unwrap();
    (root, lun, project, task)
}

/// Log one line on the task and return the entry.
fn say(lun: &Lun, task: &lun::Task, message: &str) -> LogEntry {
    lun.log("task", task.id, "COMMIT", message, "{}", Some("me"))
        .unwrap();
    lun.task_logs(task.id).unwrap().remove(0)
}

/// The message the card's front shows for this task, or `None` when it has no
/// entry left to show.
fn preview(lun: &Lun, task: &lun::Task) -> Option<String> {
    lun.last_commit_messages()
        .unwrap()
        .into_iter()
        .find(|(k, _)| *k == task.task_key)
        .map(|(_, message)| message)
}

/// Rows of the raw table, hidden rows included.
fn raw(root: &Path, sql: &str) -> i64 {
    let conn = lun::sqlite::Connection::open(root.join(".lun/lun.db")).unwrap();
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn delete_hides_the_entry_from_every_log_view() {
    let (root, lun, project, task) = board("everywhere");
    let one = say(&lun, &task, "one");
    let two = say(&lun, &task, "two");
    let three = say(&lun, &task, "three");

    let removed = lun.delete_log(&two.hash, Some("web")).unwrap();
    assert_eq!(removed.hash, two.hash, "it returns the entry as it read");

    for entries in [
        lun.task_logs(task.id).unwrap(),
        lun.logs_for_project(project.id).unwrap(),
        lun.list_all_logs().unwrap(),
        lun.project_logs(project.id).unwrap(),
    ] {
        assert!(entries.iter().all(|e| e.hash != two.hash), "the deleted entry is gone");
        assert!(entries.iter().any(|e| e.hash == one.hash) && entries.iter().any(|e| e.hash == three.hash));
        assert!(entries.iter().all(|e| e.action != "LOGDEL"), "the deletion row is not an entry");
    }
    assert_eq!(lun.last_task_log(task.id).unwrap().unwrap().hash, three.hash);
    assert_eq!(preview(&lun, &task).as_deref(), Some("three"));

    // `lun log <hash>` and `lun log <short>` no longer find it; the short form
    // does not resolve to another entry either.
    assert_eq!(lun.log_by_hash(&two.hash).unwrap_err().kind(), "not-found");
    assert_eq!(lun.log_by_hash(&two.hash[..7]).unwrap_err().kind(), "not-found");
    // A second delete finds nothing to delete.
    assert_eq!(lun.delete_log(&two.hash, None).unwrap_err().kind(), "not-found");
    assert_eq!(lun.delete_log("deadbeef", None).unwrap_err().kind(), "not-found");
    // The finders (and `lun grep`) search the visible history only.
    assert!(
        lun.find_card_text("two").unwrap().is_empty(),
        "a deleted entry is not searched"
    );
    assert!(!lun.find_card_text("three").unwrap().is_empty());

    // On record: the entry's own row, its hash, and one hidden LOGDEL row
    // naming it; the next entry still chains after the newest row.
    assert_eq!(raw(&root, &format!("SELECT COUNT(*) FROM logs WHERE hash = '{}'", two.hash)), 1);
    assert_eq!(raw(&root, "SELECT COUNT(*) FROM logs WHERE action = 'LOGDEL'"), 1);
    assert_eq!(
        raw(
            &root,
            &format!(
                "SELECT COUNT(*) FROM logs d WHERE d.action = 'LOGDEL' AND d.details = '{{\"deletes\":\"{}\"}}' AND d.user = 'web'",
                two.hash
            )
        ),
        1
    );
    let four = say(&lun, &task, "four");
    assert_eq!(four.hash.len(), 64);
    assert_eq!(lun.task_logs(task.id).unwrap()[0].hash, four.hash);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn deleting_the_newest_entry_moves_the_card_preview_back() {
    let (root, lun, _project, task) = board("newest");
    let create = lun.task_logs(task.id).unwrap().last().unwrap().hash.clone();
    let first = say(&lun, &task, "first");
    let second = say(&lun, &task, "second");
    assert_eq!(preview(&lun, &task).as_deref(), Some("second"));

    lun.delete_log(&second.hash, None).unwrap();
    assert_eq!(preview(&lun, &task).as_deref(), Some("first"));
    lun.delete_log(&first.hash, None).unwrap();
    // Back to the card's creation entry, never the deleted text.
    assert_eq!(lun.last_task_log(task.id).unwrap().unwrap().hash, create);
    assert!(preview(&lun, &task).is_some());

    // With every entry deleted the card has none to show; the card is still
    // there, with its whole history still on record.
    lun.delete_log(&create, None).unwrap();
    assert!(lun.last_task_log(task.id).unwrap().is_none());
    assert!(preview(&lun, &task).is_none());
    assert!(lun.task_logs(task.id).unwrap().is_empty());
    assert!(lun.task_by_key(&task.task_key).is_ok());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_edited_or_tagged_entry_goes_as_one() {
    let (root, lun, _project, task) = board("edited");
    let a = say(&lun, &task, "draft");
    let b = say(&lun, &task, "plain");

    lun.amend_log(&a.hash, "final words", None).unwrap();
    lun.tag_log(&lun.log_by_hash(&a.hash).unwrap(), "v1", false, None).unwrap();
    assert_eq!(preview(&lun, &task).as_deref(), Some("final words"));
    assert_eq!(
        lun.card_tags().unwrap().into_iter().find(|(k, _)| *k == task.task_key).map(|(_, t)| t),
        Some(vec!["v1".to_string()])
    );

    // Deleting it hides the edit and the tag with it, and the card's front
    // falls back to the untagged entry.
    lun.delete_log(&a.hash, None).unwrap();
    assert!(lun.task_logs(task.id).unwrap().iter().all(|e| e.hash != a.hash));
    assert_eq!(preview(&lun, &task).as_deref(), Some("plain"));
    assert!(
        lun.card_tags().unwrap().iter().all(|(k, t)| k != &task.task_key || t.is_empty()),
        "a deleted entry holds no tag for the card's front"
    );

    // The name went with the entry, so another entry can take it.
    lun.tag_log(&lun.log_by_hash(&b.hash).unwrap(), "v1", false, None).unwrap();
    assert_eq!(lun.log_by_hash(&b.hash).unwrap().tags, ["v1"]);
    assert_eq!(
        preview(&lun, &task).as_deref(),
        Some("plain"),
        "the newly tagged entry is the one the card shows"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_deleted_entry_is_not_counted_as_history_when_the_task_goes() {
    let (root, lun, _project, task) = board("count");
    let keep = say(&lun, &task, "kept");
    let gone = say(&lun, &task, "gone");
    lun.delete_log(&gone.hash, None).unwrap();

    let visible = lun.task_logs(task.id).unwrap().len();
    assert_eq!(visible, 2, "the creation entry and `kept`");
    assert!(lun.task_logs(task.id).unwrap().iter().any(|e| e.hash == keep.hash));
    let deleted = lun.delete_task(task.id, None, None).unwrap();
    assert_eq!(deleted.log_entries, visible);
    // Deleting the task takes the hidden rows too.
    assert_eq!(raw(&root, "SELECT COUNT(*) FROM logs WHERE action = 'LOGDEL'"), 0);
    let _ = std::fs::remove_dir_all(&root);
}
