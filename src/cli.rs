//! Phase 3: core non-TUI CLI commands on top of the Phase 2 DB layer.
//!
//! Commands:
//! - `lun status` — project table + all-task table + summary line.
//! - `lun status <name|P-001>` — project overview, per-status counts, tasks,
//!   summary.
//! - `lun proj add task "<title>"` — interactive task creation (prompts for
//!   status, priority, assignee, commit message), writes a `CREATE`
//!   log entry, prints `Created task T-00N in project X` + `Committed: <msg>`.
//! - `lun task <key|title>` — task fields, labels, timestamps, attachments,
//!   links, log history.
//! - `lun log <project|task>` — commit-style history.
//! - `lun log <hash> --amend -m "<text>"` — reword one entry; its first
//!   wording stays on record.
//! - `lun tag [-f|-d] <name> <hash|project|task>` — name a log entry, like
//!   `git tag`; `lun tag` lists the names.
//! - `lun grep "<text>"` — substring search across projects, tasks, and commits.
//!
//! Phase 4 adds Mac linking & attachments:
//! - `lun attach task <T-00N|title> /path/to/file` — copies repo files into
//!   `.lun/attachments/` (name collisions get `-2`, `-3`, ... suffixes);
//!   files OUTSIDE the repo require a `y/N` confirmation and are linked by
//!   absolute path without copying.
//! - `lun link <task|project> <key|title> "<label>" "<uri>"` — record a
//!   link (file path, URL, or custom URI such as `obsidian://...`).
//! - `lun unlink <task|project> <key|title> <label|uri> [--all]` — remove a
//!   link by its label or uri (logs UNLINK, undo with `lun link restore`).
//! - `lun link delete <task|project> <key|title> <id>` — delete a link by its
//!   numeric id (the id comes from `sqlite3 -readonly`; no command prints ids).
//! - `lun link restore <task|project> <key|title>` — restore the most recently
//!   deleted link of that card.
//! - `lun open-link <task|project> <key|title> <label>` — look up a link
//!   and open it with the system opener (`open` on macOS, `xdg-open` on Linux).
//!
//! All data comes from `.lun/lun.db`; the markdown-like text produced here is
//! terminal rendering only and is never stored.
//!
//! Resolution rules (per docs/plan.md):
//! - exact match only; names with whitespace must be quoted argv;
//! - project keys (`P-00N`), task keys (`T-00N`), project names, and task
//!   titles are all exact;
//! - for `lun log`, a string matching a project name/key wins over a task;
//! - unknown or ambiguous targets produce a clear error and a nonzero exit
//!   (2 for usage/resolution failures, 1 for DB/IO failures).

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::{Mutex, OnceLock};

#[path = "cli_agent.rs"]
mod agent;

use crate::db::Result;
use crate::db::{
    task_status_list, Attachment, AttachmentTarget, DbError, Link, LinkTarget, LogEntry, Lun, Pr,
    PrSpec, Project, ProjectDeleteMode, TaskDeleted, Task, TaskListSpec, TaskSort, TaskSpec, TaskUpdateSpec, DEFAULT_TASK_STATUS,
    TASK_STATUSES,
};
const PROJECT_STATUSES: [&str; 2] = ["active", "inactive"];
const TASK_SORT_KEYS: [&str; 5] = ["key", "title", "status", "priority", "updated"];
const TOP_LEVEL_COMMANDS: [&str; 21] = [
    "brief",
    "rm",
    "init",
    "root",
    "add",
    "task",
    "proj",
    "project",
    "move",
    "attach",
    "log",
    "tag",
    "grep",
    "status",
    "link",
    "unlink",
    "open-link",
    "open-uri",
    "pr",
    "import",
    "help",
];
const PR_SUBCOMMANDS: [&str; 4] = ["new", "show", "ls", "merge"];
const TASK_SUBCOMMANDS: [&str; 7] = ["ls", "edit", "complete", "reopen", "archive", "unarchive", "delete"];

fn push_unique(out: &mut Vec<String>, value: impl Into<String>) {
    let value = value.into();
    if !out.iter().any(|v| v == &value) {
        out.push(value);
    }
}

fn extend_unique<'a>(out: &mut Vec<String>, values: impl IntoIterator<Item = &'a str>) {
    for value in values {
        push_unique(out, value);
    }
}

fn task_candidates(app: Option<&App>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(app) = app else {
        return out;
    };
    if let Ok(tasks) = app.lun.list_tasks() {
        for task in tasks {
            push_unique(&mut out, task.task_key);
            push_unique(&mut out, task.title);
        }
    }
    out
}

fn project_candidates(app: Option<&App>) -> Vec<String> {
    let mut out = Vec::new();
    let Some(app) = app else {
        return out;
    };
    if let Ok(projects) = app.lun.list_projects() {
        for project in projects {
            push_unique(&mut out, project.project_key);
            push_unique(&mut out, project.name);
        }
    }
    out
}

fn tag_candidates(app: Option<&App>) -> Vec<String> {
    let mut out = Vec::new();
    for entry in app.and_then(|a| a.lun.list_all_logs().ok()).unwrap_or_default() {
        for name in entry.tags {
            push_unique(&mut out, name);
        }
    }
    out
}

fn completion_flags(tokens: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    if tokens.is_empty() {
        extend_unique(&mut out, ["--help", "--version"]);
        return out;
    }
    match tokens[0].as_str() {
        "status" => extend_unique(&mut out, ["--board"]),
        "new" => extend_unique(&mut out, ["--status", "--message"]),
        "add" if matches!(tokens.get(1).map(String::as_str), Some("proj" | "project")) => {
            extend_unique(&mut out, ["--status", "--message"]);
        }
        "proj" | "project" if tokens.len() >= 2 => {
            extend_unique(&mut out, ["--status", "--message"]);
        }
        "proj" | "project" => {}
        "rm" if tokens.get(1).map(String::as_str) == Some("task") => {
            extend_unique(&mut out, ["--yes", "--message"]);
        }
        "rm" if matches!(tokens.get(1).map(String::as_str), Some("proj" | "project")) => {
            extend_unique(&mut out, ["--move-to", "--cascade", "--yes", "--message"]);
        }
        "task" => match tokens.get(1).map(String::as_str) {
            Some("ls") => {
                extend_unique(
                    &mut out,
                    [
                        "--all",
                        "--project",
                        "--status",
                        "--priority",
                        "--assignee",
                        "--sort",
                    ],
                );
            }
            Some("edit") => {
                extend_unique(
                    &mut out,
                    [
                        "--title",
                        "--project",
                        "--status",
                        "--priority",
                        "--assignee",
                        "--branch",
                        "--labels",
                        "--notes",
                        "--message",
                    ],
                );
            }
            Some("reopen") => extend_unique(&mut out, ["--status", "--message"]),
            Some(_) => {}
            None => {}
        },
        "open-uri" => extend_unique(&mut out, ["--on"]),
        "log" => extend_unique(&mut out, ["--amend"]),
        "tag" => extend_unique(&mut out, ["-d", "-f"]),
        "pr" if tokens.get(1).map(String::as_str) == Some("new") => {
            extend_unique(&mut out, ["--from", "--to"]);
        }
        "pr" => {}
        _ => {}
    }
    out
}

fn completion_candidates(app: Option<&App>, words: &[String]) -> Vec<String> {
    let words = if words.first().map(String::as_str) == Some("lun") {
        &words[1..]
    } else {
        words
    };
    let current = words.last().map(String::as_str).unwrap_or("");
    let tokens = if words.is_empty() {
        &[][..]
    } else {
        &words[..words.len() - 1]
    };
    let mut out = Vec::new();

    if let Some(last) = tokens.last().map(String::as_str) {
        match last {
            "--status" => {
                let is_project = match tokens.first().map(String::as_str) {
                    Some("new") => {
                        matches!(tokens.get(1).map(String::as_str), Some("proj" | "project"))
                    }
                    Some("add") => {
                        matches!(tokens.get(1).map(String::as_str), Some("proj" | "project"))
                    }
                    Some("proj" | "project") => true,
                    _ => false,
                };
                if is_project {
                    extend_unique(&mut out, PROJECT_STATUSES);
                } else {
                    extend_unique(&mut out, TASK_STATUSES);
                }
            }
            "--sort" => extend_unique(&mut out, TASK_SORT_KEYS),
            "--project" => out.extend(project_candidates(app)),
            "--on" => extend_unique(&mut out, ["task", "project"]),
            "proj" | "project" => {
                if matches!(tokens.first().map(String::as_str), Some("add")) {
                    out.extend(project_candidates(app));
                }
            }
            "task"
                if matches!(
                    tokens.first().map(String::as_str),
                    Some("link" | "unlink" | "open-link" | "attach")
                ) || (tokens.first().map(String::as_str) == Some("open-uri")
                    && matches!(
                        tokens
                            .get(tokens.len().saturating_sub(2))
                            .map(String::as_str),
                        Some("--on")
                    )) =>
            {
                out.extend(task_candidates(app));
            }
            "task" => {}
            "status" => {
                out.extend(project_candidates(app));
                out.extend(task_candidates(app));
            }
            "log" => {
                out.extend(project_candidates(app));
                out.extend(task_candidates(app));
            }
            _ => {}
        }
    }

    if out.is_empty() {
        if words.len() <= 1 {
            extend_unique(&mut out, TOP_LEVEL_COMMANDS);
            extend_unique(&mut out, ["--help", "--version"]);
        } else {
            match tokens.first().map(String::as_str) {
                Some("new") if tokens.len() == 1 => extend_unique(&mut out, ["proj"]),
                Some("add") if tokens.len() == 1 => extend_unique(&mut out, ["task", "proj"]),
                Some("pr") if tokens.len() == 1 => extend_unique(&mut out, PR_SUBCOMMANDS),
                Some("task") if tokens.len() == 1 => {
                    extend_unique(&mut out, TASK_SUBCOMMANDS);
                    out.extend(task_candidates(app));
                }
                Some("task")
                    if matches!(
                        tokens.get(1).map(String::as_str),
                        Some("edit" | "complete" | "reopen" | "archive" | "unarchive")
                    ) && tokens.len() == 2 =>
                {
                    out.extend(task_candidates(app));
                }
                Some("task")
                    if tokens.len() == 1 || (tokens.len() == 2 && !tokens[1].starts_with('-')) =>
                {
                    out.extend(task_candidates(app));
                }
                Some("status") if tokens.len() == 1 => {
                    out.extend(project_candidates(app));
                    out.extend(task_candidates(app));
                }
                Some("log") if tokens.len() == 1 => {
                    out.extend(project_candidates(app));
                    out.extend(task_candidates(app));
                }
                // A card to list or to tag; after a flag, a name in use first.
                Some("tag") if tokens.len() == 2 && tokens[1].starts_with('-') => {
                    out.extend(tag_candidates(app));
                }
                Some("tag") if tokens.len() <= 3 => {
                    out.extend(project_candidates(app));
                    out.extend(task_candidates(app));
                }
                Some("pr")
                    if tokens.get(1).map(String::as_str) == Some("new") && tokens.len() == 2 =>
                {
                    out.extend(task_candidates(app));
                }
                Some("proj" | "project") if tokens.len() == 1 => {
                    out.extend(project_candidates(app))
                }
                Some("rm") if tokens.len() == 1 => extend_unique(&mut out, ["proj", "task"]),
                Some("rm") if tokens.get(1).map(String::as_str) == Some("task") && tokens.len() == 2 => {
                    out.extend(task_candidates(app))
                }
                Some("rm")
                    if matches!(tokens.get(1).map(String::as_str), Some("proj" | "project"))
                        && tokens.len() == 2 =>
                {
                    out.extend(project_candidates(app))
                }
                Some("rm")
                    if matches!(tokens.get(1).map(String::as_str), Some("proj" | "project"))
                        && tokens.last().map(String::as_str) == Some("--move-to") =>
                {
                    out.extend(project_candidates(app))
                }
                Some("link" | "unlink" | "open-link" | "attach")
                    if matches!(tokens.get(1).map(String::as_str), Some("task"))
                        && tokens.len() == 2 =>
                {
                    out.extend(task_candidates(app));
                }
                Some("link" | "unlink" | "open-link" | "attach")
                    if matches!(tokens.get(1).map(String::as_str), Some("project"))
                        && tokens.len() == 2 =>
                {
                    out.extend(project_candidates(app));
                }
                Some("move") if tokens.len() == 1 => out.extend(task_candidates(app)),
                Some("move") if tokens.len() == 2 => out.extend(project_candidates(app)),
                Some("open-uri")
                    if tokens.get(1).map(String::as_str) == Some("--on")
                        && tokens.get(2).map(String::as_str) == Some("task")
                        && tokens.len() == 3 =>
                {
                    out.extend(task_candidates(app));
                }
                Some("open-uri")
                    if tokens.get(1).map(String::as_str) == Some("--on")
                        && tokens.get(2).map(String::as_str) == Some("project")
                        && tokens.len() == 3 =>
                {
                    out.extend(project_candidates(app));
                }
                _ => {}
            }
        }
    }

    if out.is_empty() && current.is_empty() && tokens.len() == 1 {
        let partial = tokens[0].as_str();
        if !partial.is_empty() && !TOP_LEVEL_COMMANDS.contains(&partial) {
            for cmd in TOP_LEVEL_COMMANDS {
                if cmd.starts_with(partial) {
                    push_unique(&mut out, cmd);
                }
            }
        }
    }

    if current.starts_with('-') {
        for flag in completion_flags(tokens) {
            push_unique(&mut out, flag);
        }
    }

    out.into_iter().filter(|v| v.starts_with(current)).collect()
}

pub fn complete_output(app: Option<&App>, args: &[String]) -> String {
    let words = if args.first().map(String::as_str) == Some("--") {
        &args[1..]
    } else {
        args
    };
    completion_candidates(app, words).join("\n")
}

/// CLI exit codes: 2 = usage/resolution error, 1 = runtime (DB/IO) error.
pub const EXIT_USAGE: u8 = 2;
pub const EXIT_RUNTIME: u8 = 1;

pub fn cwd_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn ends_with_whitespace(input: &str) -> bool {
    input
        .chars()
        .last()
        .map(|c| c.is_whitespace())
        .unwrap_or(false)
}

fn tokenize_command_line(
    input: &str,
    allow_unclosed_quotes: bool,
) -> std::result::Result<(Vec<String>, bool), String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => {
                if let Some(next) = chars.next() {
                    cur.push(next);
                } else {
                    cur.push('\\');
                }
            }
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            c if c.is_whitespace() && !in_single && !in_double => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if (in_single || in_double) && !allow_unclosed_quotes {
        return Err("unterminated quoted string".to_string());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    Ok((out, ends_with_whitespace(input)))
}

pub fn split_command_line(input: &str) -> std::result::Result<Vec<String>, String> {
    tokenize_command_line(input, false).map(|(words, _)| words)
}

pub fn complete_line(app: Option<&App>, input: &str) -> Vec<String> {
    let (mut words, trailing_ws) = tokenize_command_line(input, true).unwrap_or_default();
    if trailing_ws {
        words.push(String::new());
    }
    completion_candidates(app, &words)
}

/// An opened lun database rooted at an explicit directory (tests) or the CWD
/// (the binary).
pub struct App {
    pub lun: Lun,
}

impl App {
    /// Open an existing, already-initialized DB under `root` (no migration
    /// side effects beyond what `Lun::open` does — it requires the file).
    pub fn open(root: &Path) -> Result<Self> {
        Ok(Self {
            lun: Lun::open(root)?,
        })
    }
}

pub fn help_text(version: &str) -> String {
    format!(
        "lun v{version} — CLI-first markdown task & project tracker

Usage:
  lun                     Full-screen TUI in a terminal (plain banner when piped)
  lun init                Create .lun/lun.db in the current directory (idempotent; never a parent)
  lun root                Print the board directory in use (the current directory or nearest parent with .lun/lun.db; stops at $HOME)
  lun status [name|P-00N] [--board] Projects overview, or one project's tasks/board
  lun /<name|key>         Shortcut for `lun status <name|key>`
  lun add proj \"<name>\" [--status active|inactive]  Create a project
  lun add task \"<title>\" [proj \"<project>\"] [--status S --priority P --assignee A --scope S --message M]  Create a task (flags skip the prompts)
  lun move \"<task>\" \"<project>\"   Move a task to a project
  lun task <T-00N|title> [--brief | --log N] [--json] [--fields a,b]   View a task (--brief: no history; --log N: newest N entries)
  lun brief [--project P] [--status S] [--all] [--last] [--json]   One line per open task (cheap session-start digest)
  lun task <task> --status <planning|in-work|review|waiting-on|backlog|closed>   Update task status
  lun task ls [filters]     List tasks (--project/--status/--priority/--assignee/--scope/--sort/--all; --json, --fields a,b, --oneline)
  lun task edit <task|T-1,T-2,...> [--field value]   Edit task fields (--append-notes TEXT, --scope S; comma list = bulk)
  lun proj <project> --status <active|inactive>   Update project status
  lun rm task <key|title> [--yes] [--message M]   Permanently delete a task and its history/links/attachments/PRs (`task archive` only hides it)
  lun rm proj <name|P-xxxx> [--move-to <project> | --cascade] [--yes] [--message M]   Delete a project (refuses one with tasks unless --move-to/--cascade; never P-000)
  lun task complete|reopen|archive|unarchive <task>   Update task lifecycle (archive hides a task; unarchive restores it; `task ls --all` lists archived)
  lun log <project|task> [-N] [--oneline] [--json] [--since ID]   History of one project/task, newest first (-N: only the N newest)
  lun log -N | HEAD~N [--oneline]   N newest entries / the Nth-newest entry across everything
  lun log <hash|tag> [--old-notes]   One entry by the (a1b2c3d) after its message, or by its tag; shows the notes diff it recorded, or with --old-notes just the notes as they were before it
  lun log <project|task> -m \"<message>\"   Write a commit-style entry (line breaks kept; repeat -m for paragraphs)
  lun log <hash> --amend -m \"<message>\"   Reword one entry (same hash and time; the first wording stays on record)
  lun tag [<project|task>]   List tags, newest entry first: name, hash, card, message
  lun tag [-f] <name> <hash|project|task>   Name a log entry, like `git tag` (project/task: its newest entry; one use per card, -f moves it)
  lun tag -d <name> [<hash|project|task>]   Delete a tag; the entry stays (say where when several cards use the name)
  lun grep \"<text>\"         Search project/task fields and commit text
  lun attach <task|project> <key|title> /path/to/file   Attach a file
  lun attach ls <task|project> <key|title>   List attachments
  lun attach open|rm <task|project> <key|title> <filename|id>   Open/remove attachments
  lun link <task|project> <key|title> \"<label>\" \"<uri>\"   Record a link
  lun link delete <task|project> <key|title> <id>   Delete a link by its id (ids: `sqlite3 -readonly .lun/lun.db \"select id,uri from links\"`)
  lun link restore <task|project> <key|title>   Restore the most recently deleted link
  lun unlink <task|project> <key|title> <label|uri> [--all]   Remove a link by label or uri (--all if several match; `lun link restore` undoes it)
  lun open-link <task|project> <key|title> <label>   Open a link with the system opener
  lun open-uri <uri> [--on <task|project> <key|title>]   Open any URI
  lun pr new <T-00N|title> [--from <branch>] [--to <branch>]   Open a PR
  lun pr show <PR-00N|task>   View a PR (branches, status, PR log history)
  lun pr ls               List open and merged PRs
  lun pr merge <PR-00N|task>   Merge a PR (task -> closed; runs `git merge` when possible)
  lun import obsidian [--vault PATH] [--dry-run]   Scan Obsidian vault for tasks (dry-run default)
  lun serve [BIND]          Start the web server (PWA + API) (default: 127.0.0.1:9120)
  lun --version             Print version
  lun --help                Print this help

Flags:
  --json                    JSON output (status, task, task ls, log, brief; --fields a,b trims it)
  --message \"<msg>\"         Commit message, skipping the stdin prompt
                            (add proj, proj, move, task --status, task edit)

Task statuses (board columns, left to right):
  planning     scope still being worked out; new tasks start here
  in-work      an agent has the card and is working it right now
  review       back with results, a decision, or a PR to review
  waiting-on   out with other people or an external process
  backlog      parked for later
  closed       finished (`task complete`, `pr merge`)
  Old names still work: todo -> planning, doing/in-progress -> in-work,
  follow-up -> review, blocked -> waiting-on, done -> closed.

Every change asks for a commit message (and `add task` for status, priority,
assignee) on stdin. Scripts and agents: pass --message where supported, or
close stdin (</dev/null) to take the defaults."
    )
}

