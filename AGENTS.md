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

1. **Keep zero dependencies.** `[dependencies]` and `[dev-dependencies]` in `Cargo.toml` stay empty, and `Cargo.lock` lists only `lun`. Run `scripts/check-zero-deps.sh` after a change that touches dependencies or linking. (`Cargo.toml:8-10`, `README.md:152-190`)
2. **Markdown is a view.** Store values in the database, never rendered text. (`docs/architecture.md:24-26`, `README.md:25-27`)
3. **Every state change writes a `logs` row** with a commit-style message. (`docs/schema.md:132-135`)
4. **Schema changes are numbered migrations.** Bump `CURRENT_VERSION` in `src/db.rs` (now 12), keep the migration idempotent, and update `docs/wiki/schema.md`. (`docs/schema.md:20-24`, `src/db.rs:16`, commit `9a1cc74`)
5. **Never block on a prompt** when you drive lun: pass `--message`, or close stdin with `</dev/null`. (`README.md:113-116`, `docs/wiki/agents.md:35-39`)
6. **Do not run `lun init` inside an existing board.** It would create a second, empty board. (`docs/wiki/agents.md:27-29`)
7. **Write `--message` text that says why.** It is the line `lun log` shows. (`docs/wiki/agents.md:112-114`)
8. **Keep the CLI docs in step.** When a command changes, update `help_text` in `src/cli.rs`, the header comment in that file, and `docs/wiki/cli-commands.md`. (commits `ce059a5`, `ad7cee0`)
9. **Do not add a watcher or notification feature.** One was added and reverted (commit `5e4092e`); lun stays agent-agnostic.
10. **Git stays optional.** `lun pr merge` must not undo the logical merge when a git step fails. (commit `e564bf0`)
11. **Do not hand-edit `src/http/mime_table.rs`.** Its header says it is generated; the generator it names is not tracked. (`src/http/mime_table.rs:1-2`)
12. **Never commit databases or attachment copies.** `.lun/*.db*` and `.lun/attachments/` are git-ignored. (`.gitignore:2-6`)
