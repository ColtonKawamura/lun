//! TUI app state: current view, palette filter/selection, transient
//! message line, and the slash command table.
//!
//! Phase 6 adds vim-style modes on top of the Phase 5 state machine:
//! - [`Mode::Normal`] is the default: `h/j/k/l` move, `/` palette,
//!   `:` statusline, `q` quit, `t` opens the current task, `e` starts
//!   editing the current task's notes.
//! - [`Mode::Insert`] edits the current task's notes buffer; `Esc`
//!   returns to normal mode.
//! - The palette and the statusline have their own key handling too.

use std::path::PathBuf;
use std::time::{Duration, Instant};
use std::{io::BufReader, io::Cursor};

use super::data::TuiData;
use crate::db::{LinkTarget, Lun, ProjectSpec, TaskSpec, TaskUpdateSpec};

/// Where the app is looking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Initial,
    Output,
    Status,
    Board,
    /// The web board's List view (table of the same filtered tasks).
    List,
    Project,
    /// Task detail view (fields, notes, attachments, links, history).
    Task,
    /// Log view for one task or project (newest first).
    Log,
    /// Form to create a task.
    NewTask,
    /// Form to create a project.
    NewProject,
    /// Form to move current task to another project.
    MoveTask,
    Help,
    /// /config — "planned for a later phase".
    Placeholder,
}

impl View {
    pub fn title(self) -> &'static str {
        match self {
            View::Initial => "Initial",
            View::Output => "Output",
            View::Status => "Status",
            View::Board => "Board",
            View::List => "List",
            View::Project => "Project",
            View::Task => "Task",
            View::Log => "Log",
            View::NewTask => "New Task",
            View::NewProject => "New Project",
            View::MoveTask => "Move Task",
            View::Help => "Help",
            View::Placeholder => "Coming Soon",
        }
    }
}

/// Vim-style input modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    Normal,
    /// Editing the current task's notes buffer.
    Insert,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskFocus {
    #[default]
    Summary,
    Notes,
    Attachments,
    Links,
}

use crate::db::{CLOSED_TASK_STATUS, DEFAULT_TASK_STATUS, TASK_STATUSES};
const TASK_PRIORITIES: [&str; 3] = ["low", "med", "high"];
const PROJECT_STATUSES: [&str; 2] = ["active", "inactive"];
const FORM_ESC_CANCEL_WINDOW: Duration = Duration::from_millis(450);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTaskFormDraft {
    pub field: usize,
    pub title: String,
    pub project_index: usize,
    pub status_index: usize,
    pub priority_index: usize,
    pub assignee: String,
    pub branch: String,
    pub labels: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewProjectFormDraft {
    pub field: usize,
    pub name: String,
    pub status_index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoveTaskFormDraft {
    pub field: usize,
    pub project_index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormState {
    NewTask(NewTaskFormDraft),
    NewProject(NewProjectFormDraft),
    MoveTask(MoveTaskFormDraft),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub command: String,
    pub text: String,
    pub is_error: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptSession {
    pub args: Vec<String>,
    pub prompts: Vec<String>,
    pub answers: Vec<String>,
}

/// A slash command in the palette.
pub struct SlashCommand {
    pub name: &'static str,
    pub description: &'static str,
    /// Which view it lands on; `None` = quit. `Some(View::Task)` /
    /// `Some(View::Log)` resolve their subject from the command line
    /// (see [`App::run_command`]).
    pub view: Option<View>,
}

/// The full palette, in the plan's order.
pub const SLASH_COMMANDS: &[SlashCommand] = &[
    SlashCommand {
        name: "/status",
        description: "Show global status (projects + tasks)",
        view: Some(View::Status),
    },
    SlashCommand {
        name: "/board",
        description: "Show kanban board for current project",
        view: Some(View::Board),
    },
    SlashCommand {
        name: "/project",
        description: "Select or view a project",
        view: Some(View::Project),
    },
    SlashCommand {
        name: "/task",
        description: "View a task: /task <T-00N|title> (default: current task)",
        view: Some(View::Task),
    },
    SlashCommand {
        name: "/new",
        description: "Create a new item: /new task|proj",
        view: Some(View::Placeholder),
    },
    SlashCommand {
        name: "/new-task",
        description: "Create a new task",
        view: Some(View::NewTask),
    },
    SlashCommand {
        name: "/new-project",
        description: "Create a new project",
        view: Some(View::NewProject),
    },
    SlashCommand {
        name: "/move",
        description: "Move current task to a different project",
        view: Some(View::MoveTask),
    },
    SlashCommand {
        name: "/log",
        description: "Show logs: /log <project|task> (default: current project)",
        view: Some(View::Log),
    },
    SlashCommand {
        name: "/config",
        description: "View configuration (planned)",
        view: Some(View::Placeholder),
    },
    SlashCommand {
        name: "/help",
        description: "Show help and keybindings",
        view: Some(View::Help),
    },
    SlashCommand {
        name: "/quit",
        description: "Exit lun",
        view: None,
    },
];

// ---------------------------------------------------------------------------
// Web-board parity state
// ---------------------------------------------------------------------------

/// Which filter widget has the keyboard, if any.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterFocus {
    Search,
    Status,
    Priority,
    Scope,
    Clear,
}

impl FilterFocus {
    pub fn next(self) -> FilterFocus {
        match self {
            FilterFocus::Search => FilterFocus::Status,
            FilterFocus::Status => FilterFocus::Priority,
            FilterFocus::Priority => FilterFocus::Scope,
            FilterFocus::Scope => FilterFocus::Search,
            FilterFocus::Clear => FilterFocus::Search,
        }
    }
    pub fn prev(self) -> FilterFocus {
        match self {
            FilterFocus::Search => FilterFocus::Scope,
            FilterFocus::Status => FilterFocus::Search,
            FilterFocus::Priority => FilterFocus::Status,
            FilterFocus::Scope => FilterFocus::Priority,
            FilterFocus::Clear => FilterFocus::Search,
        }
    }
}

/// A clickable header control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderButton {
    ProjectPicker,
    NewCard,
    NewProject,
    DeleteProject,
    List,
    Board,
}

/// A card or a control the mouse can hit.
#[derive(Debug, Clone)]
pub struct Hit {
    pub rect: crate::tui::layout::Rect,
    pub action: HitAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitAction {
    Task(usize),
    Column(usize),
    Header(HeaderButton),
    Filter(FilterFocus),
    PickerItem(usize),
    ModalRow(u16),
    ModalClose,
    ModalButton(ModalButton),
    DialogOption(usize),
}

/// The task modal's footer buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalButton {
    Save,
    CloseTask,
    DeleteTask,
}

/// What a picker overlay is choosing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    Project,
    Status,
    Priority,
    Scope,
    FieldStatus,
    FieldPriority,
    FieldProject,
    /// `Space f f`: live fuzzy match over task titles (and keys).
    TaskFinder,
    /// `Space f g`: live search inside every card (notes, logs, links,
    /// attachments, labels, branch).
    TextFinder,
}

#[derive(Debug, Clone)]
pub struct Picker {
    pub kind: PickerKind,
    pub title: String,
    pub selected: usize,
    pub query: String,
}

/// The web modal's sections, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalSection {
    Details = 0,
    Links = 1,
    Notes = 2,
    Attachments = 3,
    Logs = 4,
    Prs = 5,
}

/// The editable fields of the Details section (web order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalField {
    Status,
    Priority,
    Project,
    Scope,
    Assignee,
    Title,
}

impl ModalField {
    pub const ALL: [ModalField; 6] = [
        ModalField::Status,
        ModalField::Priority,
        ModalField::Project,
        ModalField::Scope,
        ModalField::Assignee,
        ModalField::Title,
    ];
    pub fn label(self) -> &'static str {
        match self {
            ModalField::Status => "Status",
            ModalField::Priority => "Priority",
            ModalField::Project => "Project",
            ModalField::Scope => "Scope",
            ModalField::Assignee => "Assignee",
            ModalField::Title => "Title",
        }
    }
    /// Select-like fields open a picker; the rest are text inputs.
    pub fn is_select(self) -> bool {
        matches!(
            self,
            ModalField::Status | ModalField::Priority | ModalField::Project
        )
    }
}

/// One keyboard stop in the task modal (the web's `modalFields`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModalStop {
    Section(usize),
    Field(ModalField),
    LinkRow(usize),
    Notes,
    LogComposer,
}

#[derive(Debug, Clone)]
pub struct FieldEdit {
    pub field: ModalField,
    pub buffer: String,
}

#[derive(Debug, Clone)]
pub struct LinkEdit {
    pub label: String,
    pub uri: String,
    /// 0 = label, 1 = uri.
    pub field: usize,
}

/// Live state of the task modal, including unsaved drafts.
#[derive(Debug, Clone)]
pub struct TaskModal {
    pub key: String,
    pub stops: Vec<ModalStop>,
    pub stop_index: usize,
    pub collapsed: [bool; 6],
    pub scroll: u16,
    pub field_edit: Option<FieldEdit>,
    pub log_edit: Option<String>,
    pub link_edit: Option<LinkEdit>,
    pub notes_edit: bool,
    pub notes_cursor: usize,
    pub link_sel: usize,
    pub dirty: bool,
    // Drafts for the Details fields.
    pub draft_status: String,
    pub draft_priority: String,
    pub draft_project: Option<i64>,
    pub draft_scope: String,
    pub draft_assignee: String,
    pub draft_title: String,
}

impl TaskModal {
    pub fn stop(&self) -> Option<ModalStop> {
        self.stops.get(self.stop_index).copied()
    }
    pub fn editing_anything(&self) -> bool {
        self.field_edit.is_some() || self.log_edit.is_some() || self.link_edit.is_some()
    }
}

/// A card move kept for `u` (keys or mouse).
#[derive(Debug, Clone)]
pub enum UndoAction {
    Move {
        key: String,
        from: String,
        to: String,
    },
    Archive {
        key: String,
        task_id: i64,
    },
}

/// The inline new-card box (the web board's `a`).
#[derive(Debug, Clone)]
pub struct InlineNewCard {
    pub status: usize,
    pub title: String,
    pub project: Option<i64>,
}

#[derive(Debug, Clone)]
pub enum DeleteKind {
    Task,
    Project,
}

/// A delete confirmation dialog (task or project), the terminal twin of the
/// web overlays.
#[derive(Debug, Clone)]
pub struct DeleteDialog {
    pub kind: DeleteKind,
    pub title: String,
    pub summary: String,
    pub options: Vec<String>,
    pub selected: usize,
    pub task_id: Option<i64>,
    pub project_id: Option<i64>,
    /// `Some(pid)` = move the project's tasks there; `None` = cascade/plain.
    pub move_to: Option<i64>,
}

/// The whole TUI application (state + the Phase 7 DB handle).
#[derive(Debug)]
pub struct App {
    pub data: TuiData,
    pub view: View,
    pub previous_view: View,
    pub view_history: Vec<View>,
    pub forward_view_history: Vec<View>,
    pub mode: Mode,
    pub palette_open: bool,
    pub palette_query: String,
    pub palette_selected: usize,
    pub palette_vim_nav: bool,
    pub command_history: Vec<String>,
    pub history_index: Option<usize>,
    pub history_draft: Option<String>,
    pub output: Option<CommandOutput>,
    pub output_scroll: usize,
    pub output_page_rows: usize,
    pub prompt_session: Option<PromptSession>,
    pub project_selected: usize,
    /// Task list selection; doubles as the "current task" for the task
    /// view and note editing.
    pub task_selected: usize,
    pub task_focus: TaskFocus,
    pub task_item_selected: usize,
    /// What the log view shows (set by `/log`, `:status <q>`, `/log` default).
    pub log_subject: Option<super::data::LogSubject>,
    /// Active slash-form state (`/new-task`, `/new-project`, `/move`).
    pub form: Option<FormState>,
    pub form_vim_nav: bool,
    pub form_esc_armed_at: Option<Instant>,
    /// Statusline: `:` opens it; the remainder of the line is the query.
    pub statusline_open: bool,
    pub statusline_query: String,
    /// Draft buffer for the current task's notes while in insert mode.
    pub notes_draft: String,
    /// Whether the draft differs from the last-committed notes text.
    pub notes_dirty: bool,
    pub pending_g: bool,
    pub pending_space: bool,
    pub pending_space_f: bool,
    /// `Space c` is waiting for the second `c` (copy the task key).
    pub pending_space_c: bool,
    /// (text, is_error) shown on the message line above the hint bar.
    pub message: Option<(String, bool)>,
    pub quit: bool,
    /// The `.lun/` root (Phase 7: the TUI writes through here — notes
    /// saves and drop/paste attachments). `None` for headless test apps
    /// built with [`App::new`].
    pub root: Option<PathBuf>,
    /// Open DB handle for Phase 7 writes (notes, attachments). `None`
    /// for headless test apps.
    pub lun: Option<Lun>,

    // ---- Web-board parity ----
    /// The project the board shows; `None` = All Projects.
    pub board_project: Option<i64>,
    pub filter_search: String,
    pub filter_status: Option<String>,
    pub filter_priority: Option<String>,
    pub filter_scope: Option<String>,
    pub filter_focus: Option<FilterFocus>,
    /// An open project/status/priority/scope picker overlay.
    pub picker: Option<Picker>,
    /// The selected card (by task key, like the web's `activeCard`).
    pub active_card: Option<String>,
    /// The column that owns keyboard focus (for h/l and the `a` box).
    pub board_focus_col: usize,
    /// Per-column scroll offset in lines.
    pub col_scroll: [usize; 6],
    /// The web board's List view is on.
    pub list_view: bool,
    pub list_scroll: usize,
    /// The open task modal.
    pub modal: Option<TaskModal>,
    /// Section collapsed state survives closing the modal (web: localStorage).
    pub section_collapsed: [bool; 6],
    pub help_open: bool,
    pub picker_open: bool,
    pub delete_dialog: Option<DeleteDialog>,
    /// A transient message line above the hint bar (the web's toast).
    pub toast: Option<(String, Instant)>,
    /// Moves made from this TUI, newest last (`u` reverses).
    pub undo_stack: Vec<UndoAction>,
    /// Links deleted from the task modal, newest last (`u` restores).
    pub link_undo: Vec<(String, String, String)>,
    /// The inline new-card box.
    pub new_card: Option<InlineNewCard>,
    /// Live-board polling: the last seen `PRAGMA data_version`, when it was
    /// checked, and the card that just changed (for the flash).
    pub live_version: i64,
    pub last_live_check: Option<Instant>,
    pub live_flash: Option<(String, Instant)>,
    /// A task key waiting to be copied with OSC 52 by the event loop.
    pub clipboard_request: Option<String>,
    /// The clickable regions of the last frame (recomputed by `update_layout`).
    pub hits: Vec<Hit>,
    /// A card being dragged with the mouse: (task key, original column,
    /// column currently under the pointer).
    pub mouse_drag: Option<(String, usize, Option<usize>)>,
    /// The card a mouse button went down on (a click opens it on release).
    pub mouse_down_card: Option<String>,
    /// The frame area of the last `update_layout` call.
    pub last_area: crate::tui::layout::Rect,
    /// This TUI runs where the opener would not reach the person: over SSH,
    /// on a terminal another account owns (`su -l`, `sudo`), or (macOS) as
    /// an account other than the one at the screen. Links are handed to the
    /// terminal (OSC 8 + OSC 52) instead.
    pub remote: bool,
    /// The URI the toast line is a clickable OSC 8 link to.
    pub link_hint: Option<String>,
}

impl App {
    /// Create a fresh app (headless — no DB handle; Phase 7 write paths
    /// no-op with a message). Used by tests and by anything that only
    /// renders/dispatches.
    pub fn new(data: TuiData) -> Self {
        Self {
            data,
            view: View::Board,
            previous_view: View::Board,
            view_history: Vec::new(),
            forward_view_history: Vec::new(),
            mode: Mode::Normal,
            palette_open: false,
            palette_query: String::new(),
            palette_selected: 0,
            palette_vim_nav: false,
            command_history: Vec::new(),
            history_index: None,
            history_draft: None,
            output: None,
            output_scroll: 0,
            output_page_rows: 5,
            prompt_session: None,
            project_selected: 0,
            task_selected: 0,
            task_focus: TaskFocus::Summary,
            task_item_selected: 0,
            log_subject: None,
            form: None,
            form_vim_nav: false,
            form_esc_armed_at: None,
            statusline_open: false,
            statusline_query: String::new(),
            notes_draft: String::new(),
            notes_dirty: false,
            pending_g: false,
            pending_space: false,
            pending_space_f: false,
            pending_space_c: false,
            message: None,
            quit: false,
            root: None,
            lun: None,
            board_project: None,
            filter_search: String::new(),
            filter_status: None,
            filter_priority: None,
            filter_scope: None,
            filter_focus: None,
            picker: None,
            active_card: None,
            board_focus_col: 0,
            col_scroll: [0; 6],
            list_view: false,
            list_scroll: 0,
            modal: None,
            section_collapsed: [
                true, true, false, true, false, true,
            ],
            help_open: false,
            picker_open: false,
            delete_dialog: None,
            toast: None,
            undo_stack: Vec::new(),
            link_undo: Vec::new(),
            new_card: None,
            live_version: 0,
            last_live_check: None,
            live_flash: None,
            clipboard_request: None,
            hits: Vec::new(),
            mouse_drag: None,
            mouse_down_card: None,
            last_area: crate::tui::layout::Rect::default(),
            remote: false,
            link_hint: None,
        }
    }

