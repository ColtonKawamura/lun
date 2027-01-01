# lun decision log

Seeded 2026-11-29 from repo history; draft until the maintainer confirms.

Sources: `README.md`, the `docs/` files, code comments and headers, and commit messages (with their hashes). "reason not recorded" means the repo states the choice but not why; the entry then gives the nearest recorded reason, if any. Nothing here is a reason the repo does not give.

## Storage and data model

1. **SQLite is the canonical store; markdown is a view.**
   - Why: "This keeps agent queries small (SELECT subsets, no big text blobs)." (docs/architecture.md, "Markdown is a view, not a source of truth")
   - Source: `README.md:25-27`; `docs/architecture.md:16-26`; commit 67ce4c1 ("markdown as a human-facing view only")

2. **Rust with cargo, shipped as one binary.**
   - Why: "Single binary, nothing to install at runtime — fits the "zero-dependency, CLI-first" constraint." (docs/architecture.md:12-13)
   - Source: `docs/architecture.md:5-14`; commit 67ce4c1

3. **No third-party crates.** `[dependencies]` is empty, `Cargo.lock` lists only `lun`, and the binary links only the macOS system libsqlite3 and libSystem.
   - Why: The repo states the rule ("Keep these sections empty", `Cargo.toml:10`) and the nearest benefit is "Single binary, nothing to install at runtime" (docs/architecture.md:12). The reason for the rule itself is reason not recorded.
   - Source: `README.md:20-23, 152-163`; `Cargo.toml:8-11`; `scripts/check-zero-deps.sh`; commits f929cab, 588c6fa ("Make zero dependencies the headline"), 1c33dd3

4. **SQLite through the system library, not a bundled copy.** `src/sqlite.rs` calls `/usr/lib/libsqlite3.dylib` through FFI.
   - Why: The first design bundled SQLite and said why: "compiles SQLite in; no system library, keeps the low-dependency constraint" (958ad29). The change to the system library: reason not recorded (c18c9e6 says what changed).
   - Source: commits c18c9e6, 958ad29; `docs/wiki/installation.md:8-10`; `README.md:160-162`

5. **Keys for new records are `P-`, `T-` and `PR-` plus a random 4-character suffix.** Suffixes come from a 32-character lowercase alphabet and are checked for collisions. Existing sequential keys stay as they are.
   - Why: "My task count was going to blow past 3 digits eventually" (e2b9f69). The code comment: the suffix "keeps keys short regardless of how many rows exist" (`src/db.rs:1875-1877`).
   - Source: commit e2b9f69; `src/db.rs:1875-1878, 1901`. Note: the commit message says 0 and 1 are excluded from the alphabet; `src/db.rs:1878` includes both.

6. **Six task statuses, which are the stages of the Obsidian kanban lun replaced.** Order: planning, in-work, review, waiting-on, backlog, closed. New tasks start in planning.
   - Why: "the same columns as my old Obsidian kanban" (ca1c088). In-work was added so the owner could see agent activity: "I wanted to see what the agents are actually doing" (4a65428).
   - Source: `README.md:31-47`; `src/db.rs:27-31`; commits ca1c088 (v9), 4a65428 (v12)

7. **Old status names are accepted as input and normalized.** `todo`, `doing`, `in-progress`, `wip`, `follow-up`, `blocked` and `done` map to the new names before validation.
   - Why: "so nothing that typed `--status done` breaks" (ca1c088).
   - Source: `docs/schema.md:97-99`; `README.md:44-47`; commits ca1c088, 4a65428

8. **Schema changes go through numbered migrations, and a binary refuses a newer database.** `CURRENT_VERSION` is 12.
   - Why: "Schema changes go through a `migrations` table; `lun init` applies any pending migration and is idempotent." (docs/schema.md:20-22). The refusal is stated as behavior only; reason not recorded.
   - Source: `docs/schema.md:20-24`; `src/db.rs:16, 958-961`; commit 958ad29

9. **A CHECK change rebuilds the `tasks` table.** Foreign keys are turned off, the rows are copied, and the foreign keys are checked; ids, notes, logs, links, attachments and PRs are kept.
   - Why: "SQLite cannot alter a CHECK, so `tasks` is rebuilt" (docs/schema.md:93).
   - Source: `docs/schema.md:91-99`; commits ca1c088, 4a65428 ("the migration rebuilds `tasks` for the new CHECK and keeps every row")

10. **Every state change writes a log row.** Creates, updates, attachments, links, deletes, archives and note edits all log, with a commit-style message.
    - Why: Lun's "logical commits": "every state change writes a row here" (docs/schema.md:132-134). For agents: each task keeps a git-style history, so an agent can pull only the slice it needs (docs/wiki/agents.md:8-11).
    - Source: `docs/schema.md:132-135`; commit 958ad29 ("Every state change writes a logs row with a commit-style message"); `README.md:12-15`

11. **Note edits keep a diff and the full old text.** Schema v10 adds `note_diffs`.
    - Why: "This lets you recover any previous version of a task's notes without replaying the entire diff chain." (720185b)
    - Source: commits 720185b, 9a1cc74; `docs/wiki/schema.md:112, 192-195`

12. **Log entries are hash-chained (schema v11).** Each entry carries a SHA-256 hash chained to the previous entry of the same project or task. `lun log <hash>` shows the notes diff, and `--old-notes` prints the notes as they were before it.
    - Why: The subject says the purpose: "recover notes by hash". The body says the `--old-notes` output "can be piped straight back into `lun task edit --notes`". Why the chain itself: reason not recorded.
    - Source: commit 55fd3cc; `docs/wiki/web-ui.md:228-233`

13. **Edits without `--message` log what changed.** The message names the field changes instead of a generic "edit" line.
    - Why: reason not recorded. The commit says the new messages replace the generic text.
    - Source: commit f2dc5ad

14. **Deletes are permanent, and the project keeps a trace.** `lun rm task` and `lun rm proj` remove the record, its history, note diffs, links, attachment rows and PRs. Managed attachment copies are removed from disk; path-linked files never are. A DELETE entry goes on the project, or on P-000.
    - Why: For the trace: the project's own history goes with it, so the trace is "since the project's own history goes with it" (e2253d3). For permanence itself: reason not recorded.
    - Source: commits 9c7c2d5, e2253d3; `docs/wiki/log-system.md:21`

15. **P-000 "Unassigned" cannot be deleted.**
    - Why: reason not recorded for the refusal. P-000 is the fallback project for tasks without one (docs/schema.md:203-206).
    - Source: commit e2253d3 ("P-000 Unassigned can never be deleted."); `docs/schema.md:12-14, 203-206`

16. **Deleting a project with tasks needs an explicit choice.** The CLI refuses unless `--move-to` or `--cascade` is given. The web UI's cascade needs a ticked confirmation box, and the server re-checks it.
    - Why: "re-checks it so Enter or a scripted click cannot send cascade." (49a73d1)
    - Source: commits e2253d3, 49a73d1; `docs/wiki/web-ui.md:69`

17. **Archive, not close, is the `x` action.** `x` archives a card with a 10-second Undo; `lun task unarchive` restores it. Closing is done from the task window or with `d` and `u`.
    - Why: "It archives the task (nothing is erased)" (4991a90).
    - Source: commits 4991a90, 9c7c2d5; `docs/wiki/web-ui.md:64-68`

## Board discovery and the CLI

18. **The board is found the way git finds a repository, and the search never reaches `$HOME`.** The nearest `.lun/lun.db` at or above the working directory is used. There is no override variable.
    - Why: "so a stray `~/.lun` cannot capture every project below it" (`src/root.rs:6-8`). "This is what makes a second board (~/personal-board) safe" (ee41ce0).
    - Source: `src/root.rs:3-10, 24-37, 42-48`; commit ee41ce0; `docs/wiki/installation.md:69-78`

19. **`lun init` never walks up.** It creates the board in the current directory and warns when that nests inside another board.
    - Why: "`lun init` never walks: it always creates the board in the current directory." (`src/root.rs:8-9`). An agent should not run it in a subdirectory, because "it would create a second, empty board" (docs/wiki/agents.md:28-29).
    - Source: `src/root.rs:8-9`; `src/main.rs:144-151`; `docs/wiki/agents.md:27-34`

20. **`lun serve` never creates a board.** It needs an existing board and fails in the wrong directory.
    - Why: "so a wrong working directory fails loudly." (`src/main.rs:171-172`)
    - Source: `src/main.rs:169-172`; commit ee41ce0

21. **Bare `lun` opens the TUI only on a terminal.** Piped output keeps the plain banner.
    - Why: "piped/redirected output keeps the plain banner so scripts can still capture `lun` output." (`src/main.rs:82-84`)
    - Source: `src/main.rs:6-7, 81-84`; commit 792b242

22. **Keys and names resolve by exact match, and failures exit nonzero.** Exit 2 for usage and resolution errors, 1 for DB and IO errors.
    - Why: reason not recorded. The header cites the plan: "Resolution rules (per docs/plan.md)".
    - Source: `src/cli.rs:34-40`; commit 92a09e0

23. **The CLI and the TUI share the history formatter.**
    - Why: "one formatter, two surfaces — no drift" (f08ca9f)
    - Source: commit f08ca9f; `src/cli.rs` (`task_log_entry_lines` and related functions)

24. **Commands prompt for a commit message unless `--message` is given.** Closing stdin accepts the defaults.
    - Why: "**Never block on a prompt.**" (docs/wiki/agents.md:35)
    - Source: `README.md:113-116`; `docs/wiki/agents.md:35-39`

## For agents

25. **Agents read the least that answers the question.** The CLI offers `brief`, `--fields`, `--log N`, `log -N --oneline` and `log --since`.
    - Why: "Load the least that answers the question; widen only if it does not." (docs/wiki/agents.md:66)
    - Source: `docs/wiki/agents.md:8-11, 64-66`; commits dc766d0, 873b985

26. **Write `--message` text that says why.** The message is what `lun log` shows.
    - Why: "write `--message` text that says *why* the change happened." (docs/wiki/agents.md:112-114)
    - Source: `docs/wiki/agents.md:112-114`

27. **lun has no watcher or notification feature.** A card's status change does not run a command or post to a URL. The watcher commits c79cd7d, 46f78ec, d433fe2, 0d22e77 and c84b6f3 were reverted.
    - Why: "it should stay agent-agnostic, and each session can watch a card and set up its own cron instead." (5e4092e)
    - Source: commit 5e4092e. At 5e4092e the only "watch" in `src/` is the `data_version` poll (`src/server.rs:249-254`).

## Web board and TUI

28. **The web board is served by `lun serve` from the same database.** One server per board; boards are separate directories with separate servers.
    - Why: "They share nothing: separate databases, separate processes, so one going down never affects the other." (docs/wiki/web-ui.md:38-43)
    - Source: `README.md:16-18, 82-85`; `docs/wiki/web-ui.md:38-43`; `docs/wiki/installation.md:80-88`

29. **Live updates use server-sent events, plus a one-second poll for writes from other processes.** The poll reads `PRAGMA data_version`.
    - Why: "so an agent's `lun` command moves the card in my open browser about a second later, with no reload." (4a65428)
    - Source: commit 4a65428; `src/server.rs:249-254`; `src/db.rs:459-463`; `docs/wiki/web-ui.md:180-197`

30. **The database uses WAL mode, and every connection has a 5000 ms busy timeout.**
    - Why: "only `lun serve` set a busy timeout, so a CLI write colliding with the server could fail with "database is locked": every connection sets it now" (4a65428). The same commit fixed "the things that were actually slow and fragile".
    - Source: `src/db.rs:419, 428`; commit 4a65428; `docs/wiki/agents.md:40-43`