pub fn init_db_command(app: &App) -> Result<String> {
    let version = app.lun.schema_version()?;
    let mut out = String::new();
    if version == crate::db::CURRENT_VERSION {
        out.push_str(&format!(
            "lun init: .lun/lun.db ready (schema v{version})\n"
        ));
    }
    out.push_str("lun init: re-run anytime — migrations are idempotent.");
    Ok(out)
}

/// Accept slash-prefixed invocation forms:
/// - `/status ...` -> `status ...` (same for any known top-level command)
/// - `/<query>` -> `status <query>`
pub fn normalize_invocation_args(args: Vec<String>) -> Vec<String> {
    let Some(first) = args.first() else {
        return args;
    };
    let Some(stripped_raw) = first.strip_prefix('/') else {
        return args;
    };
    let stripped = stripped_raw.to_string();
    if stripped.is_empty() {
        return args;
    }
    let mut normalized = args;
    if TOP_LEVEL_COMMANDS.contains(&stripped.as_str())
        || matches!(stripped.as_str(), "--help" | "--version")
    {
        normalized[0] = stripped;
        return normalized;
    }
    normalized[0] = "status".to_string();
    normalized.insert(1, stripped);
    normalized
}

// ---------------------------------------------------------------------------
// Resolution
// ---------------------------------------------------------------------------

fn is_project_key(s: &str) -> bool {
    let rest = s.strip_prefix("P-").unwrap_or("");
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit() || c.is_ascii_lowercase())
}

fn is_task_key(s: &str) -> bool {
    let rest = s.strip_prefix("T-").unwrap_or("");
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit() || c.is_ascii_lowercase())
}

/// Resolve a project query (for `lun status <...>`): exact key first, then
/// exact name. A task key is a clear, actionable "not found".
pub fn resolve_project(lun: &Lun, query: &str) -> Result<Project> {
    if is_project_key(query) {
        return lun.project_by_key(query);
    }
    if let Ok(p) = lun.project_by_name(query) {
        return Ok(p);
    }
    if is_task_key(query) {
        return Err(DbError::new(
            "not-found",
            format!("'{query}' is a task key — use `lun task {query}` or `lun log {query}`"),
        ));
    }
    Err(DbError::new(
        "not-found",
        format!(
            "unknown project '{query}': no project with this name or key (try `lun status` to list projects)"
        ),
    ))
}

/// Resolve a task query (for `lun task <...>`): exact key first, then exact
/// title; >1 title matches is ambiguous.
pub fn resolve_task(lun: &Lun, query: &str) -> Result<Task> {
    if is_task_key(query) {
        return lun.task_by_key(query);
    }
    let matches = lun.tasks_by_title(query)?;
    match matches.as_slice() {
        [] => Err(DbError::new(
            "not-found",
            format!(
                "unknown task '{query}': no task has this key or title (try `lun status`)"
            ),
        )),
        [t] => Ok(t.clone()),
        many => Err(DbError::new(
            "ambiguous",
            format!(
                "ambiguous task '{query}': {} tasks share this title: {} — use the task key (e.g. {})",
                many.len(),
                many.iter().map(|t| t.task_key.clone()).collect::<Vec<_>>().join(", "),
                many[0].task_key
            ),
        )),
    }
}

/// A resolved entity for `lun log <...>`.
#[derive(Debug)]
pub enum Entity {
    Project(Project),
    Task(Task),
}

/// Resolve `lun log`'s argument: project (key, then name) wins over task
/// (key, then title), per the plan's parsing rules. Matching is exact on
/// trimmed input (the shell strips surrounding quotes).
pub fn resolve_entity(lun: &Lun, query: &str) -> Result<Entity> {
    let q = query.trim();
    if is_project_key(q) {
        return lun
            .project_by_key(q)
            .map(Entity::Project)
            .map_err(|e| DbError::new("not-found", e.to_string()));
    }
    if is_task_key(q) {
        return lun
            .task_by_key(q)
            .map(Entity::Task)
            .map_err(|e| DbError::new("not-found", e.to_string()));
    }
    if let Ok(p) = lun.project_by_name(q) {
        return Ok(Entity::Project(p));
    }
    let matches = lun.tasks_by_title(q)?;
    match matches.as_slice() {
        [] => Err(DbError::new(
            "not-found",
            format!(
                "unknown project or task '{q}': no exact match (names with whitespace must be quoted)"
            ),
        )),
        [t] => Ok(Entity::Task(t.clone())),
        many => Err(DbError::new(
            "ambiguous",
            format!(
                "ambiguous '{q}': {} tasks share this title: {} — use the task key",
                many.len(),
                many.iter().map(|t| t.task_key.clone()).collect::<Vec<_>>().join(", ")
            ),
        )),
    }
}

// ---------------------------------------------------------------------------
// Small rendering helpers
// ---------------------------------------------------------------------------

/// Pad cells to column widths, join with 3 spaces, trim trailing spaces.
fn pad_row(cells: &[String], widths: &[usize]) -> String {
    let mut s = String::new();
    for (i, c) in cells.iter().enumerate() {
        if i > 0 {
            s.push_str("   ");
        }
        let w = widths.get(i).map(|x| *x).unwrap_or(c.len());
        s.push_str(&format!("{:w$}", c, w = w));
    }
    s.trim_end().to_string()
}

/// Render a monospaced table: header row + data rows, 3-space column gaps.
pub fn render_table(headers: &[&str], rows: &[Vec<String>]) -> String {
    let ncols = headers.len();
    let widths: Vec<usize> = (0..ncols)
        .map(|i| {
            let mut w = headers[i].len();
            for r in rows {
                if i < r.len() {
                    w = w.max(r[i].len());
                }
            }
            w
        })
        .collect();
    let mut lines: Vec<String> = Vec::with_capacity(rows.len() + 1);
    let hcells: Vec<String> = headers.iter().map(|h| h.to_string()).collect();
    lines.push(pad_row(&hcells, &widths));
    for r in rows {
        lines.push(pad_row(r, &widths));
    }
    lines.join("\n")
}

/// `2026-09-25T16:45:00Z` (UTC, as stored) -> `2026-09-25 16:45` (display).
/// `pub` so the TUI (Phase 6) renders timestamps identically to the CLI.
pub fn display_ts(ts: &str) -> String {
    let t = ts.replace('T', " ");
    t.chars().take(16).collect()
}

/// First 7 characters of a log hash (like a short git SHA); `None` for
/// entries that have no hash.
pub fn short_hash(hash: &str) -> Option<&str> {
    if hash.is_empty() {
        None
    } else {
        Some(&hash[..hash.len().min(7)])
    }
}

/// ` (a1b2c3d)`: appended to a log entry's commit message in every log view,
/// so any line can be handed to `lun log <hash>`. Empty when there is no hash.
/// An amended entry reads ` (a1b2c3d, edited)`, a tagged one
/// ` (a1b2c3d, tag: v1)`.
pub fn hash_tag(entry: &LogEntry) -> String {
    let edited = if entry.original.is_some() { ", edited" } else { "" };
    let tags: String = entry.tags.iter().map(|t| format!(", tag: {t}")).collect();
    match short_hash(&entry.hash) {
        Some(h) => format!(" ({h}{edited}{tags})"),
        None => String::new(),
    }
}

/// Display lines for a log message: the first line joins `head` (the
/// caller's text up to the message), the rest are indented by `indent` and
/// returned as separate items, so no renderer ever sees an embedded
/// newline. Blank message lines stay empty, which keeps paragraphs visible.
fn message_block_lines(message: &str, head: &str, indent: &str, hash: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut parts = message.split('\n');
    let first = parts.next().unwrap_or("").trim_end();
    out.push(format!("{head}{first}{hash}"));
    for part in parts {
        let line = part.trim_end();
        if line.is_empty() {
            out.push(String::new());
        } else {
            out.push(format!("{indent}{line}"));
        }
    }
    out
}

/// Pull a string value out of a small flat JSON object stored as TEXT
/// (e.g. `{"status": "planning", "priority": "med"}`). Details are written by
/// lun itself with string values only; this avoids a JSON dependency.
pub fn json_str(details: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = details.find(&needle)? + needle.len();
    let after = details[start..].find(':')?;
    let after = details[start + after + 1..].trim_start();
    if !after.starts_with('"') {
        return None;
    }
    let body = &after[1..];
    let mut out = String::new();
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(&n) = chars.peek() {
                    chars.next();
                    match n {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        other => {
                            out.push('\\');
                            out.push(other);
                        }
                    }
                }
            }
            '"' => break,
            c => out.push(c),
        }
    }
    Some(out)
}

/// Number of task statuses, in board-column order.
pub const N_STATUSES: usize = TASK_STATUSES.len();

/// Per-project task counts in board/status order.
pub fn status_counts(tasks: &[Task]) -> [usize; N_STATUSES] {
    let mut counts = [0; N_STATUSES];
    for task in tasks {
        if let Some(i) = TASK_STATUSES.iter().position(|s| *s == task.status) {
            counts[i] += 1;
        }
    }
    counts
}

fn counts_by_status(tasks: &[Task]) -> Vec<(&'static str, usize)> {
    let mut out = Vec::new();
    for s in TASK_STATUSES {
        out.push((s, tasks.iter().filter(|t| t.status == s).count()));
    }
    out
}

/// Summary line with every task status, built from `TASK_STATUSES` so a new
/// column never leaves the line behind.
pub fn summary_line(n_projects: usize, tasks: &[Task]) -> String {
    let counts = status_counts(tasks);
    let parts: Vec<String> = TASK_STATUSES
        .iter()
        .zip(counts)
        .map(|(status, n)| format!("{n} {status}"))
        .collect();
    format!(
        "Summary: {n_projects} project{} · {} task{} ({})",
        if n_projects == 1 { "" } else { "s" },
        tasks.len(),
        if tasks.len() == 1 { "" } else { "s" },
        parts.join(", ")
    )
}

fn task_row(lun: &Lun, t: &Task, with_project: bool) -> Vec<String> {
    let mut cells = vec![t.task_key.clone()];
    if with_project {
        cells.push(lun.project_name_for_task(t));
    }
    cells.push(t.title.clone());
    cells.push(t.status.clone());
    cells.push(t.priority.clone());
    cells.push(t.assignee.clone().unwrap_or_default());
    cells.push(t.branch.clone().unwrap_or_default());
    cells
}

/// One compact detail line (or none) for a log entry, used where the plan
/// shows a single `Status: ...` line under the entry.
pub(crate) fn entry_inline_details(entry: &LogEntry) -> Option<String> {
    if let Some(changes) = json_str(&entry.details, "changes") {
        let parts: Vec<String> = changes
            .split(", ")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if !parts.is_empty() {
            return Some(parts.join(", "));
        }
    }
    let status = json_str(&entry.details, "status");
    let priority = json_str(&entry.details, "priority");
    match (status, priority) {
        (Some(s), Some(p)) if entry.entity_type == "task" => {
            Some(format!("Status: {s}, Priority: {p}"))
        }
        (Some(s), _) => Some(format!("Status: {s}")),
        _ => None,
    }
}

/// History lines for `lun task` (plan "Viewing a task" format):
/// `- <ts>  <user>  <ACTION>` + compact detail + `Commit:` (COMMENT entries
/// carry a `Note:` instead). `pub` so the TUI's task view (Phase 6) renders
/// the identical history.
pub fn task_view_entry_lines(entry: &LogEntry) -> Vec<String> {
    let mut lines = vec![format!(
        "- {}  {}  {}",
        display_ts(&entry.timestamp),
        entry.user,
        entry.action
    )];
    if let Some(d) = entry_inline_details(entry) {
        lines.push(format!("    {d}"));
    }
    if let Some(note) = json_str(&entry.details, "note") {
        lines.push(format!("    Note: \"{note}\"{}", hash_tag(entry)));
    }
    if let Some(filename) = json_str(&entry.details, "filename") {
        lines.push(format!("    File: {filename}"));
    }
    if let Some(label) = json_str(&entry.details, "label") {
        if let Some(uri) = json_str(&entry.details, "uri") {
            lines.push(format!("    Link: [{label}] {uri}"));
        }
    }
    if entry.action != "COMMENT" && json_str(&entry.details, "note").is_none() {
        lines.extend(message_block_lines(
            &entry.message,
            "    Commit: ",
            "            ",
            &hash_tag(entry),
        ));
    }
    lines
}

/// Full detail lines for `lun log <task>` (plan "Logs for tasks" format):
/// no bullet; CREATE expands Project/Status/Priority, UPDATE a
/// `Field changes:` block, COMMENT a note, ATTACH the filename; most end
/// with the `Commit:` line. `pub` so the TUI's log view (Phase 6) renders
/// the identical lines.
pub fn task_log_entry_lines(entry: &LogEntry) -> Vec<String> {
    let mut lines = vec![format!(
        "{}  {}  {}",
        display_ts(&entry.timestamp),
        entry.user,
        entry.action
    )];
    if let Some(project) = json_str(&entry.details, "project") {
        lines.push(format!("    Project: {project}"));
    }
    match (
        json_str(&entry.details, "status"),
        json_str(&entry.details, "priority"),
    ) {
        (Some(s), Some(p)) => {
            lines.push(format!("    Status:  {s}"));
            lines.push(format!("    Priority: {p}"));
        }
        (Some(s), None) => lines.push(format!("    Status:  {s}")),
        _ => {}
    }
    if let Some(changes) = json_str(&entry.details, "changes") {
        lines.push("    Field changes:".into());
        for part in changes.split(", ").filter(|c| !c.is_empty()) {
            lines.push(format!("      {part}"));
        }
    }
    if let Some(note) = json_str(&entry.details, "note") {
        lines.push(format!("    Note: \"{note}\"{}", hash_tag(entry)));
    }
    if let Some(filename) = json_str(&entry.details, "filename") {
        lines.push(format!("    File: {filename}"));
    }
    if let Some(label) = json_str(&entry.details, "label") {
        if let Some(uri) = json_str(&entry.details, "uri") {
            lines.push(format!("    Link: [{label}] {uri}"));
        }
    }
    if entry.action != "COMMENT" && json_str(&entry.details, "note").is_none() {
        lines.extend(message_block_lines(
            &entry.message,
            "    Commit: ",
            "            ",
            &hash_tag(entry),
        ));
    }
    lines
}

/// Single-line format like `git log --oneline`:
/// `<timestamp>  <user>  <ACTION>  <commit message> | <details>`.
/// The commit message is the point of the line (it says *why*), so it is
/// always shown, collapsed to a single line; details follow when present.
pub fn log_oneline_line(entry: &LogEntry) -> String {
    let message = entry.message.split_whitespace().collect::<Vec<_>>().join(" ");
    let message = if message.is_empty() {
        String::new()
    } else {
        format!("  {message}{}", hash_tag(entry))
    };
    let detail = entry_inline_details(entry);
    let extra = match detail {
        Some(d) if !d.is_empty() => format!(" | {d}"),
        _ => String::new(),
    };
    format!(
        "{}  {}  {}{}{}",
        display_ts(&entry.timestamp),
        entry.user,
        entry.action,
        message,
        extra
    )
}

/// Lines for `lun log <project>` (plan "Logs for projects" format): the
/// commit message IS the line, with a compact detail line under it.
/// `pub` so the TUI's log view (Phase 6) renders the identical lines.
pub fn project_log_entry_lines(entry: &LogEntry) -> Vec<String> {
    let mut lines = message_block_lines(
        &entry.message,
        &format!("{}  {}  ", display_ts(&entry.timestamp), entry.user),
        "    ",
        &hash_tag(entry),
    );
    if let Some(d) = entry_inline_details(entry) {
        lines.push(format!("    {d}"));
    }
    if let Some(note) = json_str(&entry.details, "note") {
        lines.push(format!("    Note: \"{note}\"{}", hash_tag(entry)));
    }
    if let Some(filename) = json_str(&entry.details, "filename") {
        lines.push(format!("    File: {filename}"));
    }
    if let Some(label) = json_str(&entry.details, "label") {
        if let Some(uri) = json_str(&entry.details, "uri") {
            lines.push(format!("    Link: [{label}] {uri}"));
        }
    }
    lines
}

