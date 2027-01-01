# lun

A zero-dependency, CLI-first, markdown-formatted task and project version-control
tracker for macOS and Linux, mixing git-style commits/logs, GitHub-style
PRs/merges/issues, and kanban boards.

lun is built for two kinds of users at once:

- **Agents drive it from the CLI.** Every operation is a plain command with
  plain-text output, so an AI agent (or a script) can file, move and annotate
  tasks with ordinary shell calls.
- **Every change is a commit.** Each task carries a git-style history, newest
  first, so an agent can look up just the slice it needs
  (`lun log T-014 -3 --oneline`) instead of loading a whole task into its
  context.
- **The person gets a UI.** The same database backs a web kanban board / phone
  PWA (`lun serve`) and a full-screen TUI, so the human sees and edits exactly
  what the agents wrote.

**Nothing to download but this repo.** lun is Rust source plus the libraries the
operating system already ships: `Cargo.toml` has no dependencies, `Cargo.lock`
lists one package, there is no vendored SQLite, no runtime service and no network
call at run time. A clean `cargo build --offline` fetches nothing. See
[Zero dependencies](#zero-dependencies).

The canonical store is a SQLite database (`.lun/lun.db`) — tasks, projects,
attachments, and commit logs are never plain-text files. Markdown-style output
is a human-facing view rendered from the DB.

**[Website](https://coltonkawamura.github.io/lun/)** · [Docs](docs/wiki/) · [Install](docs/wiki/installation.md)

## Task statuses

Tasks move through six board columns, left to right:

| Status | Meaning |
|---|---|
| `planning` | Scope still being worked out. New tasks start here. |
| `in-work` | An agent has the card and is working it right now. |
| `review` | Back with results, a decision to make, or a PR to review. |
| `waiting-on` | Out with other people or an external process (email, referee, CI, cluster jobs). |
| `backlog` | Parked for later. |
| `closed` | Finished (`lun task complete`, `lun pr merge`). |

These are the stages of the Obsidian kanban lun replaced (schema v9, with
`in-work` added in v12). The older names are still accepted as input:
`todo` → `planning`, `doing`/`in-progress` → `in-work`, `follow-up` →
`review`, `blocked` → `waiting-on`, `done` → `closed`.

## Status

All phases of [docs/plan.md](docs/plan.md) (1–10) are implemented:

- DB layer + core CLI (`status`, `add proj`, `add task`, `task`, `move`, `log`)
- Task workflows (`task ls|edit|complete|reopen|archive|unarchive`) and project/task attachments
- Permanent deletion of projects and tasks (`rm proj`, `rm task`) from the CLI, the TUI command line, and the web UI (`g d`, Delete task); `x` archives a card (Undo toast), and on the board `Space d` closes the selected card while `u` undoes the last move
- Every web-board status move — `Ctrl+H`/`Ctrl+L`, `Space 1`…`Space 6` (straight to that numbered column), `Space d`, a drag, or the task window's **Close** button — asks for a commit message first: the reason joins the log line as `update status to Review: <reason>`, and a blank answer is allowed (the prompt is the requirement, not the text)
- Quick log pop-up: `Space l l` on the web board opens a log box for the selected card (`Enter` or **Log** writes the message to the task's history, `Shift+Enter` adds a new line, the box grows with its text, `Esc` cancels); `Cmd+Shift+L` opens the selected card's first link, or, on a highlighted History entry in the task window, the card it links
- Any edit saved from the task window — notes, title, project, status, priority, assignee, scope — asks for a commit message first: what you type is the log line (e.g. `updated note to capture new information`), and a blank answer logs the automatic wording (`update note`, `update title; update priority to high`, ...). The commit-message box is multi-line: `Enter` commits, `Shift+Enter` adds a line
- New card before it exists: `a` (or **+ New**) opens the task window blank, so the back of the card — details and notes — is filled in first; Save or `Ctrl`/`Cmd`+`Enter` asks for the card's first log message in the commit-message dialog, then creates it
- `#` links cards on the web board: in notes, the log box, quick log or the commit-message box, typing `#` opens a picker — keep typing a card's key or title, filter by project with the chips (`Tab`/`Shift+Tab` or a click), `Enter` inserts `#T-xxxx`; in history and notes a `#T-xxxx` renders as a link that opens that card
- The web board's Closed column shows only cards updated in the last N days (default 7): the number is typed in the column header and remembered per browser, and a note names how many older closed cards the window hides
- Telescope-style finder on the web board and in the TUI: `Space f f` fuzzy-finds a card by title (or key), `Space f g` searches inside every card — notes, log history, links, attachment names, labels and branch — and `Enter` opens the match, even when the board filter hides that card
- Switch boards from the web board: `Space c b`, or a click on the directory in the header, lists every board being served on this machine, filters as you type, and `Enter` goes there
- Web UI notes render live, Obsidian-style: every line shows rendered, and only the line you click into shows raw markdown (`Enter`/`Shift+Enter` for a new line, `Ctrl+Enter` saves)
- Web log entries link bare URLs (`http(s)`, `mailto:`, `obsidian:`, `file:`): `http(s)` opens in a new tab, app links hand off to the OS, and code stays literal
- Tag a log entry the way `git tag` names a commit: `lun tag v1 <hash|task>`, `/tag v1` while writing on the web board, or `Space t` on a highlighted History entry. The card's front shows its newest tagged entry, and history outlines the tagged ones in orange
- A card shows that log message (its newest one when none is tagged) in full — wrapped to the card, never clipped — and a multi-line message keeps its paragraph breaks
- Edit a past log entry: in the web task window `j`/`k` walk the history and `e` edits the highlighted entry, or `lun log <hash> --amend -m "…"`; the entry keeps its hash and the first wording stays on record
- Delete a link, an attachment or a log entry from the card: each row has a (×) (or `Space d` on the highlighted row, `dd` on Links) that asks "Are you sure you want to delete …?" first with Delete focused, so Enter deletes and Esc cancels; a deleted log entry leaves the history, the card's front and `lun log <hash>` (its row stays on record), and a deleted attachment's copy goes from `.lun/attachments/`
- Vim keys in the web notes editor (`Space v`): a modal vim layer over the notes lines — `hjkl` `w`/`b`/`e` `0` `^` `$` `gg` `G` `f`/`t` with counts, `d`/`c`/`y` with motions and `dd`/`cc`/`yy`, `x` `D` `C` `s` `r`, `i` `a` `o` `I` `A` `O`, `p`/`P`, text objects (`iw` `aw`, quotes, brackets), visual `v`/`V`, `u`/`Ctrl-r`. Off by default and remembered per browser; the toggle and the mode chip are hidden and the mode is forced off on touch pointers, so phones stay plain
- Links & attachments (`attach`, `link`, `unlink`, `open-link`, `open-uri`)
- Web board links you can drag: drop a URL onto a card, or drop a Mail message's `.eml` file (save it to the Desktop from Mail first) onto a card or into a task's Links section; the card then shows a chip that opens it — Mail on macOS and iOS, a tab for `http(s)`
- Full-screen TUI that mirrors the web board in the terminal: the same
  header, project title, filter bar, six kanban columns and cards, board and
  list views, the task window with collapsible sections, live refresh from
  agent writes, mouse click/drag, and the web palette
  ([docs/tui.md](docs/wiki/tui.md)); `/` or `:` still runs any CLI command,
  `/new-task`, `/new proj` and `/move` are the forms, and links open on the
  computer you are sitting at even over SSH or under `su -l` (OSC 8 + OSC 52)
- TUI command prompt parity with the CLI: press `/` or `:` and run the same
  `lun ...` commands without the `lun` prefix; the latest command output stays
  on screen until another command replaces it
- Drag-and-drop file-path linking in the TUI (escaped/quoted/file URI paths,
  no file copy) and notes editing with log-on-write (`e`/`i` to edit, `Esc` to save)
- PRs & git glue (`lun pr new|show|ls|merge`): GitHub-style PRs over tasks,
  with optional best-effort `git merge` when the CWD is on the target branch
- nvim plugin: `:Lun` and `⌘⇧L` to open the link under the cursor
  ([docs/nvim.md](docs/nvim.md))

## Quick start

```sh
make                      # release build -> target/release/lun
lun init                  # create .lun/lun.db in the current directory (never a parent)
lun status                # projects overview + per-project status counts
lun                       # full-screen TUI (when run in a terminal)
```

A board is any directory that ran `lun init`, and lun finds it from anywhere
beneath it (like git). Keep separate boards (work, personal) in separate
directories, each with its own `lun serve <ip>:<port>`; the web header shows
which directory it is. See [Installation](docs/wiki/installation.md#multiple-boards).

Examples:

```sh
lun add proj "my new project"
lun add task "task3" proj "my new project"
lun task "task3" --status review
lun proj "my new project" --status inactive
lun status "my new project" --board
lun attach project P-001 ./roadmap.md
lun attach open task T-003 mock.png
```

`lun --help` lists all CLI commands.

## For agents

```sh
cd ~/repos                                  # any dir under the board works (nearest parent with .lun/lun.db); never `lun init` elsewhere
lun root                                    # which board am I using?
lun status --json                           # projects + per-status counts
lun task ls --project "soft pack" --status review
lun log T-014 -3 --oneline                  # just the 3 newest history entries
lun log T-014 -m "jobs 4812331-2 submitted"              # free-form commit entry
lun log T-014 -m "top line" -m $'- bullet one\n- bullet two'   # line breaks kept; each -m is a paragraph
lun task T-014 --status review --message "PR #12 open"   # --message = the commit line
lun link task T-014 "PR #12" "<url>" </dev/null           # close stdin: no prompt
```

Changes prompt for a commit message on stdin unless `--message` is given;
close stdin (`</dev/null`) to accept defaults. The full agent cheat sheet,
including history lookups and known gaps, is
[docs/wiki/agents.md](docs/wiki/agents.md).

Inside the TUI, press `/` or `:` and type the same commands you would run in
the shell, but without the leading `lun`. Examples:

```sh
status
status P-001 --board
task T-003
add task "My task"
attach project P-001 "./road map.md"
attach open project P-001 "road map.md"
```

TUI command defaults are context-relative:

- `log` uses the current project, or the current task when you're already in a
  task view
- `add task "..."` uses the current project when you do not pass `proj ...`
- `task` uses the current task
- `status --board` uses the current project

Interactive command prompts (commit messages, task-creation questions, and
external-file confirmation) stay inside the bottom command prompt, and the last
command result remains visible while you type the next command.

## Install

```sh
make install              # -> ~/.local/bin/lun
make uninstall            # remove it
```

Point `PREFIX` elsewhere (`make install PREFIX=/usr/local`). The release
binary is stripped. A future Homebrew tap is on the roadmap.

On Linux, install the SQLite development package first (`sudo apt-get install -y
libsqlite3-dev`, `sudo dnf install sqlite-devel`, `sudo pacman -S sqlite`): lun
links the system engine rather than shipping one. Nothing else is needed beyond
`cc` and a Rust toolchain.

## Zero dependencies

lun is only Rust source. The only things it needs besides this repository are a
Rust toolchain to compile it and macOS or Linux to run it:

| | |
|---|---|
| `[dependencies]` | empty — no crates |
| `Cargo.lock` | one package: `lun` |
| Binary links | macOS: `/usr/lib/libsqlite3.dylib` and `/usr/lib/libSystem.dylib`. Linux: `libsqlite3.so.0` and `libc` |
| Build fetches | nothing (`cargo build --release --offline` works in an empty target dir, and reproduces the same binary) |

`src/` holds the pieces a normal Rust project would pull from crates.io:

| Layer | Where |
|---|---|
| SQLite binding (FFI to the system library) | `src/sqlite.rs` |
| JSON parse/serialize (`--json`, API bodies) | `src/json.rs` |
| SHA-256 for the log hash chain | `src/sha256.rs` |
| Line diff behind note history | `src/textdiff.rs` |
| Markdown renderer | `src/markdown.rs` |
| HTTP/1.1 + SSE server, MIME tables, multipart | `src/http.rs`, `src/http/` |
| Terminal UI toolkit (cell buffer, diffed redraw, key parser, width tables) | `src/tui/` |

Two consequences worth knowing:

- The database is plain SQLite through the operating system's own engine, so
  `sqlite3 .lun/lun.db` inspects it and `sqlite3 .lun/lun.db ".backup copy.db"`
  backs it up, with no lun involved.
- Three external commands are used only for optional extras and are never
  required for normal use: `git` (the `lun pr merge` glue inside a git repo),
  `tput` (a fallback for terminal size if the system call fails) and the
  platform opener, `open` on macOS or `xdg-open` on Linux (opening a link or
  file; override with `LUN_OPEN_BIN`).

Verify the claim at any time:

```sh
scripts/check-zero-deps.sh
```

## Shell completion

### zsh (primary)

```sh
make install-completions
```

Then add this to `~/.zshrc`:

```sh
fpath=(~/.zsh/completions $fpath)
autoload -Uz compinit && compinit
```

`completions/_lun` uses `lun complete -- ...` and supports task/project
keys and titles (including spaces). If you want repeated Tab to cycle through
matches, add:

```sh
zstyle ':completion:*' menu select
```

### bash (best effort)

Install and source the script (if you do not keep a local checkout, copy it to a stable path first):

```sh
mkdir -p ~/.bash_completion.d
cp /path/to/lun/completions/lun.bash ~/.bash_completion.d/lun.bash
echo 'source ~/.bash_completion.d/lun.bash' >> ~/.bashrc
source ~/.bash_completion.d/lun.bash
```

To cycle candidates with repeated Tab in bash, add:

```sh
bind 'TAB:menu-complete'
```

## Docs

- **[docs/wiki/](docs/wiki/)** — Full documentation wiki
  - [Overview](docs/wiki/overview.md)
  - [Using lun from agents](docs/wiki/agents.md)
  - [Installation](docs/wiki/installation.md)
  - [CLI Commands](docs/wiki/cli-commands.md)
  - [Web UI](docs/wiki/web-ui.md)
  - [TUI](docs/wiki/tui.md)
  - [Log System](docs/wiki/log-system.md)
  - [Attachments & Links](docs/wiki/attachments-links.md)
  - [PRs](docs/wiki/prs.md)
  - [Schema](docs/wiki/schema.md)
  - [Architecture](docs/wiki/architecture.md)
  - [Shell Completion](docs/wiki/shell-completion.md)
  - [nvim Plugin](docs/wiki/nvim.md)
  - [FAQ](docs/wiki/faq.md)
- [docs/plan.md](docs/plan.md) — the phase-by-phase plan
- [docs/architecture.md](docs/architecture.md) — design notes
- [docs/schema.md](docs/schema.md) — SQLite schema (v1→v9) reference
- [docs/tui.md](docs/tui.md) — TUI views & keybindings
- [docs/nvim.md](docs/nvim.md) — the nvim plugin

## nvim

Add this repo to your runtimepath; the plugin in `lua/lun/init.lua` gives you
`:Lun` (launch the TUI) and `⌘⇧L` (open the markdown link under the cursor via
`lun open-uri` → the system opener). See [docs/nvim.md](docs/nvim.md).

## License

MIT — see [LICENSE](LICENSE).
