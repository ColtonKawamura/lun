//! Rewording a log entry (`lun log <hash> --amend`, `e` on the web board). The
//! row is never rewritten: the new text is an `AMEND` row that every reader
//! hides and shows in the original's place, so the hash and the chain stay
//! valid and the first wording stays on record.

use lun::cli::{run_result_in_reader, App as CliApp};
use lun::db::LinkTarget;
use lun::{Lun, LogEntry, ProjectSpec, TaskSpec};
use std::io::BufReader;
use std::path::{Path, PathBuf};

fn temp_root(name: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("lun-amend-{name}-{}-{n}", std::process::id()));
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

/// Rows of the raw table, `AMEND` rows included.
fn raw(root: &Path, sql: &str) -> i64 {
    let conn = lun::sqlite::Connection::open(root.join(".lun/lun.db")).unwrap();
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn run(cli: &CliApp, root: &Path, args: &[&str]) -> lun::db::Result<String> {
    let mut stdin = BufReader::new(std::io::Cursor::new(Vec::<u8>::new()));
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    run_result_in_reader(cli, &argv, &mut stdin, Some(root))
}

#[test]
fn every_reader_shows_the_new_wording_under_the_old_hash() {
    let (root, lun, project, task) = board("readers");
    let before = say(&lun, &task, "fixd the figure labls");

    let (after, changed) = lun
        .amend_log(&before.hash[..7], "fixed the figure labels", None)
        .unwrap();
    assert!(changed);
    assert_eq!(after.message, "fixed the figure labels");
    assert_eq!(after.original.as_deref(), Some("fixd the figure labls"));
    assert_eq!(
        (after.id, &after.hash, &after.timestamp, &after.action),
        (before.id, &before.hash, &before.timestamp, &before.action),
        "only the wording changes"
    );

    // Task history, project history, the newest line, the card preview, the
    // board-wide list, lookup by hash and the card text search all agree, and
    // none of them shows the AMEND row.
    let histories = [
        lun.task_logs(task.id).unwrap(),
        lun.logs_for_project(project.id).unwrap(),
        lun.list_all_logs().unwrap(),
    ];
    for entries in &histories {
        assert!(entries.iter().all(|e| e.action != "AMEND"));
        assert!(entries.iter().any(|e| e == &after));
    }
    assert_eq!(lun.last_task_log(task.id).unwrap().unwrap(), after);
    assert_eq!(lun.log_by_hash(&before.hash).unwrap(), after);
    let previews = lun.last_commit_messages().unwrap();
    assert!(previews.contains(&(task.task_key.clone(), "fixed the figure labels".to_string())));
    assert_eq!(lun.find_card_text("figure labels").unwrap().len(), 1);
    assert!(lun.find_card_text("labls").unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_second_edit_keeps_the_first_wording_and_reverting_clears_the_mark() {
    let (root, lun, _project, task) = board("twice");
    let first = say(&lun, &task, "one");
    lun.amend_log(&first.hash, "two", None).unwrap();
    let (third, _) = lun.amend_log(&first.hash, "three", None).unwrap();
    assert_eq!(third.message, "three");
    assert_eq!(third.original.as_deref(), Some("one"));

    let (back, changed) = lun.amend_log(&first.hash, "one", None).unwrap();
    assert!(changed);
    assert_eq!(back.message, "one");
    assert_eq!(back.original, None, "the same words are not an edit");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_original_row_is_untouched_and_the_edit_is_its_own_chained_row() {
    let (root, lun, _project, task) = board("rows");
    let entry = say(&lun, &task, "as written");
    let twin = say(&lun, &task, "as written");
    lun.amend_log(&entry.hash, "reworded", Some("web")).unwrap();

    assert_eq!(
        raw(&root, &format!(
            "SELECT COUNT(*) FROM logs WHERE hash = '{}' AND message = 'as written'",
            entry.hash
        )),
        1
    );
    assert_eq!(
        raw(&root, &format!(
            "SELECT COUNT(*) FROM logs WHERE action = 'AMEND' AND user = 'web'
             AND length(hash) = 64 AND message = 'reworded'
             AND details = '{{\"amends\":\"{}\"}}'",
            entry.hash
        )),
        1
    );
    // An identical entry next to it keeps its own words.
    let other = lun.log_by_hash(&twin.hash).unwrap();
    assert_eq!((other.message.as_str(), other.original), ("as written", None));
    // The chain goes on from the AMEND row.
    let next = say(&lun, &task, "afterwards");
    assert_eq!(next.hash.len(), 64);
    assert_eq!(lun.task_logs(task.id).unwrap()[0], next);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn same_blank_and_unknown_write_nothing() {
    let (root, lun, _project, task) = board("nothing");
    let entry = say(&lun, &task, "keep me");
    let rows = raw(&root, "SELECT COUNT(*) FROM logs");

    let (same, changed) = lun.amend_log(&entry.hash, "keep me\n", None).unwrap();
    assert!(!changed, "trailing newlines are not a change");
    assert_eq!(same, entry);
    assert_eq!(lun.amend_log(&entry.hash, " \n ", None).unwrap_err().kind(), "usage");
    assert_eq!(lun.amend_log("deadbeef", "x", None).unwrap_err().kind(), "not-found");
    assert_eq!(lun.amend_log("abc", "x", None).unwrap_err().kind(), "usage");
    assert_eq!(raw(&root, "SELECT COUNT(*) FROM logs"), rows);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_reworded_unlink_entry_can_still_be_restored() {
    let (root, lun, _project, task) = board("restore");
    let target = LinkTarget::Task(task.id);
    let id = lun
        .add_link(target, "spec", "https://example.com/spec", None, None)
        .unwrap();
    lun.delete_link(id, None).unwrap();
    let unlink = lun.task_logs(task.id).unwrap().remove(0);
    assert_eq!(unlink.action, "UNLINK");
    lun.amend_log(&unlink.hash, "dropped the old spec link", None)
        .unwrap();

    let back = lun.restore_last_link(target, None).unwrap().unwrap();
    assert_eq!(back.uri, "https://example.com/spec");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn deleting_the_task_removes_its_edits_and_does_not_count_them() {
    let (root, lun, _project, task) = board("delete");
    let entry = say(&lun, &task, "draft");
    lun.amend_log(&entry.hash, "final", None).unwrap();
    let shown = lun.task_logs(task.id).unwrap().len();

    let gone = lun.delete_task(task.id, None, None).unwrap();
    assert_eq!(gone.log_entries, shown);
    assert_eq!(raw(&root, "SELECT COUNT(*) FROM logs WHERE action = 'AMEND'"), 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cli_amends_and_shows_both_wordings() {
    let (root, lun, _project, task) = board("cli");
    let entry = say(&lun, &task, "fixd it");
    let short = &entry.hash[..7];
    let cli = CliApp::open(&root).unwrap();

    let out = run(&cli, &root, &["log", short, "--amend", "-m", "fixed it", "-m", "- in the parser"]).unwrap();
    assert_eq!(
        out,
        format!("Log {short} on {} now reads: fixed it\n\n    - in the parser", task.task_key)
    );
    // The flag may come first, and the same text again says so.
    let again = run(&cli, &root, &["log", "--amend", short, "-m", "fixed it\n\n- in the parser"]).unwrap();
    assert!(again.contains("nothing written"), "{again}");

    let history = run(&cli, &root, &["log", &task.task_key]).unwrap();
    assert!(history.contains(&format!("fixed it ({short}, edited)")), "{history}");
    assert!(!history.contains("fixd it") && !history.contains("AMEND"), "{history}");
    let oneline = run(&cli, &root, &["log", &task.task_key, "-1", "--oneline"]).unwrap();
    assert!(oneline.contains(&format!("({short}, edited)")), "{oneline}");

    let shown = run(&cli, &root, &["log", short]).unwrap();
    assert!(shown.contains("As first written:\n      fixd it"), "{shown}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cli_amend_usage_errors_write_nothing() {
    let (root, lun, _project, task) = board("cli-usage");
    let entry = say(&lun, &task, "keep");
    let short = &entry.hash[..7];
    let cli = CliApp::open(&root).unwrap();
    let rows = raw(&root, "SELECT COUNT(*) FROM logs");

    for args in [
        vec!["log", short, "--amend"],
        vec!["log", "--amend", "-m", "x"],
        vec!["log", short, "--amend", "-m"],
        vec!["log", short, "--amend", "--oneline", "-m", "x"],
        vec!["log", short, "extra", "--amend", "-m", "x"],
        // A task key is not a hash.
        vec!["log", &task.task_key, "--amend", "-m", "x"],
    ] {
        let error = run(&cli, &root, &args).unwrap_err();
        assert_eq!(error.kind(), "usage", "{args:?}: {error}");
    }
    assert_eq!(raw(&root, "SELECT COUNT(*) FROM logs"), rows);

    // A message that is literally `--amend` is still a plain write.
    run(&cli, &root, &["log", &task.task_key, "-m", "--amend"]).unwrap();
    assert_eq!(lun.task_logs(task.id).unwrap()[0].message, "--amend");
    let _ = std::fs::remove_dir_all(&root);
}