// ---------------------------------------------------------------------------
// Views (pure: App in -> markdown-ish String out)
// ---------------------------------------------------------------------------

pub fn status_name(status: &str) -> &'static str {
    match status {
        "planning" => "Planning",
        "in-work" => "In-Work",
        "review" => "Review",
        "waiting-on" => "Waiting-On",
        "backlog" => "Backlog",
        "closed" => "Closed",
        _ => "?",
    }
}

/// Output all projects as JSON (for `lun status --json`).
pub fn status_all_json(app: &App) -> Result<String> {
    let projects = app.lun.list_projects()?;
    let mut result = Vec::new();
    for proj in &projects {
        let tasks = app.lun.tasks_for_project(proj.id)?;
        let mut entry = crate::json!({
            "key": proj.project_key,
            "name": proj.name,
            "status": proj.status,
            "tasks": tasks.len(),
            "updated_at": proj.updated_at,
        });
        // One count per task status, keyed by the status name.
        for (status, count) in counts_by_status(&tasks) {
            entry[status] = crate::json!(count);
        }
        result.push(entry);
    }
    Ok(crate::json::to_string_pretty(&result))
}

/// Output a project or task as JSON (for `lun status <query> --json`).
pub fn status_target_json(app: &App, query: &str) -> Result<String> {
    if is_project_key(query) || app.lun.project_by_key(query).is_ok() {
        let project = resolve_project(&app.lun, query)?;
        let tasks = app.lun.tasks_for_project(project.id)?;
        Ok(crate::json::to_string_pretty(&crate::json!({
            "type": "project",
            "key": project.project_key,
            "name": project.name,
            "status": project.status,
            "tasks": tasks.iter().map(|t| crate::json!({
                "key": t.task_key,
                "title": t.title,
                "status": t.status,
                "priority": t.priority,
                "assignee": t.assignee,
                "scope": t.scope,
            })).collect::<Vec<_>>(),
        })))
    } else {
        let task = resolve_task(&app.lun, query)?;
        Ok(crate::json::to_string_pretty(&crate::json!({
            "type": "task",
            "key": task.task_key,
            "title": task.title,
            "status": task.status,
            "priority": task.priority,
            "assignee": task.assignee,
            "scope": task.scope,
            "project": task.project_id,
            "labels": task.labels,
            "notes": task.notes,
            "created_at": task.created_at,
            "updated_at": task.updated_at,
        })))
    }
}

/// `lun status` — global project table and summary.
pub fn status_all(app: &App) -> Result<String> {
    let projects = app.lun.list_projects()?;
    let tasks = app.lun.list_tasks()?;

    let mut prow = Vec::new();
    for p in &projects {
        let counts = status_counts(&app.lun.tasks_for_project(p.id)?);
        let mut row = vec![p.project_key.clone(), p.name.clone(), p.status.clone()];
        row.extend(counts.iter().map(usize::to_string));
        prow.push(row);
    }

    let mut header = vec!["ID", "Name", "Status"];
    header.extend(TASK_STATUSES.iter().map(|s| status_name(s)));

    let mut out = String::new();
    out.push_str("Projects\n--------\n\n");
    out.push_str(&render_table(&header, &prow));
    out.push('\n');
    out.push_str(&summary_line(projects.len(), &tasks));
    Ok(out)
}

/// `lun status <name|P-001>` — project overview, tasks-by-status, tasks,
/// summary.
pub fn status_project(app: &App, query: &str) -> Result<String> {
    let p = resolve_project(&app.lun, query)?;
    let tasks = app.lun.tasks_for_project(p.id)?;

    let header = format!("Project: {}", p.name);
    let mut out = String::new();
    out.push_str(&header);
    out.push('\n');
    out.push_str(&"=".repeat(header.chars().count()));
    out.push_str("\n\nOverview\n--------\n\n");
    out.push_str(&format!("ID:      {}\n", p.project_key));
    out.push_str(&format!("Name:    {}\n", p.name));
    out.push_str(&format!("Status:  {}\n\n", p.status));
    out.push_str("Tasks by Status:\n");
    for (s, n) in counts_by_status(&tasks) {
        out.push_str(&format!("- {:<14}{}\n", format!("{s}:"), n));
    }
    out.push_str("\nTasks\n-----\n\n");
    let trow: Vec<Vec<String>> = tasks.iter().map(|t| task_row(&app.lun, t, true)).collect();
    out.push_str(&render_table(
        &[
            "ID", "Project", "Title", "Status", "Priority", "Assignee", "Branch",
        ],
        &trow,
    ));
    out.push('\n');
    out.push_str(&summary_line(1, &tasks));
    Ok(out)
}

pub fn status_project_board(app: &App, query: &str) -> Result<String> {
    let p = resolve_project(&app.lun, query)?;
    let tasks = app.lun.tasks_for_project(p.id)?;
    let header = format!("Board: {}", p.name);
    let mut out = String::new();
    out.push_str(&header);
    out.push('\n');
    out.push_str(&"=".repeat(header.chars().count()));
    out.push_str("\n\n");
    for status in TASK_STATUSES {
        out.push_str(&format!(
            "{}\n{}\n",
            status_name(status),
            "-".repeat(status_name(status).len())
        ));
        let items: Vec<&Task> = tasks.iter().filter(|t| t.status == status).collect();
        if items.is_empty() {
            out.push_str("- (none)\n\n");
            continue;
        }
        for task in items {
            out.push_str(&format!("- {}  {}\n", task.task_key, task.title));
        }
        out.push('\n');
    }
    out.push_str(&summary_line(1, &tasks));
    Ok(out.trim_end().to_string())
}

