# lun specification

What lun must do and what it is not for. Drafted from claims the repo already makes (`README.md`, `docs/wiki/`, code comments, commit messages). Each requirement names its source and the test file that covers it. Design reasons are in [DECISIONS.md](DECISIONS.md), not repeated here.

**Status: draft, to be confirmed by the maintainer.** Where a line goes beyond what the sources state, it says so.

"Checked by" names the test file whose name or header covers the requirement. The suite as a whole passed (`cargo test`, 445 tests, 0 failed) in a scratch copy of commit 5e4092e. The file-to-requirement mapping was not checked test by test, so it is UNVERIFIED beyond the file names. Rows marked UNVERIFIED have no test or run behind them in this session.

## Purpose

lun is a CLI-first, markdown-formatted task and project tracker for macOS and Linux. Agents drive it with plain shell commands, and every change is a commit-style log entry. The same SQLite database backs a web board and a full-screen TUI, so the person sees and edits what the agents wrote. [README.md:3-18]

## Requirements

| # | Requirement | Source | Checked by |
|---|---|---|---|
| R1 | Every operation is a plain command with plain-text output, so an agent or script can file, move and annotate tasks with shell calls. | README.md:7-11; docs/wiki/agents.md:3-7 | tests/phase14_agent.rs |
| R2 | Every state change writes a `logs` row with a commit-style message (log-on-write). | docs/schema.md:132-135; commit 958ad29 | tests/phase2.rs |
| R3 | The canonical store is SQLite at `.lun/lun.db`. Rendered markdown is never stored as data. | README.md:25-27; docs/architecture.md:24-26 | tests/phase2.rs covers the DB layer; no test checks the "never stored" part (UNVERIFIED) |
| R4 | No third-party crates. `Cargo.toml` declares no dependencies, `Cargo.lock` lists only `lun`, and a build fetches nothing. The binary links only the C library and SQLite engine the OS already has: `libsqlite3` and `libSystem` on macOS, `libsqlite3.so` and `libc` on Linux. Nothing is vendored, and no dependency is compiled from source. | README.md:20-23, 152-190; Cargo.toml:8-14; maintainer instruction 2026-12-01 | scripts/check-zero-deps.sh (`otool -L` on macOS, `ldd` on Linux), run in CI on both platforms. `cargo test`: 451 tests, 0 failed on macOS at the Linux-port commit. |
| R5 | The board is the nearest `.lun/lun.db` at or above the working directory, and the search never goes at or above `$HOME`. `lun init` creates a board only in the current directory. `lun serve` never creates one. | src/root.rs:3-10; src/main.rs:171-172; docs/wiki/agents.md:19-34 | tests/root_discovery.rs |
| R6 | Six task statuses in board order: `planning`, `in-work`, `review`, `waiting-on`, `backlog`, `closed`. New tasks start in `planning`. The older names are accepted as input. | README.md:31-47; src/db.rs:27-31; docs/schema.md:97-99 | tests/in_work_status.rs, tests/phase13_stages.rs |
| R7 | New projects, tasks and PRs get a 4-character random suffix from the alphabet in `src/db.rs:1878`, checked for collisions. Existing sequential keys are kept. | commit e2b9f69; src/db.rs:1878, 1901 | tests that capture generated keys (named in commit e2b9f69) |
| R8 | `lun init` applies pending migrations and is idempotent. A binary refuses a database newer than it expects. Upgrade paths from v1 and v2 keep the data. | docs/schema.md:20-24; src/db.rs:958-961 | tests/phase10.rs, tests/log_hashes.rs, tests/in_work_status.rs |
| R9 | Each log entry carries a SHA-256 hash chained to the previous entry of the same project or task. `lun log <hash>` shows one entry and the notes diff it recorded. | commit 55fd3cc; src/sha256.rs:1-3 | tests/log_hashes.rs |
| R10 | Each notes edit keeps a diff and the full old text in `note_diffs`, linked to its log entry. | commits 720185b, 55fd3cc; docs/wiki/schema.md:112 | tests/log_hashes.rs, tests/in_work_status.rs |
| R11 | A write from the CLI or TUI reaches an open web board within about one second, using server-sent events at `/api/events`. | docs/wiki/web-ui.md:180-197; commit 4a65428; src/server.rs:249-254 | tests/server_sse.rs covers the SSE framing and lag. The one-second poll has no test (UNVERIFIED). |
| R12 | `lun pr` has new, show, ls and merge subcommands. One open PR per task. Merging closes the task. The PR lifecycle is recorded in the task's log. A git step is best-effort and never undoes the logical merge. | docs/schema.md:180-244; commit e564bf0 | tests/phase9.rs |
| R13 | `lun attach` copies a file inside the board into `.lun/attachments/` (name collisions get `-2`, `-3`, ...). A file outside the board needs a y/N confirmation and is linked by absolute path without a copy. | commit eeff409; README.md:57; .gitignore:6 | tests/phase4.rs |
| R14 | `lun rm task` and `lun rm proj` remove the record, its history and its links, and leave a DELETE entry on the project or on P-000. P-000 cannot be deleted. A project with tasks needs `--move-to` or `--cascade`. | commits 9c7c2d5, e2253d3, 49a73d1; docs/wiki/log-system.md:21 | tests/project_delete.rs |
| R15 | `x` on the web board archives a card with a 10-second Undo. `lun task unarchive` restores it. | commits 9c7c2d5, 4991a90; docs/wiki/web-ui.md:64-68 | tests/server_api.rs, tests/phase3.rs (archive appears in both) |
| R16 | In the TUI, Esc saves notes and leaves, and Ctrl-S saves and stays. An unchanged draft writes no log row. Each save logs `UPDATE` with the line-count change. | commit 1062b3a | tests/phase6.rs (unsaved-note guards, per commit f08ca9f) |
| R17 | In the TUI, a dropped or pasted file is copied into `.lun/attachments/`, an `ATTACH` entry and a link line are written, and the copy is removed if the DB write fails. | commit 1062b3a | none in the repo. The commit says its harness was kept out of the tree (UNVERIFIED). |
| R18 | The web app is an installable PWA. The app shell is served network-first, cached API routes work offline, and the cache is named `lun-v13`. | docs/wiki/web-ui.md:251-261; commit 6e7b720; static/sw.js:2 | tests/server_api.rs (embedded web app) |
| R19 | Notes and logs render markdown with `$...$` and `$$...$$` math. Raw HTML is dropped, and unsafe link schemes do not become links. | docs/wiki/web-ui.md:19-20, 124-125, 245-250; commit 0680129 | tests/markdown_safety.rs, tests/markdown_fuzz.rs, tests/markdown_spec.rs |
| R20 | Bare `lun` opens the TUI only when stdout is a terminal. Piped output keeps the plain banner. | src/main.rs:6-7, 82-84 | tests/phase5.rs covers the banner and rendering. The TTY switch has no test (UNVERIFIED). |
| R21 | `make` builds `target/release/lun`. `make test` runs `cargo test`. `make install` copies the binary to `$(PREFIX)/bin`, default `~/.local/bin`. | Makefile:1-32; README.md:73-80, 142-150 | none in the repo. Makefile targets were not run (UNVERIFIED). |
| R22 | The release binary is stripped. | Cargo.toml:15-16; README.md:149-150 | not checked (UNVERIFIED) |
| R23 | lun has no watcher or notification feature. A card's status change does not run commands or POST to URLs. | commit 5e4092e | none. Checked by reading `src/` at 5e4092e: the only "watch" is the `data_version` poll in `src/server.rs:249-254`. |
| R24 | **100% local.** lun never contacts a network service, has no telemetry, no login, no sync and no account. Every surface works with no internet connection: the CLI, the TUI, and `lun serve` on its default `127.0.0.1:9120` bind. A board is one SQLite file on the person's disk. | README.md:20-27, 176-190; maintainer instruction 2026-12-01 | by inspection of `src/` (no HTTP client, no DNS lookup, no outbound socket anywhere in the tree); the test workflow runs the whole suite with no network access beyond the checkout. |
| R25 | **Zero-dependency on both platforms means one codebase, not two.** macOS and Linux build the same `src/` with `cfg(target_os)`, not a fork, a vendored engine, or a conditional crate. The platform differences are limited to the C-library FFI (termios, signals, sockets, SQLite linking) and the URI opener. | ARCHITECTURE.md "Platform layer"; maintainer instruction 2026-12-01 | `.github/workflows/test.yml` builds and tests both; the FFI layouts are checked against the real C headers by `src/tui/tty.rs` tests. |
| R26 | A log message may be multi-line: blank lines, paragraphs and bullets are stored as written. History gives each message line its own display line (the body indented under `Commit:`, the short hash on the first line), `--oneline` collapses the entry to one line, and the web board renders the message as markdown. Repeating `-m` joins the values as paragraphs. | Colton's request 2026-12-05 | tests/multiline_logs.rs, tests/server_api.rs |
| R27 | **The TUI mirrors the web board.** Same information architecture and palette: header (brand, board directory, live dot, project picker, Board/List switch, New/Project buttons), project title, filter bar (search, status, priority, scope), six side-by-side status columns of cards (title, first link, newest log line, key/priority/scope/project badges), a task window with the web modal's sections (Details, Links, Notes, Attachments, Logs, PRs, same collapsed defaults), footer hints, mouse support, and live refresh about once a second. Links open on the machine the person is using, including over SSH (OSC 8 + OSC 52), and under `su -l`/`sudo`, where the terminal belongs to another account than the one lun runs as or (macOS) lun runs as an account other than the one at the screen (same OSC 8 + OSC 52 path; Colton 2026-12-18, task T-0w10). | Colton 2026-12-09; Colton 2026-12-18 | tests/phase5.rs, tests/phase6.rs, tests/tui_ssh_links.rs, `src/tui/tty.rs` owner tests; pty smoke on Linux CI. A terminal another account owns cannot be opened by `cargo test`, so the live `su -l` terminal check is UNVERIFIED there; the screen-owner path was checked in a pty on the maintainer's Mac |
| R28 | **A web-board status move asks for a commit message.** Moving a card from one column to another — `Space h`/`Space l`, `Space 1`…`Space 6`, `Space d`, a drag, or a status changed in the task window — opens a `Commit message` dialog before anything is written. The text is optional (blank is accepted) and the prompt itself is mandatory; a reason is appended to the log line as `edit T-xxxx; update status to <Column>: <reason>`, a blank answer logs the plain `edit T-xxxx; update status to <Column>` (the server's unnamed-edit wording). Cancelling the dialog cancels the move. Each column carries its leader number (1 Planning … 6 Closed) in its header, and `u` (undo) writes without a prompt. | Colton 2026-12-09, task T-e7ay | browser checks on a scratch board (keys, drag, task window, cancel, blank, phone width); no repo test harness drives the DOM (UNVERIFIED by `cargo test`) |
| R29 | **Telescope-style finders: `Space f f` finds a card by title, `Space f g` finds text inside a card.** The web board and the TUI both open a live picker. `ff` fuzzy-matches every non-archived card's title (and task key) as the person types, best match first. `fg` searches inside every non-archived card — title, notes, labels, branch, link labels and URIs, attachment filenames, and task log history — and shows one row per matching card with its best snippet and a count of the other hits. `Enter` opens the card's task window, even when the current board filter would hide that card; `Esc` closes without changing the board. The CLI needs no new verb: `lun grep "<text>"` already searches task titles, fields and log history. | Colton's request 2026-12-10, task T-cpgv | tests/find.rs (DB, `/api/tasks/find`, TUI pickers and their painting); browser keys and the phone-width overlay checked on a scratch board (UNVERIFIED by `cargo test`) |
| R30 | **Vim keys in the web notes editor, toggled by `Space v`, off by default and desktop-only.** INSERT is the existing live editor; NORMAL and VISUAL (`v`/`V`) interpret vim commands on the notes lines: `h` `j` `k` `l` `w` `W` `b` `B` `e` `E` `0` `^` `$` `gg` `G` `f`/`F`/`t`/`T` (`;` `,`) with counts, `d`/`c`/`y` with motions and `dd`/`cc`/`yy`, `x` `X` `D` `C` `s` `S` `r` `Y`, `i` `I` `a` `A` `o` `O`, `p` `P`, text objects (`iw` `aw` `iW` `aW`, quotes, brackets), visual `v`/`V` with `d`/`c`/`y`/`p`, `u` and `Ctrl-r`. The toggle is remembered per browser (`localStorage`); the chip in the Notes header and the mode are hidden and the mode is forced off on coarse (touch) pointers, so a phone never enters vim. `Esc` from insert returns to normal; `Esc` in normal leaves the notes editor. Normal/visual keys never reach the task window's link keys (`dd`, `u`) or the board. | Colton's request 2026-12-16, task T-h6g5 | browser checks on a scratch board via CDP (desktop and emulated phone); no repo test harness drives the DOM (UNVERIFIED by `cargo test`) |
| R31 | **A `j`/`k` step in the task window scrolls the highlight into view.** The task window's scrolling body (`.modal-body`) scrolls just enough that the purple-highlighted field or section's top edge stays in view after every `j`/`k` step (the whole field or section when it fits in the body), and the `zt`/`zz`/`zb` chords put the selection at the top, centre or bottom of the body. | Colton's request 2026-12-17, task T-7t4h | browser checks on a scratch board via CDP (desktop and emulated phone); no repo test harness drives the DOM (UNVERIFIED by `cargo test`) |

## Not goals

From the repo. None of these is promised.

- Multi-user use, authentication, cloud sync, or a mobile app. The wiki lists them as "Future" and says there is no authentication for local use. [docs/wiki/architecture.md:95-99, 107-113]
- Platforms other than macOS and Linux. Windows is not supported, and nothing in the tree targets it. [README.md:1-3; DECISIONS.md #50]
- Requiring git. lun does not need git; git is an optional extra. [README.md:181-184; docs/architecture.md:30-36]
- Keeping tasks, projects, attachments or logs as plain-text files. [README.md:25-27]
- Running commands or posting to URLs when a card changes. [commit 5e4092e]

## Done means

*Proposed here; not stated in any source. Confirm or replace.*

A change is done when:

1. `make test` (`cargo test`) passes on macOS and on Linux — the `test` workflow (`.github/workflows/test.yml`, ubuntu-latest and macos-latest) is green.
2. `scripts/check-zero-deps.sh` passes.
3. `DECISIONS.md` carries any new decision with its reason and source, and `ARCHITECTURE.md` still matches `src/`.
4. Any doc line the change makes stale is fixed, or is added to "Docs that disagree with the code" in `ARCHITECTURE.md`.

## Not yet specified

- A CI test gate is now `.github/workflows/test.yml` (ubuntu-latest and macos-latest, `cargo test --offline` plus the zero-dependency check). Whether it must also gate merges to `main` is not decided.
- A minimum Rust version. `docs/wiki/installation.md:6` says "Rust 1.70+", and `Cargo.toml` has no `rust-version`. The claim is UNVERIFIED.
- Supported macOS versions. `docs/wiki/installation.md:5` says "tested on 12+"; no requirement is stated. Which Linux distributions are supported is also unstated: the FFI assumes glibc or musl on x86_64/aarch64, and CI only proves Ubuntu.
- Whether `lun serve` should be reachable off-localhost by default. It binds `127.0.0.1:9120` and the maintainer's boards pass a Tailscale address explicitly.
- Any performance target or size limit. Commit 4a65428 says some reads were slow and indexed them, but gives no numbers.
- Authentication or network exposure for `lun serve`. The default bind is a fixed private address; the docs say "Bind to specific IP" and "No authentication (local use)".
- Whether the one-second poll is a requirement or a tuning value.
- Who may set which status. `docs/wiki/agents.md:61-62` says this is a team convention, which lun does not enforce.
- The Homebrew tap. It is on the roadmap only (`README.md:149-150`).