31. **The HTTP server is std-only, with one thread per connection.** It replaced axum, tokio, tower and hyper.
    - Why: reason not recorded. The commit says what changed. The zero-dependency rule (entry 3) is the context.
    - Source: commits 47b440d, f0c48c5

32. **The web app is embedded in the binary.** `static/` files are compiled in with `include_bytes!` from an explicit list.
    - Why: reason not recorded for embedding. The nearest recorded reason is "Single binary, nothing to install at runtime" (docs/architecture.md:12).
    - Source: `src/server.rs:20-29`; commit f0c48c5; `docs/architecture.md:11-12`

33. **The page is served network-first, with the cache as the offline fallback.** The cache name is bumped when the UI changes.
    - Why: "Serve the page network-first so a rebuilt UI stops hiding behind the PWA cache" (6e7b720)
    - Source: commit 6e7b720; `docs/wiki/web-ui.md:251-261`; `static/sw.js:2`

34. **Notes render every line, and raw markdown shows only on the line being edited.**
    - Why: "so the raw text never shows on lines you are not touching." (docs/wiki/web-ui.md:99-100)
    - Source: `README.md:56-58`; `docs/wiki/web-ui.md:96-100`; commit 297f8a8

35. **Markdown output is sanitized.** Raw HTML is dropped, and link and image URL schemes are checked.
    - Why: reason not recorded. The test file calls its checks "Adversarial safety checks".
    - Source: `docs/wiki/web-ui.md:124-125`; commit 0680129 ("validates link/image URL schemes, and drops raw HTML"); `tests/markdown_safety.rs:1`

36. **The markdown renderer is std-only and checked against the old pipeline.** A fixture of 652 CommonMark 0.31.2 examples holds the old pipeline's output.
    - Why: reason not recorded for the port (see entry 3). The commit says the output "is not yet byte-identical to the old pipeline for every extension".
    - Source: commits 0af6ae2, 5d07948; `tests/markdown_spec.rs:1`; `tests/fixtures/markdown/spec_0_31_2_oracle.json`

37. **A Mail message is linked through its `.eml` file, and its link uses Mail's own form.** A dropped message is stored as `message:%3C<id>%3E`.
    - Why: "Safari never completes a drag straight from Apple Mail onto a web page, but it does take the message file Mail saves." (005d5fc). The stored form is "the form that reopens the message in Mail on macOS and iOS" (de23be7).
    - Source: commits 005d5fc, de23be7; `docs/wiki/web-ui.md:61`

38. **TUI notes save on Esc.** `e` or `i` edits the notes; Esc saves and leaves; Ctrl-S saves and stays. An unchanged draft writes no log row. Each save logs `UPDATE` with the line-count change.
    - Why: "The TUI was read-only until now (notes edits were in-memory drafts that vanished on exit)." (1062b3a)
    - Source: commit 1062b3a; `tests/phase6.rs`

39. **TUI file drops copy the file first, and undo the copy on failure.** The copy goes to `.lun/attachments/`, an ATTACH entry and a link line are written, and the notes are saved in the same gesture.
    - Why: "so there is never a dangling file without a record." (1062b3a)
    - Source: commit 1062b3a

40. **The TUI runs on an in-tree terminal layer.** ratatui and crossterm were replaced by `src/tui/`.
    - Why: reason not recorded. The commit says what changed; the zero-dependency rule (entry 3) is the context.
    - Source: commits b0e3cf2, 980ad08, 66c2c8c; `README.md:164-174`

41. **The nvim plugin stays thin.** `:Lun` runs the TUI in nvim's `terminal`. The link key hands the link under the cursor to `lun open-uri`, which calls macOS `open`.
    - Why: "the plugin is deliberately thin (extraction + one shell call), so the open logic, error handling, and optional log-on-write all live in lun where they are testable and reusable from the CLI." (a84746a). The TUI "needs a TTY + alternate screen, and `terminal` gives exactly that" (a84746a).
    - Source: commit a84746a; `lua/lun/init.lua:1-12`

42. **Links are opened with macOS `open`, and `LUN_OPEN_BIN` overrides it.**
    - Why: reason not recorded. The README says `open` is used "only for optional extras and are never required for normal use".
    - Source: `README.md:181-184`; `src/cli.rs:1866`

## Attachments and links

43. **Files inside the board are copied; files outside are linked by path after a y/N prompt.** Name collisions get `-2`, `-3` suffixes. Path links store the absolute path and no copy.
    - Why: "keeping the DB as the single source of truth" (copies live under `.lun/attachments/`). "The y/N prompt is the plan's opt-in gate for linking outside the repo." (eeff409)
    - Source: commit eeff409; `.gitignore:2-6`

## Git and PRs

44. **PRs: one open PR per task, and merging closes the task.** Commands are `lun pr new`, `show`, `ls` and `merge`. PR keys follow the same suffix scheme as other keys.
    - Why: "a merged PR means the task is finished" (docs/schema.md:233-234). Why one open PR per task: reason not recorded (docs/schema.md:193 states it).
    - Source: `docs/schema.md:180-196, 222-244`; commits e564bf0, e2b9f69

45. **Git is optional, and a git failure never undoes the logical merge.** `pr merge` records the merge first. It runs `git merge` only in a git repository on the target branch with a local source branch; a failure is reported.
    - Why: "Keeping the git glue best-effort (report, don't roll back) means the canonical log is always consistent even when the working tree can't be merged." (e564bf0)
    - Source: commit e564bf0; `docs/schema.md:239-244`; `README.md:181-184`

## Build, release and project scope

46. **`make install` unlinks the old binary before copying.**
    - Why: "Copying over ~/.local/bin/lun in place kept the old inode, and the freshly installed lun died with Killed: 9 (stale code-signature cache)." (71ad101)
    - Source: `Makefile:28-30`; commit 71ad101

47. **The release binary is stripped.**
    - Why: reason not recorded. The README states it.
    - Source: `Cargo.toml:15-16`; `README.md:149-150`; commit c1d8970

48. **lun targets macOS.** It uses `open`, Mac linking and attachments, and the system libsqlite3 and libSystem.
    - Why: The README describes lun as "a zero-dependency, CLI-first, markdown-formatted task and project version-control tracker for macOS". The reason for macOS only: reason not recorded.
    - Source: `README.md:1-3`; `docs/architecture.md:50-53`
    - **Superseded by #57** (Linux added, 2026-12-01).

49. **The work was split into ten phases, all of them now implemented.** The plan is `docs/plan.md`.
    - Why: reason not recorded. The commit that captured the plan says it is "from the lun spec".
    - Source: commits 67ce4c1, c1d8970; `README.md:51`; `docs/plan.md`

50. **The public site is deployed to GitHub Pages from `site/`.** The workflow runs on a push to `main` that changes `site/` or the workflow.
    - Why: reason not recorded. The commit says what was added.
    - Source: `.github/workflows/pages.yml:1-9`; commits 5db0a8c, 9faf1f7

51. **Tests are integration files, one per phase or feature.** No file was added for phase 7 because "the `tests/` directory is user-owned" (1062b3a). Later phases did add test files. No workflow runs the tests.
    - Why: the quoted reason above, for phase 7 only. Why no CI runs them: reason not recorded.
    - Source: `Makefile:23-24`; commits 1062b3a, c1d8970; `.github/workflows/` (holds only `pages.yml`)
    - **Superseded in part by #58**: the test workflow now runs the suite on both platforms.

52. **The site's agent-queue demo is a scripted animation in the page, not a recorded video or GIF.** `#agents` in `site/index.html` shows one queued card being parked, watched and woken while `site/script.js` types the commands.
    - Why: the site stays plain files with no build step, so there is no binary asset to regenerate every time the CLI output changes and nothing to re-encode; the transcript is text, so it stays crisp at every width, is selectable and is copied verbatim from a real session on a scratch board. A recording would also invite the impression that lun watches the board itself, which decision 27 forbids: the animation shows the poll loop as the agent's own.
    - Source: `site/index.html` (`#agents`), `site/script.js` (agent queue demo), `site/styles.css` (`agent queue` block); Colton's request 2026-11-30.

53. **The site's section headings name the surfaces, not git.** `site/index.html` now reads "Zero dependencies. 100% local.", "Try out the UI.", "A CLI for agents. TUI and web UI for humans." and "Always-working agents. The board is the queue." The old headings ("Nothing to download but this repo.", "The board, in miniature.", "Git underneath. A board on top.", "Queue it now. Run it when the gate opens.") are gone, along with the supporting copy that repeated them.
    - Why: "Git underneath" was false. The board is one SQLite file (decision 1), not a git repository, and git is only optional glue (decision 45), so the page now states what the product has: a CLI the agents drive, plus a TUI and web board for the person, the same split `README.md:7-18` uses. "100% local" makes the no-cloud property explicit (zero crates, decision 3, and no outbound network use at all); "always-working agents, the board is the queue" describes the queue without implying a scheduler or watcher, which decision 27 forbids.
    - Source: `site/index.html`, `site/styles.css` (the 4-cell zero-deps band); Colton's request 2026-11-30, task T-epj9. The agent-queue animation of decision 52 is unchanged, except that its step labels are now Queue / Keep working / Wake and start. The hero `<h1>`, the `<title>` and `og.png` keep the "Git for tasks and projects" positioning line on purpose: one positioning line per page, per the showcase-site rule.

54. **The install section moved into the hero, and the agents section leads with agent-agnostic and cheap history.** `site/index.html` no longer has a `#install` section: its card ("Three commands. One board.", the three copy-able commands and the toolchain note) sits under the hero grid as `.hero-install`, keeping `id="install"` so the nav, the footer link and the hero CTA still land on it. The page now ends on `#agents`, whose head reads "Any agent. Cheap history." above a three-cell band (`0` per-agent integrations, `3` commits not the whole log, `2` levels: task and project) and a one-line `--since` note; the queue demo follows under a smaller "Always-working agents. The board is the queue." sub-head. The "A CLI that reads in slices" feature card became "Bulk edits, and grep" so the grid does not repeat the band.
    - Why: Colton asked for agent-agnostic and context-cheap history as selling points, and for room by cutting the last section and merging it into the first. The band uses countable facts and real commands (`lun log T-014 -3 --oneline`, `lun log P-002 -5 --oneline`, `lun log --since 120 --oneline`, `lun brief`, all documented in `docs/wiki/agents.md`) because the claim is that an agent reads a slice instead of the record. "Agent-agnostic" is true by construction: there is no SDK, plugin or MCP server, only a CLI over one SQLite file (decisions 1 and 3), so any runtime that can run a command drives the board. No watcher or scheduler is implied, per decision 27.
    - Source: `site/index.html` (`#agents` band, `.hero-install`), `site/styles.css` (`.agent-band`, `.aq-subhead`, `.hero-install`); Colton's request 2026-11-30, task T-pc3n; `docs/wiki/agents.md` "History: pull only what you need".

