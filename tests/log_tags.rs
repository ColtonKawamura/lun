//! Tags on log entries (`lun tag`, `/tag` and `Space t` on the web board). A
//! tag is a `TAG` row that names an entry's hash; readers hide it and show the
//! name on that entry. Names are unique per card, like git's per repository.

use lun::cli::{complete_output, help_text, run_result_in_reader, App as CliApp};
use lun::tui::{app::App as Tui, buffer::Buffer, data, layout::Rect, render, theme};
use lun::{Lun, LogEntry, ProjectSpec, TaskSpec};
use std::io::BufReader;
use std::path::{Path, PathBuf};

fn temp_root(name: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("lun-tags-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn card(lun: &Lun, project: i64, title: &str) -> lun::Task {
    lun.create_task(TaskSpec {
        title: title.into(),
        project: Some(project),
        ..Default::default()
    })
    .unwrap()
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
    let task = card(&lun, project.id, "probe");
    (root, lun, project, task)
}

/// Log one line on the task and return the entry.
fn say(lun: &Lun, task: &lun::Task, message: &str) -> LogEntry {
    lun.log("task", task.id, "COMMIT", message, "{}", Some("me"))
        .unwrap();
    lun.task_logs(task.id).unwrap().remove(0)
}

/// The entry as the board reads it now.
fn now(lun: &Lun, entry: &LogEntry) -> LogEntry {
    lun.log_by_hash(&entry.hash).unwrap()
}

/// Rows of the raw table, hidden rows included.
fn raw(root: &Path, sql: &str) -> i64 {
    let conn = lun::sqlite::Connection::open(root.join(".lun/lun.db")).unwrap();
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

fn run(cli: &CliApp, args: &[&str]) -> lun::db::Result<String> {
    let mut stdin = BufReader::new(std::io::Cursor::new(Vec::<u8>::new()));
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    run_result_in_reader(cli, &argv, &mut stdin, None)
}

fn preview(lun: &Lun, task: &lun::Task) -> String {
    let rows = lun.last_commit_messages().unwrap();
    rows.into_iter().find(|(k, _)| *k == task.task_key).unwrap().1
}

fn card_tags(lun: &Lun, task: &lun::Task) -> Vec<String> {
    let rows = lun.card_tags().unwrap();
    rows.into_iter()
        .find(|(k, _)| *k == task.task_key)
        .map(|(_, names)| names)
        .unwrap_or_default()
}

#[test]
fn every_reader_shows_the_tag_and_none_shows_its_row() {
    let (root, lun, project, task) = board("readers");
    let entry = say(&lun, &task, "printed the holder");
    let count = lun.task_logs(task.id).unwrap().len();

    assert!(lun.tag_log(&entry, "v1", false, None).unwrap().is_none());
    let tagged = now(&lun, &entry);
    assert_eq!(tagged.tags, ["v1"]);
    assert_eq!(
        LogEntry { tags: Vec::new(), ..tagged.clone() },
        entry,
        "only the tag is new: same hash, text, time and place"
    );
    for entries in [
        lun.task_logs(task.id).unwrap(),
        lun.logs_for_project(project.id).unwrap(),
        lun.list_all_logs().unwrap(),
    ] {
        assert!(entries.iter().all(|e| e.action != "TAG"));
        assert!(entries.contains(&tagged));
    }
    assert_eq!(lun.task_logs(task.id).unwrap().len(), count);
    assert_eq!(lun.last_task_log(task.id).unwrap().unwrap(), tagged);

    // The tag is its own hashed row, so the chain goes on and an edit keeps it.
    assert_eq!(
        raw(&root, "SELECT COUNT(*) FROM logs WHERE action = 'TAG' AND message = 'v1' AND length(hash) = 64"),
        1
    );
    lun.amend_log(&entry.hash, "printed the phone holder", None).unwrap();
    let edited = now(&lun, &entry);
    assert_eq!((edited.message.as_str(), edited.tags), ("printed the phone holder", vec!["v1".to_string()]));

    // Deleting the task takes the tag along and does not count it as history.
    assert_eq!(lun.delete_task(task.id, None, None).unwrap().log_entries, count);
    assert_eq!(raw(&root, "SELECT COUNT(*) FROM logs WHERE action = 'TAG'"), 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_name_is_used_once_per_card_and_force_moves_it() {
    let (root, lun, project, task) = board("unique");
    let (first, second) = (say(&lun, &task, "one"), say(&lun, &task, "two"));
    lun.tag_log(&first, "next", false, None).unwrap();

    let taken = lun.tag_log(&second, "next", false, None).unwrap_err();
    assert_eq!(taken.kind(), "invalid");
    assert_eq!(taken.message(), format!("tag 'next' is already on {}", &first.hash[..7]));
    assert_eq!(now(&lun, &first).tags, ["next"], "a refused tag changes nothing");

    let from = lun.tag_log(&second, "next", true, None).unwrap().unwrap();
    assert_eq!(from.hash, first.hash);
    assert!(now(&lun, &first).tags.is_empty());
    assert_eq!(now(&lun, &second).tags, ["next"]);

    // Another card has names of its own.
    let other = card(&lun, project.id, "other");
    let theirs = say(&lun, &other, "elsewhere");
    lun.tag_log(&theirs, "next", false, None).unwrap();
    assert_eq!(now(&lun, &second).tags, ["next"]);

    // Saying it again writes nothing.
    let rows = raw(&root, "SELECT COUNT(*) FROM logs");
    lun.tag_log(&now(&lun, &second), "next", false, None).unwrap();
    assert_eq!(raw(&root, "SELECT COUNT(*) FROM logs"), rows);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn an_entry_can_hold_several_tags_and_lose_one() {
    let (root, lun, _project, task) = board("several");
    let entry = say(&lun, &task, "done");
    lun.tag_log(&entry, "v1", false, None).unwrap();
    lun.tag_log(&now(&lun, &entry), "shipped", false, None).unwrap();
    assert_eq!(now(&lun, &entry).tags, ["v1", "shipped"], "in the order they were added");

    lun.untag_log(&now(&lun, &entry), "v1", None).unwrap();
    assert_eq!(now(&lun, &entry).tags, ["shipped"]);
    let gone = lun.untag_log(&now(&lun, &entry), "v1", None).unwrap_err();
    assert_eq!(gone.kind(), "not-found");
    // A deleted name is free again.
    lun.tag_log(&now(&lun, &entry), "v1", false, None).unwrap();
    assert_eq!(now(&lun, &entry).tags, ["shipped", "v1"]);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_bad_name_is_refused() {
    let (root, lun, _project, task) = board("names");
    let entry = say(&lun, &task, "x");
    for name in ["", " ", "two words", "-d", ".hidden", "/x", "a,b", "tab\there", "line\nbreak"] {
        assert_eq!(lun.tag_log(&entry, name, false, None).unwrap_err().kind(), "usage", "{name:?}");
        assert_eq!(lun.tag_log(&entry, name, true, None).unwrap_err().kind(), "usage", "{name:?}");
    }
    for name in ["v1.0", "ready_to-print", "release/2", "2026", "µm"] {
        lun.tag_log(&entry, name, false, None).unwrap();
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn the_card_shows_its_newest_tagged_entry_else_its_newest() {
    let (root, lun, _project, task) = board("front");
    let first = say(&lun, &task, "first");
    let second = say(&lun, &task, "second");
    say(&lun, &task, "third");
    assert_eq!(preview(&lun, &task), "third");
    assert!(card_tags(&lun, &task).is_empty());

    lun.tag_log(&second, "b", false, None).unwrap();
    assert_eq!(preview(&lun, &task), "second");
    assert_eq!(card_tags(&lun, &task), ["b"]);
    // The newest *entry* wins, not the newest tag.
    lun.tag_log(&first, "a", false, None).unwrap();
    assert_eq!(preview(&lun, &task), "second");
    // Later plain entries do not take the front back.
    say(&lun, &task, "fourth");
    assert_eq!(preview(&lun, &task), "second");
    lun.amend_log(&second.hash, "second, reworded", None).unwrap();
    assert_eq!(preview(&lun, &task), "second, reworded");

    lun.untag_log(&now(&lun, &second), "b", None).unwrap();
    assert_eq!((preview(&lun, &task).as_str(), card_tags(&lun, &task)), ("first", vec!["a".to_string()]));
    lun.untag_log(&now(&lun, &first), "a", None).unwrap();
    assert_eq!(preview(&lun, &task), "fourth");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cli_tags_by_hash_or_by_card_and_lists() {
    let (root, lun, _project, task) = board("cli");
    let old = say(&lun, &task, "fixed the clip\n\nand more");
    let new = say(&lun, &task, "ready to print");
    let (key, old7, new7) = (task.task_key.as_str(), &old.hash[..7], &new.hash[..7]);
    let cli = CliApp::open(&root).unwrap();
    assert!(run(&cli, &["tag"]).unwrap().starts_with("No tags yet"));

    assert_eq!(
        run(&cli, &["tag", "clip", old7]).unwrap(),
        format!("Tagged {old7} on {key} as 'clip': fixed the clip")
    );
    // A card stands for its newest entry, like git's default of HEAD.
    assert_eq!(
        run(&cli, &["tag", "v1", key]).unwrap(),
        format!("Tagged {new7} on {key} as 'v1': ready to print")
    );

    for args in [vec!["tag"], vec!["tag", key], vec!["tag", "demo"]] {
        let list = run(&cli, &args).unwrap();
        let rows: Vec<Vec<&str>> = list.lines().map(|l| l.split_whitespace().collect()).collect();
        assert_eq!(rows.len(), 3, "a header and one row per tag, newest entry first: {list}");
        assert_eq!(rows[1][..3], ["v1", new7, key], "{list}");
        assert_eq!(rows[2][..3], ["clip", old7, key], "{list}");
        assert!(list.contains("fixed the clip") && !list.contains("and more"), "{list}");
    }

    // History names the tag beside the hash, and a tag opens its entry.
    let history = run(&cli, &["log", key]).unwrap();
    assert!(history.contains(&format!("ready to print ({new7}, tag: v1)")), "{history}");
    assert!(run(&cli, &["log", key, "--oneline"]).unwrap().contains(&format!("({old7}, tag: clip)")));
    assert!(run(&cli, &["log", "clip"]).unwrap().starts_with(&format!("commit {}", old.hash)));
    let json = run(&cli, &["log", key, "--json", "--fields", "hash,tags"]).unwrap();
    assert!(json.contains("\"tags\": [\n      \"v1\"\n    ]"), "{json}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cli_moves_and_deletes() {
    let (root, lun, project, task) = board("cli-move");
    let (one, two) = (say(&lun, &task, "one"), say(&lun, &task, "two"));
    let (key, one7, two7) = (task.task_key.as_str(), &one.hash[..7], &two.hash[..7]);
    let cli = CliApp::open(&root).unwrap();
    run(&cli, &["tag", "next", one7]).unwrap();

    let taken = run(&cli, &["tag", "next", two7]).unwrap_err().to_string();
    assert!(taken.contains(&format!("already on {one7}")) && taken.contains("lun tag -f"), "{taken}");
    assert_eq!(
        run(&cli, &["tag", "-f", "next", two7]).unwrap(),
        format!("Tagged {two7} on {key} as 'next' (was on {one7}): two")
    );

    // Two cards with the same name: say which one.
    let other = card(&lun, project.id, "other");
    let theirs = say(&lun, &other, "theirs");
    run(&cli, &["tag", "next", &other.task_key]).unwrap();
    for args in [vec!["tag", "-d", "next"], vec!["log", "next"]] {
        let e = run(&cli, &args).unwrap_err();
        assert_eq!(e.kind(), "ambiguous", "{e}");
        assert!(e.to_string().contains(two7) && e.to_string().contains(&other.task_key), "{e}");
    }
    assert_eq!(
        run(&cli, &["tag", "-d", "next", &other.task_key]).unwrap(),
        format!("Deleted tag 'next' (was on {} of {})", &theirs.hash[..7], other.task_key)
    );
    run(&cli, &["tag", "next", "-d"]).unwrap();
    assert!(run(&cli, &["tag"]).unwrap().starts_with("No tags yet"));
    assert_eq!(run(&cli, &["tag", "-d", "next"]).unwrap_err().kind(), "not-found");
    assert_eq!(lun.log_by_hash(&two.hash).unwrap().message, "two", "the entry stays");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cli_usage_errors_write_nothing() {
    let (root, lun, _project, task) = board("cli-usage");
    let entry = say(&lun, &task, "keep");
    let hash = &entry.hash[..7];
    let cli = CliApp::open(&root).unwrap();
    let rows = raw(&root, "SELECT COUNT(*) FROM logs");
    for (args, kind) in [
        (vec!["tag", "v1", hash, "extra"], "usage"),
        (vec!["tag", "--push", "v1", hash], "usage"),
        (vec!["tag", "-d"], "usage"),
        (vec!["tag", "-d", "-f", "v1"], "usage"),
        (vec!["tag", "-f", "v1"], "usage"),
        (vec!["tag", "two words", hash], "usage"),
        (vec!["tag", "v1", "deadbeef"], "not-found"),
        (vec!["tag", "v1", "no such card"], "not-found"),
        (vec!["log", "no such tag"], "not-found"),
    ] {
        let e = run(&cli, &args).unwrap_err();
        assert_eq!(e.kind(), kind, "{args:?}: {e}");
    }
    // `git tag v1` by habit: lun has no current card, so the error says what is missing.
    let habit = run(&cli, &["tag", "v1"]).unwrap_err().to_string();
    assert!(habit.contains("lun tag v1 <hash|project|task>"), "{habit}");
    assert_eq!(raw(&root, "SELECT COUNT(*) FROM logs"), rows);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn help_and_completion_know_tag() {
    let (root, lun, _project, task) = board("help");
    let entry = say(&lun, &task, "x");
    lun.tag_log(&entry, "v1", false, None).unwrap();
    let help = help_text("0");
    for line in ["lun tag [<project|task>]", "lun tag [-f] <name> <hash|project|task>", "lun tag -d <name>"] {
        assert!(help.contains(line), "help lacks `{line}`");
    }
    let cli = CliApp::open(&root).unwrap();
    let complete = |words: &[&str]| -> Vec<String> {
        let args: Vec<String> = ["--", "lun"].iter().chain(words).map(|s| s.to_string()).collect();
        complete_output(Some(&cli), &args).lines().map(str::to_string).collect()
    };
    assert_eq!(complete(&["ta"]), ["task", "tag"]);
    assert!(complete(&["tag", ""]).contains(&task.task_key), "a card to list");
    assert!(complete(&["tag", "v2", ""]).contains(&task.task_key), "a card to tag");
    assert_eq!(complete(&["tag", "-"]), ["-d", "-f"]);
    for flag in ["-d", "-f"] {
        assert_eq!(complete(&["tag", flag, ""]), ["v1"]);
        assert!(complete(&["tag", flag, "v1", ""]).contains(&task.task_key));
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// Paint one TUI frame: its text, and the text of the cells in the tag color.
fn frame(app: &mut Tui) -> (String, String) {
    let area = Rect::new(0, 0, 200, 40);
    app.update_layout(area);
    let mut buf = Buffer::empty(area);
    render::paint(&mut buf, area, app);
    let (mut text, mut orange) = (String::new(), String::new());
    for y in 0..area.height {
        for x in 0..area.width {
            let cell = buf.get(x, y);
            text.push_str(cell.symbol());
            if cell.fg == theme::TAG {
                orange.push_str(cell.symbol());
            }
        }
        text.push('\n');
    }
    (text, orange)
}

#[test]
fn the_tui_shows_the_tagged_entry_on_the_card_and_in_history() {
    let (root, lun, _project, task) = board("tui");
    let entry = say(&lun, &task, "print it");
    say(&lun, &task, "noise");
    lun.tag_log(&entry, "v1", false, None).unwrap();
    let snapshot = data::load(&lun, "0", "repo", "main".into(), None).unwrap();
    let mut app = Tui::with_store(snapshot, root.clone(), lun);

    let (text, orange) = frame(&mut app);
    assert!(text.contains("v1 print it") && !text.contains("noise"), "{text}");
    assert_eq!(orange, "v1", "only the name is orange:\n{text}");

    app.open_modal_key(&task.task_key);
    let (text, orange) = frame(&mut app);
    assert!(text.contains("v1 print it") && text.contains("noise"), "{text}");
    assert_eq!(orange, "v1v1", "the card behind the window, then its history row:\n{text}");
    let _ = std::fs::remove_dir_all(&root);
}