    /// Create the real TUI app (`term::launch`): keeps the open DB and
    /// the `.lun/` root so notes saves and drop/paste attachments work.
    pub fn with_store(data: TuiData, root: PathBuf, lun: Lun) -> Self {
        let mut app = Self::new(data);
        app.root = Some(root);
        app.lun = Some(lun);
        app.remote = Self::detect_remote();
        app
    }

    /// True when `open` would launch on a desktop the person is not looking
    /// at: the far side of an SSH connection, a terminal that belongs to
    /// another account (`su -l other`, `sudo`), or (macOS) a process whose
    /// account is not the one at the screen, which also covers a terminal
    /// opened later inside the switched account (nvim's `:terminal`, a
    /// `tmux` started after `su`). The opener would run in that account's
    /// own login session.
    pub fn detect_remote() -> bool {
        let ssh = ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
            .iter()
            .any(|k| std::env::var_os(k).is_some());
        Self::remote_from(
            ssh,
            super::tty::terminal_owner_uid(),
            crate::cli::screen_owner_uid(),
            super::tty::current_uid(),
        )
    }

    /// The decision behind [`App::detect_remote`], with its inputs passed in:
    /// whether an `SSH_*` variable is set, the uid that owns the terminal
    /// (`None` when there is none), the uid whose desktop the opener shows
    /// things on (`None` where the platform cannot say), and the uid this
    /// process runs as. `su -l` wipes the `SSH_*` variables, so the two
    /// owners are what still tell a switched account from the one whose
    /// window it is.
    pub fn remote_from(
        ssh_env: bool,
        terminal_owner: Option<u32>,
        screen_owner: Option<u32>,
        uid: u32,
    ) -> bool {
        let another = |owner: Option<u32>| owner.is_some_and(|owner| owner != uid);
        ssh_env || another(terminal_owner) || another(screen_owner)
    }

    pub fn form(&self) -> Option<&FormState> {
        self.form.as_ref()
    }

    fn begin_new_task_form(&mut self) {
        let project_index = self
            .data
            .current_project
            .min(self.data.projects.len().saturating_sub(1));
        self.form_vim_nav = false;
        self.form_esc_armed_at = None;
        self.form = Some(FormState::NewTask(NewTaskFormDraft {
            field: 0,
            title: String::new(),
            project_index,
            status_index: 0,
            priority_index: 0,
            assignee: "me".to_string(),
            branch: String::new(),
            labels: String::new(),
        }));
    }

    fn begin_new_project_form(&mut self) {
        self.form_vim_nav = false;
        self.form_esc_armed_at = None;
        self.form = Some(FormState::NewProject(NewProjectFormDraft {
            field: 0,
            name: String::new(),
            status_index: 0, // active
        }));
    }

    fn begin_move_task_form(&mut self) -> Result<(), String> {
        let task = self
            .current_task()
            .ok_or_else(|| "no current task to move".to_string())?;
        let project_index = task
            .project_id
            .and_then(|pid| self.data.projects.iter().position(|p| p.id == pid))
            .unwrap_or(self.data.current_project);
        self.form_vim_nav = false;
        self.form_esc_armed_at = None;
        self.form = Some(FormState::MoveTask(MoveTaskFormDraft {
            field: 0,
            project_index,
        }));
        Ok(())
    }

    pub fn form_nav(&mut self, dir: i32) {
        self.form_esc_armed_at = None;
        match self.form.as_mut() {
            Some(FormState::NewTask(d)) => {
                let n = 8_i32;
                d.field = ((d.field as i32 + dir).rem_euclid(n)) as usize;
            }
            Some(FormState::NewProject(d)) => {
                let n = 3_i32;
                d.field = ((d.field as i32 + dir).rem_euclid(n)) as usize;
            }
            Some(FormState::MoveTask(d)) => {
                let n = 2_i32;
                d.field = ((d.field as i32 + dir).rem_euclid(n)) as usize;
            }
            None => {}
        }
    }

    pub fn form_type(&mut self, ch: char) {
        self.form_vim_nav = false;
        self.form_esc_armed_at = None;
        match self.form.as_mut() {
            Some(FormState::NewTask(d)) => match d.field {
                0 => d.title.push(ch),
                4 => d.assignee.push(ch),
                5 => d.branch.push(ch),
                6 => d.labels.push(ch),
                _ => {}
            },
            Some(FormState::NewProject(d)) => {
                if d.field == 0 {
                    d.name.push(ch);
                }
            }
            _ => {}
        }
    }

    pub fn form_backspace(&mut self) {
        self.form_esc_armed_at = None;
        match self.form.as_mut() {
            Some(FormState::NewTask(d)) => match d.field {
                0 => {
                    d.title.pop();
                }
                4 => {
                    d.assignee.pop();
                }
                5 => {
                    d.branch.pop();
                }
                6 => {
                    d.labels.pop();
                }
                _ => {}
            },
            Some(FormState::NewProject(d)) => {
                if d.field == 0 {
                    d.name.pop();
                }
            }
            _ => {}
        }
    }

    pub fn form_cycle(&mut self, dir: i32) {
        self.form_esc_armed_at = None;
        let cycle = |idx: &mut usize, len: usize, dir: i32| {
            *idx = ((*idx as i32 + dir).rem_euclid(len as i32)) as usize;
        };
        match self.form.as_mut() {
            Some(FormState::NewTask(d)) => match d.field {
                1 => cycle(&mut d.project_index, self.data.projects.len().max(1), dir),
                2 => cycle(&mut d.status_index, TASK_STATUSES.len(), dir),
                3 => cycle(&mut d.priority_index, TASK_PRIORITIES.len(), dir),
                _ => {}
            },
            Some(FormState::NewProject(d)) => {
                if d.field == 1 {
                    cycle(&mut d.status_index, PROJECT_STATUSES.len(), dir);
                }
            }
            Some(FormState::MoveTask(d)) => {
                if d.field == 0 {
                    cycle(&mut d.project_index, self.data.projects.len().max(1), dir);
                }
            }
            None => {}
        }
    }

    pub fn cancel_form(&mut self) {
        self.form = None;
        self.form_vim_nav = false;
        self.form_esc_armed_at = None;
        self.go_back();
    }

    pub fn form_escape(&mut self) {
        if self.form.is_none() {
            return;
        }
        let now = Instant::now();
        let quick_second = self
            .form_esc_armed_at
            .is_some_and(|armed| now.duration_since(armed) <= FORM_ESC_CANCEL_WINDOW);
        if quick_second {
            self.cancel_form();
            return;
        }
        self.form_vim_nav = true;
        self.form_esc_armed_at = Some(now);
    }

