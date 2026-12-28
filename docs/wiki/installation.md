# Installation

## Prerequisites

- macOS (tested on 12+) or Linux (x86_64 or aarch64, glibc or musl)
- Rust 1.89+ to compile it (or use `make`)
- On Linux only: a C compiler and the SQLite development package, because lun
  links the system engine instead of shipping one.

```sh
sudo apt-get install -y build-essential libsqlite3-dev   # Debian / Ubuntu
sudo dnf install gcc sqlite-devel                        # Fedora
sudo pacman -S base-devel sqlite                         # Arch
```

macOS needs neither: `libsqlite3` and the C library are part of the system.

That is the whole list. lun has no third-party crates: `Cargo.toml` has an empty
`[dependencies]` and `Cargo.lock` lists only `lun`, so building fetches nothing
and running it needs no network. SQLite is not bundled and no engine is built
from source: lun links the `libsqlite3` the system already has
(`/usr/lib/libsqlite3.dylib` on macOS, `libsqlite3.so` on Linux).

- Tailscale (optional, for remote access to `lun serve`)

## Build from Source

### Development
```sh
git clone https://github.com/ColtonKawamura/lun.git
cd lun
cargo build
./target/debug/lun
```

### Release
```sh
make
./target/release/lun
```

## Install

### Copy to PATH
```sh
cp target/release/lun /usr/local/bin/
lun --version
```

### Homebrew (PR needed)
```sh
brew tap ColtonKawamura/lun
brew install lun
```

## Initialize

```sh
lun init    # Creates .lun/lun.db
```

## Verify

```sh
lun status
lun serve   # Start web UI
```

## Configuration

### Server Bind Address
```sh
lun serve 0.0.0.0:9120
```

### Tailscale
```sh
lun serve "$(tailscale ip -4):9120"
```

### Database Location
lun finds its board the way git finds a repo: `.lun/lun.db` in the **current
directory**, otherwise in the nearest **parent** directory that has one. The
search stops at `$HOME` (a `~/.lun` is never used), there is no override
variable, and `lun root` prints the board in use. A command that had to walk
up says `lun: using board at <dir>` on stderr. Outside any board, lun fails
with `not-initialized: no lun board found ...` — that means "wrong
directory", not "initialize here". `lun init` never walks up: it always
creates the board in the current directory (and warns if that nests inside
another board). `lun serve` never creates a board.

### Multiple boards
A board is just a directory that ran `lun init`, so separate boards (say work
and personal) are separate directories, each with its own `lun serve` on its
own port. Which board a command uses depends only on where you run it.

```sh
mkdir ~/personal-board && cd ~/personal-board && lun init
cd ~/personal-board && lun serve "$(tailscale ip -4):9121"    # work board stays on :9120
```

Each board's web page shows its directory next to the logo (`~/repos/`,
`~/personal-board/`) so the two are easy to tell apart, and `Space c b`, or a
click on that directory, switches between the boards that are running. There is
nothing to configure: each
`lun serve` lists itself in `~/.local/state/lun/boards/` while it runs.

## Platforms

The same source builds on macOS and Linux; there is one binary and one test
suite per platform, not a fork. Only the C-library calls differ (terminal,
signals, sockets) plus the command used to open a link:

| | macOS | Linux |
|---|---|---|
| Open a link or file | `open` | `xdg-open` |
| Run `lun serve` at login | LaunchAgent (see `scripts/com.lun.serve.plist`) | systemd user unit (below) |
| SQLite | in the system | `sqlite3` dev package to build, `libsqlite3.so.0` to run |

Override the opener on either platform with `LUN_OPEN_BIN` (for example
`LUN_OPEN_BIN=xdg-open` on a headless box, or a stub for tests).

### Keep a board running on Linux (systemd user unit)

```ini
# ~/.config/systemd/user/lun-serve.service
[Unit]
Description=lun web board
After=network-online.target

[Service]
ExecStart=%h/.local/bin/lun serve 127.0.0.1:9120
WorkingDirectory=%h/repos

[Install]
WantedBy=default.target
```

```sh
systemctl --user daemon-reload
systemctl --user enable --now lun-serve
```

## Uninstall

```sh
rm -f /usr/local/bin/lun
```

## Troubleshooting

### Build fails
```sh
rustup update
cargo clean
make
```

On Linux, `cannot find -lsqlite3` means the SQLite development package is
missing: install it (`sudo apt-get install -y libsqlite3-dev`) and rebuild.
Nothing else is fetched at build time.

### Server won't start
```sh
# Check if port is in use
lsof -i :9120

# Kill existing server
pkill -f "lun serve"
```

### Database corrupted
```sh
sqlite3 .lun/lun.db "PRAGMA integrity_check;"
```
