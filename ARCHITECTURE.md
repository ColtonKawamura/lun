# lun architecture

Where the code is and what each part owns. Why it is that way is in [DECISIONS.md](DECISIONS.md). Written against commit 5e4092e, whose tree is identical to c5eccb8 (the watcher feature was reverted).

## Shape

- One Rust crate, `lun`, with a library (`src/lib.rs`) and a binary (`src/main.rs`). `[dependencies]` is empty (`Cargo.toml:8-11`).
- Storage: one SQLite file per board, `.lun/lun.db`, opened in WAL mode with a 5000 ms busy timeout (`src/db.rs:419-428`). SQLite is the system `libsqlite3`, called through FFI in `src/sqlite.rs`.
- Three front ends over that one file: the CLI, the web board served by `lun serve`, and the TUI.

## File map

Entry and CLI
- `src/main.rs`: binary entry. Routes argv to `lun init`, `lun root`, `lun serve`, the hidden `lun complete` helper, the CLI, or the TUI (bare `lun` on a terminal).
- `src/cli.rs`: CLI commands, argument parsing, exact-match key resolution, history formatting shared with the TUI, and `help_text` (line 460).
- `src/cli_agent.rs`: agent read commands (`brief`, `--json`, `--fields`, `--log`, `--since`), included into `cli.rs` with `#[path]` (`cli.rs:47-48`).
- `src/root.rs`: board discovery. The nearest `.lun/lun.db` at or above the working directory; the search never reaches `$HOME`.

Data
- `src/db.rs`: schema, migrations (`CURRENT_VERSION` = 12, line 16), and every data-access method on `Lun`. Each write logs its change here.
- `src/sqlite.rs`: the FFI binding. Its header says the only unsafe code is in this file.
- `src/json.rs`, `src/sha256.rs`, `src/textdiff.rs`: JSON values and writers, SHA-256 for the log hash chain, and the line diff behind note history.

Web server
- `src/server.rs`: route table (lines 183-216), JSON API handlers, server-sent events at `/api/events`, the `data_version` watch thread (line 253), and the embedded web files (lines 23-30).
- `src/http.rs` with `src/http/`: std-only HTTP/1.1. `socket.rs` (listener), `json_in.rs` (request bodies), `multipart.rs` (uploads), `mime.rs` and `mime_table.rs` (media types; the table is generated).
- `src/markdown.rs` with `src/markdown/`: markdown to HTML for the web. `block.rs` and `inline.rs` (parsers), `render.rs` (HTML output), `scan.rs` (byte scanners), `url.rs` (URL policy), and the `entities.rs`, `casefold.rs`, `puncttable.rs` data tables.

TUI
- `src/tui/term.rs`: terminal driver and the keymap (`handle_key`).
- `src/tui/app.rs`: TUI state: views, palette, modes, notes draft.
- `src/tui/data.rs`: snapshot of DB state, loaded once per view switch.
- `src/tui/render.rs`: paints one frame into a buffer. No IO (its header says so).
- `src/tui/terminal.rs`, `buffer.rs`, `parser.rs`, `reader.rs`, `tty.rs`, `ansi.rs`, `style.rs`, `layout.rs`, `widgets.rs`, `event.rs`, `width.rs`, `width_data.rs`, `theme.rs`: the in-tree terminal toolkit (diffed output, input parser, termios, display width, colors).

Other
- `static/`: the web app (`index.html`, `sw.js`, `manifest.json`, icons), compiled into the binary.
- `site/`: the public page. Plain HTML/CSS/JS with no build step; its demos (the hero terminal, the board, the agent-queue animation) are scripted animations of real CLI output, not recorded video. Deployed to GitHub Pages by `.github/workflows/pages.yml`; not part of the binary.
- `lua/lun/init.lua`: nvim plugin (`:Lun`; the link-open key opens the link under the cursor).
- `completions/_lun`, `completions/lun.bash`: shell completion. Both call the hidden `lun complete`.
- `scripts/check-zero-deps.sh`: the zero-dependency check. `scripts/serve-wrapper.sh` and `scripts/com.lun.serve.plist`: a launchd wrapper for `lun serve`; they hard-code one host's address.
- `tests/`: 29 integration test files, one per phase or feature. `tests/fixtures/markdown/` holds the CommonMark oracle.
- `docs/`: `wiki/` (user docs), `schema.md`, `tui.md`, `nvim.md`, and the older `architecture.md`, `plan.md`, `phase2-brief.md`.
- `Makefile`, `Cargo.toml`, `Cargo.lock`, `LICENSE` (MIT), `.gitignore`.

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

TUI:  lun (on a TTY) -> tui/term.rs (keys) -> app.rs (state)
        -> data.rs (snapshot from db.rs per view switch) -> render.rs (pure) -> terminal.rs
      notes edits and file drops write back through db.rs
```

No front end keeps its own copy of the data between commands. The TUI and the web page hold in-memory snapshots only while they run.

## Build pipeline

1. `make` runs `cargo build --release` and produces `target/release/lun`. The release profile sets `strip = true` (`Cargo.toml:15-16`). `cargo build` gives a debug build.
2. No build script, no code generation at build time, no crates to fetch. The web files are embedded with `include_bytes!` (`src/server.rs:24-29`).
3. `make test` runs `cargo test` (`Makefile:23-24`). No workflow runs it.
4. `make install` unlinks the old binary, then copies the new one to `$(PREFIX)/bin` (`Makefile:26-32`).
5. `scripts/check-zero-deps.sh` checks `Cargo.toml`, `Cargo.lock` and the release binary's linked libraries (`otool -L`).
6. `.github/workflows/pages.yml` uploads `site/` to GitHub Pages on a push to `main` that changes `site/` or the workflow.

Verified in this session: `cargo check --offline` passed, and `cargo test --offline` passed (445 tests, 0 failed, 31 result blocks), both on a `git archive` copy of 5e4092e in the scratch directory. UNVERIFIED: the `make` targets, `make install`, the Pages workflow, and a fresh release link. The zero-deps script ran with `--no-build` against an existing, untracked `target/release/lun`, so it checked that binary, not a new build.

## Rules the code keeps

- **The database is the store.** Rendered text is never saved. (`docs/architecture.md:24-26`)
- **Every state change writes a log row.** Note edits also write the diff, in the same transaction (`docs/schema.md:132-135`; commit 55fd3cc).
- **One formatter, two surfaces.** CLI and TUI share the history renderers in `cli.rs` (commit f08ca9f).
- **Exact-match resolution.** Unknown or ambiguous targets fail. Exit 2 for usage and resolution errors, 1 for DB and IO errors (`src/cli.rs:34-40`).
- **No crates.** Helpers a normal project would take from crates.io are in-tree (`README.md:164-174`).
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
5. TUI: state in `tui/app.rs`, keys in `tui/term.rs`, data in `tui/data.rs`, painting in `tui/render.rs`.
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
