# Web UI

The web UI is a PWA with real-time updates, touch support, and offline capability.

## Starting the Server

```sh
lun serve                         # Default: 127.0.0.1:9120
lun serve "$(tailscale ip -4):9120"   # Your Tailscale IP, for remote access
lun serve 0.0.0.0:9120           # All interfaces
lun serve 127.0.0.1:8080         # Local only
```

## Features

- **Responsive**: Works on desktop, tablet, and mobile
- **Touch-friendly**: Thumb-sized header controls, cards drag between columns, and columns snap-scroll on phones. A swipe scrolls the column even when it starts on a card (cards use `touch-action: pan-x pan-y`); holding a card for 350 ms lifts it to drag, and the browser's own scroll cancels that hold. Pull-to-refresh only fires outside a column, so a flick down a column never reloads the board.
- **Offline**: Service worker caches the app shell and API responses
- **Closed window**: the Closed column shows only cards updated in the last N days (default 7). Type the number in the column header; it is remembered per browser, the count badge shows the cards shown, and a note names how many older cards are hidden. A typed search shows every match, and the CLI, TUI, list view and API still see every card
- **Live**: the board pushes updates over server-sent events (`/api/events`), so a card moves the moment an agent's CLI or the TUI touches it — no reload, no polling
- **Markdown**: Notes render live, Obsidian-style: every line shows rendered, and only the line you are editing shows its raw markdown. Logs render markdown and link bare URLs
- **Math**: KaTeX renders equations (`$F=ma$`)

## UI Layout

### Header
- The `lun` wordmark with the board's directory next to it (`~/repos/`,
  `~/personal-board/`; full path on hover; it stays on the wordmark row on
  phones). It comes from `GET /api/board`, so with several boards each tab
  says which one it is. Click or tap it to switch boards (the `Space c b`
  picker). The label stays hidden if that call fails.
- The project picker (`All Projects` by default)
- A Board / List view toggle
- `+ New` for a card (in the selected card's column, and in the project the
  picker shows) and `+ Project` for a project; `Delete project` appears
  while a real project is selected (hidden on All Projects and `P-000`)
- The page title row names the selected project on desktop; on phones it is
  hidden because the picker already names it
- Controls wrap onto extra rows on narrow screens instead of scrolling
  sideways

