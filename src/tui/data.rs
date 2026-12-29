//! Snapshot of everything the TUI renders, loaded from the DB once per
//! view switch. Phase 5 kept the TUI read-only on projects/tasks; Phase 6
//! also snapshots task logs, project logs, attachments, and links so the
//! task view and log view render entirely from this snapshot (no DB access
//! in the render path).

use crate::db::{Attachment, DbError, Link, LogEntry, Lun, Pr, Project, Task};

/// Everything one TUI frame needs.
#[derive(Debug, Clone, Default)]
pub struct TuiData {
    pub version: String,
    pub repo_path: String,
    /// Git branch, or "<none>" when not inside a git repo.
    pub branch: String,
    pub projects: Vec<Project>,
    pub tasks: Vec<Task>,
    /// Index into [`TuiData::projects`] for the current project.
    pub current_project: usize,
    /// Attachments for all tasks/projects.
    pub attachments: Vec<Attachment>,
    /// Links for all tasks (appended in task order).
    pub links: Vec<Link>,
    /// Task log entries (`entity_type = 'task'`), appended per task, each
    /// group newest-first (DB order).
    pub logs: Vec<LogEntry>,
    /// Project log entries (`entity_type = 'project'`), appended per
    /// project, each group newest-first (DB order).
    pub project_logs: Vec<LogEntry>,
    /// Pull requests for all tasks (web modal's PRs section).
    pub prs: Vec<Pr>,
}

impl TuiData {
    pub fn current(&self) -> Option<&Project> {
        self.projects.get(self.current_project)
    }

    pub fn task(&self, index: usize) -> Option<&Task> {
        self.tasks.get(index)
    }

    /// Tasks belonging to a project (None -> no tasks).
    pub fn tasks_for(&self, project_id: Option<i64>) -> Vec<&Task> {
        match project_id {
            Some(pid) => self
                .tasks
                .iter()
                .filter(|t| t.project_id == Some(pid))
                .collect(),
            None => Vec::new(),
        }
    }

    /// Board columns for a project, in `TASK_STATUSES` order (planning,
    /// in-work, review, waiting-on, backlog, closed).
    pub fn board_columns(&self, project_id: i64) -> [Vec<&Task>; crate::cli::N_STATUSES] {
        let mut cols: [Vec<&Task>; crate::cli::N_STATUSES] = std::array::from_fn(|_| Vec::new());
        for t in self
            .tasks
            .iter()
            .filter(|t| t.project_id == Some(project_id))
        {
            if let Some(i) = crate::db::TASK_STATUSES.iter().position(|s| *s == t.status) {
                cols[i].push(t);
            }
        }
        cols
    }

    /// `4 projects · 16 tasks (5 planning, 2 review, 1 waiting-on, 8 closed)`.
    /// Statuses with no tasks are left out so the line fits an 80-column
    /// terminal next to the `Summary:` label.
    pub fn summary(&self) -> String {
        let mut counts = [0usize; crate::cli::N_STATUSES];
        for t in &self.tasks {
            if let Some(i) = crate::db::TASK_STATUSES.iter().position(|s| *s == t.status) {
                counts[i] += 1;
            }
        }
        let parts: Vec<String> = crate::db::TASK_STATUSES
            .iter()
            .zip(counts)
            .filter(|(_, n)| *n > 0)
            .map(|(s, n)| format!("{n} {s}"))
            .collect();
        let head = format!(
            "{} projects \u{b7} {} tasks",
            self.projects.len(),
            self.tasks.len()
        );
        if parts.is_empty() {
            head
        } else {
            format!("{head} ({})", parts.join(", "))
        }
    }

    pub fn attachments_for_task(&self, task_id: i64) -> Vec<&Attachment> {
        self.attachments
            .iter()
            .filter(|a| a.task_id == Some(task_id))
            .collect()
    }

    pub fn attachments_for_project(&self, project_id: i64) -> Vec<&Attachment> {
        self.attachments
            .iter()
            .filter(|a| a.project_id == Some(project_id))
            .collect()
    }

    pub fn links_for_task(&self, task_id: i64) -> Vec<&Link> {
        self.links
            .iter()
            .filter(|l| l.task_id == Some(task_id))
            .collect()
    }

    /// Log entries for one task, newest first (DB order preserved).
    pub fn logs_for_task(&self, task_id: i64) -> Vec<&LogEntry> {
        self.logs
            .iter()
            .filter(|e| e.entity_id == task_id)
            .collect()
    }

    /// The log entry a card shows: the task's newest tagged one, or its newest
    /// when none is tagged (`Lun::last_commit_messages` for the web board).
    pub fn card_log_for_task(&self, task_id: i64) -> Option<&LogEntry> {
        let mut logs = self.logs.iter().filter(|e| e.entity_id == task_id);
        let newest = logs.clone().next();
        logs.find(|e| !e.tags.is_empty()).or(newest)
    }

