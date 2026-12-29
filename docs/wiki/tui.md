# TUI (Terminal UI)

The TUI is the web board in a terminal: the same header, project title, filter
bar, six kanban columns of cards, task-window sections and footer hints, in
the same colors. Run it from a board directory:

```sh
lun                          # full-screen board when stdout is a terminal
```

Or from nvim: `:Lun` runs the TUI in a terminal buffer.

## Board

```
● lun  ~/repos  ●   All Projects ▾      Board  List   + New  + Project
All Projects
 ⌕ Search tasks...   All Statuses ▾   All Priorities ▾   All Scopes ▾   Clear (Esc)
╭ ● PLANNING ── 2 ─╮ ╭ ● IN-WORK ── 1 ─╮ ╭ ● REVIEW ── 9 ─╮ ...
│ ╭──────────────╮ │ │ ╭──────────────╮ │
│ │ card title   │ │ │ │ card title   │ │
│ │ ↗ link chip  │ │ │ │ last log…    │ │
│ │ T-key med ●  │ │ │ │ project      │ │
│ ╰──────────────╯ │ │ ╰──────────────╯ │
╰──────────────────╯ ╰──────────────────╯
 j/k move  h/l columns  space h/l status  space d close  u undo  Enter detail …
```

- Cards show the title, the first link, the newest tagged log line as a commit
  preview (the newest line when none is tagged), and the key / priority / scope
  / project badges, wrapped to the column width. Tag names are orange, here and
  in the task window's history; `lun tag` or the web board adds them.
- **All Projects** is the default; `g p` (or clicking the ▾ chip) picks one
  project. `Board` / `List` (`g b` / `g l`) switch views.
- The board refreshes itself: a write from the CLI or the web board appears
  within about a second, the changed card flashes and a toast names it.
- The header's live dot stays green while the once-a-second database check is
  healthy.

## Keys

| Key | Action |
|---|---|
| `j` / `↓` | Next card (all columns, top to bottom) |
| `k` / `↑` | Previous card |
| `h` / `l` | Focus the previous / next non-empty column |
| `Space h` / `Space l` | Move the selected card one column left / right |
| `Space d` | Move the selected card straight to Closed (one undo step) |
| `u` | Undo the newest card move (or archive) made from this TUI |
| `Enter` | Open the selected card's task window |
| `a` | New card in the focused column (inline title box) |
| `x` | Archive the selected card (Undo toast, `u` restores) |
| `f` | Focus the filter bar |
| `Esc` | Clear filters · leave the filter bar · leave the List view |
| `g p` | Project picker |
| `g d` | Delete the selected project (dialog) |
| `g b` / `g l` | Board view / List view |
| `gg` / `G` | First / last card |
| `Space c p` | Copy the selected card's task key (OSC 52) |
| `Space f f` | Find a card by title: live fuzzy picker (title and key). `↑`/`↓` move, `Enter` opens the card, `Esc` closes |
| `Space f g` | Find text inside a card: live search over notes, logs, links, attachment names, labels and branch. `Enter` opens the card |
| `Ctrl+L` / `o` | Open the selected card's first link |
| `/` or `:` | Command palette (the same commands as the CLI) |
| `?` | Keyboard help |
| `q` | Quit |

The filter bar: `f` focuses search; typing filters as you go. `Tab` / `→`
moves to the next filter, `←` / `Shift-Tab` back, `Enter` on a filter opens
its picker, `Esc` clears the filters (a second `Esc` leaves the bar).

## Task window

`Enter` opens the task window, mirroring the web modal: `T-key — title`, then
Details, Links, Notes, Attachments, Logs and PRs. Details, Links, Attachments
and PRs start collapsed; `Enter` on a section toggles it.

| Key | Action |
|---|---|
| `j` / `k` | Next / previous stop (section headers, fields, links, notes, log box) |
| `Enter` | Expand or collapse a section · edit the focused field · open a picker |
| `Esc` | Collapse the focused section · close the window |
| `e` / `i` | Edit the notes (rendered markdown; the edited line is raw) |
| `Ctrl+S` | Save every changed field and the notes, then close |
| `c` | Close the task (status closed) |
| `Ctrl+D` | Delete the task (confirmation dialog) |
| `n` | Add a link |
| `o` / `d` | Open / delete the focused link |
| `u` | Restore the last deleted link |
| `Ctrl+L` | Open the first link |

Notes editing uses the arrow keys, Home/End, Backspace and Enter; `Esc`
saves and leaves the editor, `Ctrl+S` saves and stays until the window is
saved.

## Mouse

The TUI enables terminal mouse reporting:

- the wheel scrolls the column under the pointer (or the List view, or the
  open task window);
- a click selects a card, releasing without dragging opens it;
- drag a card onto another column to change its status;
- the header buttons, filters, pickers, dialogs and the task window's footer
  buttons are clickable.

## Links over SSH and under `su`

Locally `Ctrl+L` hands the link to the OS opener (`open` on macOS,
`xdg-open` on Linux; `LUN_OPEN_BIN` overrides it).

Over an SSH connection that opener would run on the remote machine, not on
the computer in front of you, so the TUI does not call it. Instead the toast
line is an **OSC 8 hyperlink** — ⌘/Ctrl-click it and your terminal opens it on
your machine — and the URI is copied to your clipboard (OSC 52) as the
fallback, ready to paste into your browser. This matches the web board: the
`hermes://open/...` link is resolved by software on your computer, not by the
board's host.

The same happens when lun runs as another account than the one that opened
the terminal (`su -l other`, `sudo`): the opener would launch in the other
account's login session, which is not the desktop you are looking at. `su -l`
also clears the `SSH_*` variables, so the TUI tells this case apart by
ownership: a terminal owned by another account than the one lun runs as, or
(macOS) an account at the screen (the owner of `/dev/console`) that is not
the one lun runs as, takes the OSC 8 + OSC 52 path. The second check also
covers a terminal opened after `su`, such as `:Lun` in nvim's terminal or a
`tmux` started inside the switched account.

### Delete

Permanent deletion runs the same CLI commands from the palette (they ask
`[y/N]`, then for a commit message):

```sh
rm task T-7dqs                           # permanently delete a task
rm proj P-7dqs --move-to "Other project" # delete a project, moving its tasks
rm proj P-7dqs --cascade --yes           # delete the project and its tasks too
```

`x` on a card (or `task archive`) hides a task instead; `u` restores the last
archived card. `P-000 Unassigned` cannot be deleted.

## Command palette

`/` or `:` opens the CLI command line; context defaults still apply:

- `log` → the current task or project
- `add task "..."` → the current project
- `task` → the current task

Results print in the Output view; `q`/`Esc` goes back to the board.

## Vim integration

`:Lun` launches the TUI in nvim's `terminal`; `⌘⇧L` opens the markdown link
under the cursor through `lun open-uri`. See [nvim.md](nvim.md).
