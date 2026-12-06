//! Multi-line log entries: a message may carry paragraphs, bullets and raw
//! text. The newlines are stored as written, every history renderer gets one
//! display line per message line (never an embedded `\n`), and `--oneline`
//! still collapses the entry to one line.

use lun::cli::{
    project_log_entry_lines, run_result_in_reader, task_log_entry_lines, task_view_entry_lines,
    App as CliApp,
};
use lun::{Lun, ProjectSpec, TaskSpec};
use std::io::BufReader;
use std::path::{Path, PathBuf};

fn temp_root(name: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("lun-multiline-{name}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(cli: &CliApp, root: &Path, args: &[&str]) -> String {
    let mut stdin = BufReader::new(std::io::Cursor::new(Vec::<u8>::new()));
    let argv: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    run_result_in_reader(cli, &argv, &mut stdin, Some(root)).unwrap()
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

#[test]
fn message_keeps_line_breaks_and_normalizes_crlf() {
    let (root, lun, _project, task) = board("storage");
    lun.log(
        "task",
        task.id,
        "COMMIT",
        "Top line\r\n\r\n- a bullet\r\n- Another bullet\r\n\r\nRaw text.\r\n\r\n",
        "{}",
        Some("me"),
    )
    .unwrap();
    let entry = lun
        .task_logs(task.id)
        .unwrap()
        .into_iter()
        .find(|e| e.action == "COMMIT")
        .unwrap();
    assert_eq!(
        entry.message,
        "Top line\n\n- a bullet\n- Another bullet\n\nRaw text."
    );
    // The stored hash covers the normalized text, so `lun log <hash>` agrees
    // with what the history shows.
    assert!(!entry.hash.is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn repeated_m_flags_become_paragraphs() {
    let (root, lun, _project, task) = board("flags");
    let cli = CliApp::open(&root).unwrap();
    let out = run(
        &cli,
        &root,
        &[
            "log",
            &task.task_key,
            "-m",
            "First paragraph",
            "-m",
            "- second paragraph starts with a dash",
            "-m",
            "Raw text.",
        ],
    );
    assert!(out.starts_with("Log #"), "echo: {out}");
    let entry = lun
        .task_logs(task.id)
        .unwrap()
        .into_iter()
        .find(|e| e.action == "COMMIT")
        .unwrap();
    assert_eq!(
        entry.message,
        "First paragraph\n\n- second paragraph starts with a dash\n\nRaw text."
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn history_renderers_emit_body_lines_separately() {
    let (root, lun, _project, task) = board("render");
    let cli = CliApp::open(&root).unwrap();
    let message = "Top line\n\nSomething else on this line\n- a bullet\n- Another bullet\n\nRaw text.";
    run(&cli, &root, &["log", &task.task_key, "-m", message]);
    let entry = lun
        .task_logs(task.id)
        .unwrap()
        .into_iter()
        .find(|e| e.action == "COMMIT")
        .unwrap();
    let short = &entry.hash[..7];

    for lines in [
        task_view_entry_lines(&entry),
        task_log_entry_lines(&entry),
        project_log_entry_lines(&entry),
    ] {
        assert!(
            lines.iter().all(|l| !l.contains('\n')),
            "a renderer returned an embedded newline: {lines:?}"
        );
    }

    let view = task_view_entry_lines(&entry);
    assert_eq!(view[1], format!("    Commit: Top line ({short})"));
    assert_eq!(view[2], "");
    assert_eq!(view[3], "            Something else on this line");
    assert_eq!(view[4], "            - a bullet");
    assert_eq!(view[5], "            - Another bullet");
    assert_eq!(view[6], "");
    assert_eq!(view[7], "            Raw text.");

    let full = task_log_entry_lines(&entry);
    assert_eq!(full[1], format!("    Commit: Top line ({short})"));
    assert_eq!(full[4], "            - a bullet");

    let project = project_log_entry_lines(&entry);
    assert!(project[0].starts_with(&format!("{}  me  Top line ({short})", lun::cli::display_ts(&entry.timestamp))));
    assert_eq!(project[1], "");
    assert_eq!(project[2], "    Something else on this line");

    // The CLI view prints the same lines.
    let out = run(&cli, &root, &["log", &task.task_key]);
    assert!(out.contains(&format!("    Commit: Top line ({short})")));
    assert!(out.contains("            - Another bullet"));
    assert!(out.contains("            Raw text."));

    // `--oneline` closes the message back up onto one line.
    let one = run(&cli, &root, &["log", &task.task_key, "-1", "--oneline"]);
    assert!(one.contains("Top line Something else on this line - a bullet - Another bullet Raw text."));
    assert!(!one.contains('\n'), "one entry should be one line: {one:?}");

    let _ = std::fs::remove_dir_all(&root);
}
