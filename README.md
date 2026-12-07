# OperetTUI

A terminal user interface (TUI) and headless CLI for managing [OpenVPN 3 Linux](https://github.com/OpenVPN/openvpn3-linux) configurations and VPN sessions, built in Rust with [Ratatui](https://ratatui.rs/) and [Tokio](https://tokio.rs/), plus a native [Omarchy Shell](https://omarchy.org/) toolbar widget.

> See [docs/PLAN.md](docs/PLAN.md) for the cross-platform roadmap covering macOS & Windows (**OpenVPN Connect v3** + **OpenVPN Community `--management` fallback**).

## Features

- **Configuration Profiles**: Lists imported OpenVPN 3 profiles (`openvpn3 configs-list --json`), imports new `.ovpn`/`.conf` profiles (`a`/`i` in TUI with `Tab` filesystem path completion, `operettui config import`, or `+`/`a` in Omarchy Shell), removes or renames profiles (`x`/`Del` with active-session warnings, `operettui config remove`/`rename`), highlights profiles with active sessions, and shows DCO status, validity, use count, and last-used timestamps.
- **Active Sessions**: Monitors live sessions (`openvpn3 sessions-list`) with normalized state badges (`Connected`, `Paused`, `Connecting`, `AuthRequired`, `Disconnected`, `Error`), tunnel devices, and remote endpoints.
- **Session Control**: Start sessions in the background (`--background`), toggle pause/resume, and restart or disconnect sessions with confirmation prompts.
- **Live Statistics & Throughput**: Polls `openvpn3 session-stats --json` and computes per-second tunnel RX/TX rates alongside packet counts, wire bytes, reconnects, and keepalive timeouts.
- **Streaming Session Logs**: Tails `openvpn3 log` for the selected session with level-based coloring, auto-follow toggle, scrollback history (up to 2,000 lines), and clean child process termination on exit or session switch.
- **Headless CLI Subcommands**: Script- and widget-friendly JSON/text interface (`status`, `connect`, `disconnect`, `pause`, `resume`, `restart`, `config import|remove|rename`, and `update`).
- **Built-in Update Check & Remote Upgrades**: Embeds git build metadata (`operettui --version`), checks upstream commits via `operettui update --check`, and supports in-place upgrades via `operettui update` or `install.sh --upgrade`.
- **Omarchy Shell Bar Widget**: Top/side bar status indicator, quick-toggle, session controls, profile switcher, `.ovpn` import/remove UI, and one-click OperetTUI launcher in `extensions/omarchy-shell/`.

## Prerequisites

- **Linux** with `openvpn3` CLI (`openvpn3-linux`) installed and running D-Bus services (`net.openvpn.v3.*`).
- **Rust toolchain** `1.88+` (Edition 2024).

## Installation

### Quick Install (Linux)

Install `operettui` from source into `~/.local/bin`:

```bash
curl -fsSL https://raw.githubusercontent.com/NikitaKurganovich/OperetTUI/main/install.sh | bash
```

Install system-wide into `/usr/local/bin` (recommended when launching from desktop/shell services such as Omarchy Shell, where user-local directories like `~/.cargo/bin` or `~/.local/bin` may not be in default `PATH`):

```bash
curl -fsSL https://raw.githubusercontent.com/NikitaKurganovich/OperetTUI/main/install.sh | bash -s -- --system
```

You can also include and enable the Omarchy Shell bar widget in one step, check for updates, or upgrade an existing installation in place:

```bash
curl -fsSL https://raw.githubusercontent.com/NikitaKurganovich/OperetTUI/main/install.sh | bash -s -- --system --with-omarchy --enable --section right
curl -fsSL https://raw.githubusercontent.com/NikitaKurganovich/OperetTUI/main/install.sh | bash -s -- --check
curl -fsSL https://raw.githubusercontent.com/NikitaKurganovich/OperetTUI/main/install.sh | bash -s -- --upgrade
curl -fsSL https://raw.githubusercontent.com/NikitaKurganovich/OperetTUI/main/install.sh | bash -s -- --prefix "$HOME/.local" --ref main
```

Or check/upgrade directly from the installed binary:

```bash
operettui update --check
operettui update
```

> **How installation works**:
> - `install.sh` compiles the release binary as the current user (`cargo build --release --locked`) and atomically installs only the resulting executable into `--prefix <DIR>/bin` (default `~/.local/bin`) or `/usr/local/bin` (`--system`, prompting for `sudo` only during binary copy).
> - `--upgrade` auto-detects the existing `operettui` install directory and any installed Omarchy plugin, skips rebuilding when already on the target commit (override with `--force`), and reloads `omarchy-shell` after updating the plugin.
> - Running `cargo install --path .` installs only the Rust binary into `${CARGO_HOME:-$HOME/.cargo}/bin`.
> - Third-party Omarchy Shell plugins are always installed per-user into `~/.config/omarchy/plugins/io.github.nikitakurganovich.operettui` regardless of `--system` for the Rust binary.

## Build & Run

```bash
cargo build --release
cargo run --
```

### CLI Options & Subcommands

| Flag | Env Var | Default | Description |
| --- | --- | --- | --- |
| `--openvpn3-bin <PATH>` | `OPENVPN3_BIN` | `openvpn3` | Path or executable name of the `openvpn3` CLI |
| `--refresh-ms <MS>` | — | `2000` | Background polling interval in ms (minimum `250`) |
| `--log-level <LEVEL>` | — | `4` | Verbosity passed to `openvpn3 log --log-level` (`0..=6`) |
| `-h`, `--help` | — | — | Print help |
| `-V`, `--version` | — | — | Print version |

Headless subcommands (all support `--json`):

```bash
operettui status --json [--no-stats]
operettui connect <config-name-or-path> [--json]
operettui pause <session-path-name-or-device> [--json]
operettui resume <session-path-name-or-device> [--json]
operettui restart <session-path-name-or-device> [--json]
operettui disconnect <session-path-name-or-device> [--json]
operettui config import <file.ovpn> [--name <name>] [--ephemeral] [--tag <tag>...] [--json]
operettui config remove <config-name-or-path> [--json]
operettui config rename <config-name-or-path> <new-name> [--json]
operettui update [--check] [--force] [--with-omarchy] [--json]
```

## Omarchy Shell Bar Extension

This repository is directly compatible with Omarchy's plugin system (`manifest.json` at the repo root points to `extensions/omarchy-shell/Panel.qml`).

### Install from Git (Omarchy CLI)

First install the `operettui` binary onto `PATH` (`cargo install --path .`), then add and enable the bar plugin:

```bash
omarchy plugin add https://github.com/NikitaKurganovich/OperetTUI.git --enable
```

### Install Locally from This Checkout

```bash
./install.sh --with-omarchy --enable --section right --bind-shortcut
```

Pass `--system` if you prefer `/usr/local/bin` over `~/.local/bin`, or invoke the plugin installer directly (accepts `--system`, `--prefix <DIR>`, `--skip-cargo-install`, `--bind-shortcut`, and `--unbind-shortcut`; the plugin itself installs per-user into `~/.config/omarchy/plugins/io.github.nikitakurganovich.operettui`):

```bash
./extensions/omarchy-shell/install.sh --enable --section right --bind-shortcut
```

### Bar, Popup & Shortcut Controls

- **Bar Left Click**: Open keyboard-navigable VPN popup (`j`/`k`/arrows, `Enter`/`Space`, `a` import profile, `x`/`Del` remove inactive profile, `p` pause/resume, `R` restart, `d` disconnect, `r` refresh, `o` open OperetTUI, `Esc` close)
- **Bar Right Click**: Quick toggle (disconnect active session, resume paused session, or connect most recently used profile)
- **Bar Middle Click**: Refresh VPN status immediately
- **Global Shortcuts (`--bind-shortcut` / `--unbind-shortcut`)**: `SUPER + ALT + O` toggles the VPN popup (`{ panel = "io.github.nikitakurganovich.operettui" }`), and `SUPER + CTRL + ALT + O` triggers quick-toggle (`{ ipc = "io.github.nikitakurganovich.operettui.quickToggle" }`) in `~/.config/hypr/bindings.lua` (collision-checked against existing bindings).

## Keybindings (TUI)

| Key | Scope | Action |
| --- | --- | --- |
| `Tab` / `Shift+Tab` / `h` / `l` | Global | Cycle active pane |
| `1` / `2` / `3` / `4` | Global | Focus Sessions / Details & Stats / Configs / Logs |
| `j` / `k` / `↑` / `↓` | List / Logs | Move selection or scroll logs |
| `g` / `G` / `PgUp` / `PgDn` | List / Logs | Jump to top/bottom or page logs |
| `r` | Global | Refresh configs, sessions, and stats immediately |
| `Enter` / `s` | Configs | Start selected configuration profile in background |
| `a` / `i` | Configs | Import `.ovpn` / `.conf` profile (with `Tab` path completion) |
| `x` / `Del` | Configs | Remove selected configuration profile (with confirmation) |
| `p` | Session panes | Pause connected session or resume paused session |
| `R` | Session panes | Restart selected session (with confirmation) |
| `d` | Session panes | Disconnect selected session (with confirmation) |
| `f` | Logs | Toggle log auto-follow |
| `c` | Logs | Clear log buffer |
| `?` / `Esc` | Global | Toggle / close help overlay |
| `q` / `Ctrl+c` | Global | Quit OperetTUI |

## Architecture

```text
.
├── build.rs                        # Embeds git commit SHA & dirty status into --version
├── install.sh                      # Remote & local installer/upgrader (--upgrade, --check, --system)
├── manifest.json                   # Omarchy Shell plugin manifest (bar-widget)
├── docs/
│   └── PLAN.md                     # Cross-platform (macOS/Windows) & Omarchy roadmap
├── tests/
│   ├── cli_integration.rs          # Backend, headless CLI, update --check, and TUI render tests
│   └── install_scripts.sh          # End-to-end installer, upgrade, and check script tests
├── extensions/omarchy-shell/
│   ├── Panel.qml                   # BarIconButton + KeyboardPanel popup UI
│   ├── Service.qml                 # Async Process polling & action runner
│   ├── Model.js                    # JSON parsing, bounds clamping, markup neutralization
│   ├── VpnIcon.qml                 # Theme-colored shield indicator
│   ├── PlainText.qml               # Text.PlainText wrapper
│   ├── i18n/en.json                # Omarchy Commons.Translations catalog
│   ├── install.sh                  # Local binary + plugin installer/upgrader
│   └── tests/model.test.mjs        # Node unit & XSS regression tests
└── src/
    ├── main.rs                     # CLI parsing, headless dispatch, and TUI bootstrap
    ├── lib.rs                      # Public crate exports
    ├── cli.rs                      # clap CLI flags, subcommands, and validation
    ├── headless.rs                 # Headless status aggregation & target resolution
    ├── update.rs                   # Remote git ls-remote update check and self-upgrade runner
    ├── error.rs                    # Shared Error / Result types
    ├── openvpn3/
    │   ├── mod.rs                  # Async OpenVpn3Backend trait, capabilities & LogStream
    │   ├── models.rs               # Domain structs & JSON output models
    │   ├── parser.rs               # JSON and text parsers for openvpn3 CLI output
    │   └── cli_backend.rs          # CliBackend wrapping tokio::process::Command
    ├── app/
    │   ├── mod.rs                  # Pure App state, ImportModal, key handling, throughput math
    │   ├── action.rs               # BackendCommand / BackendEvent messages
    │   └── runner.rs               # Tokio + Crossterm event loop and log stream management
    └── ui/
        ├── mod.rs
        ├── theme.rs                # Terminal-adaptive ANSI color palette
        ├── format.rs               # Byte, throughput rate, and counter formatters
        └── widgets.rs              # Ratatui pane layout, modals, and rendering
```

The `OpenVpn3Backend` trait + `BackendCapabilities` model isolate platform specifics so upcoming **OpenVPN Connect v3** and **OpenVPN Community (`--management`)** backends for macOS and Windows plug cleanly into both the TUI and headless CLI.

## Development Checks

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
node --test extensions/omarchy-shell/tests/model.test.mjs
bash -n install.sh extensions/omarchy-shell/install.sh && bash tests/install_scripts.sh
```

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