55. **No personal identifiers in the repo: the default bind is loopback, and docs and examples use your own Tailscale address.** `lun serve` with no BIND now binds `127.0.0.1:9120` (`src/main.rs:170`), the help line (`src/cli.rs:501`) and the wiki say so, and the remote-access recipes read `lun serve "$(tailscale ip -4):9120"` instead of a fixed tailnet address. `scripts/serve-wrapper.sh` resolves the binary from `$HOME` and the address from `tailscale ip -4` (overridable with `LUN_BIN` / `LUN_BIND`); `scripts/com.lun.serve.plist` uses `/Users/you` with a comment to substitute your home; and the example board in `docs/plan.md` and the phase tests uses generic software projects (`webapp`, `data-pipeline`).
    - Why: the repo is public. The old default published the maintainer's own Tailscale IPv4 address, the two example launchd files published his home directory path, and the example data described his research pipeline; none of it is needed to use lun. Loopback is also the safer default for anyone else installing it: exposing the board on a network address becomes an explicit opt-in `lun serve <bind>`.
    - Source: `src/main.rs:170`, `src/cli.rs:501`, `docs/wiki/*.md`, `scripts/serve-wrapper.sh`, `scripts/com.lun.serve.plist`, `docs/plan.md`, `tests/phase3.rs`; Colton's request 2026-11-30 ("completely erase that personal information from the repository").

