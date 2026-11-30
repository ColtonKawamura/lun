# lun architecture

## Language & toolchain

**Rust + cargo** (pinned for all phases). Rationale:

- Zero third-party dependencies: only the standard library plus libraries
  that ship with macOS (libSystem, libsqlite3). The terminal UI toolkit
  (cell buffer, diffed redraw, key/paste/kitty-keyboard input parser) is our
  own, which also gives direct control over the escape sequences the
  vim-style keybindings need.
- Single binary, nothing to install at runtime — fits the "zero-dependency,
  CLI-first" constraint.
- `cargo` handles builds, tests, and cross-platform (macOS-first) packaging.

## Storage

- **Canonical store: SQLite** (the system `libsqlite3` via `src/sqlite.rs`), one file at `.lun/lun.db`.
  - `.lun/` lives in a board directory: lun uses the current directory's
    `.lun/lun.db`, else the nearest parent's (git-style, stopping at
    `$HOME`; `lun root` prints it). Separate boards are separate directories,
    each with its own database and its own `lun serve`.
  - DB files, journals, and attachment copies are gitignored.
- **Markdown is a view, not a source of truth.** CLI and TUI render
  markdown-like text to the terminal, but every value comes from the DB.
  This keeps agent queries small (SELECT subsets, no big text blobs).
- Tables (Phase 2 implements): `projects`, `tasks`, `logs`, `attachments`,
  `links`, plus optional `prs` and `config`. See `docs/schema.md` (Phase 2).

## Git integration

- The repo being tracked is a git repo; `lun` keeps its own *logical commits*
  in the `logs` table (every state change writes a log entry with a
  commit-style message).
- Optional helpers may invoke real `git commit` using those messages, but
  nothing in lun requires git to be present.

## TUI (Phase 5+)

- Invoked by bare `lun` once the DB exists; purple/light-blue theme,
  `/` command palette, vim-style keys in normal mode.
- Rendering and input via our own toolkit in `src/tui/`; data always from the DB.

## NVIM plugin (Phase 8)

- Small Lua plugin: `:Lun` launches the TUI; `command+shift+l` opens the
  link under cursor via macOS `open`. Talks to the `lun` binary over
  `jobstart()` if needed.

## macOS-only assumptions

- `open "<uri>"` for links/files (Phase 4/8).
- Terminal drag-and-drop of files (Phase 7).
