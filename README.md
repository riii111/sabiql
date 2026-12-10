# sabiql

Fast, safe-by-design, Vim-first DB TUI with ER diagrams.

![Inspecting a PostgreSQL table, previewing an edit, querying stock, and opening an ER diagram in sabiql](assets/demo/tour/shop-rhythm.gif)

For the demo icons, use a Nerd Font Mono in your terminal and select **Nerd Font** in sabiql’s icon settings (`,` → **Icons**).

## Concept

> Vim-first · Safe by design · Oil-and-vinegar UI · Fast and lightweight

sabiql brings database browsing, querying, and editing into the terminal while using the native CLI for each database. PostgreSQL connections can reuse existing libpq connection settings such as `.pgpass`, `pg_service.conf`, and SSL settings.

Like [oil.nvim](https://github.com/stevearc/oil.nvim), sabiql keeps its interface out of your way. Following oil.nvim's "oil and vinegar" philosophy, UI elements appear only when needed. Vim-native keybindings such as `j/k`, `dd`, and `/` keep navigation and editing familiar.

Safety follows a plan-before-apply flow familiar from Terraform: inline edits and row deletions show the SQL and its risk level before you confirm the change. Read-only mode (`Ctrl+R`) also blocks writes at the database client level.

## Features

- **Browse and inspect** — Find tables with fuzzy search, inspect columns, constraints, indexes, foreign keys, triggers, and DDL
- **Run SQL** — Write ad-hoc queries with completion for tables, columns, and keywords, then recall them from query history
- **Edit with previews** — Update cells or delete rows only after reviewing the SQL and its risk level
- **Browse in read-only mode** (`Ctrl+R`) — Block writes while investigating data
- **Analyze queries** — View and compare PostgreSQL or MySQL execution plans, or inspect SQLite query plans
- **Work with data** — Copy cell values, export the shown result to CSV, and inspect or edit PostgreSQL and MySQL JSON documents
- **Visualize relationships** — Generate PostgreSQL and MySQL ER diagrams with Graphviz and open them in your browser

Press `?` inside sabiql to see all commands and keybindings.

## Installation

```bash
# macOS / Linux
brew install sabiql

# Cargo (crates.io)
cargo install sabiql

# Nix
nix profile install github:riii111/sabiql

# Run once with Nix, without installing
nix run github:riii111/sabiql

# Windows x86_64 (experimental)
# Download sabiql-x86_64-pc-windows-msvc.zip from GitHub Releases,
# extract sabiql.exe, and add its directory to PATH.

# Arch Linux (AUR)
paru -S sabiql  # or yay -S sabiql

# Void Linux (Unofficial Repo)
echo "repository=https://mirror.black-hole.dev/$(xbps-uhelper arch)/" | sudo tee /etc/xbps.d/20-repository-extra.conf
sudo xbps-install -S sabiql

# FreeBSD (ports)
cd /usr/ports/databases/sabiql/ && make install clean

# Install script
curl -fsSL https://raw.githubusercontent.com/riii111/sabiql/main/install.sh | sh
```

## Database Setup

sabiql uses the CLI for the database you want to open:

- **To use PostgreSQL:** install `psql`
- **To use MySQL:** install the Oracle MySQL `mysql` CLI 8.4.x. Oracle MySQL servers 5.7, 8.0, and 8.4 can be connected to; 8.4 is the continuously validated server version and older or newer Oracle server versions are not fully guaranteed.
- **To use SQLite:** macOS includes `sqlite3` by default. Check that it is version 3.41.1 or later; additional installation is usually unnecessary. On Linux and other platforms, install `sqlite3` version 3.41.1 or later.

Graphviz is required only for PostgreSQL and MySQL ER diagrams. SQLite does not support ER diagrams.

ER diagrams are generated and opened on the host running sabiql. Running sabiql itself on an SSH or other headless host is outside the guaranteed workflow for ER generation and viewer display; a local sabiql instance connecting to a database through an SSH tunnel remains supported.

Windows support is experimental.

See [MySQL support and limitations](docs/mysql.md) and [SQLite support and limitations](docs/sqlite.md) for supported versions and database-specific limitations.

## Quick Start

Launch sabiql and enter your connection details:

```bash
sabiql
```

You can also open an existing SQLite database directly:

```bash
sabiql /path/to/app.db
```

For a non-saved PostgreSQL or MySQL connection, pass a URI or the name of an
environment variable containing one:

```bash
sabiql 'postgresql://user@localhost/app'
sabiql --connection-env DATABASE_URL
```

Supported URI schemes are `postgres://`, `postgresql://`, and `mysql://`.
A MySQL URI requires one database name and accepts an optional trailing slash.
For example, `/accounts/` selects `accounts`, while `/accounts/archive` is rejected.
For a Unix socket, you can omit the host, as in
`mysql:///accounts?transport=UNIX_SOCKET&transport-path=%2Ftmp%2Fmysql.sock`.
Passing a URI with credentials can expose the secret in shell history and
process arguments; `--connection-env` avoids putting the URI in the command
line. The connection profile is not saved, but query history and CSV exports
follow their normal persistence behavior.

Use `Ctrl+R` before browsing data when you want to block writes. Press `?` for help, or open Settings with `,` to change the theme and keymap.

Copying automatically chooses the local clipboard or your SSH terminal. Open Settings with `,` and choose **Clipboard** to change the destination without restarting. Your terminal and any multiplexer must support and allow OSC 52; sending a value does not confirm clipboard acceptance.

To change icons, open Settings with `,`, use `Tab` to reach **Icons**, select a mode with `j` or `k`, and press `Enter` to save. Choose **Nerd Font** with a [Nerd Font Mono](https://www.nerdfonts.com/) configured in your terminal, **Unicode** (the default) for standard symbols, **ASCII** for letter and punctuation markers, or **Off** for text-only labels.

### Saved passwords

New or changed passwords are saved in your OS password store. Linux/FreeBSD require Secret Service; Android/Termux cannot save passwords. Back up your configuration before upgrading. See [password storage and recovery](docs/password-storage.md) for setup, compatibility, and error recovery.

## Roadmap

- [x] Connection management UI
- [x] ER diagram generation
- [x] Read-only mode (`Ctrl+R`)
- [x] SQL modal with DML/DDL safety guardrails
- [x] Query history persistence & fuzzy search
- [x] CSV export & clipboard yank
- [x] EXPLAIN workflow (plan tree view & comparison)
- [x] JSON/JSONB support (tree view, editing, validation)
- [x] Theme switching (Sabiql Dark / Light)
- [x] SQLite support
- [x] MySQL support
- [ ] Neovim integration (`sabiql.nvim`)
- [ ] Connection auto-detection (environment variables, URI)
- [ ] Google Cloud SQL / AlloyDB support

Have a feature request? [Open an issue](https://github.com/riii111/sabiql/issues/new). Feedback is welcome!

## License

MIT — see [LICENSE](LICENSE).