56. **The repository history starts fresh; the old history was retired, not rewritten.** The code at HEAD was copied into a new git repository with a single initial commit and published as `ColtonKawamura/lun`; the previous repository (190 commits, 21 PRs, 18 branches) was made private, renamed `lun-old-history` and is pending deletion.
    - Why: the old commits carried personal identifiers that a rewrite could not reliably remove (the maintainer's Tailscale address in file content, his MagicDNS author email in 8 commits) because GitHub keeps force-pushed objects reachable by SHA, and the history held no information the working tree needs. A fresh history is a complete erase in one step; the maintainer did not want the old commits, branches or PRs preserved.
    - Source: this commit; Colton's request 2026-11-30 ("copy all the code to another folder ... push to a new GitHub repository and then delete the old repository").

57. **lun targets macOS and Linux from one codebase, still with zero crates and no network use.** The `cfg(target_os)` surface is four places: termios, signals, sockets, and the URI opener. SQLite stays the system library on both.
    - Why: "Make it happen ... A also it absolutely must meet the design specifications to be 100% zero dependencies and work 100% local if needed." (Colton, 2026-12-01, after the portability assessment that measured the port at ~100 `cfg`-gated lines out of 27.7k). Zero dependencies is kept as: no crates, no vendored source, no download at build time, nothing compiled from C. 100% local is kept as: no runtime network call of any kind (`SPEC.md` R24).
    - What differs by platform, and why each way:
        - **termios**: macOS is `u64` flags, `c_cc[20]`, `u64` speeds (72 bytes); Linux is `u32` flags, `c_line`, `c_cc[32]`, `u32` speeds (60 bytes). Both layouts are `cfg`-gated and their sizes are asserted in `src/tui/tty.rs` tests.
        - **signals**: macOS keeps `sigaction` (16-byte struct: handler, 32-bit mask, flags). Linux uses `signal(2)` instead, because Linux's `struct sigaction` carries a 128-byte `sigset_t` and a restorer; `siginterrupt(SIGWINCH, 1)` keeps a resize interrupting `poll` rather than restarting it.
        - **sockets**: Linux has no `sin_len` byte, `AF_INET6` is 10 (not 30), `SOL_SOCKET` 1 (not `0xffff`), `SO_REUSEADDR` 2 (not 4). `SO_REUSEADDR` is still set by hand because std's bind sets it on neither platform.
        - **SQLite**: still `#[link(name = "sqlite3")]` against the system engine; on Linux the `sqlite3` development package supplies the `libsqlite3.so` symlink (runtime only needs `libsqlite3.so.0`). Rejected: `dlopen` (a 40-function dispatch table for no user-visible gain), vendoring the amalgamation, and any crate - all three break R4.
        - **opener**: `open` on macOS, `xdg-open` on Linux; `LUN_OPEN_BIN` overrides both.
    - Source: `src/tui/tty.rs`, `src/http/socket.rs`, `src/cli.rs`, `scripts/check-zero-deps.sh`; `SPEC.md` R24, R25; Colton 2026-12-01.

58. **A GitHub Actions workflow runs the suite on `ubuntu-latest` and `macos-latest`.** `.github/workflows/test.yml` builds offline, runs `cargo test --offline`, and runs `scripts/check-zero-deps.sh --no-build` on both.
    - Why: the Linux FFI code is compiled out on the macOS machine the work is done on, so nothing local can prove it compiles or runs; CI is the only real verification of the port. Both platforms, because a Linux-only job would let a macOS regression through, and this is also the CI test gate `SPEC.md` listed as missing (decision 51's "No workflow runs the tests" no longer holds).
    - Source: `.github/workflows/test.yml`; `SPEC.md` "Done means" and "Not yet specified"; Colton 2026-12-01.

## Web board keys

59. **`dd` moves the selected card to Closed, and `u` undoes the newest card move.** `d` / `D` / `>` still move one column forward, and `U` / `<` still move one backward. A second `d` on the same card within 0.8 s (the `dd` chord) sends it straight to `closed`; the two writes count as one move, so its undo entry is the status before the first `d` and a single `u` returns the card to where the chord started. `u` reverses the newest move made from that browser tab — key moves and drags alike, 50 deep, one per press — with a toast naming the card and both statuses. The list lives in memory: moves from the CLI, an agent or another tab are not in it, and a reload clears it.
    - Why: Colton asked for both on 2026-12-03: "update it so that `dd` moves the selected task card to (closed)" and "enable `u` to undo the last card move edit". Keeping the first `d` immediate means a lone `d` is never delayed by the chord window; the cost is one intermediate `UPDATE` log row when the chord fires. Folding the chord into one undo entry keeps one `u` per user action. `u` replaces the old lowercase backward move, which stays on `U` and `<` because `u` is the modal's existing restore key and the expected undo key.
    - Rejected: buffering the first `d` until the window expires (vim-style, but every single `d` would lag 0.8 s); undo only on Ctrl+Z (Colton asked for `u`); a server-side undo (the log is history, not an edit stack); undoing moves made by other writers (they are state this tab did not change, and the list would have to be rebuilt from the log).
    - Source: `static/index.html` (`ddBuffer`, `chordMove`, `moveUndo`, `queueStatusWrite`, `shiftStatus`, `moveSelectedToClosed`, `undoLastMove`, the `drag` drop path); `docs/wiki/web-ui.md` "Card View"; `static/sw.js` cache `lun-v3`; Colton 2026-12-03, task T-vtnr.
    - **Superseded in part by #61** (2026-12-06): the direct `d`/`D`/`>`/`U`/`<` status keys and the `dd` close chord are gone; closing is `Space d`, and `u` still undoes.

## Log messages

60. **A log message may be multi-line, and each surface renders its structure.** `lun log -m` keeps line breaks (a `$'...'` shell string or a quoted multi-line argument), and repeated `-m` flags join as paragraphs the way `git commit -m` repeats. The CLI and TUI history give each message line its own display line, indenting the body under `Commit:` and keeping the short hash on the first line; `--oneline` still collapses the entry. The web board's log box is a growing textarea (Enter submits, Shift+Enter is a new line), and the server returns each message's markdown as `message_html`, so paragraphs, bullets and math render.
    - Why: Colton's request 2026-12-05: "Update lun log entry to take line breaks so that there can be more structured to the entry", with the shape of a commit message (subject, blank line, body, bullets). Log messages are markdown (`SPEC.md` R19), and a single-line input made the structured form impossible to type on the board.
    - Rejected: interpreting `\n` escapes inside one `-m` (a literal backslash-n in a path or regex would silently change meaning, and git does not do it); client-side markdown fetches per entry (extra requests and a race with re-renders, where the server already has the renderer); storing rendered HTML (R3: values stay in the DB, markdown is a view).
    - Source: `src/cli.rs` (`message_block_lines`, `log_command`, `log_write`), `src/db.rs` (`normalize_log_message`), `src/server.rs` (`logs_reply`), `static/index.html` (log textarea, `message_html`), `static/sw.js` cache `lun-v4`; Colton 2026-12-05, task T-rvj6.

## Web board keys: leader-only status moves

61. **Board status moves use only the leader keys: `Space h` / `Space l` shift a card one column, `Space d` sends it straight to Closed, and `u` still undoes the newest move.** The direct `d`, `D`, `>`, `U` and `<` status keys are removed. `Space d` records one move from the card's current status to `closed`, so a single `u` returns it there; the old `dd` chord and its intermediate `d` hop are gone. `h`/`l` without the leader still only move focus between columns.
    - Why: Colton's card T-t217 (2026-12-06): "lun has keyboard shortcut d/u which moves the state of the selected card left or right. This is redundant due to <leader>l and <leader>h ... remove the d/u keyboard short cut and just keep the leader ones." In this session he chose: remove the direct keys, keep a `dd`-style Close on `Space d`, and keep `u` as undo.
    - Rejected: keeping `d`/`D`/`>`/`U`/`<` alongside the leader keys (the redundancy he asked to remove); removing `u` too (it is undo, which he asked for on 2026-12-03, and the card's stale text called it a left move); leaving Close on the `dd` chord (the chord needs `d`, which had to go).
    - Source: `static/index.html` (board keydown handler, help overlay, hint bar), `docs/wiki/web-ui.md` "Card View", `README.md` feature list, `static/sw.js` cache `lun-v5`; Colton 2026-12-06, task T-t217.

## Web board quick-add

62. **The quick-add title box sits beside `.card-list`, not inside it, and a live refresh re-checks for it immediately before rendering.** A board render replaces each column list's `innerHTML`; the form is a sibling in the `.column` instead, so no render path can delete it or the title being typed. `refreshFromServer` also checks for an open form after its fetches finish, not only before they start: a refresh that passed the first check while no form existed used to finish during typing and wipe the box. The form carries its target status in `data-status` (it is no longer a child of the list it names), `Enter`/`Esc` stop propagating so the board handler cannot open the selected card's modal on the same keypress, `a` from the List view switches to the Board first, and a card made while a project is picked is created in that project.
    - Why: Colton's card T-g9kt (2026-12-06): "whenever I add a task on the UI with 'a' whatever I type into the card when I create, it doesn't actually save." Reproduced in Chromium on a copy of the real board: `refreshFromServer()` passed its guard, the user pressed `a` during its two fetches, and the render replaced the planning list — form gone, title gone. The same flow also opened the previously selected card's modal on `Enter` (the form was removed before `handleKeyboard` saw the key) and created in Planning regardless of the selected card, because `activeCard.col` was never set (only `{key}`).
    - Rejected: only re-checking the guard before `render()` (fixes this race but any future render path in a user action can still wipe the box); keeping the form in the list and cancelling renders from inside `render()` (every caller would need to know about the form, and a legitimate post-save render must still paint); a modal dialog for the title (Colton asked for the inline flow, and a phone dialog costs a second tap).
    - Source: `static/index.html` (`startNewCard`, `handleNewCardForm`, `refreshFromServer`, `handleKeyboard`, `populateProjectFilters`), `docs/wiki/web-ui.md` "Global"; `static/sw.js` cache `lun-v6`; Colton 2026-12-06, task T-g9kt.

## Web board touch

63. **A card never blocks a pan: `.card` keeps `touch-action: pan-x pan-y`, so a swipe scrolls the column even when it starts on a card, and dragging is long-press only.** A gesture that begins on a card pans the column vertically (and the board sideways); holding the same finger still for 350 ms lifts a ghost to drag. When the browser takes the gesture over for its own scroll it fires `touchcancel`, and that drops the armed hold, so no ghost appears mid-scroll. Pull-to-refresh ignores any touch that starts inside a `.column` — card, header strip or the new-card form — so flicking back up a column scrolls instead of reloading the board under the finger.
    - Why: Colton's card T-ngc0 (2026-12-08): "On mobile for my lun software ui I am not able to scroll down on a column. using my fingers to see the task cards that are at the bottom of the column." The card carried `touch-action: pan-x`, so no gesture that started on a card could pan the column vertically, and cards cover the column. Reproduced in Chromium with touch emulation at 390x844 on a seeded board: `scrollTop` stayed 0 across a swipe starting on a card; the same swipe scrolls to 385 once both axes are allowed.
    - Rejected: `auto` on the card (same scroll, but leaves pinch-zoom and double-tap zoom free to fight the 350 ms hold); scrolling the column from JS while the finger moves (the browser's own pan is smoother, and `preventDefault` in `touchmove` already stops it once drag mode starts).
    - Source: `static/index.html` (`.card` `touch-action`, `onTouchCancel`, `setupPullToRefresh`), `docs/wiki/web-ui.md` "Features"; `static/sw.js` cache `lun-v9`; Colton 2026-12-08, task T-ngc0.

## TUI links over SSH

64. **Over SSH the TUI never calls the remote opener: a link becomes an OSC 8 hyperlink on the toast line and is copied with OSC 52.** Locally nothing changes (`open`/`xdg-open`, overridable with `LUN_OPEN_BIN`). In a remote session `Ctrl+L` / `o` copies the URI to the viewer's clipboard and paints the toast as a clickable OSC 8 link, so the *viewer's* terminal opens it on the viewer's machine — the same way the web board's `hermes://` link is handled by the browser on the viewer's machine.
    - Why: Colton's card T-x0jk (2026-12-09): SSH'd into hermes from another computer, `Ctrl+L` on a card with a `hermes://open/...` link showed "Opened ..." but opened nothing on his computer. The opener ran `open` on the remote Mac; only the terminal emulator is on the viewer's side. The web board worked because the browser resolved `hermes://` locally.
    - Rejected: running the opener anyway (wrong machine, false success); printing the URI only (not clickable, manual copy); shipping a command back over SSH (there is no such channel); a new network service to relay it (R24: 100% local).
    - Source: `src/tui/app.rs` (`open_link`, `detect_remote`), `src/tui/buffer.rs` (`Cell::link`, `Buffer::set_link`), `src/tui/terminal.rs` (OSC 8 open/close in `draw`), `src/tui/ansi.rs`; `tests/tui_ssh_links.rs`; Colton 2026-12-09, task T-x0jk.

## TUI parity with the web board

65. **The TUI is the web board in a terminal, not a text status viewer.** The board cockpit copies the web information architecture and palette (header, project title, filters, six columns, cards with link chip / commit preview / badges), the task window copies the modal's sections and collapsed defaults, and the TUI gains what the web board had and it did not: live refresh, mouse, and an inline new-card box.
    - Why: Colton's card T-x0jk (2026-12-09): "I want the TUI to be as close as possible as the GUI, just in a terminal." The old TUI rendered CLI text output with a small board preview; people moving between the phone/desktop board and a terminal saw two different products.
    - Rejected: restyling the existing text views (keeps the information gap and the CLI-shaped layout); embedding a browser (the TUI must work with no network and no dependencies); a per-view rewrite only (the shared geometry and hit map are what keep keyboard and mouse in agreement).
    - Source: `src/tui/cockpit.rs`, `src/tui/modal.rs`, `src/tui/app.rs`, `src/tui/term.rs`, `src/tui/theme.rs`; `docs/wiki/tui.md`; `tests/phase5.rs`, `tests/phase6.rs`, `tests/tui_ssh_links.rs`; Colton 2026-12-09, task T-x0jk.

## Web board status moves

66. **Every web-board status move asks for a commit message first, and the columns are numbered for the leader key.** The dialog is one field: `Enter` or **Move** commits, `Esc`, **Cancel** or a click outside cancels the move. A typed reason is appended to the log line the move writes — `edit T-xxxx; update status to <Column>: <reason>` — and a blank answer sends no `message`, so the log keeps the server's unnamed-edit wording (`default_edit_message`). The same dialog covers `Space h`/`Space l`, `Space d`, a drag, and a status changed in the task window (**Save** or **Close**); cancelling there saves nothing. `Space 1`…`Space 6` send the selected card straight to that column, and each column header carries its number. `u` (undo) writes its status with no prompt, because it is a correction of a move the person already explained.
    - Why: Colton's card T-e7ay (2026-12-09): "whenever I move it from one status to another (from planning to review) it requires a commit message... So that it explains why it's moving", with his example `edit T_XXXX; update status to waiting on: waiting on john to email back info`, plus "add a keyboard shortcut to any one of the columns... space+1 and it moves the card to planning". The log is a commit-style history (R2), so a status change without a reason is the one write that loses its why. He asked for blank to be allowed: the prompt is the requirement, not the text.
    - Rejected: prefilling the field with the generated `edit …; update status to …` line (it would be committed back as the reason, doubling the prefix); a required non-empty message (his words: "allow it to be blank"); a server-side requirement on `POST /api/tasks/{key}` (it would break the CLI, agents and the TUI, which write statuses programmatically and already pass `--message`); prompting on `u` (undo is not a decision, and a second dialog makes the undo toast useless); number keys without the leader (they would collide with nothing today but break the "every board command is Space-prefixed" rule from #61).
    - Source: `static/index.html` (`askCommitMessage`, `statusUpdateWithMessage`, `moveCardTo`, `moveSelectedToColumn`, `queueStatusWrite`, `saveModal`, `doneBtn`, the drag `finishDrop`, the commit-message overlay, `.col-num`); `static/sw.js` cache `lun-v10`; `docs/wiki/web-ui.md` "Card View" and "Keyboard Navigation"; `SPEC.md` R28; Colton 2026-12-09, task T-e7ay.
    - **Superseded in part by #81** (2026-12-28): the move log line no longer carries an `edit T-xxxx; ` prefix — a typed reason is appended to `update status to <Column>` and a blank answer logs that alone.

## Card finder (`Space f f` / `Space f g`)

67. **Two telescope-shaped finders on the web board and in the TUI: `Space f f` fuzzily finds a card by title, `Space f g` finds text inside a card.** `ff` ranks every non-archived card in the browser from `/api/tasks`, matching the title (and task key) as a subsequence with consecutive and word-start bonuses — no request per keystroke, and the whole board is searched regardless of the current filter. `fg` asks `GET /api/tasks/find?q=` (debounced 140 ms), which reads title, notes, labels, branch, link labels and URIs, attachment filenames, and task log messages and answers one row per matching card with the best snippet and a hit count (`{task_key,title,status,project_id,field,snippet,hits}`, field priority title → notes → labels → branch → link → attachment → log). `Enter` opens the task window even when the card is filtered off the board (`openModal` now takes the found task object); `Esc` closes. The TUI's existing `Space f f` / `Space f g` palette prefills (`status `, `grep `) become live pickers over its snapshot, painted with a visible query line; `j`/`k` are letters in a finder query, the arrows move the selection. No CLI verb is added.
    - Why: Colton's card T-cpgv (2026-12-10): "I need a way to do `<space>ff` just like nvim telescope to look find a card by the title. `<space>fg` should find using the text somewhere inside the card (notes, lun log history, etc)". The web board had only the `/` palette stub and the filter box (`/api/tasks/search`, which hides cards behind the current filter and cannot see logs); the TUI chords opened a command line that needed an exact target and a second Enter.
    - Rejected: reusing `/api/tasks/search` and the board's filtered list (a finder that cannot find a card the filter hides is the bug, not the feature; it also never reads log history); server-side fuzzy title search (a round trip per keystroke for a list the page already holds); one result row per matching log line like telescope `live_grep` (the target is a card, and per-hit rows flood a 150-card board — one row per card with `+N` is quieter and still names the field); keying the finder off the visible columns (same filter problem); a `lun find` CLI verb (`lun grep` already searches titles, fields and logs; a live fuzzy picker has no shell consumer).
    - Source: `static/index.html` (`openFinder`, `renderFinder`, `onFinderInput`, `fuzzyMatch`, `paintFinderItems`, `openFinderSelection`, the leader `f` branch, the finder overlay); `src/textfind.rs` (`fuzzy_score`, `find_text_in`); `src/db.rs` (`find_card_text`); `src/server.rs` (`/api/tasks/find` registered before `/api/tasks/{key}`); `src/tui/app.rs` (`PickerKind::TaskFinder|TextFinder`, `picker_items`, `picker_apply`), `src/tui/term.rs` (`j`/`k` type in a finder), `src/tui/cockpit.rs` (query line, empty hint); `tests/find.rs`, `tests/phase6.rs`; `static/sw.js` cache `lun-v11`; `docs/wiki/web-ui.md` "Card View", `docs/wiki/tui.md` "Keys"; `SPEC.md` R29; Colton 2026-12-10, task T-cpgv.

## Vim keys in the web notes editor

68. **Vim keys are an in-page modal layer over the notes editor, toggled by `Space v`, off by default, forced off on touch pointers.** `notesVim*` in `static/index.html` adds NORMAL and VISUAL (`v`/`V`) modes on top of the existing live editor; INSERT is the editor as it was. The toggle is `Space v` (board leader; also inside normal mode) or the `vim: off` / `NORMAL` chip in the Notes header, remembered per browser (`localStorage` `lun.notesVim`). The chip is hidden by CSS under `(pointer: coarse)`, `notesVimInit` forces the mode off there, and `toggleNotesVim` refuses to turn it on, so a phone never enters vim. Keys the vim layer handles are consumed before the task window's and the board's handlers (preventDefault + stopPropagation); keys it declines are only prevented from editing the notes (a `beforeinput`/`drop` guard also cancels paste, cut and drops that arrive without a keydown), so the task window's `dd`/`u`/`j`/`k` (links) and the board's keys never fire from notes edits; `Esc` from insert goes to normal, `Esc` in normal is left to the modal and leaves the notes editor. Scope: motions `hjkl w W b B e E 0 ^ $ gg G f/F/t/T ; ,` with counts, operators `d c y` with motions and `dd/cc/yy`, `x X D C s S r Y`, insert entries `i I a A o O`, `p P`, text objects (`iw aw iW aW`, quotes, brackets, current line), visual `v`/`V` with `d c y p`, undo/redo `u`/`Ctrl-r` on the editor's existing undo steps. Not included: search, macros, dot-repeat, named registers, marks, ex commands, blockwise visual.
    - Why: Colton's card T-h6g5 (2026-12-16): he wanted the notes editor to be Obsidian-style — live markdown plus semi-full vim — with the keybindings switched on by `<leader>v` so he would not get stuck with vim on mobile. The earlier card scope (an nvim window in Ghostty opened from the board, plus a `lun edit` CLI) was dropped when he chose this: `lun serve` runs as `hermes` while his Ghostty/Safari run in `colton`'s login session, so a window the server spawns lands in the wrong macOS session.
    - Rejected: a server-spawned Ghostty/nvim window (wrong login session on this Mac, and a spawned process beyond opener/git/tput); `lun edit` CLI with an ACL or server-save path (superseded by his in-page choice; his `su -l hermes` habit removed the ACL concern anyway); vim on by default (a phone has no `Esc` key — the exact trap he asked to avoid); reusing the modal's normal-mode keys for the notes (they delete links: `dd`); a full vim clone (search, macros, dot-repeat, registers beyond unnamed, ex commands left out).
    - Source: `static/index.html` (`notesVim*` helpers, `notesVimChip`, `.notes-vim-chip`, `notesVimCoarse`, `onNotesKeydown` vim branch, `notesVimPaintVisual`, leader `v` in `handleKeyboard`), `docs/wiki/web-ui.md` "Notes editor" and "Modal Fields"; `static/sw.js` cache `lun-v12`; `SPEC.md` R30; Colton 2026-12-16, task T-h6g5.

## Web board keys: a focused text field keeps the keyboard

69. **A free text box with the caret in it owns the keyboard inside the task window, whatever section is selected.** `handleKeyboard` returns as soon as the focused element takes text — a `textarea`, a `contenteditable` (the notes) or an `input` whose type is not checkbox/radio/button/submit/reset/file/range/color/image — and clears any half-typed `dd`/`zz` chord while it does. So what the person types reaches the box and the section shortcuts below it do not fire, while a dropdown stays a shortcut target: a clicked Status select keeps `j`/`k` field navigation, as it had before. Before this, a field clicked with the mouse never set insert mode, so the normal-mode keys still ran while the caret sat in the box: typing `dd` in the log box deleted the selected link (and both letters were swallowed, so the box stayed empty), and `u` restored a deleted link instead of typing. A link added while the task window is open (dropped onto the Links section, or typed into its add row) also becomes the selected link now — by the id the server returns, not by list position — instead of the oldest link staying selected.
    - Why: Colton's card T-vg02 (2026-12-15), from what he saw on task T-sgr0 — he dropped a second Mail message onto it and the message he had linked a week before was unlinked 11 s later (`LINK` 11:02:03, `UNLINK` 11:02:14, both `user=web`, log box empty). `dd` is the only web path that unlinks, and every link add calls `setSectionCollapsed('linksSection', false)`, which selects the Links section with the *first* (oldest) link active — so the next two `d` keys anywhere in the window, including inside the log box the person is typing in, deleted the old link. Reproduced in Chromium on a scratch board (before: one link gone, box empty; after: both links, `dd` typed) and fixed the same way; the board view already had an input guard. The narrower text-only rule came out of review round 1: the first version used the board's `isInputFocused`, which also matches `SELECT`, and a mouse-focused Status dropdown then lost `j`/`k` navigation that it used to have (verified on both builds).
    - Rejected: resetting the selected section whenever a field is clicked (the highlight would jump away from the section the person is working in, and any other path that focuses a field — a tap on a phone, Tab — would need the same treatment); making `i` mandatory before typing (the click already puts the caret in the box, and Colton types straight into it); dropping `dd`/`u` from the task window (they are documented, wanted keys; the fault was their scope, not their existence); reusing `isInputFocused` for the task window (it matches dropdowns, buttons and the file input, which are driven from the keyboard after a click); bumping the service-worker cache name (`static/sw.js` serves the shell network-first since `lun-v3`, so the rebuilt page reaches the browser without a bump).
    - Source: `static/index.html` (`textFieldHasFocus`, its use in `handleKeyboard`'s modal branch, the chord reset beside it, `addTaskLink` selecting the created id), `docs/wiki/web-ui.md` "Modal Fields" and "Links"; card T-vg02 (symptom seen on T-sgr0), Colton 2026-12-15.

## TUI links under `su`

70. **A session whose account is not the one in front of the screen counts as remote: under `su -l` or `sudo` the TUI takes the SSH link path (OSC 8 link + OSC 52 copy), not the opener.** `App::detect_remote` keeps the three `SSH_*` checks of #64 and adds two ownership checks against the account the process runs as (`getuid`): the owner of the terminal (the first of stdout, stdin, stderr that is a terminal, read with `fstat` through std's `File::metadata`), and on macOS the owner of `/dev/console`, which is the account logged in at the screen (`cli::screen_owner_uid`, beside the opener in the platform layer; `None` on Linux). Either one differing makes the session remote. The rule is the pure `App::remote_from(ssh_env, terminal_owner, screen_owner, uid)`; with neither owner known it stays local.
    - Why: Colton's card T-0w10 (2026-12-18), filed from T-w37q. He works as `hermes` by typing `su -l hermes` in his own terminal (locally, or after `ssh colton@...` from his MacBook Air), and `Ctrl+L` in the TUI opened links in hermes's login session, which he cannot see. `su -l` discards the environment except `HOME`, `SHELL`, `PATH`, `TERM` and `USER`, so #64's `SSH_*` check never fired, and `open` ran as hermes. Checked on his Mac: his live `su -l hermes` shell and its nvim (uid 502) sit on `/dev/ttys003`, owned by colton (uid 501), while hermes's own terminals (`login -pf hermes`) are on ttys hermes owns; `/dev/console` is owned by colton while `who` lists both accounts at the console (fast user switching). The terminal check alone misses a terminal opened after `su`: his nvim loads the lun plugin, and `:Lun` runs the TUI in nvim's own terminal, which hermes owns. The console owner catches that case, and a `tmux` started after `su`, on macOS.
    - Rejected: environment hints (`SUDO_USER`, `LOGNAME`, `SSH_*` carried through: `su -l` clears them, and `sudo` is only one of the two paths); running `who am i` or `logname` (a spawned process per launch, and their output differs between macOS and Linux); walking the process tree to an ancestor's terminal (needs `sysctl`/`/proc` structures per platform for what `/dev/console` answers in one `stat`); comparing the owner of `$HOME` (a proxy for the uid that breaks on shared or relocated homes); a console check on Linux (`/dev/console` belongs to root there, so every desktop session would turn remote); making every session remote (loses the one-key open where it works); a relay that opens the link in the first account (a new service or socket between the two accounts that lun would have to run and secure, crossing the boundary `su` draws); `LUN_OPEN_BIN` alone (it picks the opener but cannot tell whether one should run), and letting a set `LUN_OPEN_BIN` skip the new checks (deferred: nothing needs it yet, and #64 does not let it skip the SSH check either). Known limits: `sudo`'d root is treated as remote too, which is wanted (root's opener is never the desktop in front of you); on Linux a terminal opened after `su` (nvim's `:terminal`, `tmux`) still looks local; on macOS an account using its own Screen Sharing session while someone else owns the console gets the copy-and-click path instead of the opener.
    - Source: `src/tui/app.rs` (`detect_remote`, `remote_from`, `remote`), `src/tui/tty.rs` (`current_uid`, `owner_uid`, `terminal_owner_uid`, `getuid` in `sys`, owner tests), `src/cli.rs` (`screen_owner_uid`), `tests/tui_ssh_links.rs`, `docs/wiki/tui.md` "Links over SSH and under `su`", `ARCHITECTURE.md` "Platform layer", `SPEC.md` R27; Colton 2026-12-18, task T-0w10.

## Web task window scrolling

71. **The task window's `j`/`k` navigation scrolls `.modal-body`, the element that actually scrolls; the old code scrolled `.modal`, which never overflows (`scrollHeight` equals `clientHeight`, since the flex body absorbs the overflow), so its `scrollTop` stayed 0 and the call was a silent no-op.** `scrollModalToField` in `static/index.html` now measures the selected field's container (`.form-row`, `.modal-section` or `.log-input-row`) against `.modal-body`'s client box and calls `scrollTo` on it, keeping the existing minimal/top/centre/bottom maths so the `zt`/`zz`/`zb` chords work again too. Before this the purple `modal-active` highlight moved on every `j`/`k` press but on a long card landed below the fold, so keyboard navigation looked dead; the Links sub-navigation was unaffected because `scrollLinkIntoView` uses `scrollIntoView`.
    - Why: Colton's card T-7t4h (2026-12-17): "when I open the back of a card with enter and use j and k to highlight up and down, it won't scroll the card to the selected purple highlighted section. The back of the card needs to scroll so I can see where the current section is highlighted."
    - Rejected: `el.scrollIntoView({block:'nearest'})` (simpler, but loses the explicit top/centre/bottom modes the `zt`/`zz`/`zb` chords use); a separate guard around `setSectionCollapsed`'s no-scroll path (it already passes `noScroll = true`, so no change was needed); making `.modal` scroll itself (the header and footer are meant to stay pinned as a flex column).
    - Source: `static/index.html` (`scrollModalToField`, `.modal-body` CSS); `static/sw.js` cache `lun-v13`; `docs/wiki/web-ui.md` "Modal Fields"; `SPEC.md` R18, R31; Colton 2026-12-17, task T-7t4h.

## Web task window: Copy Task ID

72. **The task window's footer has a Copy Task ID button between Close and Delete task. It reuses the `Space c c` clipboard code: `copySelectedTaskKey` became a thin wrapper over a shared `copyTaskKey(key)`, and the button calls `copyModalTaskKey`, which copies `editingTask`.** The clipboard path is unchanged: `navigator.clipboard` when the page is a secure context, otherwise the hidden-textarea `execCommand('copy')` fallback, because the board is served over plain `http` on the Tailscale IP and an iPhone has no clipboard API there. The footer also gets `flex-wrap: wrap`; four buttons ran past the right edge at 320px, and wrapping puts Delete task on a second row there instead of clipping it.
    - Why: Colton, 2026-12-22 (task T-0sp4): on the mobile web app he needs the task ID on the iPhone clipboard to paste into the Hermes iOS app's search, because the chat-session link only opens on desktop.
    - Rejected: a second copy of the clipboard code inside the button handler (two fallbacks to keep in step); tap-to-copy on the modal title (nothing says it is tappable, and it sits next to the close X); a copy button on every card (clutters the board when the modal already shows the key).
    - Source: `static/index.html` (`#copyTaskKeyBtn`, `copyTaskKey`, `copyModalTaskKey`, `.modal-footer`); `tests/server_api.rs` `modal_footer_copies_the_task_id`; `docs/wiki/web-ui.md` "Task Details Modal"; Colton 2026-12-22, task T-0sp4.

## Web board: clickable links in log entries

73. **Bare URLs in a web log entry become links in the server-rendered `message_html`, and a click in the history opens them through `openLink`.** `render_log_markdown` is the log-entry pipeline: the same markdown as `render_markdown` plus GFM-style autolink literals limited to the sanitizer's link schemes (`http`, `https`, `mailto`, `obsidian`, `file`), applied to the renderer's plain-text runs (adjacent runs joined, so a lone `_` or `*` inside a URL does not split it; a paired `_word_` or `*word*` that markdown reads as emphasis still splits the URL — a known limit, pinned by a test — and a scheme preceded by a letter or digit in any script is not linked). Code spans, code blocks, images and existing links are left alone; trailing punctuation is trimmed off the URL, and a `)` beyond the URL's own opening ones is trimmed from a running count, so a URI written inside `(...)` stops before the `)` and a long run of `)` stays linear. `#logsList` routes clicks on `.log-message a[href]` through `openLink`, so `http(s)` opens a new tab and app schemes hand off without replacing the board with an empty tab, and `.log-message a` uses the notes links' accent colour. Notes keep `render_markdown` and are not autolinked.
    - Why: Colton, 2026-12-23 (task T-6nwh): "make links clickable in lun log entries", with a screenshot of a `COMMIT` entry whose `obsidian://open?...` URL showed as plain text.
    - Rejected: enabling GFM autolinks in the shared markdown renderer (it would change notes and the CommonMark oracle tests for a log-only ask); rewriting the raw message before parsing (it would linkify URLs inside code blocks and link destinations); linkifying in the browser after `innerHTML` (the server already owns markdown rendering, and `message_html` is what the API returns to scripts); a new tab for every scheme (an app URI there leaves an empty tab behind, the reason `openLink` exists); teaching the inline parser GFM autolink literals (a deeper change to the CommonMark parser's emphasis and link order; the paired-emphasis limit is accepted and documented).
    - Source: `src/markdown.rs` (`render_log_markdown`), `src/markdown/render.rs` (`render_autolinked`, `bare_url_end`, `linkify_text`), `src/server.rs` (`logs_reply`), `static/index.html` (`#logsList` click handler, `.log-message a`), `tests/server_api.rs` `log_bare_urls_render_as_links`, `static/sw.js` cache `lun-v14`; `docs/wiki/web-ui.md` "History Section"; `SPEC.md` R18, R32; Colton 2026-12-23, task T-6nwh.

## Web board keys and quick log

74. **`Ctrl+L` / `Ctrl+H` move the selected card one column right / left, `Cmd+Shift+L` opens the card's link, and `Space l l` opens a quick log pop-up.** `Cmd+Shift+L` opens the first link of the selected card on the board and the selected link in the task window while Links is selected, the two chords that were `Ctrl+L`; it matches the nvim plugin's `⌘⇧L`. `Ctrl+L` / `Ctrl+H` replace `Space l` / `Space h` for the status moves: they open the commit-message dialog like any other move and do nothing while the task window is open (the old leader chords fell through to the board behind the window). Bare `h` / `l` still only move focus between columns. `Space l l` (Space, `l`, `l` within 0.8 s, `leaderL` beside `leaderC`/`leaderF`) opens a one-line pop-up naming the selected card: `Enter` or **Log** posts the text to `POST /api/tasks/{key}/logs` (the body the task window's log row sends), reloads the board and, when the task window shows that card, its History; `Esc`, **Cancel** or a click outside closes without writing; a blank box writes nothing. It works from the board and from the task window in normal mode.
    - Why: Colton, 2026-12-24 (task T-f5z1): "change the keybinding for 'open the link to the chat session for the card' from control+l to command+shift+l", "change the current <leader>l from 'move to card right' to control+l", "change the current <leader>h from 'move the chard left' contorl +h", "add the <leader>ll to do a pop-up quick lun log entry". With `Space l` and `Space h` gone, `l` after the leader is free for a new chord, and `Ctrl+L` was the browser's own address-bar shortcut before.
    - Rejected: keeping `Ctrl+L` for links too (two meanings on one chord); leaving `Space h`/`Space l` working alongside the new chords (the same move with two bindings, and the explicit ask was to change them); moving the card behind an open task window (a surprise there, and that window now has its own `Cmd+Shift+L` link chord); a read-only text popup (the entry is written from the pop-up itself); a new API field (the existing `/api/tasks/{key}/logs` `{message}` write already covers it); a multi-line box (Shift+Enter stays the task window's log row; the quick pop-up is one line) — **superseded in part by #76** (the pop-up is now a growing multi-line box with Shift+Enter).
    - Source: `static/index.html` (`handleKeyboard`: Cmd+Shift+L, Ctrl+H / Ctrl+L, `leaderL`; `openQuickLog`, `closeQuickLog`, `submitQuickLog`, `#quickLogOverlay`, help overlay, hint bar), `static/sw.js` cache `lun-v15`; `docs/wiki/web-ui.md` "Card View", "Global", "Service Worker"; `docs/wiki/attachments-links.md`; `README.md`; `SPEC.md` R18, R28, R33; Colton 2026-12-24, task T-f5z1.

75. **The web board card's log preview shows the newest log message in full — the two-line clamp is gone.** `.commit-preview` keeps its small muted style and wraps as many lines as the message needs; `white-space: pre-wrap` keeps the line and paragraph breaks of a multi-line log entry (the card fills the same text node with `textContent`, so those breaks used to collapse into spaces).
    - Why: Colton, 2026-12-25 (task T-bm33; the screenshot showed card T-sb67): "Update my web UI so that it shows ALL of the last lun log text". Long status-reason messages were cut off with an ellipsis at two lines.
    - Rejected: a hover tooltip or a click-to-expand control (extra tap, and phones have no hover); clamping to more lines (still hides text); rendering the preview as markdown (the card preview is one plain line, and the task window's History already renders markdown with links).
    - Scope: web board only; the TUI card keeps its two-line wrap in the terminal.
    - Source: `static/index.html` (`.commit-preview` CSS); `static/sw.js` cache `lun-v16`; `docs/wiki/web-ui.md` "Board" and "Service Worker"; `README.md`; `SPEC.md` R18, R34; `tests/server_api.rs` `card_log_preview_shows_the_full_message`; Colton 2026-12-25, task T-bm33.

## Web board quick log: a growing multi-line box

76. **The quick log pop-up (`Space l l`) is a multi-line box that grows with its text: `Shift+Enter` adds a new line, and `Enter` or **Log** still posts.** The one-line `<input>` becomes a `<textarea id="quickLogInput" rows="1">` styled like the task window's log row (`min-height: 33px`, `max-height: 180px`, `overflow-y: auto`, `resize: none`). An `input` listener runs `growQuickLogInput`, which resets the height to `auto` and sets it to `Math.min(scrollHeight, 180)` px, so the box grows and shrinks with its text and scrolls past 180 px; `openQuickLog` sizes it for the empty box. In the task window's log row — and in the dialog's `handleKeyboard` branch — `Enter` posts and `Shift+Enter` inserts a line break. The server is unchanged: the same `POST /api/tasks/{key}/logs` `{message}` body stores the line breaks (`SPEC.md` R26).
    - Why: Colton's card T-6nyx (2026-12-25): "Make it so that my `<leader>ll` quick log supports shift+enter for new lines" and "Make it so that the text window expands to fit the text", with a screenshot of the one-line pop-up. The pop-up from #74 was a one-line input, so a multi-line log message could only be written from the task window's log row.
    - Rejected: keeping the one-line input and leaving multi-line entries to the task window's log row (#74's scope; Colton asked for the pop-up itself); a fixed `rows="3"` box (does not fit the text, the ask); no height cap (a long entry would push the buttons off a phone screen; 180 px and scroll match the task window's log row); a contenteditable box (the task window's log row is a textarea, with native caret, paste and IME behaviour); Ctrl/Cmd+Enter as the newline chord (Shift+Enter is what he asked for, and it matches the log row); a new API field (the existing `/api/tasks/{key}/logs` `{message}` write already stores line breaks).
    - Source: `static/index.html` (`textarea#quickLogInput` markup and CSS, `growQuickLogInput`, the `input` listener, `openQuickLog`, the quick log branch of `handleKeyboard`, help overlay); `static/sw.js` cache `lun-v17`; `tests/server_api.rs` `quick_log_box_takes_newlines_and_grows`; `docs/wiki/web-ui.md` "Global" and "Service Worker"; `README.md`; `SPEC.md` R18, R33; Colton 2026-12-25, task T-6nyx.

## Copy chord: Space c p

77. **Copying the selected card's task key is `Space c p` (`<leader>cp`) on the web board and in the TUI, no longer `Space c c`.** `Space c` stays the leader prefix; the second key is `p` now (`leaderC && e.key === 'p'` in `static/index.html`, `KeyCode::Char('p')` under `pending_space_c` in `src/tui/term.rs`). A stray `c` after `Space c` does nothing. The help overlay, the TUI help list, `docs/wiki/web-ui.md` and `docs/wiki/tui.md` name the new chord.
    - Why: Colton, 2026-12-26 (task T-kekv): "change the keybinding to copy the ID from <leader>cc to <leader>cp".
    - Rejected: keeping `Space c c` as an alias (one action with two bindings, and the ask was to change it); moving the prefix to `Space p` (the ask keeps `<leader>c` and changes only the second key); changing the task window's Copy Task ID button (not a keybinding).
    - Source: `static/index.html` (leader `c` branch, help overlay, `copySelectedTaskKey` and CSS comments); `src/tui/term.rs` (`handle_key` `pending_space_c` branch); `src/tui/app.rs` (`copy_selected_key` doc comment); `src/tui/cockpit.rs` (TUI help list); `static/sw.js` cache `lun-v18`; `tests/phase6.rs` `leader_space_c_p_copies_the_selected_task_key`; `tests/server_api.rs` `copy_chord_is_space_c_p`; `docs/wiki/web-ui.md` "Global" and "Service Worker"; `docs/wiki/tui.md` "Keys"; `SPEC.md` R18; Colton 2026-12-26, task T-kekv.

## Closed column days window

78. **The web board's Closed column shows only cards updated in the last N days; N is typed in the column header, defaults to 7, and is remembered per browser.** `renderBoard` in `static/index.html` filters the closed column by `updated_at >= Date.now() - N*86400000`; the count badge shows the cards shown and `#closedNote` names how many older cards are hidden. The setting lives in `localStorage` (`lun.closedDays`), like `lun.modalSections` and `lun.notesVim`. A typed search turns the window off so every match shows. The server, API, CLI, TUI, list view and finders are unchanged and still see every card.
    - Why: Colton, 2026-12-27 (task T-3256): "make it so that I can type in how many days past it shows the closed tasked cards. Make it default to 7 days". `updated_at` already rides in every task row of `/api/tasks`, so the window needs no schema change, no endpoint and no write-path change, and a per-browser setting matches the board's existing per-browser preferences.
    - Known limit: `updated_at` also moves on edits made after closing (including a TUI reorder, which touches both swapped cards), so such a card counts from that edit, not from the close. Chosen over parsing close times out of logs because log messages are free text and the structured `details.changes` field is not exposed to the client.
    - Rejected: a `closed_at` column (schema migration, backfill and writes on every surface for a view setting); a server-side setting table (API plus migration, and the ask is per-browser); deriving close time from log messages (free-form messages break the parse); TUI/CLI parity (the ask named the web UI).
    - Source: `static/index.html` (closed column header input `#closedDaysInput`, `CLOSED_DAYS_KEY`/`CLOSED_DAYS_DEFAULT`, `renderBoard` filter, `#closedNote`, the `change` listener in `setupEventListeners`, CSS `.closed-days`/`.closed-note`); `static/sw.js` cache `lun-v19`; `tests/server_api.rs` `closed_column_has_a_days_window`; `docs/wiki/web-ui.md` "Features" and "Service Worker"; `README.md`; `ARCHITECTURE.md` "Rules the code keeps"; `SPEC.md` R35; Colton 2026-12-27, task T-3256.

## Slash switches projects

79. **`/` on the web board opens the project picker (`All Projects` first), and the empty command palette it used to open is removed.** It does nothing while the task window is open. `g p` and `Space p` still open the same picker.
    - Why: Colton, 2026-12-27: "change the \"/\" keybinding to switch projects ... make sure to allow \"All Projects\" as an option". The palette had an input and no commands, so nothing was lost with it.
    - Rejected: keeping the empty palette on another key; opening the picker behind the task window (`Esc` there would close the window, not the picker); changing the TUI, where `/` runs CLI commands and the ask named the web UI.
    - Source: `static/index.html` (`handleKeyboard` `/` branch, project picker functions, help overlay, hint bar); `static/sw.js` cache `lun-v20`; `tests/server_api.rs` `slash_opens_the_project_picker`; `docs/wiki/web-ui.md` "Global" and "Service Worker"; `SPEC.md` R36.

## Switching boards

80. **`Space c b` on the web board switches between the boards being served on this machine. Each `lun serve` lists itself in `~/.local/state/lun/boards/`, and `GET /api/boards` reads that directory.** The picker is the finder of #67 in a third mode, so it searches and moves like `Space f f`. The open board is listed last, so `Space c b`, `Enter` goes to the other one of two. A server holds an exclusive file lock on its entry while it runs (`src/serving.rs`); an unlocked entry belongs to a server that is gone and is skipped.
    - Why: Colton, 2026-12-27 (task T-djqv): "make it so that I can switch between my two different boards ... I want to be able to switch between them with <leader>cb. And then I can search which board just like I can do the <leader>ff". Boards share nothing, so a server had no way to know the others. The lock is released by the OS however the process ends, which makes the list right after a crash or a `kill` without a pid check or a connection attempt (`SPEC.md` R24 allows no outbound connections).
    - Rejected: a list of boards in a config file or a `lun serve` flag (a second place to keep in step with the servers that are running); a list kept in the browser (`localStorage` is per port, so each board would need its own copy); one server for several boards (every route and the live stream would need a board in its path, and one process going down would take both boards with it); probing ports (an outbound connection); opening the picker over the task window (leaving the page drops unsaved edits); the TUI (the ask named the web UI, and the TUI is started inside one board).
    - Consequences: the first file lun writes outside a board directory. `File::lock` needs Rust 1.89, so `docs/wiki/installation.md` no longer says 1.70. Boards served by another account or on another machine are not listed.
    - Source: `src/serving.rs`; `src/server.rs` (`serve`, `list_boards`, `link_host`); `static/index.html` (`leaderC` `b` branch, `FINDER_MODES.board`, `loadFinderBoards`, `boardUrl`, `renderFinder`, `paintFinderItems`, `openFinderSelection`, help overlay, hint bar); `static/sw.js` cache `lun-v21`; `tests/board_switch.rs`; `tests/server_api.rs` `space_c_b_switches_board`; `docs/wiki/web-ui.md` "Several boards", "Global" and "Service Worker"; `docs/wiki/architecture.md` "Board"; `docs/wiki/installation.md`; `README.md`; `SPEC.md` R18, R37; Colton 2026-12-27, task T-djqv.

## Automatic log messages drop the `edit <task-key>; ` prefix

81. **An automatic log message is the change alone, with no `edit <task-key>; ` in front: `update note`, `update status to <Column>`, several joined with `; `, and `update` when nothing changed.** The server's fallbacks (`default_edit_message`, `update_task`, `set_notes` in `src/db.rs`), the CLI prompt default and the web board's compose sites (`statusMoveMessage`, `saveModal` in `static/index.html`) all write that wording. An explicit `--message` is still stored verbatim, and existing log rows keep their text (no migration: the message is hashed, historical text). TUI wording (`update status of <key> to <to>`, `update <key>`) and the CLI's `complete`/`reopen`/`archive`/`set-status` messages are unchanged — they never carried the prefix.
    - Why: Colton's card T-sbcr (2026-12-26): "make it so that when I move a card and automatic log entry doens' thave the \"edit <card-task-id>\" / that's redundant and takes up space. I know that's it's edited...it's a lun log entry." With a screenshot of the web HISTORY panel reading `edit T-sb67; update status to Waiting-On: ...`. On 2026-12-28 a second screenshot (`edit T-ndxf; update project; update status to In-Work: ...`) and "It's still there" asked for the build. Every log line already sits under the card it belongs to, so the key repeated the card the history panel was showing.
    - Rejected: dropping the prefix for status moves only (the same redundancy is in every automatic edit message, and one wording is simpler than two); a web-only change (the unnamed-edit fallback in `src/db.rs` would keep the prefix on blank moves and API writes); rewriting old log rows (they are hashed history); aligning the TUI's `update status of <key> to <to>` wording in this change (it has no `edit <key>; ` prefix and Colton did not ask for it).
    - Source: `src/db.rs` (`default_edit_message`, `update_task`, `set_notes`); `static/index.html` (`statusMoveMessage`, `saveModal`); `static/sw.js` cache `lun-v22`; `tests/log_hashes.rs` `default_messages_say_what_changed`; `tests/server_api.rs` `move_log_message_drops_the_task_key_prefix`; `README.md`; `docs/wiki/web-ui.md`; `docs/wiki/cli-commands.md`; `docs/wiki/schema.md`; `SPEC.md` R18, R28; `ARCHITECTURE.md` "Rules the code keeps"; Colton 2026-12-28, task T-sbcr.

## Saving a card edit asks for its log message

82. **Every task-window save that changes a card opens the `Commit message` dialog first; the typed text is the log line, and a blank answer logs the automatic wording (`update note`, ...).** `saveModal` in `static/index.html` compares the edited fields with the card (`changedFieldMessage`) and, when anything changed — notes, title, project, status, priority, assignee, scope — opens the shared dialog (`openCommitDialog`, `askEditMessage`); `Esc` or **Cancel** cancels the whole save. A blank answer sends `what.join('; ')`, the automatic wording #81 settled on; typed text (trimmed of surrounding whitespace, a whitespace-only answer counting as blank) is sent as the whole `message` with nothing appended. Board moves (drag, `Space 1`…`Space 6`, `Space d`, `Ctrl+H`/`Ctrl+L`, the **Close** button) keep #66's rule: the typed reason is appended as `update status to <Column>: <reason>`. `u` (undo) never asks, and the CLI (`lun task edit` already prompts with an editable default) and the TUI are unchanged.
    - Why: Colton's card T-dc49 (2026-12-28): "when I change the note and save. it just say s \"update note\" but i need a pop up allows me to make the lun log to be more epxlilcit so I can be like \"updated note to catpure new information\" not just \"update note\" itshoudl allow to be blank too. This goes for any edits to teh card".
    - Rejected: appending the typed text after the automatic wording (it would read `update note: updated note to capture new information`; his example is the whole line); prompting only for notes (he said any edits to the card); prefilling the box with the automatic wording (a blank box keeps Enter = default unambiguous); a second prompt for a status change inside the same save (one dialog, the typed text is the message); changing the board-move dialog's append rule (SPEC R28, decision #66, not asked).
    - Source: `static/index.html` (`openCommitDialog`, `askEditMessage`, `askCommitMessage`, `saveModal`, `changedFieldMessage`, the commit-message overlay and its keyboard branch, help overlay); `static/sw.js` cache `lun-v23`; `tests/server_api.rs` `edit_save_asks_for_its_log_message`; `docs/wiki/web-ui.md`; `README.md`; `SPEC.md` R18, R28, R38; `ARCHITECTURE.md` "Rules the code keeps"; Colton 2026-12-28, task T-dc49.

## Clicking the header directory switches boards

83. **A click on the board directory in the web header opens the same picker as `Space c b`.** The directory is now a button, and both paths call `openBoardSwitcher` in `static/index.html`, so the list, the search and the task-window guard are those of #80. On touch screens the button's hit area is larger than the chip, because a phone has no `Space c b`.
    - Why: Colton, 2026-12-28: "I need alow me to click on the directory so I can pick out which board is loaded", then "just like now <leader>cb works".
    - Rejected: a dropdown under the directory (a second picker to keep in step for the same job); a separate switch button in the header (he asked for the directory itself).
    - Source: `static/index.html` (`#boardSwitch`, `.board-switch`, `openBoardSwitcher`, `loadBoardDir`, help overlay); `static/sw.js` cache `lun-v24`; `tests/server_api.rs` `clicking_the_board_directory_switches_board`; `docs/wiki/web-ui.md` "Header", "Several boards", "Global" and "Service Worker"; `docs/wiki/installation.md`; `README.md`; `SPEC.md` R18, R37; Colton 2026-12-28.

## Editing log entries

84. **A log entry is edited by writing an `AMEND` row, never by rewriting it.** `lun log <hash> --amend -m` and `e` on a highlighted History entry in the web task window add a row (action `AMEND`, `details` `{"amends":"<hash>"}`, the new text as its message) that chains like any entry. Every log read hides those rows and shows the newest wording in the original's place, with the first wording beside it (`LOG_SELECT` in `src/db.rs`), so the hash, time and action stay, the chain stays valid, there is no migration and an older binary still opens the board (it lists the edits as extra entries). `lun log <hash>` shows both wordings; history marks the entry `(a1b2c3d, edited)`. `lun log --since` does not report an edit, because the entry keeps its id.
    - Why: Colton, 2026-12-29: "I want to be able to edit past lun log entries. with pressing e". Offered keeping the old text or overwriting it, he picked keeping it. lun already keeps the old text of every notes edit (#11), and log rows are hashed history (#81).
    - Rejected: rewriting the row in place (the first wording is lost, and that entry's hash and every later one on the card change); a separate revisions table (a schema bump, after which an older binary refuses the board, #8); an edit key in the TUI (not asked for).
    - Source: `src/db.rs` (`amend_log`, `LOG_SELECT`, `latest_amend!`), `src/cli.rs` (`log_amend`, `hash_tag`), `src/server.rs` (`amend_task_log`), `static/index.html` (`openLogEdit`, `logIndex`, `updateLogHighlight`); `tests/log_amend.rs`, `tests/server_api.rs`; `static/sw.js` cache `lun-v25`; `SPEC.md` R18, R39; Colton 2026-12-29.

## `#` links between cards on the web board

85. **Typing `#` opens a card picker in the notes, log, quick-log and commit-message boxes; a `#T-xxxx` in history or notes renders as a link that opens that card.** The picker sits under the box being typed in: it lists every card whose key or title fuzzy-matches what follows the `#` (`fuzzyMatch`, the same rules as `Space f f`), best first, skipping the card being edited; a digits-only query matches keys only. Project chips along the top start on All and narrow the list (`Tab`/`Shift+Tab` cycle them, a click picks one). `Enter` or a click replaces the typed `#word` with `#T-xxxx `, `Esc` closes only the picker, and a space right after `#` closes it so markdown headings still work. The link is made in the browser (`linkifyCardRefs` in `static/index.html`) after the server's markdown is in the page, covering history entries and notes; only keys of cards that exist (from `GET /api/tasks`) become links, and code, math and unknown keys stay text. The stored text is the plain reference; the TUI, the CLI and card fronts show it as written.
    - Why: Colton, 2026-12-29: "I want to be able to use hastags to link to other cards. so in the web UI when I type # it brings up a box that I can start typing either the task has or title and it files the card. Make it so that I can also filter by project to easily find ones", with a screenshot of the Edit log dialog reading `waiting on #`.
    - Rejected: a separate search window (the picker stays in the box, like `[[` in Obsidian, so the caret never leaves the text; `# ` still writes a heading); rendering the reference on the server (the shared `render_markdown` and the CommonMark oracle must stay byte-identical, #73, and the notes editor caches rendered units in the browser); linking in the TUI, CLI or card fronts (web-only ask); a stored link id or a new dependency (the key is the reference).
    - Source: `static/index.html` (`CARD_REF_RE`, `linkifyCardRefs`, `onCardRefClick`, `jumpToCard`, `hashPop*`, `setupHashPop`, `HASH_FIELDS`, `#hashPop` and `a.card-ref` CSS, help overlay); `static/sw.js` cache `lun-v26`; `tests/server_api.rs` `hash_card_picker_and_links_are_wired`; `docs/wiki/web-ui.md`; `README.md`; `SPEC.md` R40; Colton 2026-12-29.

## A new card is filled in before it is created

86. **`a` opens the task window as a blank New card form, and Save asks for the first log message before creating.** Every field the back of a card has is editable before the card exists: title, status (the selected card's column, Planning when none), priority, project (the project filter's, Unassigned on All Projects), scope, assignee and notes. The sections that need a task key (Links, the log row, Attachments, History, PRs) are hidden and the footer shows **Create** alone. Save or `Ctrl`/`Cmd`+`Enter` checks the title, then opens the shared **Commit message** dialog (`askCreateMessage`) with `add task "<title>" to <project>` as the blank-answer wording; `Enter`/Create creates the card with one `POST /api/tasks` (the typed text is its `CREATE` message) and, when notes were typed, saves them in a second write (`POST /api/tasks/{key}` with `notes`, log line `add notes`). The window closes with a `Created T-xxxx` toast and the new card selected. This replaces the inline title box on the board (`startNewCard`'s `.new-card-form` is gone).
    - Why: Colton, 2026-12-29: "also when create a task with "a" it should allow me to edit the back of the card before creating the card, and when I do command+enter or whatever to save the card, it shoudl ahve the lun log pop up window to do the initial commit lun log".
    - Rejected: adding notes to the create request on the server (a second write is enough and leaves the API, the CLI and the TUI untouched); keeping the inline box and opening the task window after create (the ask is to edit the back before the card exists); asking for the log message after creating (it would be a second log entry or an amend).
    - Source: `static/index.html` (`openNewCard`, `commitNewCard`, `setNewCardFooter`, `setNewCardFields`, `newCardOpen`, `askCreateMessage`, `openCommitDialog`, `startNewCard`); `tests/server_api.rs` `new_card_form_replaces_the_inline_title_box`; `docs/wiki/web-ui.md`; `README.md`; `SPEC.md` R41; Colton 2026-12-29.

## The Commit message dialog takes multiple lines

87. **Every Commit message dialog (status move, card-edit save, new card) is a growing textarea: `Enter` commits and `Shift+Enter` adds a line.** `#commitMsgInput` changed from `<input type=text>` to `<textarea rows=1>` with `growCommitMsgInput` (same 180 px cap as the quick-log box), and the commit-dialog branch of `handleKeyboard` leaves `Shift+Enter` in the box to the textarea while still committing on `Enter` (on the box or on the OK button). Before this the single-line box reported `Shift+Enter` as `Enter`, so a `Space 1`…`Space 6` move (and the new card's first log) was committed at once and a second line could not be written.
    - Why: Colton, 2026-12-29: "Also the shift+enter just does "enter" sometimes when I ahve the lun log entry pop up screen. usually when when I move a card with <space>number or initial creation". The move and initial-creation pop-up is the Commit message dialog; it was reproduced in the browser before the fix (`Shift+Enter` closed the dialog with the first line as the move's reason).
    - Rejected: making only the new-card prompt multi-line (the move and edit prompts had the same box); a modifier key for the newline (the quick-log and log boxes already use `Shift+Enter`).
    - Source: `static/index.html` (`#commitMsgInput` markup and CSS, `growCommitMsgInput`, `openCommitDialog`, `handleKeyboard` commit-dialog branch); `tests/server_api.rs` `commit_dialog_is_a_multiline_textarea`, `edit_save_asks_for_its_log_message`; `docs/wiki/web-ui.md`; `SPEC.md` R28, R38, R42; Colton 2026-12-29.

## `#` picker and New card form: fixes from the review

88. **An empty `#` picker leaves `Enter` to the box; an `Esc` dismissal sticks for the whole `#word`; `Unassigned` has a chip; a New card is created once and a failed notes write keeps the card.** `hashPopKey` closes the list and returns false when `hashItems` is empty, so `Enter` still logs / commits / makes a new line in notes with a non-matching `#word` typed (`#qqqq`); the task window's log box listener (which runs before `handleKeyboard`) takes Enter when `!(hashPopOpen() && hashItems.length)`, so an empty picker's Enter reaches `addLogMessage`. The dismissal is a `{field, start}` pair set only by `Esc`, checked in `refreshHashPop`, not inside `hashQueryFor`, so typing more letters of a closed word does not reopen the list; it is cleared when focus enters a box and when `addLogMessage` clears the log box, and the Enter-with-no-match path and `hashPick` keep none, so only the Esc-closed word stays shut. `hashChips` adds an `Unassigned` chip (id `'none'`) when any card has no project. `commitNewCard` refuses a second run while one is in flight (`newCardBusy`), and when the notes write fails the form becomes the new card's own editor with the typed notes in it and an error naming the card, so Save retries the notes instead of creating a second card. `openModal` resets the New card state when it is open (`setNewCardFields(false)`) and a `#T-xxxx` click on the New card form is refused with a toast. `allCardTasks` is refreshed (awaited) after a create, a save, an archive and an unarchive so the picker and links do not keep a stale title or miss a new card.
    - Why: the round-2 code review (review gate, 2026-12-29) found F1 (Enter swallowed with no matches), F2 (stale picker list), F3 (unchecked notes write), F5 (Esc lasted one keystroke), F6 (half-reset New card state), F7 (double create) and F8 (no Unassigned chip). F4 (Shift+Enter depends on focus) was refuted: `openCommitDialog` focuses `#commitMsgInput` on every opening and the browser check showed it active after a `Space 3` move.
    - Source: `static/index.html` (`hashPopKey`, `refreshHashPop`, `hashQueryFor`, `hashChips`, `hashMatches`, `hashSetProject`, `commitNewCard`, `commitNewCardNow`, `openModal`, `onCardRefClick`, `saveModal`, `archiveTask`, `undoDeleteTask`); `tests/server_api.rs`; `SPEC.md` R40, R41; Colton 2026-12-29.

## `Cmd+Shift+L` on a History entry opens the linked card

89. **With a History entry highlighted in the task window, `Cmd+Shift+L` opens the first card the entry links.** It is the chord that already opens a link (#74), and it reaches the same `jumpToCard` as a click on the reference. A `#T-xxxx` that names no card is plain text (#85) and is skipped; an entry that links no card does nothing.
    - Why: Colton, 2026-12-29: "make so that when I highlight the lun log entry when I do command+shift+l it opens the linked card".
    - Rejected: a picker for entries that name several cards, and falling back to a web URL in the entry (neither was asked for).
    - Source: `static/index.html` (`handleKeyboard` Cmd+Shift+L branch, `openCurrentLogCard`), `static/sw.js` cache `lun-v27`; `tests/server_api.rs` `history_entries_are_keyboard_stops_and_e_edits_one`; `SPEC.md` R33.

## Log entries can be tagged

90. **A tag is a `TAG` row that names an entry's hash, and a card's front shows its newest tagged entry.** `lun tag <name> <hash|project|task>`, `/tag <name>` in the web board's log boxes and `Space t` on a History entry all write that row (`message` the name, `details` `{"tags":"<hash>"}`); `UNTAG` takes a name off. The newest row for a name decides where it is on that card, so `-f` is one more `TAG` row. Readers hide both, like `AMEND` (#84), and show the names on the entry. "Newest tagged" goes by the entry's place in history, not by when the tag was added, and a card with no tag still shows its newest entry.
    - Why: Colton, 2026-12-29: "I want to be able to tag a lun log commit / build the CLI first, much like how git does it / But then on the web UI I want the front of the card to show the most recent tagged commit rather than last lun log", with an orange outline on tagged entries in History, `/tag <tag-name>` while writing, and `<leader>t` on a highlighted entry.
    - Names are unique per card, not per board: a git repository is one history, and so is a card, so two cards can both have a `v1`. `lun log v1` and `lun tag -d v1` then ask for the hash instead of guessing.
    - `lun tag v1` alone is an error, where `git tag v1` tags `HEAD`: lun has no current card.
    - Rejected: a `tags` table (a migration, after which an older `lun` refuses to open the board; #84 made the same choice); a blank card front when nothing is tagged (most cards would lose their text); adding tags in the TUI (not asked for; it shows them).
    - Source: `src/db.rs` (`tag_log`, `untag_log`, `card_tags`, `hidden_actions!`, `live_tag!`, `entry_tags!`, `newest_tagged!`), `src/cli.rs` (`tag_command`), `src/server.rs` (`tag_task_log`, `tagged_reply`), `static/index.html` (`splitTag`, `openLogTag`, `logTagsHtml`), `static/sw.js` cache `lun-v28`; `tests/log_tags.rs`, `tests/server_api.rs`; `SPEC.md` R34, R43.

## Deleting a link, an attachment and a History entry from the web task window

91. **The (×) on a link, an attachment or a History row — `Space d` on the highlighted row, or `dd` on Links — asks first, then deletes.** All three open the same dialog (`#deleteItemOverlay`): "Are you sure you want to delete the link \"merge-request note\"?", the entry's first line with its short hash for a History row, its filename for an attachment. **Delete** holds the focus, so Enter answers the question (Colton, 2027-01-01: with Cancel focused, pressing Enter on the question only closed it and deleted nothing), a click or tap on it deletes, `Tab` moves to Cancel, and Esc or a click outside cancels; the dialog's keys are handled before the task window's and the board's. `j`/`k` walk the attachments as well as the links and the History entries, and a collapsed section's rows are no longer stepped through. Links keep their own route (`POST /api/tasks/{key}/links/{id}/delete`, `UNLINK`, `u` restores, #55). Attachments get `POST /api/tasks/{key}/attachments/{id}/delete`, which is `lun attach rm`: `remove_attachment` writes `DETACH`, and the copy under `.lun/attachments/` is deleted unless another row still points at the same file (uploads name the file, so two cards can hold one copy); a file outside the board stays. A History entry is deleted by writing a hidden `LOGDEL` row (`details` `{"deletes":"<hash>"}`) and nothing else: the entry's own row, hash, time and chain stay, `hidden_actions!` hides the row, `not_deleted!` hides the entry in `LOG_SELECT`, the card-preview subquery and `newest_tagged!`, and its tags and edits go with it (a deleted entry holds no tag, so the name is free again). `delete_log` is the one DB call; there is no CLI flag and the TUI is unchanged.
    - Why: Colton, 2027-01-01: "for my lun web UI, make a way to remove links / attachements from the card / Just put a n (x) next to them and when I click that (x) there's a pop up that says are you sure you want to delete <asdf> / make sure there is keybidings for this, so if I highlight the note / attachment if I do <leader>d it will be the same as clicking the (x) / also make it so I can delete lun log entries the same way".
    - Why a hidden row, not a `DELETE FROM logs`: like an edit (#84) and a tag (#90), a log row is never rewritten or removed; the hash and the chain after it stay valid, there is no migration, and an older binary still opens the board. `delete_task` still removes the hidden rows with everything else, and `log_entries` in its report counts only visible entries.
    - Why the dialog before `dd` too: `dd` is the same delete as the (×); a key that deletes at once while its twin asks would leave the accidental-delete hole the dialog exists to close. `u` still brings the last deleted link back.
    - Rejected: `window.confirm` (unstyleable, and the keyboard is not ours to drive); deleting the attachment's file unconditionally (the shared-copy case above); a `lun log <hash> --delete` CLI flag or a TUI delete key (not asked for); `DELETE FROM logs` (would drop the hash from `lun log <hash>` and lose the record).
    - Source: `src/db.rs` (`LOGDEL_ACTION`, `not_deleted!`, `delete_log`, `hidden_actions!`, `LOG_SELECT`, `newest_tagged!`, `last_commit_messages`, `attachment_shares_path`), `src/server.rs` (`delete_task_log`, `delete_task_attachment`, `remove_managed`), `static/index.html` (`delButton`, `askDeleteLink`, `askDeleteAttachment`, `askDeleteLog`, `openDeleteItem`, `confirmDeleteItem`, `deleteHighlightedItem`, `#deleteItemOverlay`, `.item-del`, `attachmentIndex`), `static/sw.js` cache `lun-v29`; `tests/log_delete.rs`, `tests/server_api.rs`; `SPEC.md` R18, R44.
