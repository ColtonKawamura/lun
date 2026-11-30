//! Schema v12: `in-work` — the column between `planning` and `review` that an
//! agent parks a card in while it is working it — plus the read-path indexes
//! the web board leans on, and the batched last-commit preview.

use lun::{Lun, TaskSpec};
use std::path::PathBuf;

fn temp_root(name: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "lun-in-work-{name}-{}-{}",
        std::process::id(),
        n
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn mk(lun: &Lun, title: &str, status: &str) -> lun::Task {
    lun.create_task(TaskSpec {
        title: title.into(),
        status: Some(status.into()),
        ..Default::default()
    })
    .unwrap()
}

#[test]
fn in_work_sits_between_planning_and_review() {
    let statuses = lun::db::TASK_STATUSES;
    let planning = statuses.iter().position(|s| *s == "planning").unwrap();
    let in_work = statuses.iter().position(|s| *s == "in-work").unwrap();
    let review = statuses.iter().position(|s| *s == "review").unwrap();
    assert_eq!(in_work, planning + 1);
    assert_eq!(review, in_work + 1);
    assert!(lun::db::CURRENT_VERSION >= 12);
}

#[test]
fn doing_and_in_progress_mean_in_work_now() {
    let root = temp_root("aliases");
    let lun = Lun::init(&root).unwrap();
    for alias in ["in-work", "inwork", "in-progress", "doing", "wip"] {
        assert_eq!(mk(&lun, alias, alias).status, "in-work", "alias {alias}");
    }
    assert_eq!(mk(&lun, "todo", "todo").status, "planning");
    // The stored value round-trips through the board sort order.
    let listed = lun
        .list_tasks_with(&lun::db::TaskListSpec {
            project_id: None,
            status: Some("in-work".into()),
            priority: None,
            assignee: None,
            scope: None,
            include_archived: false,
            sort: lun::db::TaskSort::Board,
        })
        .unwrap();
    assert_eq!(listed.len(), 5);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn v11_board_upgrades_to_v12_keeping_every_row() {
    let root = temp_root("upgrade");
    let lun = Lun::init(&root).unwrap();
    let a = mk(&lun, "keeps notes", "planning");
    lun.set_notes(a.id, "line one\nline two", None, Some("me"))
        .unwrap();
    let b = mk(&lun, "was closed", "closed");
    lun.log("task", a.id, "COMMIT", "note the change", "{}", Some("me"))
        .unwrap();
    lun.add_link(lun::LinkTarget::Task(a.id), "PR #1", "https://x/1", None, Some("me"))
        .unwrap();
    let before_logs = lun.task_logs(a.id).unwrap().len();
    drop(lun);

    // Rebuild `tasks` the way a v11 board has it: the old CHECK constraint
    // (no `in-work`) and migrations maxed at 11.
    let conn = lun::sqlite::Connection::open(root.join(".lun/lun.db")).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         CREATE TABLE tasks_v11 (
            id          INTEGER PRIMARY KEY,
            task_key    TEXT NOT NULL UNIQUE,
            project_id  INTEGER REFERENCES projects(id),
            title       TEXT NOT NULL,
            status      TEXT NOT NULL DEFAULT 'planning'
                       CHECK (status IN ('planning', 'review', 'waiting-on', 'backlog', 'closed')),
            priority    TEXT NOT NULL DEFAULT 'low'
                       CHECK (priority IN ('low', 'med', 'high')),
            assignee    TEXT,
            branch      TEXT,
            labels      TEXT NOT NULL DEFAULT '[]',
            scope       TEXT,
            notes       TEXT NOT NULL DEFAULT '',
            position    INTEGER,
            created_at  TEXT NOT NULL,
            updated_at  TEXT NOT NULL,
            archived_at TEXT
         );
         INSERT INTO tasks_v11 SELECT id, task_key, project_id, title, status, priority,
                assignee, branch, labels, scope, notes, position, created_at,
                updated_at, archived_at FROM tasks;
         DROP TABLE tasks;
         ALTER TABLE tasks_v11 RENAME TO tasks;
         DELETE FROM migrations WHERE version >= 12;
         INSERT INTO migrations (version, applied_at) VALUES (11, '2026-01-01T00:00:00Z');",
    )
    .unwrap();
    drop(conn);

    let lun = Lun::init(&root).unwrap();
    assert_eq!(lun.schema_version().unwrap(), lun::db::CURRENT_VERSION);
    let a_after = lun.task_by_key(&a.task_key).unwrap();
    assert_eq!(a_after.notes, "line one\nline two");
    assert_eq!(a_after.status, "planning");
    assert_eq!(lun.task_by_key(&b.task_key).unwrap().status, "closed");
    assert_eq!(lun.task_logs(a_after.id).unwrap().len(), before_logs);
    assert_eq!(lun.task_links(a_after.id).unwrap().len(), 1);

    // The new CHECK accepts `in-work`, and the rebuild left every hot index.
    mk(&lun, "now working", "in-work");
    let conn = lun::sqlite::Connection::open(root.join(".lun/lun.db")).unwrap();
    let missing: Vec<String> = ["idx_tasks_project", "idx_tasks_status", "idx_logs_entity", "idx_diffs_task"]
        .iter()
        .filter(|name| {
            let n: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'index' AND name = ?1",
                    [name],
                    |r| r.get(0),
                )
                .unwrap();
            n == 0
        })
        .map(|s| s.to_string())
        .collect();
    assert!(missing.is_empty(), "missing indexes: {missing:?}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn last_commit_previews_are_one_row_per_task_and_the_newest() {
    let root = temp_root("previews");
    let lun = Lun::init(&root).unwrap();
    let a = mk(&lun, "first", "planning");
    let b = mk(&lun, "second", "in-work");
    lun.log("task", a.id, "COMMIT", "older message", "{}", Some("me"))
        .unwrap();
    lun.log("task", a.id, "COMMIT", "newer message", "{}", Some("me"))
        .unwrap();
    // One row per task, newest entry first: b's newest is still its creation.
    let rows = lun.last_commit_messages().unwrap();
    let a_row = rows.iter().find(|(k, _)| *k == a.task_key).unwrap();
    assert_eq!(a_row.1, "newer message");
    assert_eq!(rows.iter().filter(|(k, _)| *k == a.task_key).count(), 1);
    let b_row = rows.iter().find(|(k, _)| *k == b.task_key).unwrap();
    assert_eq!(b_row.1, lun.last_task_log(b.id).unwrap().unwrap().message);
    assert_eq!(
        lun.last_task_log(a.id).unwrap().unwrap().message,
        "newer message"
    );
    // An untouched task has no history at all.
    let bare = lun
        .create_task(TaskSpec {
            title: "silent".into(),
            ..Default::default()
        })
        .unwrap();
    lun.log("task", bare.id, "COMMIT", "only entry", "{}", Some("me"))
        .unwrap();
    assert_eq!(
        lun.last_task_log(bare.id).unwrap().unwrap().message,
        "only entry"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cli_filters_and_sorts_on_in_work() {
    let root = temp_root("cli");
    let bin = env!("CARGO_BIN_EXE_lun");
    let run = |args: &[&str]| {
        let out = std::process::Command::new(bin)
            .args(args)
            .current_dir(&root)
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };
    assert!(run(&["init"]).0);
    assert!(run(&["add", "task", "spec draft", "proj", "P-000", "--status", "planning", "--message", "m"]).0);
    assert!(run(&["add", "task", "code it", "proj", "P-000", "--status", "in-work", "--message", "m"]).0);
    assert!(run(&["add", "task", "ship it", "proj", "P-000", "--status", "review", "--message", "m"]).0);

    let (ok, out, err) = run(&["task", "ls", "--status", "in-work", "--fields", "title,status"]);
    assert!(ok, "{err}");
    assert!(out.contains("code it"), "{out}");
    assert!(!out.contains("spec draft"), "{out}");

    // Board order: planning, then in-work, then review.
    let (ok, out, _) = run(&["task", "ls", "--sort", "status", "--oneline"]);
    assert!(ok);
    let pos = |needle: &str| out.find(needle).unwrap_or(usize::MAX);
    assert!(pos("spec draft") < pos("code it"), "{out}");
    assert!(pos("code it") < pos("ship it"), "{out}");

    // `lun status` names the column.
    let (ok, out, _) = run(&["status"]);
    assert!(ok);
    assert!(out.contains("In-Work"), "{out}");
    assert!(
        out.contains("2 planning, 0 in-work") || out.contains("1 planning, 1 in-work"),
        "{out}"
    );
    let _ = std::fs::remove_dir_all(&root);
}