fn contains_insensitive(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn inline_value(value: &str) -> String {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    const MAX: usize = 96;
    if collapsed.chars().count() <= MAX {
        collapsed
    } else {
        format!("{}…", collapsed.chars().take(MAX.saturating_sub(1)).collect::<String>())
    }
}

fn push_match_row(rows: &mut Vec<Vec<String>>, key: &str, field: &str, value: &str, needle: &str) {
    if !value.trim().is_empty() && contains_insensitive(value, needle) {
        rows.push(vec![key.to_string(), field.to_string(), inline_value(value)]);
    }
}

fn push_commit_match_rows(
    rows: &mut Vec<Vec<String>>,
    entity_key: &str,
    entry: &LogEntry,
    needle: &str,
) {
    for line in task_log_entry_lines(entry) {
        if !contains_insensitive(&line, needle) {
            continue;
        }
        let trimmed = line.trim();
        let (field, value) = if let Some(value) = trimmed.strip_prefix("Commit: ") {
            ("Commit", value)
        } else if let Some(value) = trimmed.strip_prefix("Project: ") {
            ("Project", value)
        } else if let Some(value) = trimmed.strip_prefix("Status:") {
            ("Status", value.trim())
        } else if let Some(value) = trimmed.strip_prefix("Priority:") {
            ("Priority", value.trim())
        } else if let Some(value) = trimmed.strip_prefix("Note: ") {
            ("Note", value)
        } else if let Some(value) = trimmed.strip_prefix("File: ") {
            ("File", value)
        } else if let Some(value) = trimmed.strip_prefix("Link: ") {
            ("Link", value)
        } else if trimmed == "Field changes:" {
            ("Field", trimmed)
        } else if line.starts_with("      ") {
            ("Field", trimmed)
        } else {
            ("Header", trimmed)
        };
        rows.push(vec![
            entity_key.to_string(),
            display_ts(&entry.timestamp),
            entry.action.clone(),
            field.to_string(),
            inline_value(value),
        ]);
    }
}

/// `lun grep "<text>"` — substring search across project/task fields and logs.
pub fn grep_view(app: &App, query: &str) -> Result<String> {
    let needle = query.trim();
    if needle.is_empty() {
        return Err(DbError::new("usage", "expected: lun grep <text>"));
    }

    let projects = app.lun.list_projects()?;
    let tasks = app.lun.list_tasks_with(&TaskListSpec {
        include_archived: true,
        ..Default::default()
    })?;

    let mut project_rows = Vec::new();
    for project in &projects {
        push_match_row(&mut project_rows, &project.project_key, "ID", &project.project_key, needle);
        push_match_row(&mut project_rows, &project.project_key, "Name", &project.name, needle);
        push_match_row(
            &mut project_rows,
            &project.project_key,
            "Status",
            &project.status,
            needle,
        );
    }

    let mut task_rows = Vec::new();
    for task in &tasks {
        let project_name = app.lun.project_name_for_task(task);
        push_match_row(&mut task_rows, &task.task_key, "ID", &task.task_key, needle);
        push_match_row(&mut task_rows, &task.task_key, "Project", &project_name, needle);
        push_match_row(&mut task_rows, &task.task_key, "Title", &task.title, needle);
        push_match_row(&mut task_rows, &task.task_key, "Status", &task.status, needle);
        push_match_row(&mut task_rows, &task.task_key, "Priority", &task.priority, needle);
        push_match_row(
            &mut task_rows,
            &task.task_key,
            "Assignee",
            task.assignee.as_deref().unwrap_or_default(),
            needle,
        );
        push_match_row(
            &mut task_rows,
            &task.task_key,
            "Branch",
            task.branch.as_deref().unwrap_or_default(),
            needle,
        );
        push_match_row(&mut task_rows, &task.task_key, "Labels", &task.labels, needle);
        push_match_row(&mut task_rows, &task.task_key, "Notes", &task.notes, needle);
        if task.archived_at.is_some() {
            push_match_row(&mut task_rows, &task.task_key, "Archived", "yes", needle);
        }
    }

    let mut commit_rows = Vec::new();
    for project in &projects {
        for entry in app.lun.logs_for("project", project.id)? {
            push_commit_match_rows(&mut commit_rows, &project.project_key, &entry, needle);
        }
    }
    for task in &tasks {
        for entry in app.lun.logs_for("task", task.id)? {
            push_commit_match_rows(&mut commit_rows, &task.task_key, &entry, needle);
        }
    }

    let mut out = String::new();
    let header = format!("Grep: {needle}");
    out.push_str(&header);
    out.push('\n');
    out.push_str(&"=".repeat(header.chars().count()));
    out.push_str("\n\n");

    if project_rows.is_empty() && task_rows.is_empty() && commit_rows.is_empty() {
        out.push_str(&format!("No matches for \"{needle}\"."));
        return Ok(out);
    }

    if !project_rows.is_empty() {
        out.push_str("Projects\n--------\n\n");
        out.push_str(&render_table(&["ID", "Field", "Value"], &project_rows));
        out.push_str("\n\n");
    }
    if !task_rows.is_empty() {
        out.push_str("Tasks\n-----\n\n");
        out.push_str(&render_table(&["ID", "Field", "Value"], &task_rows));
        out.push_str("\n\n");
    }
    if !commit_rows.is_empty() {
        out.push_str("Commits\n-------\n\n");
        out.push_str(&render_table(
            &["ID", "When", "Action", "Field", "Value"],
            &commit_rows,
        ));
        out.push('\n');
    }
    out.push('\n');
    out.push_str(&format!(
        "Summary: {} project hits · {} task hits · {} commit hits",
        project_rows.len(),
        task_rows.len(),
        commit_rows.len()
    ));
    Ok(out)
}

pub fn status_target(app: &App, query: &str) -> Result<String> {
    match resolve_entity(&app.lun, query)? {
        Entity::Project(p) => status_project(app, &p.project_key),
        Entity::Task(t) => status_task(app, &t.task_key),
    }
}

pub fn status_task(app: &App, query: &str) -> Result<String> {
    let t = resolve_task(&app.lun, query)?;
    let project = app.lun.project_name_for_task(&t);
    let last = app.lun.logs_for("task", t.id)?.into_iter().next();

    let mut out = String::new();
    out.push_str(&format!("**Task {}**\n\n", t.task_key));
    out.push_str("==========\n\n");
    out.push_str(&format!("Project:   {project}\n"));
    out.push_str(&format!("Title:     {}\n", t.title));
    out.push_str(&format!("Status:    {}\n", t.status));
    out.push_str(&format!("Priority:  {}\n", t.priority));
    out.push_str(&format!("Assignee:  {}\n", t.assignee.unwrap_or_default()));
    out.push_str(&format!("Branch:    {}\n", t.branch.unwrap_or_default()));
    out.push_str(&format!("Created:   {}\n\n", display_ts(&t.created_at)));
    out.push_str("**Description:**\n\n");
    if t.notes.trim().is_empty() {
        out.push_str("- (add a description with 'e' in the task view)\n\n");
    } else {
        for line in t.notes.lines() {
            out.push_str(&format!("- {line}\n"));
        }
        out.push('\n');
    }
    out.push_str("**Attachments:**\n\n");
    let attachments = app.lun.attachments_for_task(t.id)?;
    if attachments.is_empty() {
        out.push_str("- (drag a file onto the TUI to attach one)\n\n");
    } else {
        for a in &attachments {
            out.push_str(&format!("- {} ({})\n", a.filename, a.stored_path));
        }
        out.push('\n');
    }
    out.push_str("**Links:**\n\n");
    let links = app.lun.links_for_task(t.id)?;
    if links.is_empty() {
        out.push_str("- (none)\n\n");
    } else {
        for l in &links {
            out.push_str(&format!("- [{}] {}\n", l.label, l.uri));
        }
        out.push('\n');
    }
    out.push_str("**Last Commit:**\n");
    if let Some(entry) = last {
        for line in task_view_entry_lines(&entry) {
            out.push_str(&format!("{line}\n"));
        }
    } else {
        out.push_str("- (none)\n");
    }
    Ok(out)
}

/// `lun task <key|title>` — fields, labels, timestamps, log history.
pub fn task_view(app: &App, query: &str) -> Result<String> {
    let t = resolve_task(&app.lun, query)?;
    let project = app.lun.project_name_for_task(&t);
    let entries = app.lun.logs_for("task", t.id)?;

    let header = format!("Task {}", t.task_key);
    let mut out = String::new();
    out.push_str(&header);
    out.push('\n');
    out.push_str(&"=".repeat(header.chars().count()));
    out.push_str("\n\n");
    out.push_str(&format!("Project:   {project}\n"));
    out.push_str(&format!("Title:     {}\n", t.title));
    out.push_str(&format!("Status:    {}\n", t.status));
    out.push_str(&format!("Priority:  {}\n", t.priority));
    out.push_str(&format!("Assignee:  {}\n", t.assignee.unwrap_or_default()));
    out.push_str(&format!("Labels:    {}\n", t.labels));
    out.push_str(&format!("Branch:    {}\n", t.branch.unwrap_or_default()));
    out.push_str(&format!(
        "Archived:  {}\n",
        if t.archived_at.is_some() { "yes" } else { "no" }
    ));
    out.push_str(&format!("Created:   {}\n", display_ts(&t.created_at)));
    out.push_str(&format!("Updated:   {}\n", display_ts(&t.updated_at)));
    out.push_str("\nDescription:\n");
    // Phase 7: notes are real data (TUI-editable). Show the saved text
    // when present; otherwise the add-hint (editing still lands with a
    // later CLI phase — the TUI edits them today).
    if t.notes.trim().is_empty() {
        out.push_str(&format!(
            "- (add a description with `lun task edit {} --notes \"...\"`)",
            t.task_key
        ));
    } else {
        for line in t.notes.lines() {
            out.push_str(&format!("- {line}\n"));
        }
    }
    out.push('\n');
    out.push_str("\nAttachments:\n");
    let attachments = app.lun.attachments_for_task(t.id)?;
    if attachments.is_empty() {
        out.push_str(&format!(
            "- (no attachments - add one with `lun attach task {t} /path/to/file`)",
            t = t.task_key
        ));
    } else {
        for a in &attachments {
            out.push_str(&format!("- {} ({})\n", a.filename, a.stored_path));
        }
    }
    out.push_str("\nLinks:\n");
    let links = app.lun.links_for_task(t.id)?;
    if links.is_empty() {
        out.push_str(&format!(
            "- (no links - add one with `lun link task {t} <label> <uri>`)",
            t = t.task_key
        ));
    } else {
        for l in &links {
            out.push_str(&format!("- [{}] {}\n", l.label, l.uri));
        }
    }
    out.push_str("\nHistory (log):\n");
    for e in &entries {
        for line in task_view_entry_lines(e) {
            out.push_str(&format!("{line}\n"));
        }
    }
    out.push_str("\nPRs:\n");
    let prs = app.lun.prs_for_task(t.id)?;
    if prs.is_empty() {
        out.push_str(&format!(
            "- (no PRs - open one with `lun pr new {} --from <branch> --to main`)",
            t.task_key
        ));
    } else {
        for pr in &prs {
            out.push_str(&format!(
                "- {}  {} -> {}  [{}]  opened {}",
                pr.pr_key,
                pr.source_branch,
                pr.target_branch,
                pr.status,
                display_ts(&pr.created_at)
            ));
            if let Some(merged) = &pr.merged_at {
                out.push_str(&format!("  merged {}", display_ts(merged)));
            }
            out.push('\n');
        }
    }
    Ok(out)
}

/// `lun task <key|title> --diffs` — note-edit diff history for a task.
///
/// Shows each version with a timestamp, the unified diff, and a compact
/// indicator of the change size. Useful for recovering accidentally lost
/// note text.
pub fn task_view_diffs(app: &App, query: &str) -> Result<String> {
    let task = resolve_task(&app.lun, query)?;
    let diffs = app.lun.get_note_diffs(task.id)?;

    let header = format!("Note diffs for {}", task.task_key);
    let mut out = String::new();
    out.push_str(&header);
    out.push('\n');
    out.push_str(&"=".repeat(header.chars().count()));
    out.push('\n');

    if diffs.is_empty() {
        out.push_str("  (no diffs recorded yet)\n");
    } else {
        out.push_str(&format!("  {} version(s) recorded\n", diffs.len()));
        for (i, d) in diffs.iter().enumerate() {
            // Each edit's "after" is the next edit's "before" (or the notes today).
            let after = diffs
                .get(i + 1)
                .map(|n| n.old_text.as_str())
                .unwrap_or(&task.notes);
            let tag = match d.log_hash.as_deref().and_then(short_hash) {
                Some(h) => format!("  ({h})"),
                None => String::new(),
            };
            out.push_str(&format!(
                "\n  v{}  {}  {}  ({} -> {} lines){}\n",
                d.version,
                display_ts(&d.timestamp),
                d.user,
                d.old_text.lines().count(),
                after.lines().count(),
                tag
            ));
            for line in d.diff.lines() {
                out.push_str(&format!("  {line}\n"));
            }
        }
    }
    Ok(out)
}

/// `lun log [-N | HEAD~N | <entity> [-m "message"]] [--oneline]`
///
/// Parses args and dispatches to the right handler.
pub fn log_command(app: &App, args: &[String]) -> Result<String> {
    if args.is_empty() {
        return Err(DbError::new(
            "usage",
            "expected: lun log <project|task> [-m \"message\"] | lun log -N | lun log HEAD~N",
        ));
    }

    // `--amend` rewords the entry named by its hash. It has its own small
    // parser, so the read and write flags below never see it. A message that
    // is literally `--amend` follows `-m` and is left alone.
    if let Some(at) = args
        .iter()
        .enumerate()
        .position(|(i, a)| a == "--amend" && (i == 0 || args[i - 1] != "-m"))
    {
        let mut rest = args.to_vec();
        rest.remove(at);
        return log_amend(app, &rest);
    }

    let mut oneline = false;
    let mut old_notes = false;
    let mut positional: Vec<&String> = Vec::new();
    let mut write_entity: Option<&String> = None;
    let mut messages: Vec<&String> = Vec::new();
    let mut want_message = false;

    for (i, arg) in args.iter().enumerate() {
        if arg.as_str() == "-m" {
            // Write mode: the entity is the arg before the first -m; each -m
            // takes the next arg as one paragraph, joined with blank lines,
            // the way `git commit -m` repeats.
            if write_entity.is_none() {
                if i == 0 {
                    return Err(DbError::new(
                        "usage",
                        "expected: lun log <entity> -m \"message\" (entity required before -m)",
                    ));
                }
                let entity_arg = &args[i - 1];
                if entity_arg.starts_with('-') {
                    return Err(DbError::new(
                        "usage",
                        "expected: lun log <entity> -m \"message\" (entity required before -m)",
                    ));
                }
                write_entity = Some(entity_arg);
            }
            want_message = true;
        } else if arg.as_str() == "--oneline" {
            oneline = true;
        } else if arg.as_str() == "--old-notes" {
            old_notes = true;
        } else if want_message {
            messages.push(arg);
            want_message = false;
        } else {
            positional.push(arg);
        }
    }
    if want_message {
        return Err(DbError::new(
            "usage",
            "expected: lun log <entity> -m \"message\"",
        ));
    }
    if let Some(entity) = write_entity {
        let message = messages
            .iter()
            .map(|m| m.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        return log_write(app, entity, &message);
    }

    if positional.is_empty() {
        return Err(DbError::new(
            "usage",
            "expected: lun log <project|task> [-m \"message\"] | lun log -N | lun log HEAD~N",
        ));
    }

    let first = positional[0];

    // `lun log <hash>`: one entry by (a prefix of) its hash, with the notes
    // diff it recorded. A hex-looking word that matches no hash may still be
    // a project name, so "not found" falls through to the entity lookup.
    if first.len() >= 4 && first.chars().all(|c| c.is_ascii_hexdigit()) {
        match app.lun.log_by_hash(first) {
            Ok(entry) => return log_show_entry(app, &entry, old_notes),
            Err(e) if e.kind() == "not-found" => {}
            Err(e) => return Err(e),
        }
    }
    if old_notes {
        return Err(DbError::new(
            "usage",
            "--old-notes needs a log hash: lun log <hash> --old-notes",
        ));
    }

    // Per-entity limit: `lun log <entity> -N` (or `lun log -N <entity>`) shows
    // only that entity's N newest entries, so an agent can pull just the
    // recent history of one task instead of the whole thing.
    if positional.len() == 2 {
        let count = |s: &str| -> Option<Result<usize>> {
            let digits = s.strip_prefix('-')?;
            if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            Some(
                digits
                    .parse::<usize>()
                    .map_err(|_| DbError::new("usage", format!("'{s}' is not a valid number"))),
            )
        };
        let (a, b) = (positional[0].as_str(), positional[1].as_str());
        match (count(a), count(b)) {
            (Some(n), None) => return log_view_limited(app, b, oneline, Some(n?)),
            (None, Some(n)) => return log_view_limited(app, a, oneline, Some(n?)),
            _ => {}
        }
    }

    // -N: last N logs across all entities
    if first.starts_with('-') {
        let n = first
            .trim_start_matches('-')
            .parse::<usize>()
            .map_err(|_| DbError::new("usage", format!("'{}' is not a valid number", first)))?;
        return log_last_n(app, n, oneline);
    }

    // HEAD~N: Nth most recent (HEAD~1 = 2nd most recent, HEAD~2 = 3rd, etc.)
    if first.starts_with("HEAD~") {
        let n = first
            .trim_start_matches("HEAD~")
            .parse::<usize>()
            .map_err(|_| DbError::new("usage", format!("'{}' is not valid HEAD~N", first)))?;
        return log_head_n(app, n, oneline);
    }

    // Regular entity query. A name that is no project or task may be a tag,
    // which opens its entry like `git show <tag>`.
    match log_view(app, first, oneline) {
        Err(unknown) if unknown.kind() == "not-found" => {
            match tagged_entry(&app.lun, first, app.lun.list_all_logs()?) {
                Ok(entry) => log_show_entry(app, &entry, false),
                Err(e) if e.kind() == "not-found" => Err(unknown),
                Err(e) => Err(e),
            }
        }
        shown => shown,
    }
}

/// `lun log <hash>`: the entry in full, plus the notes diff it recorded (if
/// it edited notes). With `old_notes`, only the notes as they were *before*
/// that edit, raw, so they can be piped straight back:
/// `lun task edit T-013 --notes "$(lun log a1b2c3d --old-notes)"`.
fn log_show_entry(app: &App, entry: &LogEntry, old_notes: bool) -> Result<String> {
    let diff = app.lun.note_diff_for_log(entry.id)?;
    let short = short_hash(&entry.hash).unwrap_or("");
    if old_notes {
        return match diff {
            Some(d) => Ok(d.old_text),
            None => Err(DbError::new(
                "not-found",
                format!("log entry {short} did not edit notes"),
            )),
        };
    }
    let key = app
        .lun
        .entity_key(&entry.entity_type, entry.entity_id)
        .unwrap_or_else(|_| "?".to_string());
    let mut out = format!("commit {}\nEntity: {key}\n", entry.hash);
    for line in task_log_entry_lines(entry) {
        out.push_str(&line);
        out.push('\n');
    }
    if let Some(original) = &entry.original {
        out.push_str("\n    As first written:\n");
        for line in original.lines() {
            out.push_str(&format!("      {line}\n"));
        }
    }
    if let Some(d) = diff {
        out.push_str("\n    Notes diff (before -> after):\n");
        for line in d.diff.lines() {
            out.push_str(&format!("      {line}\n"));
        }
        out.push_str(&format!(
            "\n    Notes before this edit:  lun log {short} --old-notes\n    \
             Put them back:           lun task edit {key} --notes \"$(lun log {short} --old-notes)\" --message \"revert notes to before {short}\"\n"
        ));
    }
    Ok(out.trim_end().to_string())
}

/// Show last N log entries across all entities.
fn log_last_n(app: &App, n: usize, oneline: bool) -> Result<String> {
    let logs = app.lun.list_all_logs()?;
    let entries: Vec<&LogEntry> = logs.iter().take(n).collect();

    if entries.is_empty() {
        return Ok("No logs found.".to_string());
    }

    let mut out = String::new();
    for entry in entries {
        if oneline {
            out.push_str(&format!("{}\n", log_oneline_line(entry)));
        } else {
            let lines = task_log_entry_lines(entry);
            for line in lines {
                out.push_str(&format!("{}\n", line));
            }
            out.push('\n');
        }
    }
    Ok(out.trim_end().to_string())
}

/// Show the Nth most recent log.
/// HEAD~1 = 2nd most recent, HEAD~2 = 3rd, etc.
fn log_head_n(app: &App, n: usize, oneline: bool) -> Result<String> {
    let logs = app.lun.list_all_logs()?;
    let entry = logs.iter().nth(n).ok_or_else(|| {
        DbError::new("not-found", format!("HEAD~{} is beyond the log history", n))
    })?;

    if oneline {
        return Ok(format!("{}", log_oneline_line(entry)));
    }

    let lines = task_log_entry_lines(entry);
    let mut out = String::new();
    for line in lines {
        out.push_str(&format!("{}\n", line));
    }
    Ok(out.trim_end().to_string())
}

/// Write a log entry for an entity.
fn log_write(app: &App, entity: &str, message: &str) -> Result<String> {
    let message = crate::db::normalize_log_message(message);
    let resolved = resolve_entity(&app.lun, entity)?;
    let (entity_type, entity_id, key) = match resolved {
        Entity::Project(p) => ("project", p.id, p.project_key),
        Entity::Task(t) => ("task", t.id, t.task_key),
    };

    let log_id = app.lun.insert_log(
        entity_type,
        entity_id,
        "me",
        "COMMIT",
        &message,
        "{}",
    )?;

    Ok(echo_message(
        format!("Log #{} committed to {}:", log_id, key),
        &message,
    ))
}

/// `head`, then the message: its first line after a space, the rest indented.
fn echo_message(head: String, message: &str) -> String {
    let mut out = head;
    for (i, line) in message.split('\n').enumerate() {
        let line = line.trim_end();
        if i == 0 {
            if !line.is_empty() {
                out.push(' ');
                out.push_str(line);
            }
        } else if line.is_empty() {
            out.push('\n');
        } else {
            out.push('\n');
            out.push_str("    ");
            out.push_str(line);
        }
    }
    out
}

/// `lun log <hash> --amend -m "<new text>"`: reword one entry. It keeps its
/// place, time and hash; the first wording stays on record and `lun log <hash>`
/// shows it. Repeat `-m` for paragraphs, like a write.
fn log_amend(app: &App, args: &[String]) -> Result<String> {
    let usage = || DbError::new("usage", "expected: lun log <hash> --amend -m \"new text\"");
    let mut hash: Option<&str> = None;
    let mut messages: Vec<&str> = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "-m" {
            messages.push(rest.next().ok_or_else(usage)?);
        } else if hash.is_none() && !arg.starts_with('-') {
            hash = Some(arg);
        } else {
            return Err(usage());
        }
    }
    let Some(hash) = hash else { return Err(usage()) };
    if messages.is_empty() {
        return Err(usage());
    }
    let (entry, changed) = app.lun.amend_log(hash, &messages.join("\n\n"), Some("me"))?;
    let key = app.lun.entity_key(&entry.entity_type, entry.entity_id)?;
    let short = short_hash(&entry.hash).unwrap_or("");
    if !changed {
        return Ok(format!("Log {short} on {key} already reads that way; nothing written."));
    }
    Ok(echo_message(format!("Log {short} on {key} now reads:"), &entry.message))
}

/// `lun tag`: names for log entries, the way `git tag` names commits.
///
/// - `lun tag [<project|task>]` lists them, newest entry first;
/// - `lun tag [-f] <name> <hash|project|task>` names an entry (a project or
///   task stands for the newest one `lun log` shows for it); `-f` moves a name
///   the card already uses;
/// - `lun tag -d <name> [<hash|project|task>]` takes a name off.
pub fn tag_command(app: &App, args: &[String]) -> Result<String> {
    let lun = &app.lun;
    let (mut force, mut delete) = (false, false);
    let mut words: Vec<&str> = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-f" | "--force" => force = true,
            "-d" | "--delete" => delete = true,
            flag if flag.starts_with('-') => {
                return Err(DbError::new("usage", format!("unexpected flag '{flag}' for lun tag")))
            }
            word => words.push(word),
        }
    }
    let place = |e: &LogEntry| -> Result<(String, String)> {
        let key = lun.entity_key(&e.entity_type, e.entity_id)?;
        Ok((short_hash(&e.hash).unwrap_or("").to_string(), key))
    };
    match (delete, force, words.as_slice()) {
        (false, false, []) => tag_list(lun, lun.list_all_logs()?),
        (false, false, [card]) => match entries_named(lun, card) {
            Ok(entries) => tag_list(lun, entries),
            // `git tag v1` tags HEAD; lun has no current card to take it from.
            Err(e) if e.kind() == "not-found" => Err(DbError::new(
                "not-found",
                format!("no project or task '{card}' to list; to add a tag: lun tag {card} <hash|project|task>"),
            )),
            Err(e) => Err(e),
        },
        (false, _, [name, target]) => {
            let entry = entries_named(lun, target)?.into_iter().next().ok_or_else(|| {
                DbError::new("not-found", format!("'{target}' has no log entry to tag"))
            })?;
            let from = lun.tag_log(&entry, name, force, None).map_err(|e| match e.kind() {
                "invalid" => DbError::new("invalid", format!("{} (lun tag -f moves it)", e.message())),
                _ => e,
            })?;
            let (hash, key) = place(&entry)?;
            let was = match &from {
                Some(old) => format!(" (was on {})", place(old)?.0),
                None => String::new(),
            };
            let message = entry.message.lines().next().unwrap_or("");
            Ok(format!("Tagged {hash} on {key} as '{name}'{was}: {message}"))
        }
        (true, false, [name]) | (true, false, [name, _]) => {
            let entries = match words.get(1) {
                Some(target) => entries_named(lun, target)?,
                None => lun.list_all_logs()?,
            };
            let entry = tagged_entry(lun, name, entries)?;
            lun.untag_log(&entry, name, None)?;
            let (hash, key) = place(&entry)?;
            Ok(format!("Deleted tag '{name}' (was on {hash} of {key})"))
        }
        _ => Err(DbError::new(
            "usage",
            "expected: lun tag [<project|task>] | lun tag [-f] <name> <hash|project|task> | lun tag -d <name> [<hash|project|task>]",
        )),
    }
}

/// The log entries `query` names: one by its hash, or the history `lun log`
/// shows for a project or task, newest first.
fn entries_named(lun: &Lun, query: &str) -> Result<Vec<LogEntry>> {
    if query.len() >= 4 && query.chars().all(|c| c.is_ascii_hexdigit()) {
        match lun.log_by_hash(query) {
            Err(e) if e.kind() == "not-found" => {}
            found => return found.map(|e| vec![e]),
        }
    }
    match resolve_entity(lun, query)? {
        Entity::Project(p) => lun.project_logs(p.id),
        Entity::Task(t) => lun.task_logs(t.id),
    }
}

/// The one entry of `entries` that holds the tag `name`. Cards can share a
/// name, so more than one is an error that lists them, not a guess.
fn tagged_entry(lun: &Lun, name: &str, mut entries: Vec<LogEntry>) -> Result<LogEntry> {
    entries.retain(|e| e.tags.iter().any(|t| t == name));
    match entries.len() {
        0 => Err(DbError::new("not-found", format!("no tag '{name}' (see `lun tag`)"))),
        1 => Ok(entries.remove(0)),
        n => {
            let mut places = Vec::new();
            for e in &entries {
                let key = lun.entity_key(&e.entity_type, e.entity_id)?;
                places.push(format!("{} on {key}", short_hash(&e.hash).unwrap_or("")));
            }
            Err(DbError::new(
                "ambiguous",
                format!("{n} cards have a tag '{name}', so use the hash: {}", places.join(", ")),
            ))
        }
    }
}

/// One row per tag: name, hash, card, date and the message's first line.
fn tag_list(lun: &Lun, entries: Vec<LogEntry>) -> Result<String> {
    let mut rows = Vec::new();
    for e in &entries {
        for name in &e.tags {
            rows.push(vec![
                name.clone(),
                short_hash(&e.hash).unwrap_or("").to_string(),
                lun.entity_key(&e.entity_type, e.entity_id)?,
                display_ts(&e.timestamp),
                e.message.lines().next().unwrap_or("").to_string(),
            ]);
        }
    }
    if rows.is_empty() {
        return Ok("No tags yet. Add one: lun tag <name> <hash|project|task>".to_string());
    }
    Ok(render_table(&["Tag", "Hash", "Card", "Date", "Message"], &rows))
}

/// `lun log <project|task>` — commit-style history, newest first.
pub fn log_view(app: &App, query: &str, oneline: bool) -> Result<String> {
    log_view_limited(app, query, oneline, None)
}

/// `lun log <project|task> [-N]` — like [`log_view`], keeping only the
/// `limit` newest entries when given.
pub fn log_view_limited(
    app: &App,
    query: &str,
    oneline: bool,
    limit: Option<usize>,
) -> Result<String> {
    let entity = resolve_entity(&app.lun, query)?;
    let entries: Vec<LogEntry> = match entity {
        Entity::Project(p) => {
            let mut all = app.lun.logs_for("project", p.id)?;
            all.extend(app.lun.logs_for_project(p.id)?);
            all.sort_by(|a, b| b.id.cmp(&a.id));
            all
        }
        Entity::Task(t) => app.lun.logs_for("task", t.id)?,
    };
    let entries: Vec<LogEntry> = match limit {
        Some(n) => entries.into_iter().take(n).collect(),
        None => entries,
    };
    if entries.is_empty() && limit.is_some() {
        return Ok("No logs found.".to_string());
    }

    let mut out = String::new();
    for e in &entries {
        if oneline {
            out.push_str(&format!("{}\n", log_oneline_line(e)));
        } else {
            let lines = task_view_entry_lines(e);
            for line in lines {
                out.push_str(&format!("{line}\n"));
            }
            out.push('\n');
        }
    }
    Ok(out.trim_end().to_string())
}

// ---------------------------------------------------------------------------
// Phase 4: attachments & links (Mac linking)
// ---------------------------------------------------------------------------

