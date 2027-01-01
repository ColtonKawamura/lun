# lun architecture

Where the code is and what each part owns. Why it is that way is in [DECISIONS.md](DECISIONS.md). Written against commit 5e4092e, whose tree is identical to c5eccb8 (the watcher feature was reverted).

## Shape

- One Rust crate, `lun`, with a library (`src/lib.rs`) and a binary (`src/main.rs`). `[dependencies]` is empty (`Cargo.toml:8-11`).
- Storage: one SQLite file per board, `.lun/lun.db`, opened in WAL mode with a 5000 ms busy timeout (`src/db.rs:419-428`). SQLite is the system `libsqlite3`, called through FFI in `src/sqlite.rs`.
- Platforms: macOS and Linux from the same tree, with `cfg(target_os)` only where the C library differs (see **Platform layer** below). Windows is not supported.
- Three front ends over that one file: the CLI, the web board served by `lun serve`, and the TUI.

## File map

Entry and CLI
- `src/main.rs`: binary entry. Routes argv to `lun init`, `lun root`, `lun serve`, the hidden `lun complete` helper, the CLI, or the TUI (bare `lun` on a terminal).
- `src/cli.rs`: CLI commands, argument parsing, exact-match key resolution, history formatting shared with the TUI, and `help_text` (line 460).
- `src/cli_agent.rs`: agent read commands (`brief`, `--json`, `--fields`, `--log`, `--since`), included into `cli.rs` with `#[path]` (`cli.rs:47-48`).
- `src/root.rs`: board discovery. The nearest `.lun/lun.db` at or above the working directory; the search never reaches `$HOME`.

Data
- `src/db.rs`: schema, migrations (`CURRENT_VERSION` = 12, line 16), and every data-access method on `Lun`. Each write logs its change here.
- `src/sqlite.rs`: the FFI binding to the system `libsqlite3` (`#[link(name = "sqlite3")]`; `libsqlite3.dylib` on macOS, `libsqlite3.so` on Linux, so Linux builds need the `sqlite3` development package).
- `src/json.rs`, `src/sha256.rs`, `src/textdiff.rs`: JSON values and writers, SHA-256 for the log hash chain, and the line diff behind note history.
- `src/textfind.rs`: the finder's matching rules — fuzzy title scoring (`Space f f`, mirrored in `static/index.html`'s `fuzzyMatch`) and the text-inside-a-card search with snippet extraction (`Space f g`). One implementation, called by `db::find_card_text` (web API) and the TUI's picker.