    pub fn submit_form(&mut self) {
        self.form_esc_armed_at = None;
        let Some(form) = self.form.clone() else {
            return;
        };
        match form {
            FormState::NewTask(d) => {
                if d.field != 7 {
                    self.form_nav(1);
                    return;
                }
                let title = d.title.trim().to_string();
                if title.is_empty() {
                    self.message = Some(("title is required".to_string(), true));
                    return;
                }
                let Some(lun) = self.lun.as_ref() else {
                    self.message = Some((
                        "no store attached — create task unavailable".to_string(),
                        true,
                    ));
                    return;
                };
                let Some(project) = self.data.projects.get(d.project_index) else {
                    self.message = Some(("invalid project selection".to_string(), true));
                    return;
                };
                let project_id = project.id;
                let project_name = project.name.clone();
                let project_key = project.project_key.clone();
                let labels = d
                    .labels
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| format!("\"{}\"", s.replace('"', "\\\"")))
                    .collect::<Vec<_>>();
                let spec = TaskSpec {
                    title: title.clone(),
                    project: Some(project_id),
                    status: Some(TASK_STATUSES[d.status_index].to_string()),
                    priority: Some(TASK_PRIORITIES[d.priority_index].to_string()),
                    assignee: if d.assignee.trim().is_empty() {
                        None
                    } else {
                        Some(d.assignee.trim().to_string())
                    },
                    branch: if d.branch.trim().is_empty() {
                        None
                    } else {
                        Some(d.branch.trim().to_string())
                    },
                    labels: if labels.is_empty() {
                        None
                    } else {
                        Some(format!("[{}]", labels.join(", ")))
                    },
                    scope: None,
                    message: None,
                    user: None,
                };
                match lun.create_task(spec) {
                    Ok(task) => {
                        let _ = self.refresh_from_store();
                        if let Some(pos) = self.data.tasks.iter().position(|t| t.id == task.id) {
                            self.task_selected = pos;
                        }
                        if let Some(pos) =
                            self.data.projects.iter().position(|p| p.id == project_id)
                        {
                            self.data.current_project = pos;
                            self.project_selected = pos;
                        }
                        self.form = None;
                        self.form_vim_nav = false;
                        self.view = View::Task;
                        self.task_focus = TaskFocus::Summary;
                        self.task_item_selected = 0;
                        self.message = Some((
                            format!(
                                "Created task {} in project {} [{}]",
                                task.task_key, project_name, project_key
                            ),
                            false,
                        ));
                    }
                    Err(e) => self.message = Some((format!("create failed: {e}"), true)),
                }
            }
            FormState::NewProject(d) => {
                if d.field != 2 {
                    self.form_nav(1);
                    return;
                }
                let name = d.name.trim().to_string();
                if name.is_empty() {
                    self.message = Some(("project name is required".to_string(), true));
                    return;
                }
                let Some(lun) = self.lun.as_ref() else {
                    self.message = Some((
                        "no store attached — create project unavailable".to_string(),
                        true,
                    ));
                    return;
                };
                match lun.create_project(ProjectSpec {
                    name,
                    status: Some(PROJECT_STATUSES[d.status_index].to_string()),
                    message: None,
                    user: None,
                }) {
                    Ok(project) => {
                        let _ = self.refresh_from_store();
                        if let Some(pos) =
                            self.data.projects.iter().position(|p| p.id == project.id)
                        {
                            self.data.current_project = pos;
                            self.project_selected = pos;
                        }
                        self.form = None;
                        self.form_vim_nav = false;
                        self.view = View::Project;
                        self.message = Some((
                            format!("Created project {} [{}]", project.name, project.project_key),
                            false,
                        ));
                    }
                    Err(e) => self.message = Some((format!("create failed: {e}"), true)),
                }
            }
            FormState::MoveTask(d) => {
                if d.field != 1 {
                    self.form_nav(1);
                    return;
                }
                let Some((task_id, task_key, current_pid)) = self
                    .current_task()
                    .map(|t| (t.id, t.task_key.clone(), t.project_id))
                else {
                    self.message = Some(("no current task to move".to_string(), true));
                    return;
                };
                let Some(target) = self.data.projects.get(d.project_index).cloned() else {
                    self.message = Some(("invalid project selection".to_string(), true));
                    return;
                };
                if current_pid == Some(target.id) {
                    self.message = Some((format!("{task_key} already in {}", target.name), false));
                    return;
                }
                let Some(lun) = self.lun.as_ref() else {
                    self.message = Some(("no store attached — move unavailable".to_string(), true));
                    return;
                };
                match lun.update_task(
                    task_id,
                    TaskUpdateSpec {
                        project_id: Some(target.id),
                        message: Some(format!("move {task_key} to {}", target.name)),
                        ..Default::default()
                    },
                ) {
                    Ok(updated) => {
                        let _ = self.refresh_from_store();
                        if let Some(pos) = self.data.tasks.iter().position(|t| t.id == updated.id) {
                            self.task_selected = pos;
                        }
                        if let Some(pos) = self.data.projects.iter().position(|p| p.id == target.id)
                        {
                            self.data.current_project = pos;
                            self.project_selected = pos;
                        }
                        self.form = None;
                        self.form_vim_nav = false;
                        self.view = View::Task;
                        self.message = Some((
                            format!(
                                "Moved {} to {} [{}]",
                                task_key, target.name, target.project_key
                            ),
                            false,
                        ));
                    }
                    Err(e) => self.message = Some((format!("move failed: {e}"), true)),
                }
            }
        }
    }

    /// The current task (selection clamped into range).
    pub fn current_task(&self) -> Option<&crate::db::Task> {
        if self.data.tasks.is_empty() {
            return None;
        }
        self.data
            .tasks
            .get(self.task_selected.min(self.data.tasks.len() - 1))
    }

    pub fn current_note_links(&self) -> Vec<String> {
        let mut out = Vec::new();
        let notes = if self.mode == Mode::Insert {
            self.notes_draft.as_str()
        } else {
            self.current_task().map(|t| t.notes.as_str()).unwrap_or("")
        };
        for line in notes.lines() {
            let mut rest = line;
            while let Some(label_start) = rest.find('[') {
                let after_label = &rest[label_start + 1..];
                let Some(label_end) = after_label.find("](") else {
                    break;
                };
                let after_open = &after_label[label_end + 2..];
                let Some(uri_end) = after_open.find(')') else {
                    break;
                };
                out.push(after_open[..uri_end].to_string());
                rest = &after_open[uri_end + 1..];
            }
        }
        out
    }

    pub fn current_open_target(&self) -> Option<String> {
        let task = self.current_task()?;
        match self.task_focus {
            TaskFocus::Summary => None,
            TaskFocus::Notes => self
                .current_note_links()
                .get(self.task_item_selected)
                .cloned(),
            TaskFocus::Attachments => self
                .data
                .attachments_for_task(task.id)
                .get(self.task_item_selected)
                .map(|a| a.stored_path.clone()),
            TaskFocus::Links => self
                .data
                .links_for_task(task.id)
                .get(self.task_item_selected)
                .map(|l| l.uri.clone()),
        }
    }

    /// Whether the current task's notes buffer has unsaved edits.
    pub fn notes_modified(&self) -> bool {
        self.mode == Mode::Insert && self.notes_dirty
    }

    fn refresh_from_store(&mut self) -> Result<(), String> {
        let Some(lun) = self.lun.as_ref() else {
            return Ok(());
        };
        let sel = self.task_selected;
        let proj = self.data.current_project;
        let selected_key = self
            .data
            .projects
            .get(self.project_selected)
            .map(|p| p.project_key.clone());
        let fresh = super::data::load(
            lun,
            &self.data.version,
            &self.data.repo_path,
            self.data.branch.clone(),
            self.data.current().map(|p| p.project_key.as_str()),
        )
        .map_err(|e| e.to_string())?;
        let current_key = self.data.current().map(|p| p.project_key.clone());
        self.data = fresh;
        self.task_selected = sel.min(self.data.tasks.len().saturating_sub(1));
        // Keep the current/selected project by key, not by index, so deleting
        // a project above it does not silently move the selection. A deleted
        // project falls back to the old index, clamped.
        let last = self.data.projects.len().saturating_sub(1);
        let by_key = |k: &Option<String>, projects: &[crate::db::Project]| {
            k.as_ref()
                .and_then(|k| projects.iter().position(|p| &p.project_key == k))
        };
        self.data.current_project =
            by_key(&current_key, &self.data.projects).unwrap_or_else(|| proj.min(last));
        self.project_selected = by_key(&selected_key, &self.data.projects)
            .unwrap_or_else(|| self.project_selected.min(last));
        Ok(())
    }

    pub fn current_command_prompt(&self) -> String {
        if let Some(prompt) = self.current_prompt_label() {
            format!("{prompt}{}", self.palette_query)
        } else {
            format!("/{}", self.palette_query)
        }
    }

    pub fn current_prompt_label(&self) -> Option<String> {
        self.prompt_session
            .as_ref()
            .and_then(|s| s.prompts.get(s.answers.len()).cloned())
    }

    fn completion_app(&self) -> Option<crate::cli::App> {
        self.root
            .as_deref()
            .and_then(|root| crate::cli::App::open(root).ok())
    }

    pub fn command_suggestions(&self) -> Vec<String> {
        if self.prompt_session.is_some() {
            return Vec::new();
        }
        let app = self.completion_app();
        crate::cli::complete_line(app.as_ref(), &self.palette_query)
    }

    pub fn filtered_commands(&self) -> Vec<String> {
        self.command_suggestions()
    }

    fn quote_completion(value: &str) -> String {
        let has_ws = value.chars().any(|c| c.is_whitespace());
        if value.is_empty() || (!has_ws && !value.contains('"') && !value.contains('\\')) {
            return value.to_string();
        }
        format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
    }

    pub fn apply_selected_suggestion(&mut self) {
        self.stop_history_navigation();
        let suggestions = self.command_suggestions();
        let Some(suggestion) = suggestions.get(self.palette_selected).cloned() else {
            return;
        };
        let mut words =
            crate::cli::split_command_line(&self.palette_query).unwrap_or_else(|_| Vec::new());
        let trailing_ws = self
            .palette_query
            .chars()
            .last()
            .map(|c| c.is_whitespace())
            .unwrap_or(false);
        let suggestion = Self::quote_completion(&suggestion);
        if trailing_ws || words.is_empty() {
            words.push(suggestion);
        } else if let Some(last) = words.last_mut() {
            *last = suggestion;
        }
        self.palette_query = words.join(" ");
        self.palette_vim_nav = false;
    }

    fn record_command_history(&mut self, line: &str) {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        if self.command_history.last().map(String::as_str) == Some(line) {
            return;
        }
        self.command_history.push(line.to_string());
    }

    fn stop_history_navigation(&mut self) {
        self.history_index = None;
        self.history_draft = None;
    }

    pub fn history_prev(&mut self) {
        if self.command_history.is_empty() {
            return;
        }
        match self.history_index {
            Some(0) => {}
            Some(i) => {
                self.history_index = Some(i - 1);
                self.palette_query = self.command_history[i - 1].clone();
            }
            None => {
                self.history_draft = Some(self.palette_query.clone());
                let i = self.command_history.len() - 1;
                self.history_index = Some(i);
                self.palette_query = self.command_history[i].clone();
            }
        }
        self.palette_selected = 0;
        self.palette_vim_nav = false;
    }

    pub fn history_next(&mut self) {
        let Some(i) = self.history_index else {
            return;
        };
        if i + 1 < self.command_history.len() {
            self.history_index = Some(i + 1);
            self.palette_query = self.command_history[i + 1].clone();
        } else {
            self.palette_query = self.history_draft.take().unwrap_or_default();
            self.history_index = None;
        }
        self.palette_selected = 0;
        self.palette_vim_nav = false;
    }

    fn current_context_project_key(&self) -> Option<String> {
        if self.view == View::Task {
            if let Some(pid) = self.current_task().and_then(|t| t.project_id) {
                if let Some(project) = self.data.projects.iter().find(|p| p.id == pid) {
                    return Some(project.project_key.clone());
                }
            }
        }
        self.data.current().map(|p| p.project_key.clone())
    }

    fn normalize_command_args(&self, args: Vec<String>) -> Vec<String> {
        let mut args = args;
        if args.is_empty() {
            return args;
        }
        match args.first().map(String::as_str) {
            Some("task") if args.len() == 1 => {
                if let Some(task) = self.current_task() {
                    args.push(task.task_key.clone());
                }
            }
            Some("log") if args.len() == 1 => {
                if self.view == View::Task {
                    if let Some(task) = self.current_task() {
                        args.push(task.task_key.clone());
                    }
                } else if let Some(project) = self.data.current() {
                    args.push(project.project_key.clone());
                }
            }
            Some("status") if args.len() == 2 && args[1] == "--board" => {
                if let Some(project) = self.data.current() {
                    args.insert(1, project.project_key.clone());
                }
            }
            Some("add")
                if args.get(1).map(String::as_str) == Some("task")
                    && !args.iter().any(|a| a == "proj" || a == "project") =>
            {
                if let Some(project_key) = self.current_context_project_key() {
                    args.push("proj".to_string());
                    args.push(project_key);
                }
            }
            _ => {}
        }
        args
    }

    fn prompt_labels_for_command(&self, args: &[String]) -> Result<Vec<String>, String> {
        let mut prompts = Vec::new();
        match args.first().map(String::as_str) {
            Some("add") if args.get(1).map(String::as_str) == Some("task") => {
                prompts.extend([
                    "Status? (planning, in-work, review, waiting-on, backlog, closed): ".to_string(),
                    "Priority? (low, med, or high): ".to_string(),
                    "Assignee? (default: me): ".to_string(),
                    "Commit Message: ".to_string(),
                ]);
            }
            Some("add") if matches!(args.get(1).map(String::as_str), Some("proj" | "project")) => {
                if !args.iter().any(|a| a == "--message") {
                    prompts.push("Commit Message: ".to_string());
                }
            }
            Some("new") if matches!(args.get(1).map(String::as_str), Some("proj" | "project")) => {
                if !args.iter().any(|a| a == "--message") {
                    prompts.push("Commit Message: ".to_string());
                }
            }
            Some("move") if !args.iter().any(|a| a == "--message") => {
                prompts.push("Commit Message: ".to_string());
            }
            Some("rm") if args.get(1).map(String::as_str) == Some("task") => {
                // Same order as `cli::rm_task_command` reads stdin.
                if let (Some(lun), Some(query)) = (self.lun.as_ref(), args.get(2)) {
                    if !query.starts_with('-') {
                        let task = crate::cli::resolve_task(lun, query)
                            .map_err(|e| e.to_string())?;
                        if !args.iter().any(|a| a == "--yes" || a == "-y") {
                            prompts.push(format!(
                                "Permanently delete task {} ({})? [y/N] ",
                                task.task_key, task.title
                            ));
                        }
                    }
                }
                if !args.iter().any(|a| a == "--message") {
                    prompts.push("Commit Message: ".to_string());
                }
            }
            Some("rm") if matches!(args.get(1).map(String::as_str), Some("proj" | "project")) => {
                // Same order as `cli::rm_project_command` reads stdin: the
                // [y/N] confirm first, then the commit message.
                if let (Some(lun), Some(query)) = (self.lun.as_ref(), args.get(2)) {
                    if !query.starts_with('-') {
                        let project = crate::cli::resolve_project(lun, query)
                            .map_err(|e| e.to_string())?;
                        if project.project_key == "P-000" {
                            return Err(
                                "P-000 Unassigned is the board's default project and cannot be deleted"
                                    .to_string(),
                            );
                        }
                        let has_flag = |f: &str| args.iter().any(|a| a == f);
                        let n = lun.project_task_count(project.id).map_err(|e| e.to_string())?;
                        if n > 0 && !has_flag("--move-to") && !has_flag("--cascade") {
                            return Err(format!(
                                "{} [{}] still has {n} task{}: rerun as `rm proj {} --move-to <project>` or `rm proj {} --cascade`",
                                project.name,
                                project.project_key,
                                if n == 1 { "" } else { "s" },
                                project.project_key,
                                project.project_key,
                            ));
                        }
                        if !has_flag("--yes") && !has_flag("-y") {
                            prompts.push(format!(
                                "Delete project {} [{}]? [y/N] ",
                                project.name, project.project_key
                            ));
                        }
                    }
                }
                if !args.iter().any(|a| a == "--message") {
                    prompts.push("Commit Message: ".to_string());
                }
            }
            Some("task") => match args.get(1).map(String::as_str) {
                Some("edit") if !args.iter().any(|a| a == "--message") => {
                    prompts.push("Commit Message: ".to_string());
                }
                Some("unarchive") if !args.iter().any(|a| a == "--message") => {
                    prompts.push("Commit Message: ".to_string());
                }
                Some("complete") | Some("archive") | Some("delete") => {
                    prompts.push("Commit Message: ".to_string());
                }
                Some("reopen") => prompts.push("Commit Message: ".to_string()),
                Some(_)
                    if args.iter().any(|a| a == "--status")
                        && !args.iter().any(|a| a == "--message") =>
                {
                    prompts.push("Commit Message: ".to_string());
                }
                _ => {}
            },
            Some("proj") | Some("project")
                if args.iter().any(|a| a == "--status")
                    && !args.iter().any(|a| a == "--message") =>
            {
                prompts.push("Commit Message: ".to_string());
            }
            Some("attach")
                if matches!(args.get(1).map(String::as_str), Some("task" | "project")) =>
            {
                let Some(root) = self.root.as_deref() else {
                    return Ok(prompts);
                };
                let Some(file) = args.get(3) else {
                    return Ok(prompts);
                };
                let src = std::path::Path::new(file);
                let inside = std::path::absolute(src)
                    .ok()
                    .zip(std::path::absolute(root).ok())
                    .map(|(s, r)| s.starts_with(&r))
                    .unwrap_or(false);
                if !inside {
                    prompts.push(
                        "This path is outside the current repo. Link anyway? [y/N] ".to_string(),
                    );
                }
            }
            _ => {}
        }
        Ok(prompts)
    }

    fn select_context_from_args(&mut self, cli_app: &crate::cli::App, args: &[String]) {
        match args.first().map(String::as_str) {
            Some("task") => {
                let query = match args.get(1).map(String::as_str) {
                    Some("ls" | "edit" | "complete" | "reopen" | "archive" | "unarchive" | "delete") => {
                        args.get(2).map(String::as_str)
                    }
                    other => other,
                };
                if let Some(query) = query {
                    if let Ok(task) = crate::cli::resolve_task(&cli_app.lun, query) {
                        if let Some(pos) = self.data.tasks.iter().position(|t| t.id == task.id) {
                            self.task_selected = pos;
                        }
                    }
                }
            }
            Some("status") | Some("log") => {
                if let Some(query) = args.get(1) {
                    match crate::cli::resolve_entity(&cli_app.lun, query) {
                        Ok(crate::cli::Entity::Project(project)) => {
                            if let Some(pos) =
                                self.data.projects.iter().position(|p| p.id == project.id)
                            {
                                self.data.current_project = pos;
                                self.project_selected = pos;
                            }
                        }
                        Ok(crate::cli::Entity::Task(task)) => {
                            if let Some(pos) = self.data.tasks.iter().position(|t| t.id == task.id)
                            {
                                self.task_selected = pos;
                            }
                        }
                        Err(_) => {}
                    }
                }
            }
            Some("proj") | Some("project") => {
                if let Some(query) = args.get(1) {
                    if let Ok(project) = crate::cli::resolve_project(&cli_app.lun, query) {
                        if let Some(pos) =
                            self.data.projects.iter().position(|p| p.id == project.id)
                        {
                            self.data.current_project = pos;
                            self.project_selected = pos;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn execute_cli_args(&mut self, args: Vec<String>, command: String) {
        if self.try_open_native_command(&args) {
            return;
        }
        let Some(root) = self.root.as_deref() else {
            self.close_palette();
            self.message = Some((
                "no store attached — command execution unavailable".to_string(),
                true,
            ));
            return;
        };
        let cli_app = match crate::cli::App::open(root) {
            Ok(app) => app,
            Err(e) => {
                self.close_palette();
                self.message = Some((format!("opening command app failed: {e}"), true));
                return;
            }
        };
        let prompts = match self.prompt_labels_for_command(&args) {
            Ok(prompts) => prompts,
            Err(e) => {
                self.close_palette();
                self.message = Some((e, true));
                return;
            }
        };
        if !prompts.is_empty() {
            self.prompt_session = Some(PromptSession {
                args,
                prompts,
                answers: Vec::new(),
            });
            self.palette_query.clear();
            self.palette_selected = 0;
            if self.output.is_some() {
                self.view = View::Output;
            }
            self.message = None;
            return;
        }
        let mut reader = BufReader::new(Cursor::new(Vec::<u8>::new()));
        let result = crate::cli::run_result_in_reader(&cli_app, &args, &mut reader, Some(root));
        self.finish_command(command, &cli_app, &args, result);
    }

    fn try_open_native_command(&mut self, args: &[String]) -> bool {
        let [cmd, subcmd, title, rest @ ..] = args else {
            return false;
        };
        if cmd != "add" || subcmd != "task" {
            return false;
        }
        let project_id = match rest {
            [] => None,
            [kind, query] if kind == "proj" || kind == "project" => {
                let Some(lun) = self.lun.as_ref() else {
                    self.message = Some((
                        "no store attached — create task unavailable".to_string(),
                        true,
                    ));
                    return true;
                };
                match crate::cli::resolve_project(lun, query) {
                    Ok(project) => Some(project.id),
                    Err(e) => {
                        self.close_palette();
                        self.message = Some((e.to_string(), true));
                        return true;
                    }
                }
            }
            _ => return false,
        };
        self.enter_view(View::NewTask, title);
        if let Some(project_id) = project_id {
            if let Some(FormState::NewTask(draft)) = self.form.as_mut() {
                if let Some(pos) = self.data.projects.iter().position(|p| p.id == project_id) {
                    draft.project_index = pos;
                }
            }
        }
        true
    }

    fn finish_command(
        &mut self,
        command: String,
        cli_app: &crate::cli::App,
        args: &[String],
        result: crate::db::Result<String>,
    ) {
        match result {
            Ok(text) => {
                let _ = self.refresh_from_store();
                self.select_context_from_args(cli_app, args);
                self.record_view_transition(View::Output);
                self.output = Some(CommandOutput {
                    command,
                    text,
                    is_error: false,
                });
            }
            Err(e) => {
                let _ = self.refresh_from_store();
                self.record_view_transition(View::Output);
                self.output = Some(CommandOutput {
                    command,
                    text: format!("lun: {e}"),
                    is_error: true,
                });
            }
        }
        self.output_scroll = 0;
        self.view = View::Output;
        self.close_palette();
        self.message = None;
    }

    fn submit_prompt_answer(&mut self) {
        let answer = std::mem::take(&mut self.palette_query);
        let Some(session) = self.prompt_session.as_mut() else {
            return;
        };
        // A "no" to a [y/N] confirm ends the prompts: the command reports
        // "declined" instead of asking for a commit message first.
        let declined = session
            .prompts
            .get(session.answers.len())
            .is_some_and(|p| p.trim_end().ends_with("[y/N]"))
            && !matches!(answer.trim().to_lowercase().as_str(), "y" | "yes");
        session.answers.push(answer);
        if !declined && session.answers.len() < session.prompts.len() {
            self.palette_selected = 0;
            return;
        }
        let command = session.args.join(" ");
        let args = session.args.clone();
        let mut bytes = Vec::new();
        for answer in &session.answers {
            bytes.extend_from_slice(answer.as_bytes());
            bytes.push(b'\n');
        }
        self.prompt_session = None;
        let Some(root) = self.root.as_deref() else {
            self.close_palette();
            self.message = Some((
                "no store attached — command execution unavailable".to_string(),
                true,
            ));
            return;
        };
        let cli_app = match crate::cli::App::open(root) {
            Ok(app) => app,
            Err(e) => {
                self.close_palette();
                self.message = Some((format!("opening command app failed: {e}"), true));
                return;
            }
        };
        let mut reader = BufReader::new(Cursor::new(bytes));
        let result = crate::cli::run_result_in_reader(&cli_app, &args, &mut reader, Some(root));
        self.finish_command(command, &cli_app, &args, result);
    }

    /// Execute the current TUI command line.
    pub fn run_command(&mut self) {
        if self.prompt_session.is_some() {
            self.submit_prompt_answer();
            return;
        }
        let line = self.palette_query.trim().to_string();
        if line.is_empty() {
            self.close_palette();
            if self.output.is_some() {
                self.view = View::Output;
            }
            return;
        }
        self.record_command_history(&line);
        if line == "quit" {
            self.close_palette();
            if self.notes_modified() {
                self.message = Some((
                    "unsaved note edits — press Esc in insert mode first".to_string(),
                    true,
                ));
                return;
            }
            self.quit = true;
            return;
        }
        let args = match crate::cli::split_command_line(&line) {
            Ok(args) => {
                let args = crate::cli::normalize_invocation_args(args);
                self.normalize_command_args(args)
            }
            Err(e) => {
                self.output = Some(CommandOutput {
                    command: line.clone(),
                    text: format!("lun: {e}"),
                    is_error: true,
                });
                self.output_scroll = 0;
                self.view = View::Output;
                self.close_palette();
                return;
            }
        };
        self.execute_cli_args(args, line);
    }

    /// Switch views, resolving task/log subjects. `rest` is the command
    /// line text after the command name.
    pub fn enter_view(&mut self, view: View, rest: &str) {
        self.close_palette();
        if !self.can_leave_current_view() {
            return;
        }
        self.mode = Mode::Normal;
        self.pending_g = false;
        self.statusline_open = false;
        self.statusline_query.clear();
        self.message = None;
        match view {
            View::Output => {
                self.record_view_transition(View::Output);
                self.view = View::Output;
            }
            View::Task => {
                if rest.is_empty() {
                    if self.current_task().is_none() {
                        self.message = Some(("no tasks to show".to_string(), true));
                        return;
                    }
                } else if let Err(e) = self.select_task_query(rest) {
                    self.message = Some((e, true));
                    return;
                }
                self.record_view_transition(View::Task);
                self.task_focus = TaskFocus::Summary;
                self.task_item_selected = 0;
                self.view = View::Task;
            }
            View::Log => {
                if rest.is_empty() {
                    // Default: the current project's log.
                    self.log_subject =
                        Some(super::data::LogSubject::Project(self.data.current_project));
                } else {
                    match super::data::resolve_log_query(&self.data, rest) {
                        Ok(subject) => self.log_subject = Some(subject),
                        Err(e) => {
                            self.message = Some((e, true));
                            return;
                        }
                    }
                }
                self.record_view_transition(View::Log);
                self.view = View::Log;
            }
            View::NewTask => {
                self.begin_new_task_form();
                if let Some(FormState::NewTask(d)) = self.form.as_mut() {
                    if !rest.trim().is_empty() {
                        d.title = rest.trim().to_string();
                    }
                }
                self.record_view_transition(View::NewTask);
                self.view = View::NewTask;
            }
            View::NewProject => {
                self.begin_new_project_form();
                self.record_view_transition(View::NewProject);
                self.view = View::NewProject;
            }
            View::MoveTask => match self.begin_move_task_form() {
                Ok(()) => {
                    self.record_view_transition(View::MoveTask);
                    self.view = View::MoveTask;
                }
                Err(e) => self.message = Some((e, true)),
            },
            _ => {
                self.record_view_transition(view);
                self.view = view;
            }
        }
    }

    fn can_leave_current_view(&mut self) -> bool {
        if self.notes_modified() {
            self.message = Some((
                "unsaved note edits — press Esc in insert mode first".to_string(),
                true,
            ));
            return false;
        }
        true
    }

    fn record_view_transition(&mut self, next: View) {
        if self.view != next {
            self.view_history.push(self.view);
            self.forward_view_history.clear();
        }
        self.previous_view = self.view;
    }

    /// Select a task from a key or exact title; sets `task_selected`.
    pub fn select_task_query(&mut self, query: &str) -> Result<(), String> {
        let q = query.trim();
        if q.is_empty() {
            return Err("empty task query".to_string());
        }
        if q.starts_with("T-") {
            let pos = self
                .data
                .tasks
                .iter()
                .position(|t| t.task_key == q)
                .ok_or_else(|| format!("no task with key '{q}'"))?;
            self.task_selected = pos;
            return Ok(());
        }
        let hits: Vec<usize> = self
            .data
            .tasks
            .iter()
            .enumerate()
            .filter(|(_, t)| t.title == q)
            .map(|(i, _)| i)
            .collect();
        match hits.as_slice() {
            [] => Err(format!(
                "no task has key or title '{q}' (try `:status` to list)"
            )),
            [i] => {
                self.task_selected = *i;
                Ok(())
            }
            many => Err(format!(
                "ambiguous task '{q}': {} share this title: {} — use the task key",
                many.len(),
                many.iter()
                    .map(|&i| self.data.tasks[i].task_key.clone())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        }
    }

    /// Open the palette (reset state).
    pub fn open_palette(&mut self) {
        self.palette_open = true;
        if self.prompt_session.is_none() {
            self.palette_query.clear();
        }
        self.palette_selected = 0;
        self.palette_vim_nav = false;
        self.stop_history_navigation();
        self.clear_leader_sequence();
    }

    pub fn close_command_prompt(&mut self) {
        self.close_palette();
        if self.output.is_some() {
            self.view = View::Output;
        }
    }

    fn close_palette(&mut self) {
        self.palette_open = false;
        self.palette_query.clear();
        self.palette_selected = 0;
        self.palette_vim_nav = false;
        self.prompt_session = None;
        self.stop_history_navigation();
        self.clear_leader_sequence();
    }

    pub fn enter_palette_vim_nav(&mut self) {
        if self.prompt_session.is_none() {
            self.palette_vim_nav = true;
        }
    }

    pub fn exit_palette_vim_nav(&mut self) {
        self.palette_vim_nav = false;
    }

    pub fn clear_leader_sequence(&mut self) {
        self.pending_space = false;
        self.pending_space_f = false;
        self.pending_space_c = false;
    }

    /// `Space f f`: a live picker over card titles (and keys), fuzzy-matched
    /// as you type. Enter opens the card's task window.
    pub fn open_task_finder(&mut self) {
        self.open_picker(PickerKind::TaskFinder);
    }

    /// `Space f g`: a live picker over everything inside a card (notes, logs,
    /// links, attachments, labels, branch). Enter opens the card.
    pub fn open_text_finder(&mut self) {
        self.open_picker(PickerKind::TextFinder);
    }

    /// Append a typed character to the palette query; clamp selection.
    pub fn palette_type(&mut self, ch: char) {
        self.stop_history_navigation();
        self.palette_vim_nav = false;
        self.palette_query.push(ch);
        let n = self.command_suggestions().len();
        if n == 0 {
            self.palette_selected = 0;
        } else if self.palette_selected >= n {
            self.palette_selected = n - 1;
        }
    }

    pub fn palette_backspace(&mut self) {
        self.stop_history_navigation();
        self.palette_vim_nav = false;
        self.palette_query.pop();
        if self.prompt_session.is_some() {
            return;
        }
        let n = self.command_suggestions().len();
        if n == 0 {
            self.palette_selected = 0;
        } else if self.palette_selected >= n {
            self.palette_selected = n - 1;
        }
    }

    pub fn palette_up(&mut self) {
        let n = self.command_suggestions().len();
        if n == 0 {
            return;
        }
        self.palette_selected = if self.palette_selected == 0 {
            n - 1
        } else {
            self.palette_selected - 1
        };
    }

    pub fn palette_down(&mut self) {
        let n = self.command_suggestions().len();
        if n == 0 {
            return;
        }
        self.palette_selected = (self.palette_selected + 1) % n;
    }

    /// `D` in the project view: open the command line pre-filled with
    /// `rm proj <key>` for the highlighted project. Enter runs it through the
    /// same CLI path (refuses a project with tasks, then asks y/N).
    pub fn delete_selected_project(&mut self) {
        let Some(p) = self.data.projects.get(self.project_selected) else {
            return;
        };
        if p.project_key == "P-000" {
            self.message = Some((
                "P-000 Unassigned is the board's default project and cannot be deleted".to_string(),
                true,
            ));
            return;
        }
        let line = format!("rm proj {}", p.project_key);
        self.open_palette();
        self.palette_query = line;
    }

    /// j/k navigation in the `/project` view; Enter selects.
    pub fn project_nav(&mut self, dir: i32, select: bool) {
        if self.data.projects.is_empty() {
            return;
        }
        self.pending_g = false;
        let n = self.data.projects.len();
        self.project_selected =
            ((self.project_selected as i32 + dir).rem_euclid(n as i32)) as usize;
        if select {
            self.data.current_project = self.project_selected;
            self.message = Some((
                format!(
                    "current project: {} [{}]",
                    self.data.projects[self.project_selected].name,
                    self.data.projects[self.project_selected].project_key
                ),
                false,
            ));
        }
    }

    /// j/k task-list navigation (board/status/task views); wraps around.
    pub fn task_nav(&mut self, dir: i32) {
        if self.view == View::Output {
            self.output_scroll_by(dir);
            return;
        }
        if self.data.tasks.is_empty() {
            return;
        }
        self.pending_g = false;
        let n = self.data.tasks.len();
        self.task_selected = ((self.task_selected as i32 + dir).rem_euclid(n as i32)) as usize;
    }

    pub fn jump_top(&mut self) {
        self.pending_g = false;
        match self.view {
            View::Output => self.output_scroll = 0,
            View::Project => self.project_selected = 0,
            View::Board | View::List | View::Initial => {
                if let Some(&idx) = self.filtered_task_indices().first() {
                    let key = self.data.tasks[idx].task_key.clone();
                    self.select_key(&key);
                }
            }
            _ => self.task_selected = 0,
        }
    }

    pub fn jump_bottom(&mut self) {
        self.pending_g = false;
        match self.view {
            View::Output => {
                self.output_scroll = self
                    .output
                    .as_ref()
                    .map(|o| o.text.lines().count().saturating_sub(1))
                    .unwrap_or(0);
            }
            View::Project => {
                self.project_selected = self.data.projects.len().saturating_sub(1);
            }
            View::Board | View::List | View::Initial => {
                if let Some(&idx) = self.filtered_task_indices().last() {
                    let key = self.data.tasks[idx].task_key.clone();
                    self.select_key(&key);
                }
            }
            _ => {
                self.task_selected = self.data.tasks.len().saturating_sub(1);
            }
        }
    }

    pub fn page_nav(&mut self, dir: i32) {
        match self.view {
            View::Output => self.output_scroll_by(dir * self.output_page_rows.max(1) as i32),
            View::Project => self.project_nav(dir * 5, false),
            _ => self.task_nav(dir * 5),
        }
    }

    pub fn output_scroll_by(&mut self, dir: i32) {
        let current = self.output_scroll as i32;
        self.output_scroll = (current + dir).max(0) as usize;
    }

    pub fn update_layout_metrics(&mut self, total_height: u16) {
        self.output_page_rows = total_height.saturating_sub(5).max(1) as usize;
    }

    pub fn task_focus_next(&mut self) {
        self.pending_g = false;
        self.task_item_selected = 0;
        self.task_focus = match self.task_focus {
            TaskFocus::Summary => TaskFocus::Notes,
            TaskFocus::Notes => TaskFocus::Attachments,
            TaskFocus::Attachments => TaskFocus::Links,
            TaskFocus::Links => TaskFocus::Summary,
        };
    }

    pub fn task_focus_prev(&mut self) {
        self.pending_g = false;
        self.task_item_selected = 0;
        self.task_focus = match self.task_focus {
            TaskFocus::Summary => TaskFocus::Links,
            TaskFocus::Notes => TaskFocus::Summary,
            TaskFocus::Attachments => TaskFocus::Notes,
            TaskFocus::Links => TaskFocus::Attachments,
        };
    }

    pub fn task_item_nav(&mut self, dir: i32) -> bool {
        let len = match (self.current_task(), self.task_focus) {
            (Some(_), TaskFocus::Summary) => 0,
            (Some(_), TaskFocus::Notes) => self.current_note_links().len(),
            (Some(task), TaskFocus::Attachments) => self.data.attachments_for_task(task.id).len(),
            (Some(task), TaskFocus::Links) => self.data.links_for_task(task.id).len(),
            _ => 0,
        };
        if len == 0 {
            return false;
        }
        self.task_item_selected =
            ((self.task_item_selected as i32 + dir).rem_euclid(len as i32)) as usize;
        true
    }

    pub fn go_back(&mut self) {
        if !self.can_leave_current_view() {
            return;
        }
        if self.view == View::Task && self.task_focus != TaskFocus::Summary {
            self.task_focus = TaskFocus::Summary;
            self.task_item_selected = 0;
            return;
        }
        self.go_view_back();
    }

    pub fn go_view_back(&mut self) {
        if !self.can_leave_current_view() {
            return;
        }
        if self.view != View::Initial {
            if let Some(prev) = self.view_history.pop() {
                self.forward_view_history.push(self.view);
                self.previous_view = self.view;
                self.view = prev;
            }
        }
    }

    pub fn go_view_forward(&mut self) {
        if !self.can_leave_current_view() {
            return;
        }
        if let Some(next) = self.forward_view_history.pop() {
            if self.view != next {
                self.view_history.push(self.view);
            }
            self.previous_view = self.view;
            self.view = next;
        }
    }

    pub fn open_current_item(&mut self) {
        let Some(target) = self.current_open_target() else {
            self.message = Some(("nothing openable is selected".to_string(), true));
            return;
        };
        self.open_link(&target);
    }

    pub fn toggle_complete_current_task(&mut self) {
        let Some((task_id, task_key, done)) = self
            .current_task()
            .map(|t| (t.id, t.task_key.clone(), t.status == CLOSED_TASK_STATUS))
        else {
            self.message = Some(("no current task".to_string(), true));
            return;
        };
        let Some(lun) = self.lun.as_ref() else {
            self.message = Some((
                "no store attached — completion unavailable".to_string(),
                true,
            ));
            return;
        };
        let result = if done {
            lun.reopen_task(task_id, Some(DEFAULT_TASK_STATUS), None, None)
        } else {
            lun.complete_task(task_id, None, None)
        };
        match result {
            Ok(_) => {
                let _ = self.refresh_from_store();
                self.message = Some((
                    format!(
                        "Committed: {} {}",
                        if done { "reopen" } else { "complete" },
                        task_key
                    ),
                    false,
                ));
            }
            Err(e) => self.message = Some((format!("task update failed: {e}"), true)),
        }
    }

    /// `t` in normal mode: jump to the current task's detail view.
    pub fn open_current_task(&mut self) {
        if self.current_task().is_none() {
            self.message = Some(("no tasks to show".to_string(), true));
            return;
        }
        if self.notes_modified() {
            self.message = Some((
                "unsaved note edits — press Esc in insert mode first".to_string(),
                true,
            ));
            return;
        }
        self.mode = Mode::Normal;
        self.record_view_transition(View::Task);
        self.statusline_open = false;
        self.statusline_query.clear();
        self.task_focus = TaskFocus::Summary;
        self.task_item_selected = 0;
        self.view = View::Task;
    }

    /// `e` in normal mode (task view): start editing the current task's
    /// notes. The buffer starts from the last-committed notes text.
    pub fn enter_notes_edit(&mut self) {
        if self.current_task().is_none() || self.view != View::Task {
            return;
        }
        if self.mode == Mode::Insert && self.notes_dirty {
            return; // already editing
        }
        self.mode = Mode::Insert;
        self.notes_draft = self
            .current_task()
            .map(|t| t.notes.clone())
            .unwrap_or_default();
        self.notes_dirty = false;
        self.statusline_open = false;
        self.statusline_query.clear();
        self.message = Some((
            "note: editing notes — Esc to finish & save, Ctrl-S to save now".to_string(),
            false,
        ));
    }

    /// Insert-mode editing of the notes draft.
    pub fn notes_type(&mut self, ch: char) {
        if self.mode != Mode::Insert {
            return;
        }
        if self.modal.as_ref().is_some_and(|m| m.notes_edit) {
            self.notes_cursor_insert(ch);
            return;
        }
        self.notes_draft.push(ch);
        self.notes_dirty = true;
    }

    pub fn notes_newline(&mut self) {
        if self.mode != Mode::Insert {
            return;
        }
        if self.modal.as_ref().is_some_and(|m| m.notes_edit) {
            self.notes_cursor_insert('\n');
            return;
        }
        self.notes_draft.push('\n');
        self.notes_dirty = true;
    }

    pub fn notes_backspace(&mut self) {
        if self.mode != Mode::Insert {
            return;
        }
        if self.modal.as_ref().is_some_and(|m| m.notes_edit) {
            self.notes_cursor_backspace();
            return;
        }
        self.notes_draft.pop();
        self.notes_dirty = true;
    }

    /// `Esc` in insert mode: back to normal mode. Phase 7: Esc is "save
    /// and done" when the draft changed (vim-style write-out) — no silent
    /// data loss; an unchanged draft exits without a log entry.
    pub fn exit_insert(&mut self) {
        if self.mode != Mode::Insert {
            return;
        }
        self.mode = Mode::Normal;
        if let Some(m) = self.modal.as_mut() {
            m.notes_edit = false;
        }
        if self.notes_dirty {
            // Esc = save-and-exit: the default commit message applies
            // (`update notes for <task>`).
            self.save_notes_draft(None);
        } else if !self.notes_draft.is_empty() {
            self.message = Some(("notes unchanged — nothing to save".to_string(), false));
        }
    }

    /// Persist the notes draft to the DB (log-on-write: `UPDATE` entry)
    /// and refresh the snapshot. Called by Esc (save-and-exit) and
    /// Ctrl-S (save-and-stay); `message` is the commit message for the
    /// log entry (default: `update notes for <task>`).
    pub fn save_notes_draft(&mut self, message: Option<&str>) {
        // Copy the fields we need out of the (immutable) current-task
        // borrow BEFORE taking the mutable `self.lun` borrow, so the two
        // borrows never overlap.
        let Some((task_id, task_key)) = self.current_task().map(|t| (t.id, t.task_key.clone()))
        else {
            self.notes_dirty = false;
            return;
        };
        let Some(lun) = self.lun.as_ref() else {
            // Headless app (tests): no store to write through.
            self.message = Some((
                "no store attached — notes cannot be saved".to_string(),
                true,
            ));
            return;
        };
        let notes = self.notes_draft.trim_end().to_string();
        let result = lun.set_notes(task_id, &notes, message, None);
        match result {
            Ok(()) => {
                self.notes_dirty = false;
                self.notes_draft = notes.clone();
                // Refresh the snapshot so the rendered fields/history are
                // current; fall back to patching the task row in place.
                let committed = match message {
                    Some(m) => m.to_string(),
                    None => format!("update notes for {task_key}"),
                };
                if let Ok(fresh) = super::data::load(
                    lun,
                    &self.data.version,
                    &self.data.repo_path,
                    self.data.branch.clone(),
                    self.data
                        .current()
                        .map(|p| p.project_key.clone())
                        .as_deref(),
                ) {
                    let sel = self.task_selected;
                    let proj = self.data.current_project;
                    self.data = fresh;
                    self.task_selected = sel;
                    self.data.current_project = proj;
                } else {
                    if let Some(t) = self.data.tasks.get_mut(self.task_selected) {
                        t.notes = notes.clone();
                    }
                }
                self.message = Some((format!("Committed: {committed}"), false));
            }
            Err(e) => {
                self.message = Some((format!("save failed: {e}"), true));
            }
        }
    }

    /// Drop/paste a file into the TUI (Phase 7, docs/plan.md): the
    /// terminal delivers the dropped path as crossterm `Event::Paste`.
    /// Existing local file paths (quoted, escaped, and/or `file://` URI)
    /// are turned into markdown links with `file:///...` URIs and stored
    /// via `links` rows (no copy into `.lun/attachments/`).
    pub fn attach_dropped_file(&mut self, text: &str) {
        let paths = Self::parse_dropped_paths(text)
            .into_iter()
            .filter(|p| p.is_file())
            .collect::<Vec<_>>();
        if paths.is_empty() {
            self.message = Some((
                "drop one or more existing file paths to link them".to_string(),
                true,
            ));
            return;
        }

        // Task path: build link data first (needs &Lun), then save (needs &mut self)
        if let Some(task) = self.current_task() {
            let task_id = task.id;
            let task_key = task.task_key.clone();
            let mut notes = if self.mode == Mode::Insert {
                self.notes_draft.trim_end().to_string()
            } else {
                task.notes.trim_end().to_string()
            };

            // Phase 1: create links in DB (consumes &Lun borrow)
            let links: Vec<(String, String)> = {
                let lun = match self.lun.as_ref() {
                    Some(l) => l,
                    None => {
                        self.message = Some((
                            "no store attached — drop/paste linking is unavailable".to_string(),
                            true,
                        ));
                        return;
                    }
                };
                match Self::add_file_links(lun, LinkTarget::Task(task_id), &paths) {
                    Ok(v) => v,
                    Err(e) => {
                        self.message = Some((e, true));
                        return;
                    }
                }
            };

            // Phase 2: build notes string (no borrow on self.lun)
            for (filename, uri) in links {
                if !notes.is_empty() {
                    notes.push('\n');
                }
                notes.push_str(&format!("- [{filename}]({uri})"));
            }

            // Phase 3: save notes (needs &mut self — lun borrow is gone)
            self.notes_draft = notes;
            self.notes_dirty = true;
            self.save_notes_draft(None);
            self.message = Some((
                format!("Linked {} file path(s) on {task_key}", paths.len()),
                false,
            ));
            return;
        }

        // Project path
        let Some(project) = self.data.current().cloned() else {
            self.message = Some((
                "no store attached — drop/paste linking is unavailable".to_string(),
                true,
            ));
            return;
        };

        let lun = match self.lun.as_ref() {
            Some(l) => l,
            None => {
                self.message = Some((
                    "no store attached — drop/paste linking is unavailable".to_string(),
                    true,
                ));
                return;
            }
        };
        if let Err(e) = Self::add_file_links(lun, LinkTarget::Project(project.id), &paths) {
            self.message = Some((e, true));
            return;
        }
        let _ = self.refresh_from_store();
        self.message = Some((
            format!(
                "Linked {} file path(s) on project {}",
                paths.len(),
                project.project_key
            ),
            false,
        ));
    }

    fn add_file_links(
        lun: &Lun,
        target: LinkTarget,
        paths: &[std::path::PathBuf],
    ) -> Result<Vec<(String, String)>, String> {
        let mut out = Vec::with_capacity(paths.len());
        for path in paths {
            let filename = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            let uri = Self::file_uri_from_path(path);
            lun.add_link(target, &filename, &uri, None, None)
                .map_err(|e| format!("link failed: {e}"))?;
            out.push((filename, uri));
        }
        Ok(out)
    }

    /// `:status <query>` — run the statusline query against the log
    /// resolver; success switches to the log view, failure stays put with
    /// an error message.
    pub fn run_statusline(&mut self) {
        let q = self.statusline_query.trim().to_string();
        self.statusline_open = false;
        self.statusline_query.clear();
        let (cmd, rest) = match q.split_once(' ') {
            Some((c, r)) if !c.is_empty() => (c, r),
            Some((c, "")) => (c, ""),
            _ => ("status", q.as_str()),
        };
        if cmd != "status" {
            self.message = Some((
                format!("unknown quick action '{cmd}' (Phase 6: status)"),
                true,
            ));
            return;
        }
        match super::data::resolve_log_query(&self.data, rest) {
            Ok(subject) => {
                self.record_view_transition(View::Log);
                self.log_subject = Some(subject);
                self.view = View::Log;
                self.mode = Mode::Normal;
            }
            Err(e) => self.message = Some((e, true)),
        }
    }

    fn decode_file_uri(uri: &str) -> Option<std::path::PathBuf> {
        let rest = uri.strip_prefix("file://")?;
        let path = if let Some(r) = rest.strip_prefix("localhost") {
            r
        } else if rest.starts_with('/') {
            rest
        } else {
            return None;
        };
        if !path.starts_with('/') {
            return None;
        }
        let mut bytes = Vec::with_capacity(path.len());
        let mut i = 0;
        let b = path.as_bytes();
        while i < b.len() {
            if b[i] == b'%' && i + 2 < b.len() {
                let hex = &path[i + 1..i + 3];
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    bytes.push(v);
                    i += 3;
                    continue;
                }
            }
            bytes.push(b[i]);
            i += 1;
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            Some(std::path::PathBuf::from(std::ffi::OsString::from_vec(
                bytes,
            )))
        }
        #[cfg(not(unix))]
        {
            String::from_utf8(bytes).ok().map(std::path::PathBuf::from)
        }
    }

    fn split_shell_like(input: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut in_single = false;
        let mut in_double = false;
        let mut chars = input.trim().chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => {
                    if let Some(next) = chars.next() {
                        cur.push(next);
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
        if !cur.is_empty() {
            out.push(cur);
        }
        out
    }

    fn file_uri_from_path(path: &std::path::Path) -> String {
        let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        #[cfg(unix)]
        let raw: Vec<u8> = {
            use std::os::unix::ffi::OsStrExt;
            abs.as_os_str().as_bytes().to_vec()
        };
        #[cfg(not(unix))]
        let raw: Vec<u8> = abs.to_string_lossy().into_owned().into_bytes();
        let mut encoded = String::with_capacity(raw.len() + 8);
        for b in raw {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                    encoded.push(b as char)
                }
                _ => encoded.push_str(&format!("%{b:02X}")),
            }
        }
        format!("file://{encoded}")
    }

    pub(crate) fn parse_dropped_paths(text: &str) -> Vec<std::path::PathBuf> {
        Self::split_shell_like(text)
            .into_iter()
            .filter_map(|token| {
                if token.trim().is_empty() {
                    return None;
                }
                if let Some(path) = Self::decode_file_uri(&token) {
                    return Some(path);
                }
                Some(std::path::PathBuf::from(token))
            })
            .collect()
    }
}

// ---------------------------------------------------------------------------
// Web-board parity: board, filters, pickers, modal, live refresh, mouse
// ---------------------------------------------------------------------------

impl App {
    // ---- Filters and scope -------------------------------------------------

    pub fn board_project_name(&self) -> String {
        match self.board_project {
            Some(pid) => self
                .data
                .projects
                .iter()
                .find(|p| p.id == pid)
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "All Projects".to_string()),
            None => "All Projects".to_string(),
        }
    }

    pub fn filters_active(&self) -> bool {
        !self.filter_search.is_empty()
            || self.filter_status.is_some()
            || self.filter_priority.is_some()
            || self.filter_scope.is_some()
    }

    pub fn clear_filters(&mut self) {
        self.filter_search.clear();
        self.filter_status = None;
        self.filter_priority = None;
        self.filter_scope = None;
        self.filter_focus = None;
        self.toast = Some(("Filters cleared".to_string(), Instant::now()));
    }

    fn task_matches_scope(&self, task: &crate::db::Task) -> bool {
        if task.archived_at.is_some() {
            return false;
        }
        match self.board_project {
            Some(pid) => task.project_id == Some(pid),
            None => true,
        }
    }

    fn task_matches_filters(&self, task: &crate::db::Task) -> bool {
        if !self.filter_search.trim().is_empty() {
            let q = self.filter_search.to_lowercase();
            let hay = format!(
                "{} {} {} {}",
                task.task_key,
                task.title,
                task.notes,
                task.assignee.clone().unwrap_or_default()
            )
            .to_lowercase();
            if !hay.contains(&q) {
                return false;
            }
        }
        if let Some(s) = &self.filter_status {
            if &task.status != s {
                return false;
            }
        }
        if let Some(p) = &self.filter_priority {
            if &task.priority != p {
                return false;
            }
        }
        if let Some(s) = &self.filter_scope {
            if task.scope.as_deref() != Some(s.as_str()) {
                return false;
            }
        }
        true
    }

    /// Task indices per board column after the project scope and filters.
    pub fn column_tasks(&self) -> [Vec<usize>; 6] {
        let mut cols: [Vec<usize>; 6] = std::array::from_fn(|_| Vec::new());
        for (i, task) in self.data.tasks.iter().enumerate() {
            if !self.task_matches_scope(task) || !self.task_matches_filters(task) {
                continue;
            }
            if let Some(ci) = TASK_STATUSES.iter().position(|s| *s == task.status) {
                cols[ci].push(i);
            }
        }
        cols
    }

    /// All visible tasks in board order (column by column) — the web's
    /// `getFocusableCards`.
    pub fn filtered_task_indices(&self) -> Vec<usize> {
        self.column_tasks().into_iter().flatten().collect()
    }

    pub fn task_index_by_key(&self, key: &str) -> Option<usize> {
        self.data.tasks.iter().position(|t| t.task_key == key)
    }

    pub fn selected_task_index(&self) -> Option<usize> {
        self.active_card
            .as_deref()
            .and_then(|k| self.task_index_by_key(k))
    }

    pub fn selected_task(&self) -> Option<&crate::db::Task> {
        self.selected_task_index()
            .and_then(|i| self.data.tasks.get(i))
    }

    fn focus_column_of(&self, index: usize) -> Option<usize> {
        let task = self.data.tasks.get(index)?;
        TASK_STATUSES.iter().position(|s| *s == task.status)
    }

    pub fn select_key(&mut self, key: &str) {
        if let Some(idx) = self.task_index_by_key(key) {
            self.active_card = Some(key.to_string());
            self.task_selected = idx;
            if let Some(col) = self.focus_column_of(idx) {
                self.board_focus_col = col;
            }
        }
    }

    /// j/k: move the selection one card through the board (all columns).
    pub fn board_move(&mut self, dir: i32) {
        let flat = self.filtered_task_indices();
        if flat.is_empty() {
            return;
        }
        let cur = self
            .active_card
            .as_deref()
            .and_then(|k| flat.iter().position(|&i| self.data.tasks[i].task_key == k));
        let next = match cur {
            Some(i) => (i as i32 + dir).clamp(0, flat.len() as i32 - 1) as usize,
            None => {
                if dir > 0 {
                    0
                } else {
                    flat.len() - 1
                }
            }
        };
        let key = self.data.tasks[flat[next]].task_key.clone();
        self.select_key(&key);
    }

    /// h/l: move column focus to the nearest card in an adjacent column.
    pub fn board_column(&mut self, dir: i32) {
        let cols = self.column_tasks();
        let mut cur_col = self.board_focus_col;
        let mut row = 0usize;
        if let Some(idx) = self.selected_task_index() {
            if let Some(c) = self.focus_column_of(idx) {
                cur_col = c;
                if let Some(r) = cols[c]
                    .iter()
                    .position(|&x| x == idx)
                {
                    row = r;
                }
            }
        }
        let mut target = cur_col as i32;
        for _ in 0..5 {
            target += dir;
            if !(0..6).contains(&target) {
                return;
            }
            if !cols[target as usize].is_empty() {
                let t = target as usize;
                let r = row.min(cols[t].len() - 1);
                let key = self.data.tasks[cols[t][r]].task_key.clone();
                self.board_focus_col = t;
                self.select_key(&key);
                return;
            }
        }
    }

    // ---- Toast / live board ------------------------------------------------

    pub fn show_toast(&mut self, text: impl Into<String>) {
        self.toast = Some((text.into(), Instant::now()));
        self.link_hint = None;
    }

    /// Open a URI the way the web board would, from this terminal.
    ///
    /// Locally that is the OS opener (the same `open`/`xdg-open` the CLI
    /// uses). Over SSH, or under `su`/`sudo` (see [`App::detect_remote`]),
    /// the opener belongs to the wrong machine or account: the link is
    /// painted as an OSC 8 hyperlink (the viewer's terminal opens it on the
    /// viewer's computer) and copied to their clipboard with OSC 52 as the
    /// fallback, exactly the way the web board's link is handled by the
    /// browser on the viewer's machine.
    pub fn open_link(&mut self, uri: &str) {
        if uri.is_empty() || uri.chars().any(|c| c.is_control()) {
            self.show_toast("Refusing a link with control characters");
            return;
        }
        if self.remote {
            self.clipboard_request = Some(uri.to_string());
            self.toast = Some((format!("{uri}  — ⌘-click, or paste it (copied)"), Instant::now()));
            self.link_hint = Some(uri.to_string());
        } else {
            match crate::cli::open_target(uri) {
                Ok(()) => self.show_toast(format!("Opened {uri}")),
                Err(e) => self.show_toast(format!("open failed: {e}")),
            }
        }
    }

    pub fn toast_fresh(&self) -> bool {
        self.toast
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() < Duration::from_secs(10))
    }

    pub fn live_fresh(&self) -> bool {
        self.last_live_check
            .is_some_and(|t| t.elapsed() < Duration::from_secs(4))
    }

    pub fn live_flash_key(&self) -> Option<&str> {
        self.live_flash
            .as_ref()
            .filter(|(_, at)| at.elapsed() < Duration::from_millis(1200))
            .map(|(k, _)| k.as_str())
    }

    /// Called by the event loop about once a second. Refreshes the snapshot
    /// when another process (an agent, the web board) wrote to the database.
    pub fn live_tick(&mut self) {
        // A picker owns a focused, typed query; reloading the snapshot under
        // it would reorder matches mid-word. The first tick after it closes
        // picks up whatever changed, because the version is not consumed here.
        if self.picker.is_some() {
            return;
        }
        let Some(lun) = self.lun.as_ref() else {
            return;
        };
        let now = Instant::now();
        let due = self
            .last_live_check
            .map_or(true, |t| now.duration_since(t) >= Duration::from_millis(1000));
        if !due {
            return;
        }
        self.last_live_check = Some(now);
        let version = lun.data_version().unwrap_or(self.live_version);
        if self.live_version == 0 {
            self.live_version = version;
            return;
        }
        if version != self.live_version {
            self.live_version = version;
            self.refresh_live();
        }
    }

    /// Reload the snapshot, keeping the selected card, project and modal.
    /// Skipped while the user is typing so a refresh never eats a draft.
    pub fn refresh_live(&mut self) {
        if self.palette_open
            || self.mode == Mode::Insert
            || self
                .modal
                .as_ref()
                .is_some_and(|m| m.editing_anything() || m.notes_edit)
            || self
                .new_card
                .as_ref()
                .is_some_and(|n| !n.title.is_empty())
        {
            return;
        }
        let Some(lun) = self.lun.as_ref() else {
            return;
        };
        let before: Vec<(String, String)> = self
            .data
            .tasks
            .iter()
            .map(|t| (t.task_key.clone(), t.status.clone()))
            .collect();
        let active = self.active_card.clone();
        let modal_key = self.modal.as_ref().map(|m| m.key.clone());
        let project = self.board_project;
        let current_key = self.data.current().map(|p| p.project_key.clone());
        let Ok(fresh) = super::data::load(
            lun,
            &self.data.version,
            &self.data.repo_path,
            self.data.branch.clone(),
            current_key.as_deref(),
        ) else {
            return;
        };
        self.data = fresh;
        self.board_project = project.filter(|pid| self.data.projects.iter().any(|p| p.id == *pid));
        if let Some(key) = active {
            if let Some(idx) = self.task_index_by_key(&key) {
                self.active_card = Some(key);
                self.task_selected = idx;
            } else {
                self.active_card = None;
            }
        }
        // Flash the cards whose status changed under us.
        for (key, status) in before {
            if let Some(t) = self.data.tasks.iter().find(|t| t.task_key == key) {
                if t.status != status {
                    self.live_flash = Some((key, Instant::now()));
                    self.toast = Some((
                        format!("{} moved to {}", t.task_key, crate::cli::status_name(&t.status)),
                        Instant::now(),
                    ));
                    break;
                }
            }
        }
        if let Some(key) = modal_key {
            if self.task_index_by_key(&key).is_none() {
                self.modal = None;
                self.show_toast("The open task disappeared");
            } else {
                let idx = self.task_index_by_key(&key).unwrap();
                let link_count = self.data.links_for_task(self.data.tasks[idx].id).len();
                self.task_selected = idx;
                if let Some(m) = self.modal.as_mut() {
                    m.stops = Self::build_stops(&m.collapsed, link_count);
                }
            }
        }
    }

    // ---- Layout + hit map --------------------------------------------------

    pub fn update_layout(&mut self, area: crate::tui::layout::Rect) {
        self.last_area = area;
        self.ensure_active_visible(area);
        if self.list_view {
            let l = crate::tui::cockpit::layout(area, self);
            let visible = l.board.height.saturating_sub(1) as usize;
            if let Some(idx) = self.selected_task_index() {
                if let Some(pos) = self.filtered_task_indices().iter().position(|&i| i == idx) {
                    if pos < self.list_scroll {
                        self.list_scroll = pos;
                    } else if visible > 0 && pos + 1 > self.list_scroll + visible {
                        self.list_scroll = pos + 1 - visible;
                    }
                }
            }
        }
        if let Some(modal) = self.modal.as_ref() {
            let body_h = crate::tui::modal::layout(area, self).body.height;
            let off = crate::tui::modal::focused_row_offset(self).unwrap_or(0);
            let scroll = modal.scroll;
            let mut new_scroll = scroll;
            if off < new_scroll {
                new_scroll = off;
            } else if off + 1 > new_scroll + body_h {
                new_scroll = (off + 1).saturating_sub(body_h);
            }
            if let Some(m) = self.modal.as_mut() {
                m.scroll = new_scroll;
            }
        }
        self.hits = crate::tui::cockpit::hits(area, self);
        if self.modal.is_some() {
            self.hits.extend(self.modal_hits(area));
        }
        if self.picker.is_some() {
            self.hits.extend(self.picker_hits(area));
        }
        if self.delete_dialog.is_some() {
            self.hits.extend(self.dialog_hits(area));
        }
    }

    fn ensure_active_visible(&mut self, area: crate::tui::layout::Rect) {
        let Some(key) = self.active_card.clone() else {
            return;
        };
        let l = crate::tui::cockpit::layout(area, self);
        let cols = self.column_tasks();
        for column in &l.columns {
            let col = column.col;
            let Some(pos) = cols[col]
                .iter()
                .position(|&i| self.data.tasks[i].task_key == key)
            else {
                continue;
            };
            let inner_w = column.content.width.saturating_sub(4);
            let heights: Vec<u16> = cols[col]
                .iter()
                .filter_map(|&i| self.data.tasks.get(i))
                .map(|t| {
                    crate::tui::cockpit::card_height(&crate::tui::cockpit::card_content(
                        self, t, inner_w,
                    ))
                })
                .collect();
            let top: u16 = heights[..pos].iter().sum();
            let h = heights[pos];
            let visible = column.content.height;
            let scroll = self.col_scroll[col];
            if top < scroll as u16 {
                self.col_scroll[col] = top as usize;
            } else if top + h > scroll as u16 + visible {
                self.col_scroll[col] = (top + h).saturating_sub(visible) as usize;
            }
        }
    }

    // ---- Card actions ------------------------------------------------------

    fn write_status(&mut self, key: &str, to: &str) -> bool {
        let Some(idx) = self.task_index_by_key(key) else {
            return false;
        };
        let task = &self.data.tasks[idx];
        if task.status == to {
            return false;
        }
        let (id, from) = (task.id, task.status.clone());
        let Some(lun) = self.lun.as_ref() else {
            self.show_toast("No store attached");
            return false;
        };
        let msg = format!("update status of {} to {}", key, to);
        match lun.update_task(
            id,
            TaskUpdateSpec {
                status: Some(to.to_string()),
                message: Some(msg),
                ..Default::default()
            },
        ) {
            Ok(_) => {
                self.undo_stack.push(UndoAction::Move {
                    key: key.to_string(),
                    from,
                    to: to.to_string(),
                });
                if self.undo_stack.len() > 50 {
                    self.undo_stack.remove(0);
                }
                self.refresh_keep_selection();
                self.show_toast(format!(
                    "Moved {} to {}",
                    key,
                    crate::cli::status_name(to)
                ));
                true
            }
            Err(e) => {
                self.show_toast(format!("move failed: {e}"));
                false
            }
        }
    }

    /// Space h / Space l: move the selected card one column.
    pub fn move_active(&mut self, dir: i32) {
        let Some(key) = self.active_card.clone() else {
            return;
        };
        let Some(idx) = self.task_index_by_key(&key) else {
            return;
        };
        let status = self.data.tasks[idx].status.clone();
        let Some(ci) = TASK_STATUSES.iter().position(|s| *s == status) else {
            return;
        };
        let target = ci as i32 + dir;
        if !(0..6).contains(&target) {
            return;
        }
        let to = TASK_STATUSES[target as usize].to_string();
        self.write_status(&key, &to);
    }

    /// Space d: move the selected card straight to Closed (one undo step).
    pub fn close_active(&mut self) {
        let Some(key) = self.active_card.clone() else {
            return;
        };
        self.write_status(&key, CLOSED_TASK_STATUS);
    }

    /// u: undo the newest card move (or archive) made from this TUI.
    pub fn undo_last(&mut self) {
        let Some(action) = self.undo_stack.pop() else {
            return;
        };
        match action {
            UndoAction::Move { key, from, .. } => {
                if self.write_status(&key, &from) {
                    // write_status pushed its own entry; drop it.
                    self.undo_stack.pop();
                    self.show_toast(format!(
                        "Undid: {} back to {}",
                        key,
                        crate::cli::status_name(&from)
                    ));
                }
            }
            UndoAction::Archive { key, task_id } => {
                if let Some(lun) = self.lun.as_ref() {
                    match lun.unarchive_task(task_id, None) {
                        Ok(_) => {
                            self.refresh_keep_selection();
                            self.show_toast(format!("Restored {key}"));
                        }
                        Err(e) => self.show_toast(format!("restore failed: {e}")),
                    }
                }
            }
        }
    }

    /// x: archive the selected card with a restorable Undo entry.
    pub fn archive_active(&mut self) {
        let Some(key) = self.active_card.clone() else {
            return;
        };
        let Some(idx) = self.task_index_by_key(&key) else {
            return;
        };
        let id = self.data.tasks[idx].id;
        let Some(lun) = self.lun.as_ref() else {
            return;
        };
        match lun.archive_task(id, Some(&format!("archive {key}")), None) {
            Ok(_) => {
                self.undo_stack.push(UndoAction::Archive {
                    key: key.clone(),
                    task_id: id,
                });
                self.active_card = None;
                self.refresh_keep_selection();
                self.show_toast(format!("Archived {key} — u undo"));
            }
            Err(e) => self.show_toast(format!("archive failed: {e}")),
        }
    }

    pub fn toggle_complete_selected(&mut self) {
        let Some(key) = self.active_card.clone() else {
            return;
        };
        let Some(idx) = self.task_index_by_key(&key) else {
            return;
        };
        if self.data.tasks[idx].status == CLOSED_TASK_STATUS {
            self.write_status(&key, DEFAULT_TASK_STATUS);
        } else {
            self.write_status(&key, CLOSED_TASK_STATUS);
        }
    }

    /// Reload after a write from this TUI, keeping the selected card.
    pub fn refresh_keep_selection(&mut self) {
        let active = self.active_card.clone();
        let project = self.board_project;
        let current_key = self.data.current().map(|p| p.project_key.clone());
        let Some(lun) = self.lun.as_ref() else {
            return;
        };
        if let Ok(fresh) = super::data::load(
            lun,
            &self.data.version,
            &self.data.repo_path,
            self.data.branch.clone(),
            current_key.as_deref(),
        ) {
            self.data = fresh;
            self.board_project = project.filter(|pid| self.data.projects.iter().any(|p| p.id == *pid));
        }
        if let Some(key) = active {
            if let Some(idx) = self.task_index_by_key(&key) {
                self.active_card = Some(key);
                self.task_selected = idx;
            } else {
                self.active_card = None;
            }
        }
        if let Some(m) = self.modal.as_ref() {
            let key = m.key.clone();
            let collapsed = m.collapsed;
            if let Some(idx) = self.task_index_by_key(&key) {
                let link_count = self.data.links_for_task(self.data.tasks[idx].id).len();
                self.task_selected = idx;
                if let Some(m) = self.modal.as_mut() {
                    m.stops = Self::build_stops(&collapsed, link_count);
                }
            } else {
                self.modal = None;
            }
        }
    }

    // ---- Inline new card (a) ----------------------------------------------

    pub fn begin_new_card(&mut self) {
        let status = self
            .selected_task_index()
            .and_then(|i| self.focus_column_of(i))
            .unwrap_or(self.board_focus_col);
        self.new_card = Some(InlineNewCard {
            status,
            title: String::new(),
            project: self.board_project,
        });
        self.filter_focus = None;
    }

    pub fn new_card_type(&mut self, ch: char) {
        if let Some(n) = self.new_card.as_mut() {
            n.title.push(ch);
        }
    }

    pub fn new_card_backspace(&mut self) {
        if let Some(n) = self.new_card.as_mut() {
            n.title.pop();
        }
    }

    pub fn new_card_cancel(&mut self) {
        self.new_card = None;
    }

    pub fn new_card_submit(&mut self) {
        let Some(draft) = self.new_card.clone() else {
            return;
        };
        let title = draft.title.trim().to_string();
        if title.is_empty() {
            return;
        }
        let Some(lun) = self.lun.as_ref() else {
            self.show_toast("No store attached");
            return;
        };
        let spec = TaskSpec {
            title: title.clone(),
            project: draft.project,
            status: Some(TASK_STATUSES[draft.status].to_string()),
            priority: None,
            assignee: None,
            branch: None,
            scope: None,
            labels: None,
            message: None,
            user: None,
        };
        match lun.create_task(spec) {
            Ok(task) => {
                self.new_card = None;
                self.active_card = Some(task.task_key.clone());
                self.refresh_keep_selection();
                if let Some(idx) = self.task_index_by_key(&task.task_key) {
                    self.task_selected = idx;
                }
                self.show_toast(format!("Created {}", task.task_key));
            }
            Err(e) => self.show_toast(format!("create failed: {e}")),
        }
    }

    // ---- Pickers -----------------------------------------------------------

    pub fn open_picker(&mut self, kind: PickerKind) {
        let title = match kind {
            PickerKind::Project => "Project",
            PickerKind::Status | PickerKind::FieldStatus => "Status",
            PickerKind::Priority | PickerKind::FieldPriority => "Priority",
            PickerKind::Scope => "Scope",
            PickerKind::FieldProject => "Project",
            PickerKind::TaskFinder => "Find card by title",
            PickerKind::TextFinder => "Find text inside a card",
        }
        .to_string();
        // Preselect the current value.
        let current = match kind {
            PickerKind::Project => self.board_project.map(|p| p.to_string()).unwrap_or_default(),
            PickerKind::Status => self.filter_status.clone().unwrap_or_default(),
            PickerKind::Priority => self.filter_priority.clone().unwrap_or_default(),
            PickerKind::Scope => self.filter_scope.clone().unwrap_or_default(),
            PickerKind::FieldStatus => self
                .modal
                .as_ref()
                .map(|m| m.draft_status.clone())
                .unwrap_or_default(),
            PickerKind::FieldPriority => self
                .modal
                .as_ref()
                .map(|m| m.draft_priority.clone())
                .unwrap_or_default(),
            PickerKind::FieldProject => self
                .modal
                .as_ref()
                .and_then(|m| m.draft_project)
                .map(|p| p.to_string())
                .unwrap_or_default(),
            PickerKind::TaskFinder | PickerKind::TextFinder => String::new(),
        };
        self.picker = Some(Picker {
            kind,
            title,
            selected: 0,
            query: String::new(),
        });
        // Move selection onto the current value (if any).
        let items = self.picker_items();
        let pos = match kind {
            PickerKind::Project => self.board_project.map(|p| p.to_string()),
            PickerKind::Status => self.filter_status.clone(),
            PickerKind::Priority => self.filter_priority.clone(),
            PickerKind::Scope => self.filter_scope.clone(),
            PickerKind::FieldStatus => self.modal.as_ref().map(|m| m.draft_status.clone()),
            PickerKind::FieldPriority => self.modal.as_ref().map(|m| m.draft_priority.clone()),
            PickerKind::FieldProject => {
                self.modal.as_ref().and_then(|m| m.draft_project).map(|p| p.to_string())
            }
            PickerKind::TaskFinder | PickerKind::TextFinder => None,
        };
        if let Some(value) = pos {
            if let Some(i) = items.iter().position(|(_, v)| v.as_deref() == Some(value.as_str())) {
                if let Some(p) = self.picker.as_mut() {
                    p.selected = i;
                }
            }
        }
        let _ = current;
    }

    /// `(label, value)` rows for the open picker, filtered by its query.
    pub fn picker_items(&self) -> Vec<(String, Option<String>)> {
        let Some(p) = self.picker.as_ref() else {
            return Vec::new();
        };
        let mut items: Vec<(String, Option<String>)> = Vec::new();
        match p.kind {
            PickerKind::Project | PickerKind::FieldProject => {
                items.push(("All Projects".to_string(), None));
                for proj in &self.data.projects {
                    items.push((
                        format!("{} — {}", proj.project_key, proj.name),
                        Some(proj.id.to_string()),
                    ));
                }
            }
            PickerKind::Status | PickerKind::FieldStatus => {
                if p.kind == PickerKind::Status {
                    items.push(("All Statuses".to_string(), None));
                }
                for s in TASK_STATUSES {
                    items.push((crate::cli::status_name(s).to_string(), Some(s.to_string())));
                }
            }
            PickerKind::Priority | PickerKind::FieldPriority => {
                if p.kind == PickerKind::Priority {
                    items.push(("All Priorities".to_string(), None));
                }
                for pr in TASK_PRIORITIES {
                    items.push((pr.to_string(), Some(pr.to_string())));
                }
            }
            PickerKind::Scope => {
                items.push(("All Scopes".to_string(), None));
                for s in self.data.scope_values() {
                    items.push((s.clone(), Some(s)));
                }
            }
            PickerKind::TaskFinder => {
                let q = p.query.trim();
                let mut rows: Vec<(usize, i64)> = Vec::new();
                for (i, t) in self.data.tasks.iter().enumerate() {
                    if q.is_empty() {
                        rows.push((i, 0));
                    } else if let Some(score) = crate::textfind::fuzzy_score(&t.title, q)
                        .or_else(|| crate::textfind::fuzzy_score(&t.task_key, q).map(|s| s - 1000))
                    {
                        rows.push((i, score));
                    }
                }
                if q.is_empty() {
                    // Telescope lists the cwd before a query; here that is the
                    // most recently touched cards.
                    rows.sort_by(|a, b| {
                        self.data.tasks[b.0]
                            .updated_at
                            .cmp(&self.data.tasks[a.0].updated_at)
                    });
                } else {
                    rows.sort_by(|a, b| {
                        b.1.cmp(&a.1)
                            .then_with(|| {
                                self.data.tasks[a.0]
                                    .title
                                    .chars()
                                    .count()
                                    .cmp(&self.data.tasks[b.0].title.chars().count())
                            })
                            .then_with(|| self.data.tasks[a.0].task_key.cmp(&self.data.tasks[b.0].task_key))
                    });
                }
                for (i, _) in rows.into_iter().take(100) {
                    let t = &self.data.tasks[i];
                    items.push((
                        format!("{}  {}", t.task_key, t.title),
                        Some(t.task_key.clone()),
                    ));
                }
            }
            PickerKind::TextFinder => {
                let q = p.query.trim();
                if q.is_empty() {
                    return items;
                }
                let sources: Vec<crate::textfind::FindSource<'_>> = self
                    .data
                    .tasks
                    .iter()
                    .map(|t| crate::textfind::FindSource {
                        task_key: &t.task_key,
                        title: &t.title,
                        status: &t.status,
                        project_id: t.project_id,
                        labels: &t.labels,
                        branch: t.branch.as_deref().unwrap_or(""),
                        notes: &t.notes,
                        links: self
                            .data
                            .links_for_task(t.id)
                            .iter()
                            .map(|l| (l.label.as_str(), l.uri.as_str()))
                            .collect(),
                        attachments: self
                            .data
                            .attachments_for_task(t.id)
                            .iter()
                            .map(|a| a.filename.as_str())
                            .collect(),
                        logs: self
                            .data
                            .logs_for_task(t.id)
                            .iter()
                            .map(|e| e.message.as_str())
                            .collect(),
                    })
                    .collect();
                for h in crate::textfind::find_text_in(&sources, q).into_iter().take(100) {
                    // A title hit is already spelled out by the title itself;
                    // the field label is only useful for notes, logs, links…
                    let label = if h.field == "title" {
                        format!("{}  {}", h.task_key, h.title)
                    } else {
                        format!("{}  {} — {}: {}", h.task_key, h.title, h.field, h.snippet)
                    };
                    items.push((label, Some(h.task_key)));
                }
            }
        }
        if matches!(p.kind, PickerKind::TaskFinder | PickerKind::TextFinder) {
            return items;
        }
        if p.query.trim().is_empty() {
            return items;
        }
        let q = p.query.to_lowercase();
        items
            .into_iter()
            .filter(|(label, _)| label.to_lowercase().contains(&q))
            .collect()
    }

    /// True while the open picker is one of the finders: their query is a
    /// text box, so `j` and `k` are letters there, not navigation.
    pub fn picker_is_finder(&self) -> bool {
        matches!(
            self.picker.as_ref().map(|p| p.kind),
            Some(PickerKind::TaskFinder | PickerKind::TextFinder)
        )
    }

    pub fn picker_move(&mut self, dir: i32) {
        let n = self.picker_items().len();
        if n == 0 {
            return;
        }
        if let Some(p) = self.picker.as_mut() {
            p.selected = ((p.selected as i32 + dir).rem_euclid(n as i32)) as usize;
        }
    }

    pub fn picker_type(&mut self, ch: char) {
        if let Some(p) = self.picker.as_mut() {
            p.query.push(ch);
            p.selected = 0;
        }
    }

    pub fn picker_backspace(&mut self) {
        if let Some(p) = self.picker.as_mut() {
            p.query.pop();
            p.selected = 0;
        }
    }

    pub fn picker_apply(&mut self) {
        let Some(p) = self.picker.clone() else {
            return;
        };
        let items = self.picker_items();
        let Some((_, value)) = items.get(p.selected) else {
            self.picker = None;
            return;
        };
        let value = value.clone();
        match p.kind {
            PickerKind::Project => {
                self.board_project = value.as_deref().and_then(|v| v.parse::<i64>().ok());
                self.active_card = None;
                self.col_scroll = [0; 6];
            }
            PickerKind::FieldProject => {
                if let Some(m) = self.modal.as_mut() {
                    m.draft_project = value.as_deref().and_then(|v| v.parse::<i64>().ok());
                    m.dirty = true;
                }
            }
            PickerKind::Status => self.filter_status = value,
            PickerKind::Priority => self.filter_priority = value,
            PickerKind::Scope => self.filter_scope = value,
            PickerKind::FieldStatus => {
                if let (Some(m), Some(v)) = (self.modal.as_mut(), value) {
                    m.draft_status = v;
                    m.dirty = true;
                }
            }
            PickerKind::FieldPriority => {
                if let (Some(m), Some(v)) = (self.modal.as_mut(), value) {
                    m.draft_priority = v;
                    m.dirty = true;
                }
            }
            PickerKind::TaskFinder | PickerKind::TextFinder => {
                if let Some(key) = value {
                    self.picker = None;
                    self.open_modal_key(&key);
                    return;
                }
            }
        }
        self.picker = None;
    }

    pub fn picker_cancel(&mut self) {
        self.picker = None;
    }

    // ---- Task modal --------------------------------------------------------

    fn build_stops(collapsed: &[bool; 6], link_count: usize) -> Vec<ModalStop> {
        let mut stops = vec![ModalStop::Section(ModalSection::Details as usize)];
        if !collapsed[ModalSection::Details as usize] {
            for f in ModalField::ALL {
                stops.push(ModalStop::Field(f));
            }
        }
        stops.push(ModalStop::Section(ModalSection::Links as usize));
        if !collapsed[ModalSection::Links as usize] {
            for i in 0..link_count {
                stops.push(ModalStop::LinkRow(i));
            }
        }
        stops.push(ModalStop::Notes);
        stops.push(ModalStop::LogComposer);
        stops.push(ModalStop::Section(ModalSection::Attachments as usize));
        stops.push(ModalStop::Section(ModalSection::Prs as usize));
        stops
    }

    pub fn open_modal_key(&mut self, key: &str) {
        let Some(idx) = self.task_index_by_key(key) else {
            return;
        };
        let task = &self.data.tasks[idx];
        let link_count = self.data.links_for_task(task.id).len();
        let collapsed = self.section_collapsed;
        let modal = TaskModal {
            key: key.to_string(),
            stops: Self::build_stops(&collapsed, link_count),
            stop_index: 0,
            collapsed,
            scroll: 0,
            field_edit: None,
            log_edit: None,
            link_edit: None,
            notes_edit: false,
            notes_cursor: 0,
            link_sel: 0,
            dirty: false,
            draft_status: task.status.clone(),
            draft_priority: task.priority.clone(),
            draft_project: task.project_id,
            draft_scope: task.scope.clone().unwrap_or_default(),
            draft_assignee: task.assignee.clone().unwrap_or_default(),
            draft_title: task.title.clone(),
        };
        self.task_selected = idx;
        self.active_card = Some(key.to_string());
        self.modal = Some(modal);
        self.mode = Mode::Normal;
        self.record_view_transition(View::Task);
        self.view = View::Task;
    }

    pub fn open_selected_modal(&mut self) {
        if self.active_card.is_none() {
            let flat = self.filtered_task_indices();
            if let Some(&idx) = flat.first() {
                let key = self.data.tasks[idx].task_key.clone();
                self.select_key(&key);
            }
        }
        if let Some(key) = self.active_card.clone() {
            self.open_modal_key(&key);
        }
    }

    pub fn close_modal(&mut self) {
        if let Some(m) = self.modal.take() {
            if m.notes_edit {
                self.mode = Mode::Normal;
            }
            self.notes_dirty = false;
        }
        if self.view == View::Task {
            self.view = if self.list_view { View::List } else { View::Board };
            self.previous_view = self.view;
        }
    }

    pub fn modal_stop_on_row(&self, row: &crate::tui::modal::Row) -> bool {
        let Some(m) = self.modal.as_ref() else {
            return false;
        };
        let Some(stop) = m.stop() else {
            return false;
        };
        match (stop, &row.kind) {
            (ModalStop::Section(s), crate::tui::modal::RowKind::Section(x)) => s == *x,
            (ModalStop::Field(f), crate::tui::modal::RowKind::Field(g)) => f == *g,
            (ModalStop::LinkRow(i), crate::tui::modal::RowKind::LinkRow(x)) => i == *x,
            (ModalStop::Notes, crate::tui::modal::RowKind::NoteLine(i)) => {
                // Only the line holding the notes cursor is "focused", so the
                // highlight follows the caret instead of lighting every line.
                let cursor = m.notes_cursor.min(self.notes_draft.len());
                *i == self.notes_draft[..cursor].matches('\n').count()
            }
            (ModalStop::LogComposer, crate::tui::modal::RowKind::LogCompose) => true,
            _ => false,
        }
    }

    pub fn modal_move(&mut self, dir: i32) {
        let Some(m) = self.modal.as_mut() else {
            return;
        };
        let n = m.stops.len() as i32;
        if n == 0 {
            return;
        }
        m.stop_index = ((m.stop_index as i32 + dir).rem_euclid(n)) as usize;
    }

    /// The section the focused stop belongs to (for Enter/Esc semantics).
    fn focused_section(&self) -> Option<usize> {
        let m = self.modal.as_ref()?;
        match m.stop()? {
            ModalStop::Section(s) => Some(s),
            ModalStop::Field(_) => Some(ModalSection::Details as usize),
            ModalStop::LinkRow(_) => Some(ModalSection::Links as usize),
            ModalStop::Notes => Some(ModalSection::Notes as usize),
            ModalStop::LogComposer => Some(ModalSection::Logs as usize),
        }
    }

    pub fn modal_toggle_section(&mut self, section: usize) {
        let link_count = self
            .selected_task()
            .map(|t| self.data.links_for_task(t.id).len())
            .unwrap_or(0);
        let Some(m) = self.modal.as_mut() else {
            return;
        };
        m.collapsed[section] = !m.collapsed[section];
        self.section_collapsed = m.collapsed;
        m.stops = Self::build_stops(&m.collapsed, link_count);
        if m.stop_index >= m.stops.len() {
            m.stop_index = m.stops.len().saturating_sub(1);
        }
    }

    pub fn modal_enter(&mut self) {
        let Some(m) = self.modal.as_ref() else {
            return;
        };
        match m.stop() {
            Some(ModalStop::Section(s)) => self.modal_toggle_section(s),
            Some(ModalStop::Field(f)) => {
                if f.is_select() {
                    let kind = match f {
                        ModalField::Status => PickerKind::FieldStatus,
                        ModalField::Priority => PickerKind::FieldPriority,
                        ModalField::Project => PickerKind::FieldProject,
                        _ => return,
                    };
                    self.open_picker(kind);
                } else {
                    let current = match f {
                        ModalField::Scope => m.draft_scope.clone(),
                        ModalField::Assignee => m.draft_assignee.clone(),
                        ModalField::Title => m.draft_title.clone(),
                        _ => String::new(),
                    };
                    if let Some(m) = self.modal.as_mut() {
                        m.field_edit = Some(FieldEdit {
                            field: f,
                            buffer: current,
                        });
                    }
                }
            }
            Some(ModalStop::LinkRow(i)) => self.modal_open_link(i),
            Some(ModalStop::Notes) => self.modal_notes_begin(),
            Some(ModalStop::LogComposer) => {
                if let Some(m) = self.modal.as_mut() {
                    m.log_edit = Some(String::new());
                }
            }
            None => {}
        }
    }

    pub fn modal_notes_begin(&mut self) {
        let Some(task) = self.selected_task() else {
            return;
        };
        let notes = task.notes.clone();
        if let Some(m) = self.modal.as_mut() {
            m.notes_edit = true;
            m.notes_cursor = notes.len();
        }
        self.mode = Mode::Insert;
        self.notes_draft = notes;
        self.notes_dirty = false;
    }

    /// Save the modal: every changed Details field in one `update_task`, and
    /// the notes through `set_notes`. Closes the modal on success (web Save).
    pub fn modal_save(&mut self) {
        let Some(m) = self.modal.clone() else {
            return;
        };
        let Some(idx) = self.selected_task_index() else {
            return;
        };
        let task = self.data.tasks[idx].clone();
        let mut spec = TaskUpdateSpec::default();
        let mut changed = false;
        if !m.draft_title.trim().is_empty() && m.draft_title != task.title {
            spec.title = Some(m.draft_title.trim().to_string());
            changed = true;
        }
        if m.draft_status != task.status {
            spec.status = Some(m.draft_status.clone());
            changed = true;
        }
        if m.draft_priority != task.priority {
            spec.priority = Some(m.draft_priority.clone());
            changed = true;
        }
        if m.draft_project != task.project_id {
            spec.project_id = m.draft_project;
            changed = true;
        }
        let scope = if m.draft_scope.trim().is_empty() {
            None
        } else {
            Some(m.draft_scope.trim().to_string())
        };
        if scope != task.scope {
            spec.scope = Some(scope);
            changed = true;
        }
        let assignee = if m.draft_assignee.trim().is_empty() {
            None
        } else {
            Some(m.draft_assignee.trim().to_string())
        };
        if assignee != task.assignee {
            spec.assignee = Some(assignee);
            changed = true;
        }
        if !changed {
            if self.notes_dirty {
                self.save_notes_draft(None);
            } else {
                self.show_toast("No changes to save");
            }
            return;
        }
        spec.message = Some(format!("update {}", task.task_key));
        let Some(lun) = self.lun.as_ref() else {
            self.show_toast("No store attached");
            return;
        };
        match lun.update_task(task.id, spec) {
            Ok(_) => {
                if self.notes_dirty {
                    self.save_notes_draft(None);
                }
                self.mode = Mode::Normal;
                self.notes_dirty = false;
                self.refresh_keep_selection();
                self.show_toast(format!("Saved {}", task.task_key));
                self.close_modal();
            }
            Err(e) => self.show_toast(format!("save failed: {e}")),
        }
    }

    pub fn modal_close_task(&mut self) {
        let Some(task) = self.selected_task().cloned() else {
            return;
        };
        if task.status == CLOSED_TASK_STATUS {
            self.show_toast("Task is already closed");
            return;
        }
        let Some(lun) = self.lun.as_ref() else {
            return;
        };
        match lun.update_task(
            task.id,
            TaskUpdateSpec {
                status: Some(CLOSED_TASK_STATUS.to_string()),
                message: Some(format!("complete {}", task.task_key)),
                ..Default::default()
            },
        ) {
            Ok(_) => {
                self.refresh_keep_selection();
                self.show_toast(format!("Closed {}", task.task_key));
                self.close_modal();
            }
            Err(e) => self.show_toast(format!("close failed: {e}")),
        }
    }

    // Field editing --------------------------------------------------------

    pub fn field_edit_type(&mut self, ch: char) {
        if let Some(m) = self.modal.as_mut() {
            if let Some(e) = m.field_edit.as_mut() {
                e.buffer.push(ch);
            }
        }
    }

    pub fn field_edit_backspace(&mut self) {
        if let Some(m) = self.modal.as_mut() {
            if let Some(e) = m.field_edit.as_mut() {
                e.buffer.pop();
            }
        }
    }

    pub fn field_edit_commit(&mut self) {
        let Some(m) = self.modal.as_mut() else {
            return;
        };
        let Some(edit) = m.field_edit.take() else {
            return;
        };
        match edit.field {
            ModalField::Scope => m.draft_scope = edit.buffer,
            ModalField::Assignee => m.draft_assignee = edit.buffer,
            ModalField::Title => m.draft_title = edit.buffer,
            _ => {}
        }
        m.dirty = true;
    }

    pub fn field_edit_cancel(&mut self) {
        if let Some(m) = self.modal.as_mut() {
            m.field_edit = None;
        }
    }

    // Log composer ---------------------------------------------------------

    pub fn log_compose_type(&mut self, ch: char) {
        if let Some(m) = self.modal.as_mut() {
            if let Some(buf) = m.log_edit.as_mut() {
                buf.push(ch);
            }
        }
    }

    pub fn log_compose_backspace(&mut self) {
        if let Some(m) = self.modal.as_mut() {
            if let Some(buf) = m.log_edit.as_mut() {
                buf.pop();
            }
        }
    }

    pub fn log_compose_submit(&mut self) {
        let Some(m) = self.modal.as_ref() else {
            return;
        };
        let Some(message) = m.log_edit.clone() else {
            return;
        };
        let message = message.trim().to_string();
        if message.is_empty() {
            if let Some(m) = self.modal.as_mut() {
                m.log_edit = None;
            }
            return;
        }
        let Some(task) = self.selected_task().cloned() else {
            return;
        };
        let Some(lun) = self.lun.as_ref() else {
            return;
        };
        match lun.insert_log("task", task.id, "me", "COMMIT", &message, "{}") {
            Ok(_) => {
                if let Some(m) = self.modal.as_mut() {
                    m.log_edit = None;
                }
                self.refresh_keep_selection();
                self.show_toast("Log entry added");
            }
            Err(e) => self.show_toast(format!("log failed: {e}")),
        }
    }

    pub fn log_compose_cancel(&mut self) {
        if let Some(m) = self.modal.as_mut() {
            m.log_edit = None;
        }
    }

    // Links ----------------------------------------------------------------

    pub fn modal_open_link(&mut self, i: usize) {
        let Some(task) = self.selected_task().cloned() else {
            return;
        };
        let links = self.data.links_for_task(task.id);
        if let Some(link) = links.get(i) {
            let uri = link.uri.clone();
            self.open_link(&uri);
        }
    }

    pub fn modal_delete_link(&mut self, i: usize) {
        let Some(task) = self.selected_task().cloned() else {
            return;
        };
        let links: Vec<crate::db::Link> = self
            .data
            .links_for_task(task.id)
            .into_iter()
            .cloned()
            .collect();
        let Some(link) = links.get(i) else {
            return;
        };
        let (label, uri) = (link.label.clone(), link.uri.clone());
        let Some(lun) = self.lun.as_ref() else {
            return;
        };
        match lun.delete_link(link.id, None) {
            Ok(_) => {
                self.link_undo
                    .push((task.task_key.clone(), label.clone(), uri.clone()));
                self.refresh_keep_selection();
                self.show_toast(format!("Deleted link “{label}” — u restores"));
            }
            Err(e) => self.show_toast(format!("delete link failed: {e}")),
        }
    }

    pub fn undo_link(&mut self) {
        let Some((key, label, uri)) = self.link_undo.pop() else {
            return;
        };
        let Some(task) = self
            .data
            .tasks
            .iter()
            .find(|t| t.task_key == key)
            .cloned()
        else {
            return;
        };
        let Some(lun) = self.lun.as_ref() else {
            return;
        };
        match lun.add_link(LinkTarget::Task(task.id), &label, &uri, None, None) {
            Ok(_) => {
                self.refresh_keep_selection();
                self.show_toast(format!("Restored link “{label}”"));
            }
            Err(e) => self.show_toast(format!("restore link failed: {e}")),
        }
    }

    pub fn link_edit_begin(&mut self) {
        if let Some(m) = self.modal.as_mut() {
            m.link_edit = Some(LinkEdit {
                label: String::new(),
                uri: String::new(),
                field: 1,
            });
        }
    }

    pub fn link_edit_type(&mut self, ch: char) {
        if let Some(m) = self.modal.as_mut() {
            if let Some(e) = m.link_edit.as_mut() {
                if e.field == 0 {
                    e.label.push(ch);
                } else {
                    e.uri.push(ch);
                }
            }
        }
    }

    pub fn link_edit_backspace(&mut self) {
        if let Some(m) = self.modal.as_mut() {
            if let Some(e) = m.link_edit.as_mut() {
                if e.field == 0 {
                    e.label.pop();
                } else {
                    e.uri.pop();
                }
            }
        }
    }

    pub fn link_edit_tab(&mut self) {
        if let Some(m) = self.modal.as_mut() {
            if let Some(e) = m.link_edit.as_mut() {
                e.field = 1 - e.field;
            }
        }
    }

    pub fn link_edit_submit(&mut self) {
        let Some(m) = self.modal.as_ref() else {
            return;
        };
        let Some(edit) = m.link_edit.clone() else {
            return;
        };
        let uri = edit.uri.trim().to_string();
        if uri.is_empty() {
            return;
        }
        let Some(task) = self.selected_task().cloned() else {
            return;
        };
        let label = if edit.label.trim().is_empty() {
            uri.clone()
        } else {
            edit.label.trim().to_string()
        };
        let Some(lun) = self.lun.as_ref() else {
            return;
        };
        match lun.add_link(LinkTarget::Task(task.id), &label, &uri, None, None) {
            Ok(_) => {
                if let Some(m) = self.modal.as_mut() {
                    m.link_edit = None;
                }
                self.refresh_keep_selection();
                self.show_toast("Link added");
            }
            Err(e) => self.show_toast(format!("add link failed: {e}")),
        }
    }

    pub fn link_edit_cancel(&mut self) {
        if let Some(m) = self.modal.as_mut() {
            m.link_edit = None;
        }
    }

    // ---- Delete dialogs ----------------------------------------------------

    pub fn open_delete_task_dialog(&mut self) {
        let Some(task) = self.selected_task().cloned() else {
            return;
        };
        self.delete_dialog = Some(DeleteDialog {
            kind: DeleteKind::Task,
            title: "Delete task".to_string(),
            summary: format!(
                "{} — {} will be deleted permanently, with its history, links and attachments. Press x on a card to archive instead.",
                task.task_key, task.title
            ),
            options: vec!["Cancel".to_string(), "Delete forever".to_string()],
            selected: 0,
            task_id: Some(task.id),
            project_id: None,
            move_to: None,
        });
    }

    pub fn open_delete_project_dialog(&mut self) {
        let Some(pid) = self.board_project else {
            return;
        };
        let Some(project) = self.data.projects.iter().find(|p| p.id == pid).cloned() else {
            return;
        };
        if project.project_key == "P-000" {
            self.show_toast("P-000 Unassigned cannot be deleted");
            return;
        }
        let tasks = self
            .data
            .tasks
            .iter()
            .filter(|t| t.project_id == Some(pid) && t.archived_at.is_none())
            .count();
        let move_to = self
            .data
            .projects
            .iter()
            .find(|p| p.id != pid && p.project_key == "P-000")
            .map(|p| p.id);
        let mut options = vec!["Cancel".to_string()];
        let mut summary = format!(
            "{} [{}] — {tasks} task{}.",
            project.name,
            project.project_key,
            if tasks == 1 { "" } else { "s" }
        );
        if tasks > 0 {
            summary.push_str(" Choose whether its tasks move to P-000 Unassigned or are deleted too.");
            if move_to.is_some() {
                options.push("Move the tasks to P-000 Unassigned".to_string());
            }
            options.push(format!("Delete the project and its {tasks} tasks"));
        } else {
            options.push("Delete project".to_string());
        }
        self.delete_dialog = Some(DeleteDialog {
            kind: DeleteKind::Project,
            title: "Delete project".to_string(),
            summary,
            options,
            selected: 0,
            task_id: None,
            project_id: Some(pid),
            move_to,
        });
    }

    pub fn dialog_move(&mut self, dir: i32) {
        if let Some(d) = self.delete_dialog.as_mut() {
            let n = d.options.len() as i32;
            if n > 0 {
                d.selected = ((d.selected as i32 + dir).rem_euclid(n)) as usize;
            }
        }
    }

    pub fn dialog_cancel(&mut self) {
        self.delete_dialog = None;
    }

    pub fn dialog_confirm(&mut self) {
        let Some(d) = self.delete_dialog.clone() else {
            return;
        };
        if d.selected == 0 {
            self.delete_dialog = None;
            return;
        }
        match d.kind {
            DeleteKind::Task => {
                let Some(id) = d.task_id else { return };
                let Some(lun) = self.lun.as_ref() else { return };
                let key = self
                    .data
                    .tasks
                    .iter()
                    .find(|t| t.id == id)
                    .map(|t| t.task_key.clone())
                    .unwrap_or_default();
                match lun.delete_task(id, Some(&format!("delete task {key}")), None) {
                    Ok(done) => {
                        self.remove_attachment_files(&done.attachment_paths);
                        self.active_card = None;
                        self.modal = None;
                        self.delete_dialog = None;
                        self.refresh_keep_selection();
                        self.show_toast(format!("Deleted {key}"));
                    }
                    Err(e) => self.show_toast(format!("delete failed: {e}")),
                }
            }
            DeleteKind::Project => {
                let Some(pid) = d.project_id else { return };
                let move_to = d.move_to;
                let mode = if d.options[d.selected].starts_with("Move") {
                    match move_to {
                        Some(pid) => crate::db::ProjectDeleteMode::MoveTo(pid),
                        None => crate::db::ProjectDeleteMode::RefuseIfNotEmpty,
                    }
                } else if d.options[d.selected].starts_with("Delete") && d.options.len() > 2 {
                    crate::db::ProjectDeleteMode::Cascade
                } else {
                    crate::db::ProjectDeleteMode::RefuseIfNotEmpty
                };
                let Some(lun) = self.lun.as_ref() else { return };
                match lun.delete_project(pid, mode, Some("delete project"), None) {
                    Ok(done) => {
                        self.remove_attachment_files(&done.attachment_paths);
                        self.board_project = None;
                        self.delete_dialog = None;
                        self.refresh_keep_selection();
                        self.show_toast(format!("Deleted {}", done.project.name));
                    }
                    Err(e) => self.show_toast(format!("delete failed: {e}")),
                }
            }
        }
    }

    fn remove_attachment_files(&self, paths: &[String]) {
        let Some(root) = self.root.as_ref() else {
            return;
        };
        let managed = root.join(".lun/attachments");
        for path in paths {
            let p = std::path::Path::new(path);
            if p.starts_with(&managed) {
                let _ = std::fs::remove_file(p);
            }
        }
    }

    // ---- Header buttons ----------------------------------------------------

    pub fn header_action(&mut self, button: HeaderButton) {
        match button {
            HeaderButton::ProjectPicker => self.open_picker(PickerKind::Project),
            HeaderButton::NewCard => self.begin_new_card(),
            HeaderButton::NewProject => self.enter_view(View::NewProject, ""),
            HeaderButton::DeleteProject => self.open_delete_project_dialog(),
            HeaderButton::List => self.set_list_view(true),
            HeaderButton::Board => self.set_list_view(false),
        }
    }

    pub fn set_list_view(&mut self, list: bool) {
        self.list_view = list;
        self.view = if list { View::List } else { View::Board };
        self.list_scroll = 0;
    }

    /// `Space c p`: copy the selected card's task key. The event loop writes
    /// it to the system clipboard with OSC 52.
    pub fn copy_selected_key(&mut self) {
        match self.active_card.clone() {
            Some(key) => {
                self.clipboard_request = Some(key.clone());
                self.show_toast(format!("Copied {key}"));
            }
            None => self.show_toast("No card selected"),
        }
    }

    /// Ctrl-L / `o`: open the selected card's first link.
    pub fn open_first_link(&mut self) {
        let Some(task) = self.selected_task().cloned() else {
            return;
        };
        let links = self.data.links_for_task(task.id);
        match links.first() {
            Some(link) => {
                let uri = link.uri.clone();
                self.open_link(&uri);
            }
            None => self.show_toast("No link on the selected card"),
        }
    }

    // ---- Mouse -------------------------------------------------------------

    pub fn handle_mouse(&mut self, x: u16, y: u16, kind: crate::tui::event::MouseEventKind) {
        use crate::tui::event::{MouseButton, MouseEventKind};
        let point_hit = |hits: &[Hit], x: u16, y: u16| -> Option<HitAction> {
            hits.iter()
                .rev()
                .find(|h| {
                    x >= h.rect.left()
                        && x < h.rect.right()
                        && y >= h.rect.top()
                        && y < h.rect.bottom()
                })
                .map(|h| h.action)
        };
        match kind {
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let dir = if matches!(kind, MouseEventKind::ScrollUp) { -3 } else { 3 };
                if let Some(m) = self.modal.as_ref() {
                    let l = crate::tui::modal::layout(self.last_area, self);
                    if x >= l.rect.left()
                        && x < l.rect.right()
                        && y >= l.rect.top()
                        && y < l.rect.bottom()
                    {
                        let m = self.modal.as_mut().unwrap();
                        m.scroll = (m.scroll as i32 + dir).max(0) as u16;
                        return;
                    }
                }
                if self.list_view {
                    let rows = self.filtered_task_indices().len();
                    self.list_scroll = (self.list_scroll as i32 + dir)
                        .clamp(0, rows.saturating_sub(1) as i32)
                        as usize;
                    return;
                }
                // Scroll the column under the pointer.
                let l = crate::tui::cockpit::layout(self.last_area, self);
                for column in &l.columns {
                    if x >= column.rect.left()
                        && x < column.rect.right()
                        && y >= column.rect.top()
                        && y < column.rect.bottom()
                    {
                        let col = column.col;
                        let inner_w = column.content.width.saturating_sub(4);
                        let total = crate::tui::cockpit::column_stack_height(self, col, inner_w);
                        let max = total.saturating_sub(column.content.height);
                        self.col_scroll[col] = (self.col_scroll[col] as i32 + dir)
                            .clamp(0, max as i32)
                            as usize;
                        return;
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                if let Some(action) = point_hit(&self.hits.clone(), x, y) {
                    match action {
                        HitAction::PickerItem(i) => {
                            if let Some(p) = self.picker.as_mut() {
                                p.selected = i;
                            }
                            self.picker_apply();
                        }
                        HitAction::DialogOption(i) => {
                            if let Some(d) = self.delete_dialog.as_mut() {
                                d.selected = i;
                            }
                            self.dialog_confirm();
                        }
                        HitAction::ModalClose => self.close_modal(),
                        HitAction::ModalButton(b) => match b {
                            ModalButton::Save => self.modal_save(),
                            ModalButton::CloseTask => self.modal_close_task(),
                            ModalButton::DeleteTask => self.open_delete_task_dialog(),
                        },
                        HitAction::ModalRow(offset) => {
                            // Focus the stop that owns this row; a field row
                            // also starts editing (the web focuses its input).
                            if let Some(task) = self.selected_task().cloned() {
                                let rows = crate::tui::modal::rows(self, &task);
                                if let Some(row) = rows.iter().find(|r| r.offset == offset) {
                                    self.select_stop_for_row(&row.kind);
                                    if let crate::tui::modal::RowKind::Field(f) = &row.kind {
                                        if !f.is_select() {
                                            let f = *f;
                                            let current = match f {
                                                ModalField::Scope => self
                                                    .modal
                                                    .as_ref()
                                                    .map(|m| m.draft_scope.clone())
                                                    .unwrap_or_default(),
                                                ModalField::Assignee => self
                                                    .modal
                                                    .as_ref()
                                                    .map(|m| m.draft_assignee.clone())
                                                    .unwrap_or_default(),
                                                ModalField::Title => self
                                                    .modal
                                                    .as_ref()
                                                    .map(|m| m.draft_title.clone())
                                                    .unwrap_or_default(),
                                                _ => String::new(),
                                            };
                                            if let Some(m) = self.modal.as_mut() {
                                                m.field_edit = Some(FieldEdit {
                                                    field: f,
                                                    buffer: current,
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        HitAction::Task(i) => {
                            if let Some(task) = self.data.tasks.get(i) {
                                let key = task.task_key.clone();
                                self.select_key(&key);
                                self.mouse_down_card = Some(key);
                            }
                        }
                        HitAction::Column(c) => {
                            self.board_focus_col = c;
                        }
                        HitAction::Header(b) => self.header_action(b),
                        HitAction::Filter(f) => {
                            self.filter_focus = Some(f);
                            match f {
                                FilterFocus::Status => self.open_picker(PickerKind::Status),
                                FilterFocus::Priority => self.open_picker(PickerKind::Priority),
                                FilterFocus::Scope => self.open_picker(PickerKind::Scope),
                                _ => {}
                            }
                        }
                    }
                    return;
                }
                // Clicking outside the modal closes it.
                if self.modal.is_some() {
                    let l = crate::tui::modal::layout(self.last_area, self);
                    if x < l.rect.left()
                        || x >= l.rect.right()
                        || y < l.rect.top()
                        || y >= l.rect.bottom()
                    {
                        self.close_modal();
                    }
                }
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some(key) = self.mouse_down_card.clone() {
                    let l = crate::tui::cockpit::layout(self.last_area, self);
                    let over = l
                        .columns
                        .iter()
                        .find(|c| x >= c.rect.left() && x < c.rect.right())
                        .map(|c| c.col);
                    self.mouse_drag = Some((
                        key,
                        self.focus_column_of(self.task_index_by_key(&self.mouse_down_card.clone().unwrap()).unwrap_or(0))
                            .unwrap_or(self.board_focus_col),
                        over,
                    ));
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some((key, from, over)) = self.mouse_drag.take() {
                    if let Some(to) = over {
                        if to != from {
                            let target = TASK_STATUSES[to].to_string();
                            self.write_status(&key, &target);
                        }
                    }
                    self.mouse_down_card = None;
                    return;
                }
                if let Some(key) = self.mouse_down_card.take() {
                    // A click (not a drag) opens the card, like the web.
                    self.open_modal_key(&key);
                }
            }
            _ => {}
        }
    }

    fn select_stop_for_row(&mut self, kind: &crate::tui::modal::RowKind) {
        use crate::tui::modal::RowKind;
        let Some(m) = self.modal.as_ref() else {
            return;
        };
        let target = match kind {
            RowKind::Section(s) => ModalStop::Section(*s),
            RowKind::Field(f) => ModalStop::Field(*f),
            RowKind::LinkRow(i) => ModalStop::LinkRow(*i),
            RowKind::NoteLine(_) => ModalStop::Notes,
            RowKind::LogCompose => ModalStop::LogComposer,
            _ => return,
        };
        if let Some(pos) = m.stops.iter().position(|s| *s == target) {
            if let Some(m) = self.modal.as_mut() {
                m.stop_index = pos;
            }
        }
    }

    // ---- Hit regions of the overlays --------------------------------------

    fn modal_hits(&self, area: crate::tui::layout::Rect) -> Vec<Hit> {
        let mut out = Vec::new();
        let Some(task) = self.current_task() else {
            return out;
        };
        let l = crate::tui::modal::layout(area, self);
        out.push(Hit {
            rect: crate::tui::layout::Rect::new(l.header.right().saturating_sub(3), l.header.top(), 3, 1),
            action: HitAction::ModalClose,
        });
        let m = self.modal.as_ref().unwrap();
        for row in crate::tui::modal::rows(self, task) {
            let y = l.body.top() as i32 + row.offset as i32 - m.scroll as i32;
            if y >= l.body.top() as i32 && y < l.body.bottom() as i32 {
                out.push(Hit {
                    rect: crate::tui::layout::Rect::new(l.body.left(), y as u16, l.body.width, 1),
                    action: HitAction::ModalRow(row.offset),
                });
            }
        }
        // Footer buttons, right-aligned exactly like `modal::paint_modal`.
        let y = l.footer.top();
        let mut right = l.rect.right().saturating_sub(2);
        for (text, action) in [
            ("Delete task", ModalButton::DeleteTask),
            ("Close task", ModalButton::CloseTask),
            ("Save", ModalButton::Save),
        ] {
            let w = crate::tui::width::str_width(text) as u16 + 2;
            if right < l.rect.left() + 4 {
                break;
            }
            right -= w;
            out.push(Hit {
                rect: crate::tui::layout::Rect::new(right, y, w, 1),
                action: HitAction::ModalButton(action),
            });
            right = right.saturating_sub(1);
        }
        out
    }

    fn picker_hits(&self, area: crate::tui::layout::Rect) -> Vec<Hit> {
        let mut out = Vec::new();
        let Some(p) = self.picker.as_ref() else {
            return out;
        };
        let items = self.picker_items();
        let h = (items.len() as u16 + 4)
            .min(area.height.saturating_sub(2))
            .max(4);
        let rect = crate::tui::cockpit::overlay_rect(area, 46, h);
        let body = crate::tui::layout::Rect::new(
            rect.left() + 1,
            rect.top() + 1,
            rect.width - 2,
            rect.height - 3,
        );
        let scroll = if p.selected >= body.height as usize {
            p.selected - body.height as usize + 1
        } else {
            0
        };
        for (i, _) in items.iter().enumerate().skip(scroll) {
            let y = body.top() + (i - scroll) as u16;
            if y >= body.bottom() {
                break;
            }
            out.push(Hit {
                rect: crate::tui::layout::Rect::new(body.left(), y, body.width, 1),
                action: HitAction::PickerItem(i),
            });
        }
        out
    }

    fn dialog_hits(&self, area: crate::tui::layout::Rect) -> Vec<Hit> {
        let mut out = Vec::new();
        let Some(d) = self.delete_dialog.as_ref() else {
            return out;
        };
        let rect = crate::tui::cockpit::overlay_rect(area, 70, 16);
        let body = crate::tui::layout::Rect::new(
            rect.left() + 2,
            rect.top() + 2,
            rect.width - 4,
            rect.height - 4,
        );
        // Options sit after the wrapped summary + one blank line.
        let summary_lines = crate::tui::cockpit::wrap(&d.summary, body.width, 4).len() as u16;
        let mut y = body.top() + summary_lines + 1;
        for (i, _) in d.options.iter().enumerate() {
            if y >= body.bottom() {
                break;
            }
            out.push(Hit {
                rect: crate::tui::layout::Rect::new(body.left(), y, body.width, 1),
                action: HitAction::DialogOption(i),
            });
            y += 1;
        }
        out
    }
}

impl App {
    // ---- Notes cursor editing ---------------------------------------------

    fn notes_cursor_insert(&mut self, ch: char) {
        let pos = self
            .modal
            .as_ref()
            .map(|m| m.notes_cursor)
            .unwrap_or(self.notes_draft.len());
        let mut pos = pos.min(self.notes_draft.len());
        while pos > 0 && !self.notes_draft.is_char_boundary(pos) {
            pos -= 1;
        }
        self.notes_draft.insert(pos, ch);
        if let Some(m) = self.modal.as_mut() {
            m.notes_cursor = pos + ch.len_utf8();
        }
        self.notes_dirty = true;
    }

    pub fn notes_cursor_left(&mut self) {
        if let Some(m) = self.modal.as_mut() {
            let mut pos = m.notes_cursor;
            if pos > 0 {
                pos -= 1;
                while pos > 0 && !self.notes_draft.is_char_boundary(pos) {
                    pos -= 1;
                }
                m.notes_cursor = pos;
            }
        }
    }

    pub fn notes_cursor_right(&mut self) {
        let len = self.notes_draft.len();
        if let Some(m) = self.modal.as_mut() {
            let mut pos = m.notes_cursor;
            if pos < len {
                pos += 1;
                while pos < len && !self.notes_draft.is_char_boundary(pos) {
                    pos += 1;
                }
                m.notes_cursor = pos.min(len);
            }
        }
    }

    pub fn notes_cursor_home(&mut self) {
        let pos = self
            .modal
            .as_ref()
            .map(|m| m.notes_cursor)
            .unwrap_or(0)
            .min(self.notes_draft.len());
        let line_start = self.notes_draft[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
        if let Some(m) = self.modal.as_mut() {
            m.notes_cursor = line_start;
        }
    }

    pub fn notes_cursor_end(&mut self) {
        let pos = self
            .modal
            .as_ref()
            .map(|m| m.notes_cursor)
            .unwrap_or(0)
            .min(self.notes_draft.len());
        let line_end = self.notes_draft[pos..]
            .find('\n')
            .map(|i| pos + i)
            .unwrap_or(self.notes_draft.len());
        if let Some(m) = self.modal.as_mut() {
            m.notes_cursor = line_end;
        }
    }

    /// Up/Down: preserve the column where possible.
    pub fn notes_cursor_vertical(&mut self, dir: i32) {
        let Some(m) = self.modal.as_ref() else {
            return;
        };
        let pos = m.notes_cursor.min(self.notes_draft.len());
        let col = pos - self.notes_draft[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
        if dir < 0 {
            let start = self.notes_draft[..pos].rfind('\n').map(|i| i + 1).unwrap_or(0);
            if start == 0 {
                return;
            }
            let prev_end = start - 1;
            let prev_start = self.notes_draft[..prev_end]
                .rfind('\n')
                .map(|i| i + 1)
                .unwrap_or(0);
            let target = (prev_start + col).min(prev_end);
            if let Some(m) = self.modal.as_mut() {
                m.notes_cursor = target;
            }
        } else {
            let end = self.notes_draft[pos..]
                .find('\n')
                .map(|i| pos + i)
                .unwrap_or(self.notes_draft.len());
            if end == self.notes_draft.len() {
                return;
            }
            let next_start = end + 1;
            let next_end = self.notes_draft[next_start..]
                .find('\n')
                .map(|i| next_start + i)
                .unwrap_or(self.notes_draft.len());
            let target = (next_start + col).min(next_end);
            if let Some(m) = self.modal.as_mut() {
                m.notes_cursor = target;
            }
        }
    }

    fn notes_cursor_backspace(&mut self) {
        let Some(m) = self.modal.as_ref() else {
            return;
        };
        let pos = m.notes_cursor.min(self.notes_draft.len());
        if pos == 0 {
            return;
        }
        let mut start = pos - 1;
        while start > 0 && !self.notes_draft.is_char_boundary(start) {
            start -= 1;
        }
        self.notes_draft.replace_range(start..pos, "");
        if let Some(m) = self.modal.as_mut() {
            m.notes_cursor = start;
        }
        self.notes_dirty = true;
    }
}