## Several boards
Run one `lun serve` per board, each from inside that board's directory and on
its own port (for example `~/repos` on `:9120` and `~/personal-board` on
`:9121`). They share nothing: separate databases, separate processes, so one
going down never affects the other. `Space c b`, or a click on the directory in
the header, switches between the ones that are running. See [Installation](installation.md#multiple-boards).

### Board
Five columns, left to right — the task statuses:

| Column | Color | Meaning |
|---|---|---|
| Planning | blue | scope still being worked out; new cards start here |
| Review | magenta | back with results, a decision, or a PR to review |
| Waiting-On | amber | out with other people or an external process |
| Backlog | slate | parked for later |
| Closed | green | finished |

- Cards show task key, title, priority, scope, assignee and project (a
  colored dot plus the project name)
- Under the title a card shows the task's newest **tagged** log message, with its
  tag in orange, or the newest log message when none is tagged (see
  [Tags](#tags)). It is shown in full: it wraps to the card width and is never
  clipped (no line limit), and a multi-line log message keeps its line and
  paragraph breaks
- On phones each column is ~85% of the viewport wide and the board snaps
  from column to column as you scroll sideways
- A card whose task has a link shows a chip with the first link's label; click or tap it to open the link (`http(s)` in a new tab, `message:`/`hermes:`/`obsidian:` handed to the OS). Extra links show `+N`; `Cmd+Shift+L` opens the same link from the keyboard
- **Drag a link onto a card** (a URL from a browser tab, or a link from any app) to save it on that task. A Mail message goes through its `.eml` file: save it to the Desktop from Mail, then drop that file on the card. The card highlights while you drag over it, and the drag's plain text becomes the label. See [Attachments & Links](attachments-links.md#dragging-a-link-onto-a-card)
- Click a card (or focus it and press `Enter`) to open the details modal
- Drag a card to another column to change its status; `Ctrl+L` / `Ctrl+H`
  shift the focused card one column right/left; `Space 1` … `Space 6` send it
  straight to that column (each header shows its number); `x` archives it (Undo
  toast); to set a card to Closed use the **Close** button in its window, or
  `Space d`. **Every one of these moves opens a `Commit message` dialog first**:
  type why the card is moving and press `Enter` (or click **Move**), or leave it
  blank — the prompt is required, the text is not. `Esc`, **Cancel** or a click
  outside calls the move off and the card stays where it was. The reason is
  appended to the log line, so the card's history reads
  `update status to Review: ready for Colton to read the change`;
  a blank answer logs the plain `update status to Review`.
  The **Close** button in the task window opens the same dialog, and
  cancelling there saves nothing at all.
- **Saving a card edit asks for its log message.** **Save** (or
  `Ctrl`/`Cmd`+`Enter`) with any field changed — notes, title, project,
  status, priority, assignee, scope — opens the same `Commit message` dialog
  before anything is written, its summary naming the fields that change.
  What you type is the log line: `updated note to capture new information`.
  Leave it blank and the log gets the automatic wording (`update note`,
  `update title; update priority to high`, ...). `Esc`, **Cancel** or a
  click outside cancels the whole save; a save with nothing changed asks
  nothing.
- The filter bar (`f`) filters by project, status, priority, scope and text
- **Deleting a task (permanent):** open a card and press **Delete task** (red, at the bottom of the task window next to Save, Close and Copy Task ID). A dialog asks you to confirm, then removes the task and its history, links, attachments and PRs for good. `Esc`, **Cancel** or a click outside keeps it. Same as `lun rm task`.
- **Archiving a task (`x`):** select a card and press `x`. The task leaves the board and an **Undo** toast stays for 10 seconds. After that, restore it with `lun task unarchive <key>` (`lun task ls --all` lists archived tasks). A second archive replaces the toast, so Undo only restores the latest one. (`x` used to mark the task closed; it now archives. Set a task to *closed* from the task window or with `Space d` on the board.)
- **Deleting a project:** pick a project, then press `g d` or click **Delete project** in the header. A dialog shows how many tasks it has and asks what to do: move them to another project (the default), or delete them too. Choosing "delete the tasks too" shows a checkbox ("I understand N tasks will be permanently deleted...") and keeps the red button disabled, labelled "Delete project and N tasks", until you tick it; switching back to "Move" clears the tick. A project with no tasks needs no choice. `Esc`, **Cancel** or a click outside closes it without changing anything. The button is hidden on "All Projects" and on `P-000 Unassigned`.

### Task Details Modal
The modal has a fixed header, a scrolling body and a pinned footer: **Save**,
**Close** (sets Closed), **Copy Task ID** and **Delete task** stay visible at
the bottom while the fields scroll. **Copy Task ID** puts the task's key (e.g.
`T-ne64`) on the clipboard with a `Copied T-ne64` toast, so on a phone you can
paste it into the Hermes iOS app's search (the chat-session link only opens on
desktop). It also works over plain `http` (the Tailscale address), where the
browser has no clipboard API. On a phone narrower than about 350px the footer
wraps to a second row.

The body is a stack of sections. **Details**, **Links**, **Attachments** and
**PRs** collapse and start closed; **Notes** and the log/ **History** stay
open. The section the keyboard selection is on is ringed in purple (the same
treatment a selected form row gets), `Enter` opens it and `Esc` closes it. On a
phone the header row is the button — 44px tall — so tap it to open or close.
A closed header keeps a one-line summary, so status, priority, project, link
count, file count and PR count read without opening it. The open/closed state
is remembered per browser. See [Modal Sections](#modal-sections) for the keys.

**New card.** `a` (or **+ New**) opens the same task window as a blank *New
card* form, so the back of the card can be filled in before the card exists:
title, status, priority, project, scope, assignee and notes are editable, with
Details open and the caret in the title box. Links, the log row, Attachments,
History and PRs need a task key, so they stay hidden and the footer shows
**Create** alone. Save or `Ctrl`/`Cmd`+`Enter` refuses an empty title with a
message; otherwise it opens the **Commit message** dialog with Create (blank
logs lun's usual `add task "<title>" to <project>`) and creates the card with
every field you filled in. Non-empty notes are saved right after, with the log
line `add notes`. The window closes with a `Created T-xxxx` toast and the new
card is selected. `Esc` cancels without writing.

In the order they appear:
- **Details**: Status (dropdown: Planning, Review, Waiting-On, Backlog,
  Closed; the **Close** button sets Closed), Priority (dropdown), Project
  (dropdown), Scope (text), Assignee (text), Title (text)
- **Links**: the task's links, each clickable with a (×) beside it, plus a label + link row that adds one (`Cmd+Shift+L` opens the selected link; the (×), `dd` or `Space d` on the selected link asks before it deletes — see [Deleting a link, an attachment or a History entry](#deleting-a-link-an-attachment-or-a-history-entry) — and `u` restores the last deleted one). A link dropped here opens the section, and a link added while the task window is open becomes the selected link
- **Notes** (Markdown, live editor; see [Notes editor](#notes-editor))
- The log-message row, which adds a line to the history
- **Attachments**: the task's files, each with a (×) beside it (the row and the copy under `.lun/attachments/` go, after the same confirmation), plus the upload drop zone
- **History**: the task's log, newest first; each entry has a (×) that deletes it after the same confirmation
- **PRs**: the task's PRs, shown when it has any

### Notes editor
The notes render as you type, like Obsidian's live preview. Every line shows
rendered (headings, bold, lists, checkboxes, quotes, links, code, math, tables).
The one line you are editing shows its raw markdown in a text box, so the
raw text never shows on lines you are not touching.

- **Edit a line:** click it (or tap it on a phone). The caret goes where you
  clicked, mapped into the raw text. Arrow keys move between lines: `↑`/`↓` leave
  the line from its first/last visual row (a long line that wraps moves inside
  itself first), and `←`/`→` leave it from its start/end.
- **New line:** `Enter`, `Shift+Enter` or `Ctrl+Shift+Enter`. Inside a list or
  quote, `Enter` continues the marker (`- `, `1.`, `- [ ]`, `> `), and `Enter`
  on an empty item ends the list. `Shift+Enter` is always a plain line break
  (no marker).
- **Join lines:** `Backspace` at the start of a line joins it to the line above;
  `Delete` at the end pulls the line below up.
- **Link another card:** type `#` at the start of a word and keep typing the
  card's key or title; the picker under the line lists matches (project chips
  filter the list: `Tab`/`Shift+Tab` or a click), and `Enter` or a click inserts
  `#T-xxxx `. See [`#`](#modal-fields). A rendered `#T-xxxx` in a line you are
  not editing is a link: click it to open that card.
- **Undo / redo:** `Ctrl+Z` or `Cmd+Z` undoes; `Ctrl+Shift+Z`, `Cmd+Shift+Z` or
  `Ctrl+Y` redoes. A burst of typing is one undo step.
- **Vim keys:** `Space v` toggles a modal vim layer for the notes editor (off by
  default, remembered per browser in `localStorage`; the `vim: off` / `NORMAL`
  chip in the Notes header is a click toggle, and inside the notes normal mode
  `Space v` toggles it off). On touch pointers the chip is hidden, the chord has
  no keyboard to come from, and the mode is forced off, so a phone never gets
  stuck in vim. Insert mode is the editor described above; `Esc` in insert mode
  returns to normal mode, and `Esc` in normal mode leaves the notes editor.
  Rendering is unchanged: only the line holding the cursor is raw markdown, and
  the block cursor is the character under it. The TUI has no vim layer; `Space v`
  acts on the web board only.
  - Modes: normal, visual (`v`), visual line (`V`), insert.
  - Motions (with counts): `h` `j` `k` `l`, `w` `W` `b` `B` `e` `E`, `0` `^` `$`,
    `gg` `G`, `f`/`F`/`t`/`T` then a character (`;` `,` repeat); arrows act as `hjkl`.
  - Operators: `d` `c` `y` with any motion (`dw`, `d$`, `de`, `df"`…), doubled for
    whole lines (`dd`, `cc`, `yy`), plus `x` `X` `D` `C` `s` `S` `r` `Y`, paste
    `p` `P`, undo `u`, redo `Ctrl-r` (the editor's undo steps).
  - Text objects after an operator or in visual mode: `iw` `aw` `iW` `aW`, quotes
    `i"` `a"` `i'` `a'`, brackets `i(` `a(` `i[` `a[` `i{` `a{` (also `i)` `i]` `i}`);
    quotes and brackets are searched on the current line.
  - Insert entries: `i` `I` `a` `A` `o` `O`; `s` `S` `C` and `c` delete and enter insert.
  - Visual: `v` (charwise) and `V` (linewise) with motions, `o` swaps the ends, then
    `d` `c` `y` `p`; `i`/`a` plus an object selects it. A vim selection can span lines
    (rendered lines outside the active one are marked).
  - Not included: search (`/` `?`), macros, dot-repeat (`.`), named registers,
    marks, ex commands (`:`), blockwise visual (`Ctrl-v`).
- **Save:** `Ctrl+Enter` / `Cmd+Enter` saves and closes, as before. The **Save**
  button does the same. A save with any changed field opens the **Commit
  message** dialog first (typed text is the log line, blank keeps the
  automatic wording; cancelling saves nothing). To insert a line with a
  modifier, use `Shift+Enter` or `Ctrl+Shift+Enter`: those never save. `Esc`
  leaves the text box and keeps the modal open. Closing the modal without
  saving discards the changes.
- **Blocks:** a fenced code block shows its lines in monospace, with the fence
  lines still visible but muted. A `$$ ... $$` block is one unit: click any part of
  the rendered formula to edit the whole block raw. A table row is one unit; header
  and separator rows (`| a | b |` then `|---|---|`) are read as one table, and
  the rows lay out in equal-width columns.
- **Links:** a plain click on a link edits its line. `Ctrl`/`Cmd`+click opens it.
- The rendering is the same server-side renderer as the full preview, so raw
  HTML is dropped and unsafe link schemes are not turned into links.
- Limitation: a mouse selection cannot span lines in the live editor. `Ctrl+A` in the
  notes selects only the line (or `$$` block) being edited. With vim keys on, visual
  mode (`v`/`V`) can select across lines.


### Log Input
- Located under Notes section
- Text box for log messages; it grows with the entry
- `Enter` (or the **Log** button) submits; `Shift+Enter` starts a new line, so
  an entry can have a subject, paragraphs and bullets
- Supports markdown and math (`$F=ma$`)
- Navigate to with `j`/`k` (after `i` for insert mode)

### History Section
- Shows all log entries for the task
- Color-coded actions:
  - `CREATE`: Green
  - `UPDATE`: Purple
  - `COMMIT`: Orange
  - `ATTACH`: Blue
  - `LINK`: Yellow
- Timestamp, action, the short hash, and the message
- Messages render markdown: paragraphs and bullets stay structured, and the
  line breaks show as written
- Bare URLs in a message (`http(s)://`, `mailto:`, `obsidian://`, `file://`)
  become clickable links: `http(s)` opens in a new tab and app schemes hand
  off to the OS. Code spans and blocks stay literal
- A `#T-xxxx` card reference in a message or a note is a link (dotted
  underline; hover shows the card's key and title) and clicking it opens that
  card's task window. Only keys of cards that exist become links; code, math
  and unknown keys stay plain text
- Math equations render via KaTeX
- `e` on a highlighted entry opens the quick-log box pre-filled with its
  markdown: `Enter` or **Save** writes it, `Shift+Enter` adds a line, `Esc`
  cancels. The entry keeps its hash, time and place, is marked *edited*, and
  `lun log <hash>` shows the first wording. There is no edit control for
  touch or mouse
- Each entry has a (×) at its right that deletes it, after the same
  confirmation as a link or an attachment (below)

### Deleting a link, an attachment or a History entry
Every link row, attachment row and History entry carries a small (×) at its
right. Clicking it — or pressing `Space d` while `j`/`k` highlights the row
(`dd` on the Links section too) — opens one confirmation that names what goes:

```
Delete log entry
Are you sure you want to delete the log entry "fixed the thing" (a1b2c3d)?
```

- **Cancel** holds the focus, and `Tab` / `Shift+Tab` cycle Cancel and
  **Delete**, so a stray `Enter` deletes nothing. `Enter` on **Delete**, a
  click on it, or a tap deletes. `Esc` or a click outside cancels, and while
  the dialog is open no key reaches the task window or the board behind it
- **A link** is removed with `POST /api/tasks/{key}/links/{id}/delete` (the
  existing `UNLINK` entry); `u` still restores the last deleted one
- **An attachment** calls `POST /api/tasks/{key}/attachments/{id}/delete`:
  the row goes (a `DETACH` entry records it) and the copy under
  `.lun/attachments/` is deleted with it — unless another card still points
  at the same file or the file lives outside the board. The same as
  `lun attach rm`
- **A History entry** calls `POST /api/tasks/{key}/logs/{hash}/delete` and
  disappears from the history, from the card's front (its newest entry, or
  its newest tagged one) and from `lun log <hash>`, `lun grep` and the
  finders. Its row, hash and time stay on record — a hidden `LOGDEL` row
  names it — so nothing is rewritten and an older binary still opens the
  board. The entry's tags and edits go with it, and a tag it held can be
  used again. This cannot be undone
- `j` / `k` walk the attachment rows as well as the links and the History
  entries; a collapsed section's rows are not stepped through (the selection
  leaves the section instead). `Space d` on a section or field with nothing
  to delete says so in a toast and does not move the card behind the window

### Tags
A tag names a log entry, like `git tag` names a commit. The card's front shows its
newest tagged entry, and History draws an orange outline around every tagged one.
- **While writing**, add `/tag <name>` anywhere in the text: `ready to print /tag v1`
  logs `ready to print` tagged `v1`. It works in the log box, the quick-log box
  (also when editing an entry with `e`) and the Commit message dialog. In
  backticks, `/tag` stays text
- **On an entry in History**, `Space t` opens a pop-up for the name. On a tagged
  entry it holds the tag: type a new name to rename it, or leave it blank to
  remove it. When an entry has several tags it edits the last one
- A name is one word (letters, digits, `-` `_` `.` `/`), used once per card. In a
  log box a refused name logs nothing and leaves the text there to fix; in the
  Commit message dialog the card is saved and an alert says it was not tagged
- `lun tag` does the same from the shell, lists tags and can move one (`-f`)

## Keyboard Navigation

### Modal Sections
The task window is a set of sections. **Details** (status, priority, project, scope, assignee, title), **Links**, **Attachments** and **PRs** collapse; **Notes** and the log/history stay open. A collapsed header keeps a one-line summary (status · priority · project, link count, file count, PR count), and the open/closed state is remembered per browser.
- `Enter`: Expand the selected section header. Inside an open Links section, `Enter` opens the selected link instead
- `Esc`: Collapse the section the selection is in. With nothing expanded, `Esc` exits insert mode, blurs a field, or closes the task window (the existing order)
- Click or tap a section header to toggle it

### Modal Fields
- A text box with the caret in it owns the keyboard: clicking or tapping into the
  log box, the notes or any text field types into it, and the keys below resume
  when the caret leaves (`Tab`, `Esc` or a click elsewhere). A dropdown is not a
  text box: click Status and `j`/`k` still move between fields. Without the rule,
  `dd` typed in the log box deleted the selected link and `u` restored one
  instead of typing a letter
- `j` / `ArrowDown`: Next field (a collapsed section's fields are skipped)
- `k` / `ArrowUp`: Previous field
- In **History**, `j` / `k` step through the entries one at a time (newest first, so `j` goes further back) and the window scrolls with them; `e` edits the highlighted entry (see [History Section](#history-section)); `Space t` tags it (see [Tags](#tags)); `Space d` deletes it (see [Deleting a link, an attachment or a History entry](#deleting-a-link-an-attachment-or-a-history-entry)); `Cmd+Shift+L` opens the first card it links
- In **Links** and **Attachments**, once the section is open, `j` / `k` step through its rows one at a time and highlight the row; a collapsed section's rows are skipped. `Space d` deletes the highlighted row — the same dialog as its (×) — and on anything else in the window (a section, a field) it says there is nothing to delete instead of reaching the board's `Space d` behind the window
- The task window scrolls so the highlighted field or section stays in view as `j` / `k` moves through it (a section taller than the window shows its top edge); `zt` / `zz` / `zb` scroll the selection to the top, centre or bottom of the body
- `i`: Insert mode (focus input). With vim keys on, the notes editor opens in normal mode instead (press `i` there to insert)
- `Space v`: Toggle vim keys in the notes editor (see [Notes editor](#notes-editor)). Off by default; remembered per browser; hidden and ignored on touch pointers
- `Esc`: Exit insert mode first, then collapse the section the selection is in
- `Enter`: Expand a collapsed section; submit a log message; in the notes, `Enter` makes a new line (see [Notes editor](#notes-editor)). In the log box, `Shift+Enter` makes a new line
- `Ctrl`/`Cmd`+`Enter`: Save the task (from any field). Any change opens the **Commit message** dialog first — typed text is the log line, blank keeps the automatic wording — and cancelling it saves nothing. On the New card form it creates the card. The dialog is a multi-line box: `Enter` commits, `Shift+Enter` adds a line, and it grows with its text
- `#`: **Link another card** (in the notes, the log box, the quick-log box and the commit-message box). Typing `#` at the start of a word opens a picker under the box; keep typing a card's key or title (fuzzy, like `Space f f`; digits match keys only). The chips along the top filter by project (`Tab`/`Shift+Tab` cycle them, a click or tap picks one; every opening starts on All). `↑`/`↓` move, `Enter` or a click inserts `#T-xxxx ` in place of the typed `#word`, `Esc` closes only the picker, and a space after `#` closes it so headings still work

### Card View
- `j` / `ArrowDown`: Next card
- `k` / `ArrowUp`: Previous card
- `h` / `l`: Focus the previous/next column (focus only; the card does not move)
- `Ctrl+L` / `Ctrl+H`: Move the card one column right/left (toward closed/planning). The move opens the commit-message dialog like every other status move, and does nothing while the task window is open
- `Cmd+Shift+L`: Open the first link on the selected card (in the task window, the selected link while Links is selected, or the linked card while a History entry is highlighted)
- `Space 1` … `Space 6`: Move the card straight to that column — 1 Planning, 2 In-Work, 3 Review, 4 Waiting-On, 5 Backlog, 6 Closed. The number sits in each column header, so the mapping is on screen
- `Space d`: Move the card straight to Closed, recorded as one move so a single `u` returns it to the status it came from
- `Space f f`: **Find a card by title**, telescope-style. Space, `f`, then `f` within 0.8 s opens an overlay with a search box; every non-archived card is listed, and typing fuzzy-matches the title (and task key) as you type, ranked with consecutive and word-start matches first. `↑`/`↓` (or `Ctrl+j`/`Ctrl+k`) move, `Enter` opens the card's task window, `Esc` closes. The finder searches the whole board, so it opens a card even when the current project/status filter hides it
- `Space f g`: **Find text inside a card**, telescope-style. The same overlay, but typing searches the card's contents on the server: title, notes, labels, branch, link labels and URIs, attachment filenames, and every log entry. Each result shows the card and the best matching line (`note`, `log`, `link`, `attachment`, …) with a `+N` count for more hits in the same card. `Enter` opens that card
- Every status move above (a drag too) opens the **Commit message** dialog: `Enter` or **Move** commits, `Shift+Enter` adds a line (the box grows with its text), an empty message is fine, and `Esc` / **Cancel** cancels the move. `u` (undo) never asks
- `u`: Undo the newest card move made from this browser tab (a key move or a drag), one step per press, 50 moves deep. The list is in memory only: moves made by the CLI, an agent or another tab are not in it, and a reload clears it
- `Enter`: Open card
- `Esc`: Close modal

### Global
- `?`: Toggle help
- `a`: **New card**, as a blank New card form in the task window (see [Task Details Modal](#task-details-modal)): the card's status starts as the selected card's column (Planning when nothing is selected) and its project as the project filter's (`Unassigned` on All Projects); the back of the card — details and notes — is editable before anything is written. Save or `Ctrl`/`Cmd`+`Enter` asks for the card's first log message in the **Commit message** dialog, then creates it. The `a` is not typed into the title box, and a live refresh does not repaint the board under the open form
- `f`: Toggle the filter bar. The `f` is not typed into the search box
- `/` or `g p`: Switch project. The picker lists **All Projects** first, then every project; type to filter, `↑`/`↓` to move, `Enter` to switch, `Esc` twice to close. The `/` is not typed into the box, and it does nothing while the task window is open
- `g d`: Delete the selected project (opens a confirm dialog; `Esc` cancels)
- `x`: Archive the selected card (Undo toast for 10 seconds). It no longer closes the task
- `Space c p`: Copy the selected card's task key (e.g. `T-ne64`) to the clipboard, with a short toast. Space is the leader key, so press Space, `c`, then `p` within 0.8 s. Works on the board, in the list and in the task modal (normal mode, not while a field is being edited)
- `Space c b`: **Switch board.** Space, `c`, then `b` within 0.8 s opens the finder over every board being served on this machine; type to filter by directory, `↑`/`↓` (or `Ctrl+j`/`Ctrl+k`) move, `Enter` goes there in the same tab, `Esc` closes. The open board is listed last, so with two boards `Space c b`, `Enter` swaps them. A click on the directory in the header opens the same picker. It does nothing while the task window is open, because leaving the page would drop unsaved edits
- `Space l l`: Quick log entry. Space, `l`, then `l` within 0.8 s opens a pop-up naming the selected card with one text box: `Enter` or **Log** adds the message to the task's history (markdown supported), `Shift+Enter` adds a new line, and the box grows with its text (up to 180 px, then it scrolls); `Esc`, **Cancel** or a click outside closes without writing, and a blank box writes nothing. Works from the board and from the task window in normal mode

## Live updates

`lun serve` keeps an open event stream per browser tab and pushes one event
per change:

- `GET /api/events` — `text/event-stream`. Each write sends
  `event: board` with `{"rev": n, "kind": "task"|"project"|"board", "key":
  "T-xxxx"|null, "action": "create"|"update"|"link-add"|...}`; a keep-alive
  comment goes out every 20 s.
- The first event on every connection is `event: hello` with the current
  `rev`. A tab that reconnects after missing events refetches; a tab that
  fell behind the server's ring buffer gets `event: resync` and refetches too.
- Writes made by *other* processes (an agent's `lun` CLI, the TUI, `sqlite3`)
  are picked up by polling `PRAGMA data_version` once a second, so CLI work
  shows up on the board within about a second.
- The header's dot is green while the stream is up, amber while it reconnects
  (the page falls back to polling every 20 s), and a card that changed columns
  flashes once.

## API Endpoints

### Tasks
- `GET /api/tasks` — List tasks
- `GET /api/tasks/{key}` — Get task
- `GET /api/tasks/commits` — `{task_key: message}` for the whole board: each
  card's newest tagged log message, or its newest one. `tags` holds
  `{task_key: [name]}` for the tagged ones. Backs the card commit previews (one
  request, not one per card)
- `POST /api/tasks/{key}` — Update task. An optional `tag` names the log entry the
  update writes; when it is refused the update stands and the reply has a
  `tag_error`. `POST /api/tasks` takes it too
- `POST /api/tasks/{key}/logs` — Add log entry
- `GET /api/tasks/{key}/diffs` — Get note-edit diff history
- `POST /api/tasks/{key}/delete` — Permanently delete a task and its history/links/attachments/PRs (`lun rm task`). Returns `{deleted, log_entries, links, attachments, prs}`; `404` if the task does not exist.
- `POST /api/tasks/{key}/archive` — Archive task
- `POST /api/tasks/{key}/unarchive` — Unarchive task

### Projects
- `GET /api/projects` — List projects
- `POST /api/projects` — Create a project (`{"name": "...", "status": "active"}`)
- `GET /api/projects/{key}` — One project, with `task_count` (archived tasks included)
- `POST /api/projects/{key}/delete` — Delete a project. Body (optional): `{"move_to": "P-xxxx"}` or `{"cascade": true}`, plus an optional `"message"`. Returns `{"deleted", "tasks_moved", "tasks_deleted", "moved_to"}`.
  - `409` when the project still has tasks and neither option is given, when it is `P-000`, or when `move_to` is the project itself.
  - `404` for an unknown project or `move_to`; `400` when both options are given.

### Logs
- `GET /api/tasks/{key}/logs` — Get task logs
- `POST /api/tasks/{key}/logs` — Add task log (`{"message", "tag"}`; `tag` is optional, and a refused one is a `400` that logs nothing)
- `POST /api/tasks/{key}/logs/{hash}/tag` — Tag an entry: `{"name", "old"}` puts `name` on it and takes `old` off; a blank `name` only removes `old`
- `POST /api/tasks/{key}/logs/{hash}/delete` — Delete an entry: it leaves every log view (history, card preview, `lun log <hash>`, grep) while its row stays on record (a hidden `LOGDEL` row names it). Returns the entry; `404` for an unknown, already deleted or other card's hash
- `GET /api/projects/{key}/logs` — Get project logs (includes task logs)
- `POST /api/projects/{key}/logs` — Add project log

### Note Diffs
- `GET /api/tasks/{key}/diffs` — Note-edit diff history (oldest first).
  Each entry has `id`, `task_id`, `version`, `diff` (unified diff),
  `old_text` (full previous notes), `timestamp`, `user`, `log_id` and `log_hash` (the log entry that recorded
  the edit; `lun log <log_hash>` shows it). Log entries from `GET /api/tasks/{key}/logs` carry a `hash` too;
  the card back shows its first 7 characters after each message.

### Attachments
- `GET /api/tasks/{key}/attachments` — List attachments
- `POST /api/tasks/{key}/attachments` — Upload (multipart)
- `POST /api/tasks/{key}/attachments/{id}/delete` — Remove one attachment (the same as `lun attach rm`): the row goes, a `DETACH` entry records it, and the copy under `.lun/attachments/` is deleted unless another card still points at the same file. Returns the removed attachment; `404` for an id from another card or an unknown one

### Links
- `GET /api/tasks/{key}/links` — List links
- `POST /api/tasks/{key}/links` — Add a link: `{"label": "...", "uri": "message:%3C...%3E"}`. An empty label falls back to the uri. `201` with the new link; `400` when `uri` is empty
- `GET /api/links` — Every task link on the board, oldest first, each entry with its `task_key`. One request backs the link chip on every card

### PRs
- `GET /api/tasks/{key}/prs` — List PRs

### Markdown
- `POST /api/markdown/preview` — Render a whole markdown document (the full preview)
- `POST /api/markdown/lines` — Render notes units for the live editor. Body: `{"items": [{"t": "<raw text>", "k": "line|code|fence|math|thead|trow|tsep"}]}` (at most 2000 items per request). Response: `{"html": ["...", ...]}`, one inner HTML fragment per item in request order. Each item is one line, or one whole `$$ ... $$` block for `k: "math"`. The web UI uses this; a `line` item is rendered with the same pipeline as the preview, so sanitizing and math are the same.

## Service Worker

The PWA registers a service worker that:
- Serves the app shell (`/`, the manifest and the icon) network-first, with
  the cache as the offline fallback. A rebuilt UI therefore reaches the
  browser instead of being held in an old cache.
- Serves the cached API routes (`/api/tasks`, `/api/projects`, `/api/scopes`,
  `/api/markdown/preview`) network-first, falling back to the last cached
  response when offline.
- Names its cache `lun-v29`; a UI change bumps that name so the previous
  cache is dropped on activation.

## Theming

The UI is a neutral near-black theme with one violet accent. Status hues
drive the column and list dots; priority and scope chips get their own soft
tints. CSS variables in `:root`:
```css
--bg: #0a0b0e;
--bg-secondary: #101116;
--bg-card: #17181d;
--bg-tertiary: #1e1f26;
--accent: #7c5cff;
--accent-light: #a78bfa;
--text: #e7e8ec;
--text-muted: #8a8e99;
--border: rgba(255, 255, 255, 0.08);
--success: #34d399;
--warning: #fbbf24;
--danger: #f87171;
--planning: #60a5fa;
--in-work: #38bdf8;
--review: #c084fc;
--waiting-on: #fbbf24;
--backlog: #94a3b8;
--closed: #34d399;
```

## Installation

1. Build: `make` or `cargo build --release`
2. Run: `lun serve [BIND]`
3. Open: `http://localhost:9120`, or `http://<tailscale-ip>:9120` from another device