/// Where copied attachments live: `<root>/.lun/attachments/`.
pub fn attachments_root(root: &Path) -> PathBuf {
    root.join(".lun/attachments")
}

/// Copy `src` into `<root>/.lun/attachments/`, suffixing the file name
/// (`-2`, `-3`, ...) on collision. Returns the destination path.
/// `pub(crate)` so the TUI's drop/paste attach (Phase 7) reuses the exact
/// same collision-suffixed copy semantics.
pub(crate) fn copy_into_attachments(root: &Path, src: &Path) -> Result<PathBuf> {
    let dir = attachments_root(root);
    std::fs::create_dir_all(&dir)
        .map_err(|e| DbError::new("io", format!("creating {}: {e}", dir.display())))?;
    let name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| DbError::new("invalid", format!("'{}' has no file name", src.display())))?;
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (name[..i].to_string(), Some(name[i..].to_string())),
        _ => (name.clone(), None),
    };
    let mut dest = dir.join(&name);
    let mut n = 2;
    while dest.exists() {
        let suffixed = match &ext {
            Some(e) => format!("{stem}-{n}{e}"),
            None => format!("{stem}-{n}"),
        };
        dest = dir.join(suffixed);
        n += 1;
    }
    std::fs::copy(src, &dest).map_err(|e| {
        DbError::new(
            "io",
            format!("copying {} to {}: {e}", src.display(), dest.display()),
        )
    })?;
    Ok(dest)
}

fn resolve_attachment_target(
    app: &App,
    kind: &str,
    query: &str,
) -> Result<(AttachmentTarget, String)> {
    match kind {
        "task" => {
            let task = resolve_task(&app.lun, query)?;
            Ok((AttachmentTarget::Task(task.id), task.task_key))
        }
        "project" => {
            let project = resolve_project(&app.lun, query)?;
            Ok((AttachmentTarget::Project(project.id), project.project_key))
        }
        _ => Err(DbError::new("usage", "expected <task|project> target")),
    }
}

fn validate_open_target(target: &str) -> Result<()> {
    if target.trim().is_empty() {
        return Err(DbError::new("usage", "open target must not be empty"));
    }
    if target.chars().any(|c| c.is_control()) {
        return Err(DbError::new(
            "invalid",
            "open target contains control characters",
        ));
    }
    Ok(())
}

/// The platform's "open this URI with its default handler" command:
/// `open` on macOS, `xdg-open` on Linux. `LUN_OPEN_BIN` overrides both.
#[cfg(target_os = "macos")]
const DEFAULT_OPENER: &str = "open";
#[cfg(target_os = "linux")]
const DEFAULT_OPENER: &str = "xdg-open";

/// The account whose desktop the OS opener shows things on, when the
/// platform can say. On macOS that is the owner of `/dev/console`: the
/// account logged in at the screen (with fast user switching, the active
/// one). `open` run by any other account launches in that account's own
/// login session, out of sight, or nowhere. Linux has no single owner to
/// ask, so the TUI relies on its terminal-owner and SSH checks there.
#[cfg(target_os = "macos")]
pub fn screen_owner_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/dev/console").ok().map(|m| m.uid())
}
#[cfg(target_os = "linux")]
pub fn screen_owner_uid() -> Option<u32> {
    None
}

pub fn open_target(target: &str) -> Result<()> {
    validate_open_target(target)?;
    let opener = std::env::var("LUN_OPEN_BIN").unwrap_or_else(|_| DEFAULT_OPENER.to_string());
    let status = Command::new(&opener)
        .arg(target)
        .status()
        .map_err(|e| DbError::new("io", format!("spawning `{opener}`: {e}")))?;
    if !status.success() {
        return Err(DbError::new(
            "io",
            format!("`{opener} {target}` exited with {status}"),
        ));
    }
    Ok(())
}

fn find_attachment(app: &App, kind: &str, query: &str, needle: &str) -> Result<Attachment> {
    let attachments = match kind {
        "task" => app
            .lun
            .attachments_for_task(resolve_task(&app.lun, query)?.id)?,
        "project" => app
            .lun
            .attachments_for_project(resolve_project(&app.lun, query)?.id)?,
        _ => {
            return Err(DbError::new(
                "usage",
                "expected: lun attach <task|project> ...",
            ))
        }
    };
    let matches: Vec<Attachment> = attachments
        .into_iter()
        .filter(|a| a.filename == needle.trim() || a.id.to_string() == needle.trim())
        .collect();
    match matches.as_slice() {
        [attachment] => Ok(attachment.clone()),
        [] => Err(DbError::new(
            "not-found",
            format!("no attachment '{needle}' on {kind} '{query}'"),
        )),
        many => Err(DbError::new(
            "ambiguous",
            format!("ambiguous attachment '{needle}': {} matches", many.len()),
        )),
    }
}

/// `lun attach task <key|title> /path/to/file`.
///
/// Files inside `root` are copied into `.lun/attachments/`; files OUTSIDE
/// `root` require `y` at the confirmation prompt (anything else aborts) and
/// are recorded by absolute path without copying.
pub fn attach_file(
    app: &App,
    root: &Path,
    task_query: &str,
    file_path: &str,
    stdin: &mut dyn BufRead,
) -> Result<String> {
    attach_entity_file(app, root, "task", task_query, file_path, stdin)
}

pub fn attach_entity_file(
    app: &App,
    root: &Path,
    kind: &str,
    task_query: &str,
    file_path: &str,
    stdin: &mut dyn BufRead,
) -> Result<String> {
    let (target, key) = resolve_attachment_target(app, kind, task_query)?;
    let src = Path::new(file_path);
    if !src.is_file() {
        return Err(DbError::new(
            "not-found",
            format!("no such file: {} (expected a path to a file)", file_path),
        ));
    }

    let inside = std::path::absolute(src)
        .ok()
        .zip(std::path::absolute(root).ok())
        .map(|(s, r)| s.starts_with(&r))
        .unwrap_or(false);

    let stored = if inside {
        copy_into_attachments(root, src)?
    } else {
        let answer = read_prompt(
            stdin,
            "This path is outside the current repo. Link anyway? [y/N] ",
        )?;
        if !matches!(answer.to_lowercase().as_str(), "y" | "yes") {
            return Err(DbError::new(
                "declined",
                format!(
                    "not attached: '{}' is outside {} (answer 'y' to link it by path anyway)",
                    file_path,
                    root.display()
                ),
            ));
        }
        std::path::absolute(src).map_err(|e| DbError::new("io", format!("resolving path: {e}")))?
    };

    let filename = stored
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    app.lun.add_attachment_to(
        target,
        &filename,
        stored.to_str().unwrap_or_default(),
        None,
        None,
    )?;
    Ok(format!(
        "Attached {} to {} (stored: {})",
        filename,
        key,
        stored.display()
    ))
}

/// `lun link <task|project> <key|title> "<label>" "<uri>"`.
pub fn add_link_command(
    app: &App,
    kind: &str,
    query: &str,
    label: &str,
    uri: &str,
) -> Result<String> {
    if label.trim().is_empty() {
        return Err(DbError::new("usage", "link label must not be empty"));
    }
    if uri.trim().is_empty() {
        return Err(DbError::new("usage", "link URI must not be empty"));
    }
    let (target, label2) = match kind {
        "task" => {
            let t = resolve_task(&app.lun, query)?;
            (LinkTarget::Task(t.id), format!("task {}", t.task_key))
        }
        "project" => {
            let p = resolve_project(&app.lun, query)?;
            (
                LinkTarget::Project(p.id),
                format!("project {} [{}]", p.name, p.project_key),
            )
        }
        _ => {
            return Err(DbError::new(
                "usage",
                "expected: lun link <task|project> <key|title> \"<label>\" \"<uri>\"",
            ))
        }
    };
    app.lun.add_link(target, label, uri, None, None)?;
    Ok(format!("Linked {label} to {label2}: {uri}"))
}

/// Delete a link by its DB ID. Mirrors the UI `dd` action.
pub fn delete_link_command(app: &App, kind: &str, query: &str, id_str: &str) -> Result<String> {
    match kind {
        "task" => {
            let _ = resolve_task(&app.lun, query)?;
        }
        "project" => {
            let _ = resolve_project(&app.lun, query)?;
        }
        _ => {
            return Err(DbError::new("usage", "link delete: kind must be 'task' or 'project'"));
        }
    }
    let id: i64 = id_str
        .parse()
        .map_err(|_| DbError::new("usage", "link delete: ID must be an integer"))?;
    let link = app.lun.delete_link(id, None)?;
    Ok(format!("Deleted link \"{}\" ({})", link.label, link.uri))
}

/// Restore the most recently deleted link for a task or project. Mirrors the UI `u` action.
pub fn restore_link_command(app: &App, kind: &str, query: &str) -> Result<String> {
    let target = match kind {
        "task" => {
            let t = resolve_task(&app.lun, query)?;
            LinkTarget::Task(t.id)
        }
        "project" => {
            let p = resolve_project(&app.lun, query)?;
            LinkTarget::Project(p.id)
        }
        _ => return Err(DbError::new("usage", "link restore: kind must be 'task' or 'project'")),
    };
    match app.lun.restore_last_link(target, None)? {
        Some(link) => Ok(format!("Restored link \"{}\" ({})", link.label, link.uri)),
        None => Err(DbError::new("not-found", "no deleted link to restore")),
    }
}

/// `lun unlink <task|project> <key|title> <label|uri> [--all]`: remove the link(s)
/// whose label or uri is exactly `needle`. Undo with `lun link restore`.
pub fn unlink_command(app: &App, args: &[String]) -> Result<String> {
    let usage = "expected: lun unlink <task|project> <key|title> <label|uri> [--all]";
    let mut all = false;
    let mut positional: Vec<String> = Vec::new();
    for a in args {
        match a.as_str() {
            "--all" => all = true,
            other if other.starts_with('-') => {
                return Err(DbError::new(
                    "usage",
                    format!("unexpected flag '{other}' for lun unlink"),
                ))
            }
            other => positional.push(other.to_string()),
        }
    }
    let [kind, query, needle] = positional.as_slice() else {
        return Err(DbError::new("usage", usage));
    };
    let (target, key) = match kind.as_str() {
        "task" => {
            let t = resolve_task(&app.lun, query)?;
            (LinkTarget::Task(t.id), t.task_key)
        }
        "project" => {
            let p = resolve_project(&app.lun, query)?;
            (LinkTarget::Project(p.id), p.project_key)
        }
        _ => return Err(DbError::new("usage", "unlink: kind must be 'task' or 'project'")),
    };
    let removed = app.lun.delete_links_matching(target, needle, all, None)?;
    let undo = format!("undo: lun link restore {kind} {key} (newest removed comes back first)");
    match removed.as_slice() {
        [one] => Ok(format!(
            "Unlinked \"{}\" ({}) from {key}\n{undo}",
            one.label, one.uri
        )),
        many => {
            let mut out = format!("Unlinked {} links from {key}:", many.len());
            for l in many {
                out.push_str(&format!("\n  \"{}\" ({})", l.label, l.uri));
            }
            out.push('\n');
            out.push_str(&undo);
            Ok(out)
        }
    }
}

/// Look up a link by label on a task or project; returns the URI.
pub fn resolve_link(app: &App, kind: &str, query: &str, label: &str) -> Result<String> {
    let links = match kind {
        "task" => app.lun.links_for_task(resolve_task(&app.lun, query)?.id)?,
        "project" => app
            .lun
            .links_for_project(resolve_project(&app.lun, query)?.id)?,
        _ => {
            return Err(DbError::new(
                "usage",
                "expected: lun open-link <task|project> <key|title> <label>",
            ))
        }
    };
    let matches: Vec<Link> = links
        .into_iter()
        .filter(|l| l.label == label.trim())
        .collect();
    match matches.as_slice() {
        [l] => Ok(l.uri.clone()),
        [] => Err(DbError::new(
            "not-found",
            format!("no link labeled '{label}' on {kind} '{query}' (see `lun task {query}`)"),
        )),
        many => Err(DbError::new(
            "ambiguous",
            format!(
                "ambiguous link '{label}' on {kind} '{query}': {} entries",
                many.len()
            ),
        )),
    }
}

/// `lun open-link <task|project> <key|title> <label>` — resolve the link and
/// hand the URI to the system opener.
pub fn open_link(app: &App, kind: &str, query: &str, label: &str) -> Result<String> {
    let uri = resolve_link(app, kind, query, label)?;
    open_target(&uri)?;
    Ok(format!("Opened: {uri}"))
}

/// `lun open-uri <uri> [--on task|project <key|title>]` — hand an arbitrary
/// URI to the system opener (Phase 8: the nvim plugin's ⌘⇧L goes through this,
/// so the open path — and the optional LINK_OPENED log — live in lun, not
/// in the plugin).
///
/// With `--on <kind> <key|title>`, a `LINK_OPENED` log entry is written on
/// that entity (message `open link "<uri>"`, details `{"uri": ...}`).
pub fn open_uri(app: &App, args: &[String]) -> Result<String> {
    let mut uri: Option<&str> = None;
    let mut on: Option<(String, String)> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--on" => {
                let kind = args
                    .get(i + 1)
                    .ok_or_else(|| DbError::new("usage", "`--on` needs <task|project>"))?
                    .clone();
                if kind != "task" && kind != "project" {
                    return Err(DbError::new(
                        "usage",
                        format!("invalid --on kind '{kind}' (expected task or project)"),
                    ));
                }
                let q = args.get(i + 2).ok_or_else(|| {
                    DbError::new("usage", "`--on <task|project>` needs a <key|title>")
                })?;
                on = Some((kind, q.clone()));
                i += 3;
            }
            other if uri.is_none() => {
                uri = Some(other);
                i += 1;
            }
            other => {
                return Err(DbError::new(
                    "usage",
                    format!("unexpected argument '{other}' (expected: lun open-uri <uri> [--on <task|project> <key|title>])"),
                ));
            }
        }
    }
    let Some(uri) = uri else {
        return Err(DbError::new(
            "usage",
            "expected: lun open-uri <uri> [--on <task|project> <key|title>]",
        ));
    };

    open_target(uri)?;

    match on {
        Some((kind, q)) => {
            let (entity_type, entity_id, key) = match kind.as_str() {
                "task" => {
                    let t = resolve_task(&app.lun, &q)?;
                    ("task", t.id, t.task_key)
                }
                "project" => {
                    let p = resolve_project(&app.lun, &q)?;
                    ("project", p.id, p.project_key)
                }
                _ => unreachable!("kind validated above"),
            };
            app.lun.log(
                entity_type,
                entity_id,
                "LINK_OPENED",
                &format!("open link \"{uri}\""),
                &format!("{{\"uri\": \"{uri}\"}}"),
                None,
            )?;
            Ok(format!("Opened: {uri} (logged LINK_OPENED on {key})"))
        }
        None => Ok(format!("Opened: {uri}")),
    }
}

pub fn list_attachments(app: &App, kind: &str, query: &str) -> Result<String> {
    let (label, attachments) = match kind {
        "task" => {
            let task = resolve_task(&app.lun, query)?;
            (task.task_key, app.lun.attachments_for_task(task.id)?)
        }
        "project" => {
            let project = resolve_project(&app.lun, query)?;
            (
                project.project_key,
                app.lun.attachments_for_project(project.id)?,
            )
        }
        _ => {
            return Err(DbError::new(
                "usage",
                "expected: lun attach ls <task|project> <key|title>",
            ))
        }
    };
    let mut out = format!(
        "Attachments for {label}\n{}\n",
        "=".repeat(16 + label.len())
    );
    if attachments.is_empty() {
        out.push_str("- (none)");
        return Ok(out);
    }
    for attachment in attachments {
        out.push_str(&format!(
            "- [{}] {} ({})\n",
            attachment.id, attachment.filename, attachment.stored_path
        ));
    }
    Ok(out.trim_end().to_string())
}

pub fn remove_attachment_command(
    app: &App,
    kind: &str,
    query: &str,
    needle: &str,
) -> Result<String> {
    let attachment = find_attachment(app, kind, query, needle)?;
    let removed = app.lun.remove_attachment(attachment.id, None, None)?;
    let stored_path = Path::new(&removed.stored_path);
    let managed_copy = removed.stored_path.contains("/.lun/attachments/")
        || removed.stored_path.starts_with(".lun/attachments/");
    if managed_copy || stored_path.starts_with(attachments_root(Path::new("."))) {
        let _ = std::fs::remove_file(&removed.stored_path);
    }
    Ok(format!(
        "Removed attachment {} ({})",
        removed.filename, removed.stored_path
    ))
}

pub fn open_attachment_command(app: &App, kind: &str, query: &str, needle: &str) -> Result<String> {
    let attachment = find_attachment(app, kind, query, needle)?;
    open_target(&attachment.stored_path)?;
    Ok(format!("Opened: {}", attachment.stored_path))
}

fn parse_sort(value: &str) -> Result<TaskSort> {
    match value {
        "key" => Ok(TaskSort::Key),
        "title" => Ok(TaskSort::Title),
        "status" => Ok(TaskSort::Status),
        "priority" => Ok(TaskSort::Priority),
        "updated" => Ok(TaskSort::Updated),
        other => Err(DbError::new(
            "usage",
            format!("invalid --sort '{other}' (expected key, title, status, priority, updated)"),
        )),
    }
}

pub(crate) fn parse_list_spec(app: &App, args: &[String]) -> Result<TaskListSpec> {
    let mut spec = TaskListSpec::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--all" => {
                spec.include_archived = true;
                i += 1;
            }
            "--project" => {
                let q = args
                    .get(i + 1)
                    .ok_or_else(|| DbError::new("usage", "--project needs a value"))?;
                spec.project_id = Some(resolve_project(&app.lun, q)?.id);
                i += 2;
            }
            "--status" => {
                spec.status = Some(
                    args.get(i + 1)
                        .ok_or_else(|| DbError::new("usage", "--status needs a value"))?
                        .clone(),
                );
                i += 2;
            }
            "--priority" => {
                spec.priority = Some(
                    args.get(i + 1)
                        .ok_or_else(|| DbError::new("usage", "--priority needs a value"))?
                        .clone(),
                );
                i += 2;
            }
            "--assignee" => {
                spec.assignee = Some(
                    args.get(i + 1)
                        .ok_or_else(|| DbError::new("usage", "--assignee needs a value"))?
                        .clone(),
                );
                i += 2;
            }
            "--scope" => {
                spec.scope = Some(
                    args.get(i + 1)
                        .ok_or_else(|| DbError::new("usage", "--scope needs a value"))?
                        .clone(),
                );
                i += 2;
            }
            "--sort" => {
                spec.sort = parse_sort(
                    args.get(i + 1)
                        .ok_or_else(|| DbError::new("usage", "--sort needs a value"))?,
                )?;
                i += 2;
            }
            other => {
                return Err(DbError::new(
                    "usage",
                    format!("unexpected argument '{other}' (expected task ls filters)"),
                ))
            }
        }
    }
    Ok(spec)
}

