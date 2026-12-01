# lun: agent instructions

lun is a Rust task and project tracker for macOS. It has a CLI, a full-screen TUI and a web board, all on one SQLite database, and no third-party crates. `README.md` says what it does; `docs/wiki/agents.md` is the agent CLI cheat sheet.

## Read order

At the start of a session, read `AGENTS.md`, `SPEC.md`, `ARCHITECTURE.md`, then the section of `DECISIONS.md` you are about to touch (`grep -n '^## ' DECISIONS.md`). Report which of them is missing; do not recreate one from guesswork. At the end, update `DECISIONS.md`, and `SPEC.md` or `ARCHITECTURE.md` if they changed.

## Where things are

| You need | Read |
|---|---|
| What lun does; install; quick start | `README.md`, then the wiki index `docs/wiki/README.md` |
| Agent CLI: reads, writes, history | `docs/wiki/agents.md` |
| What lun must do (a draft until the maintainer confirms it) | `SPEC.md` |
| Which file owns what; data flow; build | `ARCHITECTURE.md` |
| Why a choice was made, with its source | `DECISIONS.md` |
| Tables, statuses, migrations | `docs/wiki/schema.md` (through schema v12); `docs/schema.md` stops at v9 |
| TUI keys | `docs/wiki/tui.md` |
| nvim plugin | `docs/wiki/nvim.md`, `lua/lun/init.lua` |

- There is no progress file. Task progress is kept on the maintainer's private lun board, not in this repository.
- `docs/plan.md` (the phase plan) and `docs/phase2-brief.md` (a phase brief) are historical, not progress. They are not kept current. Leave them as they are.
- Where the docs and the code disagree, trust the code and its tests. The known disagreements are listed in `ARCHITECTURE.md` under "Docs that disagree with the code."

## Commands

```sh
make                          # release build -> target/release/lun   (cargo build --release)
cargo build                   # debug build -> target/debug/lun
make test                     # cargo test: the whole suite (no CI workflow runs it)
scripts/check-zero-deps.sh    # Cargo.toml, Cargo.lock, linked libraries; --no-build skips the release build
make install                  # copies the release binary to $(PREFIX)/bin (default ~/.local/bin)
make install-completions      # zsh completion to ~/.zsh/completions
make uninstall                # removes the installed binary
lun serve [BIND]              # web board; run it from inside the board directory
```

Sources: `Makefile:1-32`, `README.md:73-80`, `README.md:142-147`, `README.md:186-190`, `docs/wiki/installation.md:17-22`, `docs/wiki/web-ui.md:7-11`.

## Standing rules

These are the rules the repo already states. Each one names its source.

1. **Keep zero dependencies, on both platforms.** `[dependencies]` and `[dev-dependencies]` in `Cargo.toml` stay empty, and `Cargo.lock` lists only `lun`. Nothing is vendored and nothing is fetched or compiled from C at build time: the FFI goes to the C library and SQLite engine the OS already ships (`libSystem`/`libsqlite3` on macOS, `libc`/`libsqlite3` on Linux). No platform crate, no bindgen, no `dlopen` dispatch layer, no vendored amalgamation. Run `scripts/check-zero-deps.sh` after a change that touches dependencies or linking. (`Cargo.toml:8-14`, `README.md:152-190`, `DECISIONS.md` #3, #57)
2. **100% local is part of the design, not a default.** Never add a network call, telemetry, a login, a sync service or a remote dependency. Nothing in `src/` may open an outbound connection; `lun serve` only listens, and it binds `127.0.0.1` unless the user passes an address. The CLI, the TUI and the web board must all work with no internet. (`SPEC.md` R24, `DECISIONS.md` #55)
3. **Platform differences live in the platform layer, and only there.** `cfg(target_os)` is allowed in exactly four places: terminal and signals (`src/tui/tty.rs`), the listening socket (`src/http/socket.rs`), the URI opener (`src/cli.rs`, `DEFAULT_OPENER`), and the SQLite link attribute (`src/sqlite.rs`). Everything else is portable Rust. Never fork the tree per platform, never add a second code path "for Linux", and never make a shared function platform-aware. (`ARCHITECTURE.md` "Platform layer", `DECISIONS.md` #57)
4. **A platform-layer change needs its layout proof.** FFI structs are hand-written, so a wrong size corrupts a terminal instead of failing to compile: add or update the size assert (`struct_sizes_match_the_headers`, `sockaddr_layouts_match_the_c_headers`) and keep `layout_agrees_with_the_c_headers` passing, which compares the Rust layout with a compiled C probe. macOS does not compile the Linux branch, so the Linux proof is CI. (`.github/workflows/test.yml`, `src/tui/tty.rs` tests)
5. **The suite must be green on `ubuntu-latest` and `macos-latest`.** `.github/workflows/test.yml` runs `cargo test --offline`, the zero-dependency check, and a TUI smoke test on a real pty (Linux). A platform-layer change that is only green on this machine is unverified, not done. (`SPEC.md` "Done means")
6. **Markdown is a view.** Store values in the database, never rendered text. (`docs/architecture.md:24-26`, `README.md:25-27`)
7. **Every state change writes a `logs` row** with a commit-style message. (`docs/schema.md:132-135`)
8. **Schema changes are numbered migrations.** Bump `CURRENT_VERSION` in `src/db.rs` (now 12), keep the migration idempotent, and update `docs/wiki/schema.md`. (`docs/schema.md:20-24`, `src/db.rs:16`, commit `9a1cc74`)
9. **Never block on a prompt** when you drive lun: pass `--message`, or close stdin with `</dev/null`. (`README.md:113-116`, `docs/wiki/agents.md:35-39`)
10. **Do not run `lun init` inside an existing board.** It would create a second, empty board. (`docs/wiki/agents.md:27-29`)
11. **Write `--message` text that says why.** It is the line `lun log` shows. (`docs/wiki/agents.md:112-114`)
12. **Keep the CLI docs in step.** When a command changes, update `help_text` in `src/cli.rs`, the header comment in that file, and `docs/wiki/cli-commands.md`. (commits `ce059a5`, `ad7cee0`)
13. **Do not add a watcher or notification feature.** One was added and reverted (commit `5e4092e`); lun stays agent-agnostic.
14. **Git stays optional.** `lun pr merge` must not undo the logical merge when a git step fails. (commit `e564bf0`)
15. **Do not hand-edit `src/http/mime_table.rs`.** Its header says it is generated; the generator it names is not tracked. (`src/http/mime_table.rs:1-2`)
16. **Never commit databases or attachment copies.** `.lun/*.db*` and `.lun/attachments/` are git-ignored. (`.gitignore:2-6`)