Web server
- `src/server.rs`: route table (lines 183-216), JSON API handlers, server-sent events at `/api/events`, the `data_version` watch thread (line 253), and the embedded web files (lines 23-30).
- `src/serving.rs`: which boards are being served on this machine. Each `lun serve` keeps a locked entry in `~/.local/state/lun/boards/`; `/api/boards` lists the entries whose lock is still held.
- `src/http.rs` with `src/http/`: std-only HTTP/1.1. `socket.rs` (listener: `SO_REUSEADDR` + backlog set by hand, because std's `bind` sets neither), `json_in.rs` (request bodies), `multipart.rs` (uploads), `mime.rs` and `mime_table.rs` (media types; the table is generated).
- `src/markdown.rs` with `src/markdown/`: markdown to HTML for the web. `block.rs` and `inline.rs` (parsers), `render.rs` (HTML output), `scan.rs` (byte scanners), `url.rs` (URL policy), and the `entities.rs`, `casefold.rs`, `puncttable.rs` data tables.

TUI
- `src/tui/term.rs`: terminal driver, the keymap (`handle_key`), the live
  `PRAGMA data_version` tick, mouse dispatch and the OSC 52 clipboard write.
- `src/tui/app.rs`: TUI state: board scope and filters, the selected card
  (by key), per-column scroll, pickers, the task window and its drafts, the
  undo stack, live refresh, and mouse handling.
- `src/tui/data.rs`: snapshot of DB state (projects, tasks, logs, links,
  attachments, PRs), loaded per view switch and per live tick.
- `src/tui/cockpit.rs`: the board bars, cards, list view, pickers, help and
  delete dialog, plus `layout()` — the one geometry function the painter and
  the hit map share.
- `src/tui/modal.rs`: the task window's rows, sections and painting.
- `src/tui/render.rs`: paints one frame into a buffer. No IO (its header says so).
- `src/tui/terminal.rs`, `buffer.rs`, `parser.rs`, `reader.rs`, `tty.rs`, `ansi.rs`, `style.rs`, `layout.rs`, `widgets.rs`, `event.rs`, `width.rs`, `width_data.rs`, `theme.rs`: the in-tree terminal toolkit (diffed output, OSC 8 hyperlinks per cell, input parser, termios, display width, colors). `tty.rs` is the platform layer: raw mode, window size, `poll`, signal restore, and the terminal's owner (`fstat` through std) against the process's `getuid`.
- Over SSH, on a terminal another account owns (`su -l`, `sudo`), and (macOS)
  when the account at the screen is not the one lun runs as, the TUI never
  runs the local opener: links are OSC 8 hyperlinks plus an OSC 52 clipboard
  copy, so the viewer's terminal opens them on the viewer's machine and in
  the viewer's account (`DECISIONS.md` #64, #70). `App::detect_remote`
  decides once at startup; `App::remote_from` is the pure rule it applies.

Other
- `static/`: the web app (`index.html`, `sw.js`, `manifest.json`, icons), compiled into the binary.
- `site/`: the public page. Plain HTML/CSS/JS with no build step; its demos (the hero terminal, the board, the agent-queue animation) are scripted animations of real CLI output, not recorded video. Deployed to GitHub Pages by `.github/workflows/pages.yml`; not part of the binary.
- `lua/lun/init.lua`: nvim plugin (`:Lun`; the link-open key opens the link under the cursor).
- `completions/_lun`, `completions/lun.bash`: shell completion. Both call the hidden `lun complete`.
- `scripts/check-zero-deps.sh`: the zero-dependency check (`otool -L` on macOS, `ldd` on Linux). `scripts/serve-wrapper.sh` and `scripts/com.lun.serve.plist`: a launchd wrapper for `lun serve` (macOS; on Linux use a systemd user unit).
- `tests/`: 29 integration test files, one per phase or feature. `tests/fixtures/markdown/` holds the CommonMark oracle.
- `.github/workflows/test.yml`: the test gate - `cargo test --offline` and the zero-dependency check on `ubuntu-latest` and `macos-latest`. `.github/workflows/pages.yml` deploys `site/`.
- `docs/`: `wiki/` (user docs), `schema.md`, `tui.md`, `nvim.md`, and the older `architecture.md`, `plan.md`, `phase2-brief.md`.
- `Makefile`, `Cargo.toml`, `Cargo.lock`, `LICENSE` (MIT), `.gitignore`.

## Platform layer

Two platforms, one tree. Everything that is not the C library is portable Rust;
the OS-specific code lives in four files and nowhere else.

| Concern | File | macOS | Linux |
|---|---|---|---|
| Terminal: raw mode, window size | `src/tui/tty.rs` | `struct termios` 72 bytes (`u64` flags, `c_cc[20]`, `u64` speeds); `TIOCGWINSZ` `0x40087468` | `struct termios` 60 bytes (`u32` flags, `c_line`, `c_cc[32]`, `u32` speeds); `TIOCGWINSZ` `0x5413` |
| Signals: restore-on-exit, SIGWINCH | `src/tui/tty.rs` | `sigaction` (16-byte struct: handler, 32-bit mask, flags) | `signal(2)` plus `siginterrupt(SIGWINCH, 1)`, so there is no `sigset_t` layout to get wrong |
| Listening socket | `src/http/socket.rs` | `AF_INET6` 30, `SOL_SOCKET` `0xffff`, `SO_REUSEADDR` 4, `sockaddr_in`/`sockaddr_in6` with a leading length byte | `AF_INET6` 10, `SOL_SOCKET` 1, `SO_REUSEADDR` 2, no length byte |
| URI and file opener | `src/cli.rs` (`DEFAULT_OPENER`, `screen_owner_uid`) | `open`; the account at the screen is the owner of `/dev/console` | `xdg-open`; no screen owner to ask (`None`) |
| SQLite engine | `src/sqlite.rs` | `/usr/lib/libsqlite3.dylib` | `libsqlite3.so`, from the `sqlite3` development package |

Rules this layer keeps:

- **`cfg(target_os)` only, never a fork.** One source tree, one test suite, one binary layout. The other platform's branches are compiled out, so a Linux-only change cannot be checked by running the suite on macOS: `.github/workflows/test.yml` builds and tests both.
- **Layouts are asserted, and compared with the real headers.** `src/tui/tty.rs` tests assert `size_of::<Termios>()` (72 on macOS, 60 on Linux) and compile a small C program to compare `sizeof(struct termios)`, `sizeof(struct winsize)` and `TIOCGWINSZ` against the Rust side, skipping only when no `cc` exists. `src/http/socket.rs` asserts its two `sockaddr` sizes (16 and 28).
- **A wrong layout is a corrupt terminal, not a compile error.** That is why the terminal path gets the differential test and the socket path the size assert.
- **`LUN_OPEN_BIN` overrides the opener** on both platforms, so a headless box can point it at anything.
- **No dependency comes with a platform.** The FFI goes to the C library the OS already ships: no platform crate, no bindgen, no vendored C, nothing built at install time (decision 57).

## Data flow

```
CLI:  lun <cmd> -> main.rs -> root.rs (find .lun/lun.db) -> cli.rs (parse, resolve keys)
        -> db.rs (write the row and its logs row) -> sqlite.rs -> .lun/lun.db (WAL)
        -> cli.rs prints text to stdout (rendered, never stored)

Web:  browser (static/ PWA) -> /api/* -> server.rs -> http.rs
        -> db.rs (same file, busy timeout 5 s) -> JSON reply
      a write made by this server   -> SSE event on /api/events
      a write made by another process -> seen by polling PRAGMA data_version each second
      notes and logs                -> markdown.rs (HTML rendered on the server)

TUI:  lun (on a TTY) -> tui/term.rs (keys, mouse, once-a-second data_version tick)
        -> app.rs (state) -> data.rs (snapshot from db.rs) -> cockpit.rs / modal.rs / render.rs (pure)
        -> terminal.rs (diffed writes, OSC 8 links)
      notes edits, card moves and file drops write back through db.rs, then refresh
```

No front end keeps its own copy of the data between commands. The TUI and the web page hold in-memory snapshots only while they run.

## Build pipeline

1. `make` runs `cargo build --release` and produces `target/release/lun`. The release profile sets `strip = true` (`Cargo.toml:15-16`). `cargo build` gives a debug build.
2. No build script, no code generation at build time, no crates to fetch. The web files are embedded with `include_bytes!` (`src/server.rs:24-29`).
3. `make test` runs `cargo test` (`Makefile:23-24`). `.github/workflows/test.yml` runs it, plus the zero-dependency check, on `ubuntu-latest` and `macos-latest` for every push and pull request.
4. `make install` unlinks the old binary, then copies the new one to `$(PREFIX)/bin` (`Makefile:26-32`).
5. `scripts/check-zero-deps.sh` checks `Cargo.toml`, `Cargo.lock` and the release binary's linked libraries: `otool -L` on macOS, `ldd` on Linux. Everything the OS ships is allowed (`/usr/lib`, `/System/Library`; `/lib`, `/lib64`, `/usr/lib64`); anything else fails the check.
6. `.github/workflows/pages.yml` uploads `site/` to GitHub Pages on a push to `main` that changes `site/` or the workflow.
7. Linux needs the `sqlite3` development package to link (`sudo apt-get install -y libsqlite3-dev`; it supplies the `libsqlite3.so` symlink). Runtime only needs `libsqlite3.so.0`, which ordinary distributions and the CI image already have.

Verified on the Linux-port branch: `cargo test` passed on macOS (451 tests, 0 failed, including the new C-header and socket-layout tests), and `scripts/check-zero-deps.sh --no-build` passed against a release binary linking only `/usr/lib/libsqlite3.dylib` and `/usr/lib/libSystem.B.dylib`. The Linux build and suite are verified by `.github/workflows/test.yml` on `ubuntu-latest`, not on this machine. UNVERIFIED: `make install`, the Pages workflow, and a fresh release link.

## Rules the code keeps

- **The database is the store.** Rendered text is never saved. (`docs/architecture.md:24-26`)
- **Every state change writes a log row.** Note edits also write the diff, in the same transaction (`docs/schema.md:132-135`; commit 55fd3cc).
- **A log row is never rewritten.** An edit (`lun log <hash> --amend`, `e` on the web board) is an `AMEND` row naming the original's hash. Every log read in `db.rs` starts from `LOG_SELECT` (the card previews use `latest_amend!` directly), which hides those rows and shows the newest wording in the original's place; a new log query must do the same (`SPEC.md` R39, `DECISIONS.md` #84). A tag works the same way: a `TAG` or `UNTAG` row holds the name and the entry's hash, the newest row for a name decides where it is on that card, and readers show it on the entry (`hidden_actions!`, `live_tag!`; `SPEC.md` R43, `DECISIONS.md` #90). A deletion is the same shape: `Lun::delete_log` (the (×) and `Space d` on a History row in the task window) writes a hidden `LOGDEL` row whose `details` name the entry's hash, and `not_deleted!(alias)` hides the entry in `LOG_SELECT`, the card-preview subquery of `last_commit_messages` and `newest_tagged!` (`SPEC.md` R44, `DECISIONS.md` #91). A new log query must go through `LOG_SELECT` or paste `not_deleted!` in as those do.
- **Deleting a link, attachment or History entry in the task window asks first.** The (×) on the row, `Space d` on the row `j`/`k` highlights (the modal branch of `handleKeyboard`, before the board's `Space d`) and `dd` on Links all open `#deleteItemOverlay` with **Delete** focused (Enter deletes, Esc or Tab-then-Enter on Cancel cancels); `confirmDeleteItem` calls the route by kind — links keep `POST .../links/{id}/delete`, attachments add `POST .../attachments/{id}/delete` (`remove_attachment` + the managed copy under `.lun/attachments/` unless another row shares the path), logs add `POST .../logs/{hash}/delete` (`delete_log`). The dialog's keyboard branch runs before every other branch and before the global Esc (`SPEC.md` R44, `DECISIONS.md` #91).
- **One formatter, two surfaces.** CLI and TUI share the history renderers in `cli.rs` (commit f08ca9f).
- **A board status move carries its reason.** Every column change from the web board (the leader keys, a drag, a status saved from the task window) asks in `static/index.html` for a commit message first and sends it as the update's `message`, so the log row reads `update status to <Column>: <reason>`. A blank answer sends no `message`, leaving the server's unnamed-edit wording (`default_edit_message` in `src/db.rs`); cancelling sends nothing. Undo (`u`) writes its status with no prompt. The server API is unchanged: `POST /api/tasks/{key}` already accepts `status` and `message` (`DECISIONS.md` #66). No automatic log message leads with the task key: the server fallbacks, the CLI prompt default and the web board write the change alone (`update note`, `update status to <Column>`, several joined with `; `, `update` when nothing changed), while the TUI's `update status of <key> to <to>` and `update <key>` wording stays as it was (`DECISIONS.md` #81).
- **A task-window save asks for its log message.** `saveModal` in `static/index.html` compares the edited fields with the card (`changedFieldMessage`) and, when anything differs, opens the same `Commit message` dialog the status moves use (`askEditMessage` → `openCommitDialog`): typed text is the log row as typed, a blank answer sends the automatic wording (`update note`, `update title; update priority to high`, ...), cancelling sends nothing. A status change inside that save follows the same rule; only the board moves (drag, keys, the **Close** button) append their reason as `update status to <Column>: <reason>` (`SPEC.md` R38, `DECISIONS.md` #82).
- **The Closed column's days window is a client-side view filter.** `renderBoard` in `static/index.html` keeps only closed cards whose `updated_at` falls inside the last N days (not while a search is typed); N is typed in the column header's input, defaults to 7 and is remembered per browser (`localStorage` `lun.closedDays`). The count badge shows the cards shown and `#closedNote` names how many older ones the window hides. No server, API, CLI, TUI or list-view change: every card stays visible everywhere else (`SPEC.md` R35, `DECISIONS.md` #78).
- **A log message keeps its line breaks and is rendered line by line.** CLI and TUI history split it with `message_block_lines` in `cli.rs` (one display line per message line, body indented under `Commit:`); the logs API adds `message_html` rendered from the message's markdown (`logs_reply` in `server.rs`), through `render_log_markdown`, which autolinks bare `http`, `https`, `mailto`, `obsidian` and `file` URLs in plain text (outside code and existing links, trailing punctuation trimmed, same scheme policy; a paired `_` or `*` that markdown reads as emphasis still splits a URL, `DECISIONS.md` #73). Notes use `render_markdown` and are not autolinked. `--oneline` collapses it.
- **The finder searches the board, not the current filter.** `Space f f` ranks every non-archived card client-side from `/api/tasks`; `Space f g` asks `GET /api/tasks/find?q=`, which reads title, notes, labels, branch, links, attachment filenames and task logs and answers one row per card (`{task_key,title,status,project_id,field,snippet,hits}`). Both open a card the board's project/status filter may hide, so the web `openModal` accepts the found task object instead of looking it up in the filtered list. The TUI finders read its snapshot (`src/tui/data.rs`) and use the same `src/textfind.rs` rules, so the two surfaces rank a match identically.
- **Boards share nothing but a list of who is running.** `Space c b` needs to know the other servers, so each one writes its directory and address to `~/.local/state/lun/boards/<address>.json` and holds an exclusive lock on it while it runs. A lock that can be taken means the server is gone, and the entry is skipped; nothing connects to another board. Failing to write the entry is a warning, never a reason not to serve (`SPEC.md` R37, `DECISIONS.md` #80).
- **`#T-xxxx` links are made in the browser, not in the markdown pipeline.** The server's `render_markdown` / `render_log_markdown` stay unchanged (`tests/markdown_spec.rs` is byte-identical); after a log entry or a notes unit is in the page, `linkifyCardRefs` in `static/index.html` wraps each `#T-xxxx` text node in `<a class="card-ref" data-card-ref="…">` when that key exists in `allCardTasks` (every non-archived card from `GET /api/tasks`, loaded when the task window opens). `onCardRefClick` on `document` opens the card (`jumpToCard` → `openModal`); the notes editor's click-to-edit and the log-link router skip these anchors. The picker that inserts the reference (`hashPop*`, `setupHashPop`; `HASH_FIELDS`) is a fixed-position popup owned by the box that opened it (notes, log box, quick log, commit message) and its keys are handled before every dialog branch (`hashPopKey` at the top of `handleKeyboard` and `onNotesKeydown`). (`SPEC.md` R40, `DECISIONS.md` #85)
- **The task window serves as the New card form before a card exists.** `openNewCard` (`a`, **+ New**) sets `creatingCard`, hides the sections that need a task key (`setNewCardFooter`), expands Details without changing the saved preference (`setNewCardFields`) and focuses the title; `saveModal` branches to `commitNewCard`, which asks for the first log message in the shared Commit message dialog (`askCreateMessage` → `openCommitDialog`), creates the card with `POST /api/tasks`, saves notes with a second `POST /api/tasks/{key}` and closes. While `newCardOpen()` the live refresh (`refreshFromServer`) reschedules instead of repainting the board. (`SPEC.md` R41, `DECISIONS.md` #86)
- **Every Commit message dialog is a textarea** (`#commitMsgInput`, `growCommitMsgInput`): `Enter` commits, `Shift+Enter` is the textarea's own newline; the commit-dialog branch of `handleKeyboard` returns on `Shift+Enter` while the box has focus. (`SPEC.md` R42, `DECISIONS.md` #87)
- **The notes editor's vim layer is a view over the same notes lines.** NORMAL/VISUAL keys (`notesVim*` in `static/index.html`) read and edit `notesLines`; handled keys stop propagating and declined chords are prevented from editing the notes, so they never reach the task window's link keys (`dd`, `u`) or the board; `Space v` toggles it, remembered per browser (`localStorage` `lun.notesVim`), and it is forced off and its chip hidden on coarse pointers so touch devices never enter vim (`SPEC.md` R30, `DECISIONS.md` #68); the TUI keeps its plain notes editor (no vim layer).
- **Exact-match resolution.** Unknown or ambiguous targets fail. Exit 2 for usage and resolution errors, 1 for DB and IO errors (`src/cli.rs:34-40`).
- **No crates, on either platform.** Helpers a normal project would take from crates.io are in-tree (`README.md:164-174`), and the platform layer uses the C library the OS ships rather than a platform crate (decision 57).
- **No network at runtime.** Nothing in `src/` opens an outbound connection: `lun serve` only listens, and the only processes lun spawns are the opener, `git` and `tput` (`SPEC.md` R24).
- **Numbered migrations; a newer database is refused** (`docs/schema.md:20-24`, `src/db.rs:958-961`).
- **Board discovery never reaches `$HOME` or above** (`src/root.rs:6-7`).
- **Git is best-effort.** `pr merge` never rolls back the logical merge (commit e564bf0).
- **Attachment copies live under `.lun/attachments/`.** Path-linked files are never copied or deleted (commits eeff409, e2253d3).
- **Generated code stays generated.** `mime_table.rs` says not to hand-edit it (`src/http/mime_table.rs:1-2`).

## Adding a feature

No repo doc states this procedure. It is derived from the layout and from how past commits did it. UNVERIFIED as a process.

1. Schema: bump `CURRENT_VERSION` (`src/db.rs:16`), add the migration in `db.rs`, and update `docs/wiki/schema.md` (commit 9a1cc74 did this for v10). Changing a CHECK needs a table rebuild (`docs/schema.md:91-96`).
2. Data: add the method on `Lun` in `db.rs`, and log the change with a commit-style message.
3. CLI: add the command in `cli.rs`, add it to `TOP_LEVEL_COMMANDS` (`cli.rs:58-79`; commit 6d56ebd), update `help_text` (line 460) and the header comment, and update `docs/wiki/cli-commands.md` (commit ce059a5).
4. Web: add the route to the table at `server.rs:183-216` and the UI to `static/index.html`. Bump the cache name in `static/sw.js` when the UI changes (`docs/wiki/web-ui.md:260-261`).
5. TUI: state in `tui/app.rs`, keys in `tui/term.rs`, data in `tui/data.rs`, geometry and the board in `tui/cockpit.rs`, the task window in `tui/modal.rs`, dispatch in `tui/render.rs`.
6. Tests: add a file under `tests/`, following the one-file-per-phase pattern.
7. Check with `make test`, `scripts/check-zero-deps.sh` and `cargo check`, then update `DECISIONS.md`.

## Docs that disagree with the code

- `docs/wiki/web-ui.md:45-54` lists five board columns. The code has six (`src/db.rs:27-28`, `static/index.html:1255`).
- `docs/wiki/prs.md:53-65` shows a `pulls` table. The code creates `prs` (`src/db.rs:534`; `docs/schema.md:180-196`).
- `docs/wiki/architecture.md` describes an older design: clap, warp or actix-web, a `src/tui.rs` file, and schema v8. The current code has none of these as described. `docs/architecture.md` is the phase-2 design note.
- `docs/schema.md` stops at schema v9. v10 to v12 are in `docs/wiki/schema.md`.
- Commit e2b9f69 says the key alphabet excludes 0 and 1. `src/db.rs:1878` includes both.
- `src/server.rs:20-22` names `tests/server_static.rs`. That file is not tracked.
- `src/http/mime_table.rs:1` names `scratch-server/gen_mime.py`. That file is not tracked.
- `docs/plan.md` predates schema v9 (`docs/plan.md:10-12`).