pub fn task_list(app: &App, args: &[String]) -> Result<String> {
    let spec = parse_list_spec(app, args)?;
    let tasks = app.lun.list_tasks_with(&spec)?;
    let rows: Vec<Vec<String>> = tasks.iter().map(|t| task_row(&app.lun, t, true)).collect();
    let mut out = String::new();
    out.push_str("Tasks\n=====\n\n");
    out.push_str(&render_table(
        &[
            "ID", "Project", "Title", "Status", "Priority", "Assignee", "Branch",
        ],
        &rows,
    ));
    if !tasks.is_empty() {
        out.push('\n');
    }
    out.push_str(&format!("\nTotal: {}", tasks.len()));
    Ok(out)
}

pub fn task_edit(
    app: &App,
    query: &str,
    args: &[String],
    stdin: &mut dyn BufRead,
) -> Result<String> {
    let task = resolve_task(&app.lun, query)?;
    let mut spec = TaskUpdateSpec::default();
    let mut explicit_message: Option<String> = None;
    let mut append_notes: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        let value = |i: usize, flag: &str, args: &[String]| {
            args.get(i + 1)
                .cloned()
                .ok_or_else(|| DbError::new("usage", format!("{flag} needs a value")))
        };
        match args[i].as_str() {
            "--title" => {
                spec.title = Some(value(i, "--title", args)?);
                i += 2;
            }
            "--project" => {
                spec.project_id =
                    Some(resolve_project(&app.lun, &value(i, "--project", args)?)?.id);
                i += 2;
            }
            "--status" => {
                spec.status = Some(value(i, "--status", args)?);
                i += 2;
            }
            "--priority" => {
                spec.priority = Some(value(i, "--priority", args)?);
                i += 2;
            }
            "--assignee" => {
                let value = value(i, "--assignee", args)?;
                spec.assignee = Some(if value == "none" { None } else { Some(value) });
                i += 2;
            }
            "--branch" => {
                let value = value(i, "--branch", args)?;
                spec.branch = Some(if value == "none" { None } else { Some(value) });
                i += 2;
            }
            "--labels" => {
                let value = value(i, "--labels", args)?;
                spec.labels = Some(if value == "none" {
                    "[]".to_string()
                } else {
                    let labels: Vec<String> = value
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(|s| format!("\"{}\"", s))
                        .collect();
                    format!("[{}]", labels.join(", "))
                });
                i += 2;
            }
            "--notes" => {
                spec.notes = Some(value(i, "--notes", args)?);
                i += 2;
            }
            "--append-notes" => {
                append_notes = Some(value(i, "--append-notes", args)?);
                i += 2;
            }
            "--scope" => {
                let value = value(i, "--scope", args)?;
                spec.scope = Some(if value == "none" { None } else { Some(value) });
                i += 2;
            }
            "--message" => {
                explicit_message = Some(value(i, "--message", args)?);
                i += 2;
            }
            other => {
                return Err(DbError::new(
                    "usage",
                    format!("unexpected flag '{other}' for task edit"),
                ))
            }
        }
    }
    if let Some(extra) = append_notes {
        if spec.notes.is_some() {
            return Err(DbError::new("usage", "use either --notes or --append-notes, not both"));
        }
        spec.notes = Some(if task.notes.trim().is_empty() {
            extra
        } else {
            format!("{}\n\n{}", task.notes.trim_end(), extra)
        });
    }
    let default_message = Lun::default_edit_message(&task, &spec);
    spec.message = Some(read_commit_message_with_optional_override(
        stdin,
        explicit_message,
        &default_message,
    )?);
    let updated = app.lun.update_task(task.id, spec)?;
    Ok(format!(
        "Updated {}: {} [{} / {}]",
        updated.task_key, updated.title, updated.status, updated.priority
    ))
}

pub fn task_complete(app: &App, query: &str, stdin: &mut dyn BufRead) -> Result<String> {
    let task = resolve_task(&app.lun, query)?;
    let default = format!("complete {}", task.task_key);
    let message = read_commit_message(stdin, &default)?;
    let updated = app.lun.complete_task(task.id, Some(&message), None)?;
    Ok(format!(
        "Completed {} ({})\nCommitted: {}",
        updated.task_key, updated.title, message
    ))
}

pub fn task_reopen(
    app: &App,
    query: &str,
    args: &[String],
    stdin: &mut dyn BufRead,
) -> Result<String> {
    let task = resolve_task(&app.lun, query)?;
    let mut status: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--status" => {
                let raw = args
                    .get(i + 1)
                    .ok_or_else(|| DbError::new("usage", "--status needs a value"))?;
                status = Some(resolve_task_status(raw).ok_or_else(|| {
                    DbError::new(
                        "invalid",
                        format!("invalid status '{raw}' (expected {})", task_status_list()),
                    )
                })?);
                i += 2;
            }
            other => {
                return Err(DbError::new(
                    "usage",
                    format!("unexpected argument '{other}' for task reopen"),
                ))
            }
        }
    }
    let target = status.as_deref().unwrap_or(DEFAULT_TASK_STATUS);
    let default = format!("reopen {} to {}", task.task_key, target);
    let message = read_commit_message(stdin, &default)?;
    let updated = app
        .lun
        .reopen_task(task.id, Some(target), Some(&message), None)?;
    Ok(format!(
        "Reopened {} ({})\nCommitted: {}",
        updated.task_key, updated.title, message
    ))
}

pub fn task_archive(app: &App, query: &str, stdin: &mut dyn BufRead) -> Result<String> {
    let task = resolve_task(&app.lun, query)?;
    let default = format!("archive {}", task.task_key);
    let message = read_commit_message(stdin, &default)?;
    let updated = app.lun.archive_task(task.id, Some(&message), None)?;
    Ok(format!(
        "Archived {} ({})\nCommitted: {}",
        updated.task_key, updated.title, message
    ))
}

/// `lun task unarchive <task>`: bring an archived task back onto the board
/// (the counterpart of `task archive`; `task ls --all` lists archived tasks).
pub fn task_unarchive(
    app: &App,
    query: &str,
    args: &[String],
    stdin: &mut dyn BufRead,
) -> Result<String> {
    let (rest, explicit) = parse_message_flag(args)?;
    if let Some(extra) = rest.first() {
        return Err(DbError::new(
            "usage",
            format!("unexpected argument '{extra}' for task unarchive"),
        ));
    }
    let task = resolve_task(&app.lun, query)?;
    if task.archived_at.is_none() {
        return Ok(format!("{} is not archived", task.task_key));
    }
    let default = format!("unarchive {}", task.task_key);
    let message = read_commit_message_with_optional_override(stdin, explicit, &default)?;
    let updated = app
        .lun
        .unarchive_task_with_message(task.id, Some(&message), None)?;
    Ok(format!(
        "Unarchived {} ({})\nCommitted: {}",
        updated.task_key, updated.title, message
    ))
}

pub fn task_set_status(
    app: &App,
    query: &str,
    status: &str,
    message: Option<String>,
    stdin: &mut dyn BufRead,
) -> Result<String> {
    let task = resolve_task(&app.lun, query)?;
    let status = resolve_task_status(status).ok_or_else(|| {
        DbError::new(
            "invalid",
            format!("invalid status '{status}' (expected {})", task_status_list()),
        )
    })?;
    let default_message = format!("set {} status to {}", task.task_key, status);
    let message = read_commit_message_with_optional_override(stdin, message, &default_message)?;
    let updated = app.lun.update_task(
        task.id,
        TaskUpdateSpec {
            status: Some(status.clone()),
            message: Some(message.clone()),
            ..Default::default()
        },
    )?;
    Ok(format!(
        "Updated {}: status -> {}\nCommitted: {}",
        updated.task_key, status, message
    ))
}

pub fn create_project_command(
    app: &App,
    name: &str,
    status: Option<&str>,
    message: Option<String>,
    stdin: &mut dyn BufRead,
) -> Result<String> {
    if name.trim().is_empty() {
        return Err(DbError::new("usage", "project name must not be empty"));
    }
    let resolved_status = status
        .map(|s| {
            resolve_project_status(s).ok_or_else(|| {
                DbError::new(
                    "invalid",
                    format!("invalid project status '{s}' (expected active or inactive)"),
                )
            })
        })
        .transpose()?
        .unwrap_or_else(|| "active".to_string());
    let default_message = format!("create project \"{}\"", name.trim());
    let commit = read_commit_message_with_optional_override(stdin, message, &default_message)?;
    let project = app.lun.create_project(crate::db::ProjectSpec {
        name: name.trim().to_string(),
        status: Some(resolved_status),
        message: Some(commit.clone()),
        user: None,
    })?;
    Ok(format!(
        "Created project {} [{}]\nCommitted: {}",
        project.name, project.project_key, commit
    ))
}

pub fn project_set_status(
    app: &App,
    query: &str,
    status: &str,
    message: Option<String>,
    stdin: &mut dyn BufRead,
) -> Result<String> {
    let project = resolve_project(&app.lun, query)?;
    let resolved_status = resolve_project_status(status).ok_or_else(|| {
        DbError::new(
            "invalid",
            format!("invalid project status '{status}' (expected active or inactive)"),
        )
    })?;
    let default_message = format!("set {} status to {}", project.project_key, resolved_status);
    let commit = read_commit_message_with_optional_override(stdin, message, &default_message)?;
    let updated =
        app.lun
            .update_project_status(project.id, &resolved_status, Some(&commit), None)?;
    Ok(format!(
        "Updated project {} [{}]: status -> {}\nCommitted: {}",
        updated.name, updated.project_key, updated.status, commit
    ))
}

/// Remove attachment copies the board manages (under `<board>/.lun/attachments/`)
/// from disk after their rows were deleted. A file that was only linked by
/// path is never touched.
fn remove_managed_attachments(root: Option<&Path>, paths: &[String]) {
    let base = root
        .map(Path::to_path_buf)
        .or_else(|| crate::root::from_cwd().ok().map(|(r, _)| r));
    let Some(base) = base else { return };
    let managed = attachments_root(&base);
    for p in paths {
        let path = Path::new(p);
        let abs = if path.is_absolute() { path.to_path_buf() } else { base.join(path) };
        if abs.starts_with(&managed) {
            let _ = std::fs::remove_file(&abs);
        }
    }
}

/// `lun rm task <key|title> [--yes] [--message M]`: permanently delete a
/// task and everything attached to it (history, links, attachments, PRs).
/// Not the same as `lun task archive`, which only hides it.
pub fn rm_task_command(
    app: &App,
    args: &[String],
    stdin: &mut dyn BufRead,
    root: Option<&Path>,
) -> Result<String> {
    let usage = "expected: lun rm task <key|title> [--yes] [--message \"...\"]";
    let (rest, message) = parse_message_flag(args)?;
    let mut query: Option<String> = None;
    let mut yes = false;
    for a in &rest {
        match a.as_str() {
            "--yes" | "-y" => yes = true,
            other if other.starts_with('-') => {
                return Err(DbError::new(
                    "usage",
                    format!("unexpected flag '{other}' for lun rm task"),
                ))
            }
            other => {
                if query.is_some() {
                    return Err(DbError::new(
                        "usage",
                        format!("unexpected argument '{other}' (quote titles with spaces)"),
                    ));
                }
                query = Some(other.to_string());
            }
        }
    }
    let query = query.ok_or_else(|| DbError::new("usage", usage))?;
    let task = resolve_task(&app.lun, &query)?;
    if !yes {
        let answer = read_prompt(
            stdin,
            &format!(
                "Permanently delete task {} ({})? This cannot be undone. [y/N] ",
                task.task_key, task.title
            ),
        )?;
        if !matches!(answer.to_lowercase().as_str(), "y" | "yes") {
            return Err(DbError::new(
                "declined",
                format!(
                    "not deleted: {} (pass --yes to skip the prompt; `lun task archive` hides it instead)",
                    task.task_key
                ),
            ));
        }
    }
    let default_message = format!("delete task {} \"{}\"", task.task_key, task.title);
    let commit = read_commit_message_with_optional_override(stdin, message, &default_message)?;
    let done: TaskDeleted = app.lun.delete_task(task.id, Some(&commit), None)?;
    remove_managed_attachments(root, &done.attachment_paths);
    let mut out = format!("Deleted task {} ({})", done.task.task_key, done.task.title);
    let mut extra: Vec<String> = Vec::new();
    for (n, what) in [
        (done.log_entries, "log entries"),
        (done.links, "links"),
        (done.attachments, "attachments"),
        (done.prs, "PRs"),
    ] {
        if n > 0 {
            extra.push(format!("{n} {what}"));
        }
    }
    if !extra.is_empty() {
        out.push_str(&format!("\nAlso removed: {}", extra.join(", ")));
    }
    out.push_str(&format!("\nCommitted: {commit}"));
    Ok(out)
}

/// `lun rm proj <name|P-xxxx> [--move-to <project> | --cascade] [--yes] [--message M]`.
///
/// A project with tasks is refused unless `--move-to` or `--cascade` says
/// what to do with them. Without `--yes` the command asks `[y/N]` first.
pub fn rm_project_command(
    app: &App,
    args: &[String],
    stdin: &mut dyn BufRead,
    root: Option<&Path>,
) -> Result<String> {
    let (rest, message) = parse_message_flag(args)?;
    let mut query: Option<String> = None;
    let mut move_to: Option<String> = None;
    let mut cascade = false;
    let mut yes = false;
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--move-to" => {
                move_to = Some(
                    rest.get(i + 1)
                        .ok_or_else(|| DbError::new("usage", "--move-to needs a project"))?
                        .clone(),
                );
                i += 2;
            }
            "--cascade" => {
                cascade = true;
                i += 1;
            }
            "--yes" | "-y" => {
                yes = true;
                i += 1;
            }
            other if other.starts_with('-') => {
                return Err(DbError::new(
                    "usage",
                    format!("unexpected flag '{other}' for lun rm proj"),
                ))
            }
            other => {
                if query.is_some() {
                    return Err(DbError::new(
                        "usage",
                        format!("unexpected argument '{other}' (quote project names with spaces)"),
                    ));
                }
                query = Some(other.to_string());
                i += 1;
            }
        }
    }
    let usage = "expected: lun rm proj <name|P-xxxx> [--move-to <project> | --cascade] [--yes] [--message \"...\"]";
    let query = query.ok_or_else(|| DbError::new("usage", usage))?;
    if cascade && move_to.is_some() {
        return Err(DbError::new(
            "usage",
            "--move-to and --cascade are mutually exclusive",
        ));
    }
    let project = resolve_project(&app.lun, &query)?;
    if project.project_key == "P-000" {
        return Err(DbError::new(
            "invalid",
            "P-000 Unassigned is the board's default project and cannot be deleted",
        ));
    }
    let n_tasks = app.lun.project_task_count(project.id)?;
    let mode = if let Some(target_q) = &move_to {
        let target = resolve_project(&app.lun, target_q)?;
        if target.id == project.id {
            return Err(DbError::new(
                "invalid",
                "--move-to must be a different project than the one being deleted",
            ));
        }
        ProjectDeleteMode::MoveTo(target.id)
    } else if cascade {
        ProjectDeleteMode::Cascade
    } else {
        ProjectDeleteMode::RefuseIfNotEmpty
    };
    // Refuse before prompting, so the error is the first thing seen.
    if n_tasks > 0 && mode == ProjectDeleteMode::RefuseIfNotEmpty {
        return Err(DbError::new(
            "invalid",
            format!(
                "project {} [{}] still has {} task{}: pass --move-to <project> to move them, or --cascade to delete them too",
                project.name,
                project.project_key,
                n_tasks,
                if n_tasks == 1 { "" } else { "s" }
            ),
        ));
    }
    if !yes {
        let what = match &mode {
            ProjectDeleteMode::Cascade => format!(" and its {n_tasks} task(s) (permanent)"),
            ProjectDeleteMode::MoveTo(_) => format!(" (its {n_tasks} task(s) move to {})", move_to.as_deref().unwrap_or("")),
            ProjectDeleteMode::RefuseIfNotEmpty => String::new(),
        };
        let answer = read_prompt(
            stdin,
            &format!(
                "Delete project {} [{}]{what}? [y/N] ",
                project.name, project.project_key
            ),
        )?;
        if !matches!(answer.to_lowercase().as_str(), "y" | "yes") {
            return Err(DbError::new(
                "declined",
                format!("not deleted: {} [{}] (pass --yes to skip the prompt)", project.name, project.project_key),
            ));
        }
    }
    let default_message = format!("delete project \"{}\" ({})", project.name, project.project_key);
    let commit = read_commit_message_with_optional_override(stdin, message, &default_message)?;
    let done = app
        .lun
        .delete_project(project.id, mode, Some(&commit), None)?;
    remove_managed_attachments(root, &done.attachment_paths);
    let mut out = format!(
        "Deleted project {} [{}]",
        done.project.name, done.project.project_key
    );
    if let Some(t) = &done.moved_to {
        out.push_str(&format!(
            "\nMoved {} task{} to {} [{}]",
            done.tasks_moved,
            if done.tasks_moved == 1 { "" } else { "s" },
            t.name,
            t.project_key
        ));
    }
    if done.tasks_deleted > 0 {
        out.push_str(&format!(
            "\nDeleted {} task{}",
            done.tasks_deleted,
            if done.tasks_deleted == 1 { "" } else { "s" }
        ));
    }
    out.push_str(&format!("\nCommitted: {commit}"));
    Ok(out)
}