    /// The project a task belongs to, if any.
    pub fn project_for_task(&self, task: &Task) -> Option<&Project> {
        task.project_id
            .and_then(|pid| self.projects.iter().find(|p| p.id == pid))
    }

    /// PRs for one task, newest first.
    pub fn prs_for_task(&self, task_id: i64) -> Vec<&Pr> {
        self.prs.iter().filter(|p| p.task_id == task_id).collect()
    }

    /// Distinct scope values across all tasks, sorted.
    pub fn scope_values(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .tasks
            .iter()
            .filter_map(|t| t.scope.clone())
            .filter(|s| !s.trim().is_empty())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// A project's full log: its own entries plus every task entry in the
    /// project, merged newest-first (mirrors `cli::log_view`).
    pub fn project_log_entries(&self, project_id: i64) -> Vec<&LogEntry> {
        let task_ids: Vec<i64> = self
            .tasks
            .iter()
            .filter(|t| t.project_id == Some(project_id))
            .map(|t| t.id)
            .collect();
        let mut all: Vec<&LogEntry> = self
            .project_logs
            .iter()
            .filter(|e| e.entity_id == project_id)
            .collect();
        all.extend(self.logs.iter().filter(|e| task_ids.contains(&e.entity_id)));
        all.sort_by(|a, b| b.id.cmp(&a.id));
        all
    }
}

/// What the log view shows (Phase 6): indices into [`TuiData::tasks`] /
/// [`TuiData::projects`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogSubject {
    Task(usize),
    Project(usize),
}

fn is_project_key(s: &str) -> bool {
    let rest = s.strip_prefix("P-").unwrap_or("");
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit() || c.is_ascii_lowercase())
}

fn is_task_key(s: &str) -> bool {
    let rest = s.strip_prefix("T-").unwrap_or("");
    !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit() || c.is_ascii_lowercase())
}

/// Resolve a `status <query>` / `log <query>` command-line target against
/// the snapshot (Phase 6), mirroring `cli::resolve_entity`'s precedence:
/// project key, task key, project name, task title — all exact; more than
/// one title match is ambiguous.
pub fn resolve_log_query(data: &TuiData, query: &str) -> Result<LogSubject, String> {
    let q = query.trim();
    if q.is_empty() {
        return Err("empty query — try: status <project|task>".to_string());
    }
    if is_project_key(q) {
        return data
            .projects
            .iter()
            .position(|p| p.project_key == q)
            .map(LogSubject::Project)
            .ok_or_else(|| format!("no project with key '{q}'"));
    }
    if is_task_key(q) {
        return data
            .tasks
            .iter()
            .position(|t| t.task_key == q)
            .map(LogSubject::Task)
            .ok_or_else(|| format!("no task with key '{q}'"));
    }
    if let Some(i) = data.projects.iter().position(|p| p.name == q) {
        return Ok(LogSubject::Project(i));
    }
    let hits: Vec<usize> = data
        .tasks
        .iter()
        .enumerate()
        .filter(|(_, t)| t.title == q)
        .map(|(i, _)| i)
        .collect();
    match hits.as_slice() {
        [] => Err(format!(
            "unknown project or task '{q}': no exact match (names with whitespace must be typed as-is)"
        )),
        [i] => Ok(LogSubject::Task(*i)),
        many => Err(format!(
            "ambiguous '{q}': {} tasks share this title: {} — use the task key",
            many.len(),
            many
                .iter()
                .map(|&i| data.tasks[i].task_key.clone())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// Load a fresh snapshot from the DB; keeps the current project by key
/// (defaults to the first project — the P-000 seed).
pub fn load(
    lun: &Lun,
    version: &str,
    repo_path: &str,
    branch: String,
    current_key: Option<&str>,
) -> Result<TuiData, DbError> {
    let projects = lun.list_projects()?;
    let tasks = lun.list_tasks()?;

    // Phase 6: snapshot everything the task/log views render, so the
    // render path stays DB-free.
    let mut attachments = Vec::new();
    let mut links = Vec::new();
    let mut logs = Vec::new();
    let mut prs = Vec::new();
    for t in &tasks {
        attachments.extend(lun.attachments_for_task(t.id)?);
        links.extend(lun.links_for_task(t.id)?);
        logs.extend(lun.logs_for("task", t.id)?);
        prs.extend(lun.prs_for_task(t.id)?);
    }
    for p in &projects {
        attachments.extend(lun.attachments_for_project(p.id)?);
    }
    let mut project_logs = Vec::new();
    for p in &projects {
        project_logs.extend(lun.logs_for("project", p.id)?);
    }

    let current_project = current_key
        .and_then(|k| projects.iter().position(|p| p.project_key == k))
        .unwrap_or(0);
    Ok(TuiData {
        version: version.to_string(),
        repo_path: repo_path.to_string(),
        branch,
        projects,
        tasks,
        current_project,
        attachments,
        links,
        logs,
        project_logs,
        prs,
    })
}