pub fn move_task(
    app: &App,
    task_query: &str,
    project_query: &str,
    message: Option<String>,
    stdin: &mut dyn BufRead,
) -> Result<String> {
    let task = resolve_task(&app.lun, task_query)?;
    let source_project = app.lun.project_name_for_task(&task);
    let target_project = resolve_project(&app.lun, project_query)?;
    if task.project_id == Some(target_project.id) {
        return Ok(format!(
            "{} already in {}",
            task.task_key, target_project.name
        ));
    }
    let default_message = format!(
        "Moved task from \"{}\" to \"{}\"",
        source_project, target_project.name
    );
    let commit = read_commit_message_with_optional_override(stdin, message, &default_message)?;
    app.lun.update_task(
        task.id,
        TaskUpdateSpec {
            project_id: Some(target_project.id),
            message: Some(commit.clone()),
            ..Default::default()
        },
    )?;
    Ok(format!(
        "Moved {} from {} to {}\nCommitted: {}",
        task.task_key, source_project, target_project.name, commit
    ))
}

// ---------------------------------------------------------------------------
// Interactive task creation
// ---------------------------------------------------------------------------

fn read_prompt(stdin: &mut dyn BufRead, label: &str) -> Result<String> {
    eprint!("{label}");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    stdin
        .read_line(&mut line)
        .map_err(|e| DbError::new("io", format!("reading prompt input: {e}")))?;
    Ok(line.trim().to_string())
}

fn valid_project_status(s: &str) -> bool {
    matches!(s, "active" | "inactive")
}

fn valid_priority(s: &str) -> bool {
    matches!(s, "low" | "med" | "high")
}

/// Resolve a typed task status (v9 names, or the pre-v9 aliases `todo`,
/// `doing`, `follow-up`, `blocked`, `done`) to a v9 status.
fn resolve_task_status(value: &str) -> Option<String> {
    let status = crate::db::normalize_task_status(value);
    crate::db::is_task_status(&status).then_some(status)
}

fn resolve_project_status(value: &str) -> Option<String> {
    match value {
        "planning" | "in-progress" => Some("active".to_string()),
        "done" => Some("inactive".to_string()),
        other if valid_project_status(other) => Some(other.to_string()),
        _ => None,
    }
}

fn read_commit_message(stdin: &mut dyn BufRead, default: &str) -> Result<String> {
    let ans = read_prompt(stdin, "Commit Message: ")?;
    if ans.is_empty() {
        Ok(default.to_string())
    } else {
        Ok(ans)
    }
}

fn read_commit_message_with_optional_override(
    stdin: &mut dyn BufRead,
    explicit: Option<String>,
    default: &str,
) -> Result<String> {
    if let Some(message) = explicit {
        Ok(message)
    } else {
        read_commit_message(stdin, default)
    }
}

/// `lun add task "<title>" [proj "<name|P-00N>"]`.
///
/// Prompts (printed to stderr; empty input accepts the default):
/// - `Status? (planning, in-work, review, waiting-on, backlog, closed):` (default: planning)
/// - `Priority? (low, med, or high):` (default: low)
/// - `Assignee? (default: me):`
/// - `Commit Message:` — default `add task "<title>" to <project>`.
///
/// Returns the two-line user output:
/// `Created task T-00N in project X` / `Committed: <msg>`.
pub fn create_task(
    app: &App,
    title: &str,
    project_query: Option<&str>,
    stdin: &mut dyn BufRead,
) -> Result<String> {
    if title.trim().is_empty() {
        return Err(DbError::new(
            "usage",
            "task title must not be empty (quote titles with whitespace)",
        ));
    }
    let project = if let Some(query) = project_query {
        resolve_project(&app.lun, query)?
    } else {
        app.lun.project_by_key("P-000")?
    };

    let status = read_prompt(stdin, "Status? (planning, in-work, review, waiting-on, backlog, closed): ")?;
    let status = if status.is_empty() {
        DEFAULT_TASK_STATUS.to_string()
    } else {
        resolve_task_status(&status).ok_or_else(|| {
            DbError::new(
                "invalid",
                format!("invalid status '{status}' (expected {})", task_status_list()),
            )
        })?
    };

    let priority = read_prompt(stdin, "Priority? (low, med, or high): ")?;
    let priority = if priority.is_empty() {
        "low".to_string()
    } else {
        if !valid_priority(&priority) {
            return Err(DbError::new(
                "invalid",
                format!("invalid priority '{priority}' (expected low, med, or high)"),
            ));
        }
        priority
    };

    let assignee = read_prompt(stdin, "Assignee? (default: me): ")?;
    let assignee = if assignee.is_empty() {
        "me".to_string()
    } else {
        assignee
    };

    let default_msg = format!("add task \"{title}\" to {}", project.name);
    let message = read_commit_message(stdin, &default_msg)?;

    let task = app.lun.create_task(TaskSpec {
        title: title.to_string(),
        project: Some(project.id),
        status: Some(status),
        priority: Some(priority),
        assignee: Some(assignee),
        branch: None,
        scope: None,
        labels: None,
        message: Some(message.clone()),
        user: None,
    })?;

    Ok(format!(
        "Created task {} in project {}\nCommitted: {message}",
        task.task_key, project.name
    ))
}

// ---------------------------------------------------------------------------
// Phase 9: PRs (GitHub-style workflow + git glue)
// ---------------------------------------------------------------------------

fn is_pr_key(s: &str) -> bool {
    let rest = s.strip_prefix("PR-").unwrap_or("");
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit() || c.is_ascii_lowercase())
}

/// `lun pr new T-008 --from feature/branch --to main`.
///
/// `--from` defaults to the task's recorded `branch` field (the kanban
/// tracks the branch per task, so most PRs need no flag); `--to` defaults
/// to `main`. The DB layer enforces one open PR per task and rejects
/// source == target.
pub fn pr_new(app: &App, task_query: &str, from: Option<&str>, to: Option<&str>) -> Result<String> {
    let t = resolve_task(&app.lun, task_query)?;
    let pr = app.lun.create_pr(PrSpec {
        task_id: t.id,
        source_branch: from.map(|s| s.to_string()),
        target_branch: to.map(|s| s.to_string()),
        message: None,
        user: None,
    })?;
    Ok(format!(
        "Opened {} for {} ({} -> {})\nCommitted: open {} from {} into {} for {}",
        pr.pr_key,
        t.task_key,
        pr.source_branch,
        pr.target_branch,
        pr.pr_key,
        pr.source_branch,
        pr.target_branch,
        t.task_key
    ))
}

/// Resolve a `lun pr show`/`merge` argument: a `PR-00N` key, or a task
/// key/title (which must have exactly one open PR — more than one is
/// ambiguous, zero is a clean error).
pub fn resolve_pr(app: &App, query: &str) -> Result<Pr> {
    if is_pr_key(query) {
        return app.lun.pr_by_key(query);
    }
    let t = resolve_task(&app.lun, query)?;
    let open = app
        .lun
        .prs_for_task(t.id)?
        .into_iter()
        .filter(|p| p.status == "open")
        .collect::<Vec<_>>();
    match open.as_slice() {
        [pr] => Ok(pr.clone()),
        [] => Err(DbError::new(
            "not-found",
            format!(
                "{} has no open PR (open one with `lun pr new {} --from <branch> --to main`)",
                t.task_key, t.task_key
            ),
        )),
        many => Err(DbError::new(
            "ambiguous",
            format!(
                "{} has {} open PRs: {} — use the PR key",
                t.task_key,
                many.len(),
                many.iter()
                    .map(|p| p.pr_key.clone())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )),
    }
}

/// `lun pr show PR-001` (or a task key/title with one open PR).
pub fn pr_show(app: &App, query: &str) -> Result<String> {
    let pr = resolve_pr(app, query)?;
    let task = app.lun.task_by_id(pr.task_id)?;
    let header = format!("PR {}", pr.pr_key);
    let mut out = String::new();
    out.push_str(&header);
    out.push('\n');
    out.push_str(&"=".repeat(header.chars().count()));
    out.push_str("\n\n");
    out.push_str(&format!(
        "Task:      {} \"{}\"\n",
        task.task_key, task.title
    ));
    out.push_str(&format!("Source:    {}\n", pr.source_branch));
    out.push_str(&format!("Target:    {}\n", pr.target_branch));
    out.push_str(&format!("Status:    {}\n", pr.status));
    out.push_str(&format!("Opened:    {}\n", display_ts(&pr.created_at)));
    if let Some(merged) = &pr.merged_at {
        out.push_str(&format!("Merged:    {}\n", display_ts(merged)));
    }
    out.push('\n');
    // The PR's lifecycle in the task's log: the entries whose details
    // carry this PR's key (the CREATE/UPDATE on open, the MERGE on merge).
    out.push_str("History (log):\n");
    let entries = app.lun.logs_for("task", pr.task_id)?;
    let mine: Vec<_> = entries
        .iter()
        .filter(|e| json_str(&e.details, "pr").as_deref() == Some(pr.pr_key.as_str()))
        .collect();
    if mine.is_empty() {
        out.push_str("- (no PR log entries)");
    } else {
        for e in &mine {
            for line in task_view_entry_lines(e) {
                out.push_str(&format!("{line}\n"));
            }
        }
    }
    Ok(out)
}

/// `lun pr ls` — open PRs first (the working set), then merged, newest
/// first within each group.
pub fn pr_ls(app: &App) -> Result<String> {
    let prs = app.lun.list_prs()?;
    let tasks = app.lun.list_tasks()?;
    let task_key = |id: i64| {
        tasks
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.task_key.clone())
            .unwrap_or_else(|| format!("<task {}>", id))
    };
    // Newest first within each group (rowid order is creation order).
    let open: Vec<&Pr> = prs.iter().filter(|p| p.status == "open").rev().collect();
    let merged: Vec<&Pr> = prs.iter().filter(|p| p.status == "merged").rev().collect();

    let mut out = String::new();
    if open.is_empty() && merged.is_empty() {
        out.push_str(
            "No PRs yet (open one with `lun pr new <T-00N|title> --from <branch> --to main`).",
        );
        return Ok(out);
    }
    if !open.is_empty() {
        out.push_str("Open PRs\n--------\n\n");
        for pr in &open {
            out.push_str(&format!(
                "{}  {}  {} -> {}  opened {}\n",
                pr.pr_key,
                task_key(pr.task_id),
                pr.source_branch,
                pr.target_branch,
                display_ts(&pr.created_at)
            ));
        }
    }
    if !merged.is_empty() {
        if !open.is_empty() {
            out.push('\n');
        }
        out.push_str("Merged PRs\n----------\n\n");
        for pr in &merged {
            let merged_ts = pr
                .merged_at
                .as_deref()
                .map(display_ts)
                .unwrap_or_else(|| "?".to_string());
            out.push_str(&format!(
                "{}  {}  {} -> {}  merged {}\n",
                pr.pr_key,
                task_key(pr.task_id),
                pr.source_branch,
                pr.target_branch,
                merged_ts
            ));
        }
    }
    Ok(out.trim_end().to_string())
}

/// `lun pr merge PR-001` (or a task key/title with one open PR).
///
/// The logical merge (DB row -> `merged`, task -> `done`, `MERGE` log
/// entry) always happens first; the optional `git merge` glue runs
/// after, and a git failure is reported but does NOT undo the logical
/// merge (lun's log is the canonical record — the plan keeps git
/// integration explicitly optional).
pub fn pr_merge(app: &App, query: &str, root: &Path) -> Result<String> {
    let pr = resolve_pr(app, query)?;
    let merged = app.lun.merge_pr(pr.id, None, None)?;
    let mut out = format!(
        "Merged {} ({} -> {}); task {} is now done\nCommitted: merge {} ({} -> {})",
        merged.pr_key,
        merged.source_branch,
        merged.target_branch,
        app.lun.task_by_id(merged.task_id)?.task_key,
        merged.pr_key,
        merged.source_branch,
        merged.target_branch
    );

    // Optional git glue: only when `root` is a git repo and both
    // branches exist locally. Never fails the command — reports instead.
    if let Some(note) = git_merge_note(root, &merged.source_branch, &merged.target_branch) {
        out.push('\n');
        out.push_str(&note);
    }
    Ok(out)
}

/// Run the optional `git merge` glue for a merged PR. Returns a report
/// line, or `None` when glue doesn't apply (not a git repo / missing
/// branch).
fn git_merge_note(root: &Path, source: &str, target: &str) -> Option<String> {
    let is_repo = std::process::Command::new("git")
        .args([
            "-C",
            &root.to_string_lossy(),
            "rev-parse",
            "--is-inside-work-tree",
        ])
        .output()
        .ok()
        .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true")
        .unwrap_or(false);
    if !is_repo {
        return None;
    }
    // Does the source branch exist locally?
    let has_source = std::process::Command::new("git")
        .args([
            "-C",
            &root.to_string_lossy(),
            "rev-parse",
            "--verify",
            "--quiet",
            source,
        ])
        .output()
        .ok()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !has_source {
        return Some(format!(
            "(git: branch '{source}' not found in this repo — logical merge recorded only)"
        ));
    }
    let on_target = std::process::Command::new("git")
        .args(["-C", &root.to_string_lossy(), "branch", "--show-current"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    if on_target != target {
        return Some(format!(
            "(git: currently on '{on_target}', not '{target}' — run `git checkout {target} && git merge {source}` to finish)"
        ));
    }
    let merge = std::process::Command::new("git")
        .args(["-C", &root.to_string_lossy(), "merge", "--no-edit", source])
        .output();
    match merge {
        Ok(o) if o.status.success() => Some(format!(
            "git: merged {source} into {target} (--no-edit; commit message from git)"
        )),
        Ok(o) => Some(format!(
            "(git merge failed: {} — logical merge still recorded; resolve with `git merge {source}`)",
            String::from_utf8_lossy(&o.stderr).trim()
        )),
        Err(e) => Some(format!("(git merge could not run: {e} — logical merge still recorded)")),
    }
}

fn parse_message_flag(args: &[String]) -> Result<(Vec<String>, Option<String>)> {
    let mut out = Vec::new();
    let mut message: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--message" {
            let value = args
                .get(i + 1)
                .ok_or_else(|| DbError::new("usage", "--message needs a value"))?;
            message = Some(value.clone());
            i += 2;
        } else {
            out.push(args[i].clone());
            i += 1;
        }
    }
    Ok((out, message))
}

// ---------------------------------------------------------------------------
// Import — `lun import obsidian [--vault PATH] [--dry-run]`
// ---------------------------------------------------------------------------

/// `lun import obsidian [--vault PATH] [--dry-run]`.
///
/// Default is --dry-run: scan the vault for task checkboxes, map folder/tag
/// to project, and report what would be imported without modifying anything.
/// The real import (--execute) would create tasks, copy attachments, and
/// create obsidian:// links — but is blocked by default.
fn run_import(args: &[String]) -> Result<String> {
    let mut subcmd: Option<&str> = None;
    let mut vault_path: Option<String> = None;
    let mut dry_run = true;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "obsidian" if subcmd.is_none() => {
                subcmd = Some("obsidian");
                i += 1;
            }
            "--vault" => {
                vault_path = Some(
                    args.get(i + 1)
                        .ok_or_else(|| DbError::new("usage", "--vault needs <path>"))?
                        .clone(),
                );
                i += 2;
            }
            "--dry-run" => {
                dry_run = true;
                i += 1;
            }
            "--execute" => {
                dry_run = false;
                i += 1;
            }
            other if !other.starts_with("--") && subcmd.is_none() => {
                subcmd = Some(other);
                i += 1;
            }
            other => {
                return Err(DbError::new(
                    "usage",
                    format!("unexpected argument '{other}' for lun import"),
                ));
            }
        }
    }
    let Some(subcmd) = subcmd else {
        return Err(DbError::new(
            "usage",
            "expected: lun import obsidian [--vault PATH] [--dry-run]",
        ));
    };
    if subcmd != "obsidian" {
        return Err(DbError::new(
            "usage",
            format!("unknown import source '{subcmd}' (expected 'obsidian')"),
        ));
    }
    import_obsidian(vault_path.as_deref(), dry_run)
}

/// Scan the Obsidian vault for task checkboxes and report what would be imported.
/// In dry-run mode (default), only count and list tasks — never write anything.
fn import_obsidian(vault_path: Option<&str>, dry_run: bool) -> Result<String> {
    let vault = match vault_path {
        Some(p) => p.to_string(),
        None => {
            // Default vault location
            let home = std::env::var("HOME").map_err(|_| DbError::new("env", "HOME not set"))?;
            format!(
                "{}/Library/Mobile Documents/com~apple~CloudDocs/personal",
                home
            )
        }
    };

    // Check if the vault directory is accessible
    let vault_path = Path::new(&vault);
    if !vault_path.is_dir() {
        return Err(DbError::new(
            "io",
            format!(
                "vault directory not found: {}\n  Use --vault <path> to specify a different location",
                vault
            ),
        ));
    }

    // Try to count markdown files with task checkboxes
    let mut total_tasks: i64 = 0;
    let mut open_tasks: i64 = 0;
    let mut done_tasks: i64 = 0;
    let mut sample_notes: Vec<String> = Vec::new();

    if let Ok(entries) = std::fs::read_dir(vault_path) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("md") {
                if let Ok(content) = std::fs::read_to_string(&path) {
                    // Count checkboxes
                    for line in content.lines() {
                        let trimmed = line.trim_start();
                        if trimmed.starts_with("- [ ]") || trimmed.starts_with("- [x]") {
                            total_tasks += 1;
                            if trimmed.starts_with("- [ ]") {
                                open_tasks += 1;
                            } else {
                                done_tasks += 1;
                            }
                            if sample_notes.len() < 5 && open_tasks <= 5 {
                                // Extract task text
                                let task_text = trimmed
                                    .strip_prefix("- [ ]")
                                    .or_else(|| trimmed.strip_prefix("- [x]"))
                                    .unwrap_or(trimmed)
                                    .trim()
                                    .to_string();
                                let filename = path
                                    .file_stem()
                                    .map(|s| s.to_string_lossy().to_string())
                                    .unwrap_or_default();
                                sample_notes.push(format!("- {}  ({})", task_text, filename));
                            }
                        }
                    }
                }
            }
        }
    }

    if dry_run {
        let mut out = String::new();
        out.push_str("Obsidian import (dry-run)\n");
        out.push_str(&format!("Vault: {}\n\n", vault));
        out.push_str(&format!("Total checkboxes: {}\n", total_tasks));
        out.push_str(&format!("Open tasks: {}\n", open_tasks));
        out.push_str(&format!("Done tasks: {}\n\n", done_tasks));

        if !sample_notes.is_empty() {
            out.push_str("Sample open tasks:\n");
            for note in &sample_notes {
                out.push_str(&format!("  {}\n", note));
            }
            out.push('\n');
        }

        out.push_str("This is a dry-run — no files were modified.\n");
        out.push_str("Run with --execute to perform the actual import.\n");
        out.push_str(
            "(Note: --execute is currently blocked by default for safety.\n",
        );
        out.push_str(" Use the TUI or web UI to import tasks manually.)");
        Ok(out)
    } else {
        Err(DbError::new(
            "declined",
            "Real Obsidian import (--execute) is disabled for safety.\n\
             The dry-run mode (--dry-run, default) scans without modifying anything.\n\
             To import tasks, use the TUI or web UI to create them manually.",
        ))
    }
}

// ---------------------------------------------------------------------------
// Dispatch (used by the binary)
// ---------------------------------------------------------------------------

/// `lun pr` subcommand dispatch: `new` (with `--from`/`--to` flags),
/// `show`, `ls`, `merge`.
fn run_pr(app: &App, args: &[String]) -> Result<String> {
    let Some(sub) = args.first() else {
        return Err(DbError::new(
            "usage",
            "expected: lun pr <new|show|ls|merge> (see `lun --help`)",
        ));
    };
    match sub.as_str() {
        "ls" => {
            if args.len() > 1 {
                return Err(DbError::new("usage", "`lun pr ls` takes no arguments"));
            }
            pr_ls(app)
        }
        "new" => {
            let mut task: Option<&str> = None;
            let mut from: Option<String> = None;
            let mut to: Option<String> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--from" => {
                        from = Some(
                            args.get(i + 1)
                                .ok_or_else(|| DbError::new("usage", "`--from` needs <branch>"))?
                                .clone(),
                        );
                        i += 2;
                    }
                    "--to" => {
                        to = Some(
                            args.get(i + 1)
                                .ok_or_else(|| DbError::new("usage", "`--to` needs <branch>"))?
                                .clone(),
                        );
                        i += 2;
                    }
                    other if task.is_none() && !other.starts_with("--") => {
                        task = Some(other);
                        i += 1;
                    }
                    other => {
                        return Err(DbError::new(
                            "usage",
                            format!("unexpected argument '{other}'"),
                        ));
                    }
                }
            }
            let Some(task) = task else {
                return Err(DbError::new(
                    "usage",
                    "expected: lun pr new <T-00N|title> [--from <branch>] [--to <branch>]",
                ));
            };
            pr_new(app, task, from.as_deref(), to.as_deref())
        }
        "show" | "merge" => {
            if args.len() != 2 {
                return Err(DbError::new(
                    "usage",
                    format!("expected: lun pr {sub} <PR-00N|T-00N|title>"),
                ));
            }
            match sub.as_str() {
                "show" => pr_show(app, &args[1]),
                "merge" => match std::env::current_dir() {
                    Ok(root) => pr_merge(app, &args[1], &root),
                    Err(e) => Err(DbError::new("io", format!("resolving CWD: {e}"))),
                },
                _ => unreachable!(),
            }
        }
        _ => Err(DbError::new(
            "usage",
            format!("unknown subcommand 'lun pr {sub}' (expected new, show, ls, or merge)"),
        )),
    }
}

pub fn run_result_in_reader(
    app: &App,
    args: &[String],
    stdin: &mut dyn BufRead,
    root_override: Option<&Path>,
) -> Result<String> {
    let args = normalize_invocation_args(args.to_vec());
    if let Some(result) = agent::try_dispatch(app, &args, stdin) {
        return result;
    }
    let json_output = args.iter().any(|a| a == "--json");
    // Filter --json from args before dispatch (it's a global flag)
    let filtered_args: Vec<String> = args.iter().filter(|a| *a != "--json").cloned().collect();
    match filtered_args.first().map(String::as_str) {
        Some("complete") => Ok(complete_output(Some(app), &filtered_args[1..])),
        Some("init") => init_db_command(app),
        Some("help") | Some("--help") => Ok(help_text(env!("CARGO_PKG_VERSION"))),
        Some("--version") => Ok(format!("lun v{}", env!("CARGO_PKG_VERSION"))),
        Some("status") => match filtered_args.get(1) {
            None => {
                if json_output {
                    status_all_json(app)
                } else {
                    status_all(app)
                }
            }
            Some(q) => {
                let board = filtered_args.iter().skip(2).any(|a| a == "--board");
                if board {
                    status_project_board(app, q)
                } else {
                    if json_output {
                        status_target_json(app, q)
                    } else {
                        status_target(app, q)
                    }
                }
            }
        },
        Some("new") => match args.get(1).map(String::as_str) {
            Some("proj") | Some("project") => {
                let name = args
                    .get(2)
                    .ok_or_else(|| DbError::new("usage", "expected: lun add proj \"<name>\""))?;
                let (filtered, message) = parse_message_flag(&args[3..])?;
                let mut status: Option<&str> = None;
                let mut i = 0;
                while i < filtered.len() {
                    match filtered[i].as_str() {
                        "--status" => {
                            status = Some(
                                filtered
                                    .get(i + 1)
                                    .ok_or_else(|| DbError::new("usage", "--status needs a value"))?,
                            );
                            i += 2;
                        }
                        other => {
                            return Err(DbError::new(
                                "usage",
                                format!("unexpected argument '{other}' for lun add proj"),
                            ))
                        }
                    }
                }
                create_project_command(app, name, status, message, stdin)
            }
            _ => Err(DbError::new(
                "usage",
                "expected: lun add proj \"<name>\" [--status active|inactive] [--message \"...\"]",
            )),
        },
        Some("add") => match args.get(1).map(String::as_str) {
            Some("proj") | Some("project") => {
                let name = args
                    .get(2)
                    .ok_or_else(|| DbError::new("usage", "expected: lun add proj \"<name>\""))?;
                let (filtered, message) = parse_message_flag(&args[3..])?;
                let mut status: Option<&str> = None;
                let mut i = 0;
                while i < filtered.len() {
                    match filtered[i].as_str() {
                        "--status" => {
                            status = Some(
                                filtered
                                    .get(i + 1)
                                    .ok_or_else(|| DbError::new("usage", "--status needs a value"))?,
                            );
                            i += 2;
                        }
                        other => {
                            return Err(DbError::new(
                                "usage",
                                format!("unexpected argument '{other}' for lun add proj"),
                            ))
                        }
                    }
                }
                create_project_command(app, name, status, message, stdin)
            }
            Some("task") => {
                let title = args
                    .get(2)
                    .ok_or_else(|| DbError::new("usage", "expected: lun add task \"<title>\" [proj \"<project>\"]"))?;
                let mut project_query: Option<&str> = None;
                let mut i = 3;
                while i < args.len() {
                    match args[i].as_str() {
                        "proj" | "project" => {
                            project_query = Some(
                                args.get(i + 1)
                                    .ok_or_else(|| DbError::new("usage", "proj needs a project name or key"))?,
                            );
                            i += 2;
                        }
                        other => {
                            return Err(DbError::new(
                                "usage",
                                format!(
                                    "unexpected argument '{other}' (expected: lun add task \"<title>\" [proj \"<project>\"])"
                                ),
                            ))
                        }
                    }
                }
                create_task(app, title, project_query, stdin)
            }
            _ => Err(DbError::new(
                "usage",
                "expected: lun add task \"<title>\" [proj \"<project>\"] | add proj \"<name>\" [--status active|inactive]",
            )),
        },
        Some("proj") => match (args.get(1), args.get(2), args.get(3)) {
            (Some(a), Some(b), Some(title)) if a == "add" && b == "task" => {
                let projects = app.lun.list_projects()?;
                let user_projects: Vec<_> = projects
                    .iter()
                    .filter(|p| p.project_key != "P-000")
                    .collect();
                let project_query = if user_projects.len() == 1 {
                    Some(user_projects[0].name.as_str())
                } else {
                    None
                };
                create_task(app, title, project_query, stdin)
            }
            _ => {
                let query = args
                    .get(1)
                    .ok_or_else(|| DbError::new("usage", "expected: lun proj <name|P-00N> --status <active|inactive>"))?;
                let (filtered, message) = parse_message_flag(&args[2..])?;
                let mut status: Option<&str> = None;
                let mut i = 0;
                while i < filtered.len() {
                    match filtered[i].as_str() {
                        "--status" => {
                            status = Some(
                                filtered
                                    .get(i + 1)
                                    .ok_or_else(|| DbError::new("usage", "--status needs a value"))?,
                            );
                            i += 2;
                        }
                        other => {
                            return Err(DbError::new(
                                "usage",
                                format!("unexpected argument '{other}' for lun proj"),
                            ))
                        }
                    }
                }
                let status = status.ok_or_else(|| {
                    DbError::new(
                        "usage",
                        "expected: lun proj <name|P-00N> --status <active|inactive> [--message \"...\"]",
                    )
                })?;
                project_set_status(app, query, status, message, stdin)
            }
        },
        Some("rm") => match args.get(1).map(String::as_str) {
            Some("proj") | Some("project") => rm_project_command(app, &args[2..], stdin, root_override),
            Some("task") => rm_task_command(app, &args[2..], stdin, root_override),
            _ => Err(DbError::new(
                "usage",
                "expected: lun rm proj <name|P-xxxx> [--move-to <project> | --cascade] [--yes] | lun rm task <key|title> [--yes]",
            )),
        },
        Some("move") => {
            let task_query = args
                .get(1)
                .ok_or_else(|| DbError::new("usage", "expected: lun move \"<task>\" \"<project>\""))?;
            let project_query = args
                .get(2)
                .ok_or_else(|| DbError::new("usage", "expected: lun move \"<task>\" \"<project>\""))?;
            let (_, message) = parse_message_flag(&args[3..])?;
            move_task(app, task_query, project_query, message, stdin)
        }
        Some("task") => match args.get(1) {
            Some(sub) if sub == "ls" => task_list(app, &args[2..]),
            Some(sub) if sub == "edit" => match args.get(2) {
                Some(q) => task_edit(app, q, &args[3..], stdin),
                None => Err(DbError::new("usage", "expected: lun task edit <key|title> [flags]")),
            },
            Some(sub) if sub == "complete" => match args.get(2) {
                Some(q) => task_complete(app, q, stdin),
                None => Err(DbError::new("usage", "expected: lun task complete <key|title>")),
            },
            Some(sub) if sub == "reopen" => match args.get(2) {
                Some(q) => task_reopen(app, q, &args[3..], stdin),
                None => Err(DbError::new("usage", "expected: lun task reopen <key|title>")),
            },
            Some(sub) if sub == "unarchive" => match args.get(2) {
                Some(q) => task_unarchive(app, q, &args[3..], stdin),
                None => Err(DbError::new("usage", "expected: lun task unarchive <key|title>")),
            },
            Some(sub) if sub == "archive" || sub == "delete" => match args.get(2) {
                Some(q) => task_archive(app, q, stdin),
                None => Err(DbError::new("usage", "expected: lun task archive <key|title>")),
            },
            Some(q) => {
                if args.len() == 2 {
                    task_view(app, q)
                } else if args[2..].contains(&"--diffs".to_string()) {
                    task_view_diffs(app, q)
                } else {
                    let (filtered, message) = parse_message_flag(&args[2..])?;
                    let mut status: Option<&str> = None;
                    let mut i = 0;
                    while i < filtered.len() {
                        match filtered[i].as_str() {
                            "--status" => {
                                status = Some(
                                    filtered
                                        .get(i + 1)
                                        .ok_or_else(|| DbError::new("usage", "--status needs a value"))?,
                                );
                                i += 2;
                            }
                            other => {
                                return Err(DbError::new(
                                    "usage",
                                    format!("unexpected argument '{other}' for lun task"),
                                ))
                            }
                        }
                    }
                    let status = status.ok_or_else(|| {
                        DbError::new(
                            "usage",
                            "expected: lun task <key|title> [--status <planning|review|waiting-on|backlog|closed>] [--message \"...\"]",
                        )
                    })?;
                    task_set_status(app, q, status, message, stdin)
                }
            }
            None => Err(DbError::new(
                "usage",
                "expected: lun task <key|title> [--status ... | --diffs] | task ls | task edit | task complete | task reopen | task archive",
            )),
        },
        Some("log") => log_command(app, &args[1..]),
        Some("tag") => tag_command(app, &args[1..]),
        Some("grep") => match args.get(1) {
            Some(q) => grep_view(app, q),
            None => Err(DbError::new("usage", "expected: lun grep <text>")),
        },
        Some("attach") => match args.get(1).map(String::as_str) {
            Some("ls") => match (args.get(2), args.get(3)) {
                (Some(kind), Some(q)) => list_attachments(app, kind, q),
                _ => Err(DbError::new(
                    "usage",
                    "expected: lun attach ls <task|project> <key|title>",
                )),
            },
            Some("rm") => match (args.get(2), args.get(3), args.get(4)) {
                (Some(kind), Some(q), Some(needle)) => remove_attachment_command(app, kind, q, needle),
                _ => Err(DbError::new(
                    "usage",
                    "expected: lun attach rm <task|project> <key|title> <filename|id>",
                )),
            },
            Some("open") => match (args.get(2), args.get(3), args.get(4)) {
                (Some(kind), Some(q), Some(needle)) => open_attachment_command(app, kind, q, needle),
                _ => Err(DbError::new(
                    "usage",
                    "expected: lun attach open <task|project> <key|title> <filename|id>",
                )),
            },
            Some(kind) if kind == "task" || kind == "project" => match (args.get(1), args.get(2), args.get(3)) {
                (Some(kind), Some(q), Some(file)) => {
                let root = match root_override {
                    Some(root) => Ok(root.to_path_buf()),
                    // Attachments live in the board's own `.lun/attachments/`,
                    // wherever under the board the command runs.
                    None => crate::root::from_cwd().map(|(root, _)| root),
                }?;
                attach_entity_file(app, &root, kind, q, file, stdin)
            }
                _ => Err(DbError::new(
                    "usage",
                    "expected: lun attach <task|project> <key|title> /path/to/file",
                )),
            },
            _ => Err(DbError::new(
                "usage",
                "expected: lun attach <task|project> <key|title> /path/to/file | attach ls | attach rm | attach open",
            )),
        },
        Some("unlink") => unlink_command(app, &filtered_args[1..]),
        Some("link") => {
            match args.get(1).map(|s| s.as_str()) {
                Some("delete") => {
                    // lun link delete <task|project> <key|title> <id>
                    let kind = args.get(2).ok_or_else(|| DbError::new("usage", "link delete: expected <task|project>"))?;
                    let q = args.get(3).ok_or_else(|| DbError::new("usage", "link delete: expected <key|title>"))?;
                    let id_str = args.get(4).ok_or_else(|| DbError::new("usage", "link delete: expected <id>"))?;
                    delete_link_command(app, kind, q, id_str)
                }
                Some("restore") => {
                    // lun link restore <task|project> <key|title>
                    let kind = args.get(2).ok_or_else(|| DbError::new("usage", "link restore: expected <task|project>"))?;
                    let q = args.get(3).ok_or_else(|| DbError::new("usage", "link restore: expected <key|title>"))?;
                    restore_link_command(app, kind, q)
                }
                Some(k) if k == "task" || k == "project" => {
                    // Add link (original behaviour)
                    let kind = k;
                    let q = args.get(2).ok_or_else(|| DbError::new("usage", "link add: expected <key|title>"))?;
                    let label = args.get(3).ok_or_else(|| DbError::new("usage", "link add: expected <label>"))?;
                    let uri = args.get(4).ok_or_else(|| DbError::new("usage", "link add: expected <uri>"))?;
                    add_link_command(app, kind, q, label, uri)
                }
                _ => Err(DbError::new(
                    "usage",
                    "expected: lun link <task|project> <key|title> \"<label>\" \"<uri>\" OR lun link delete <task|project> <key|title> <id> OR lun link restore <task|project> <key|title>",
                )),
            }
        },
        Some("open-link") => match (args.get(1), args.get(2), args.get(3)) {
            (Some(kind), Some(q), Some(label)) => open_link(app, kind, q, label),
            _ => Err(DbError::new(
                "usage",
                "expected: lun open-link <task|project> <key|title> <label>",
            )),
        },
        Some("open-uri") => open_uri(app, &args[1..]),
        Some("pr") => match args.get(1).map(String::as_str) {
            Some("merge") if root_override.is_some() && args.len() == 3 => {
                pr_merge(app, &args[2], root_override.unwrap())
            }
            _ => run_pr(app, &args[1..]),
        },
        Some("import") => run_import(&args[1..]),
        Some(other) => Err(DbError::new(
            "usage",
            format!("command '{other}' not implemented (see `lun --help`)"),
        )),
        None => Err(DbError::new("usage", "no command given (see `lun --help`)")),
    }
}

pub fn run_result_with_reader(
    app: &App,
    args: &[String],
    stdin: &mut dyn BufRead,
) -> Result<String> {
    run_result_in_reader(app, args, stdin, None)
}

fn run_result(app: &App, args: &[String]) -> Result<String> {
    let stdin = std::io::stdin();
    let mut reader = std::io::BufReader::new(stdin.lock());
    run_result_with_reader(app, args, &mut reader)
}

/// Dispatch already-split argv (without the program name) to a command.
/// Prints the result to stdout, errors to stderr, and returns the exit code.
/// (2 = usage/resolution error, 1 = runtime (DB/IO) error.)
pub fn run(app: &App, args: &[String]) -> ExitCode {
    let result = run_result(app, args);

    match result {
        Ok(out) => {
            println!("{out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            let code = match e.kind() {
                "usage" | "not-found" | "ambiguous" | "invalid" | "declined" => EXIT_USAGE,
                _ => EXIT_RUNTIME,
            };
            eprintln!("lun: {e}");
            ExitCode::from(code)
        }
    }
}
