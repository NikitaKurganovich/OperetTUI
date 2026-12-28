# OperetTUI

A terminal user interface (TUI) and headless CLI for managing [OpenVPN 3 Linux](https://github.com/OpenVPN/openvpn3-linux) configurations and VPN sessions, built in Rust with [Ratatui](https://ratatui.rs/) and [Tokio](https://tokio.rs/), plus a native [Omarchy Shell](https://omarchy.org/) toolbar widget.

> See [the CLI-first architecture plan](docs/CLI_FIRST_ARCHITECTURE_PLAN.md) for backend selection, OpenVPN Community lifecycle work, and cross-platform investigations. OpenVPN 3 Linux is the current production backend.

## Features

- **Configuration Profiles**: Lists imported OpenVPN 3 profiles (`openvpn3 configs-list --json`), imports new `.ovpn`/`.conf` profiles (`a`/`i` in TUI with `Tab` filesystem path completion, `operettui config import`, or `+`/`a` in Omarchy Shell), removes or renames profiles (`x`/`Del` with active-session warnings, `operettui config remove`/`rename`), highlights profiles with active sessions, and shows DCO status, validity, use count, and last-used timestamps.
- **Active Sessions**: Monitors live sessions (`openvpn3 sessions-list`) with normalized state badges (`Connected`, `Paused`, `Connecting`, `AuthRequired`, `Disconnected`, `Error`), tunnel devices, and remote endpoints.
- **Session Control**: Start sessions in the background (`--background`), toggle pause/resume, and restart or disconnect sessions with confirmation prompts.
- **Live Statistics & Throughput**: Polls `openvpn3 session-stats --json` and computes per-second tunnel RX/TX rates alongside packet counts, wire bytes, reconnects, and keepalive timeouts.
- **Streaming Session Logs**: Tails `openvpn3 log` for the selected session with level-based coloring, auto-follow toggle, scrollback history (up to 2,000 lines), and clean child process termination on exit or session switch.
- **Headless CLI Subcommands**: Script- and widget-friendly JSON/text interface (`status`, `configs`, `config list|ls`, `sessions`, `stats`, `logs --follow`, `connect`, `disconnect`, `pause`, `resume`, `restart`, `config import|remove|rename`, `backend show|use`, and `update`).
- **Built-in Update Check & Remote Upgrades**: Embeds git build metadata (`operettui --version`), checks upstream commits via `operettui update --check`, and supports in-place upgrades via `operettui update` or `install.sh --upgrade`.
- **Omarchy Shell Bar Widget**: Top/side bar status indicator, quick-toggle, session controls, profile switcher, `.ovpn` import/remove UI, and one-click OperetTUI launcher in `extensions/omarchy-shell/`.

## Prerequisites

- **Linux** with `openvpn3` CLI (`openvpn3-linux`) installed and running D-Bus services (`net.openvpn.v3.*`).
- **Rust toolchain** `1.89+` (Edition 2024).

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
| `--refresh-ms <MS>` | — | `2000` | Background polling interval in ms (minimum `250`) |
| `--log-level <LEVEL>` | — | `4` | Verbosity passed to `openvpn3 log --log-level` (`0..=6`) |
| `-h`, `--help` | — | — | Print help |
| `-V`, `--version` | — | — | Print version |

> **Legacy override migration**: `--openvpn3-bin` and `OPENVPN3_BIN` are no longer accepted on VPN commands and fail with error code `legacy_override`. Persist your backend executable instead with:
>
> ```bash
> operettui backend use openvpn3-linux --executable /path/to/openvpn3
> ```
>
> `--help`, `--version`, `update --check`, and `backend use` remain usable while `OPENVPN3_BIN` is set in the environment so you can migrate cleanly.

### Persistent Backend Configuration

OperetTUI stores its single active backend selection in a persistent TOML file shared by the CLI, TUI, and Omarchy Shell extension:

- **Linux**: `${XDG_CONFIG_HOME:-$HOME/.config}/operettui/config.toml`
- **macOS**: `$HOME/Library/Application Support/operettui/config.toml`
- **Windows**: `%APPDATA%\operettui\config.toml` (falling back to `%USERPROFILE%\AppData\Roaming\operettui\config.toml`)

On Unix, the config directory is created with mode `0700` and `config.toml` is written atomically with mode `0600`. When no config file exists, OperetTUI defaults to `openvpn3-linux` with executable `openvpn3`.

```toml
schema_version = 1

[backend]
kind = "openvpn3-linux"
executable = "openvpn3"
```

Relative `executable` paths inside `config.toml` resolve relative to the directory containing `config.toml`. When passed via `operettui backend use <kind> --executable <PATH>`, relative paths are normalized relative to the caller's current working directory before being saved.

### Backend & Headless Subcommands

Headless subcommands (all support `--json`):

```bash
operettui backend show [--probe] [--json]
operettui backend use <kind> [--executable <PATH>] [--json]
operettui status --json [--no-stats]
operettui configs [--json]
operettui config list|ls [--json]
operettui sessions [--json]
operettui stats [<session-path-name-or-device>] [--selection <selection-id> [--id <opaque-id>]] [--json]
operettui logs <session-path-name-or-device> [--follow|-f] [--json]
operettui logs --selection <selection-id> --id <opaque-id> [--follow|-f] [--json]
operettui connect <config-name-or-path> [--json]
operettui connect --selection <selection-id> --id <opaque-id> [--json]
operettui pause <session-path-name-or-device> [--json]
operettui pause --selection <selection-id> --id <opaque-id> [--json]
operettui resume <session-path-name-or-device> [--json]
operettui resume --selection <selection-id> --id <opaque-id> [--json]
operettui restart <session-path-name-or-device> [--json]
operettui restart --selection <selection-id> --id <opaque-id> [--json]
operettui disconnect <session-path-name-or-device> [--json]
operettui disconnect --selection <selection-id> --id <opaque-id> [--json]
operettui config import <file.ovpn> [--selection <selection-id>] [--name <name>] [--ephemeral] [--tag <tag>...] [--json]
operettui config remove <config-name-or-path> [--json]
operettui config remove --selection <selection-id> --id <opaque-id> [--json]
operettui config rename <config-name-or-path> <new-name> [--json]
operettui config rename --selection <selection-id> --id <opaque-id> --new-name <name> [--json]
operettui update [--check] [--force] [--with-omarchy] [--json]
```

- `status --json` includes `selection_identity`, which identifies the active backend selection.
- Machine actions pass `--selection <selection-id> --id <opaque-id>` (and `--new-name <name>` for `config rename`, `--selection <selection-id>` for `config import`). If the active backend selection has changed since the client last ran `status --json`, the command fails without side effects and emits the structured error envelope on stderr:
  ```json
  { "ok": false, "code": "stale_selection", "error": "..." }
  ```
- OpenVPN 3 Linux IDs are D-Bus object paths under `/net/openvpn/v3/configuration/...` and `/net/openvpn/v3/sessions/...`. They are validated by the OpenVPN 3 daemon's ACLs and existence checks on every call.
- If `config.toml` changes or becomes invalid while the TUI is running, restart the TUI to pick up the updated backend selection.

#### Live Logs (`logs --follow`) Contract

- With `--follow --json`, `stdout` emits one compact NDJSON object per log line:
  ```json
  {"type":"log","backend":"openvpn3-linux","selection_identity":"v1:...","session":"/net/openvpn/v3/sessions/...","level":"status","message":"..."}
  ```
  `level` is one of `"error"`, `"warn"`, `"status"`, `"info"`, `"debug"`, or `"plain"`.
  When live output is a pipe and an encoded line would exceed its atomic write limit, it is emitted as consecutive records with `fragment` values `"first"`, zero or more `"middle"`, and `"last"`. Concatenate their `message` fields to reconstruct the line; a missing `"last"` indicates an interrupted entry. Metadata and level are repeated. The field is omitted for unsplit records and finite history; raw-text output retains its existing splitting behavior.
- Errors are reported on `stderr` (as `{ "ok": false, "code": "...", "error": "..." }` when `--json` is passed), preserving any records already emitted on `stdout`.
- Exit statuses: `0` on clean EOF or broken pipe, `1` on startup/mid-stream/capability/stale-selection errors, `130` on `SIGINT` (Ctrl-C), and `143` on `SIGTERM`.
- Interrupting or closing the pipe terminates the log reader subprocess cleanly without disconnecting the VPN tunnel.
- Without `--follow`, `logs` requires bounded log history (`log_history`), which OpenVPN 3 Linux does not expose, and returns `unsupported_operation` without invoking the backend. `--lines` and finite history will be added when an adapter provides bounded history.

#### OpenVPN 3 Linux Version Compatibility

- `operettui backend show --probe` inspects `openvpn3 <subcommand> --help` output (when available) to report observed capabilities such as `import_tags`, `import_ephemeral`, `manage_config` (`--rename`), `live_logs`, and `log_history` (`false` on OpenVPN 3 Linux) separately from D-Bus readiness.
- Read-only queries fall back only on confirmed unsupported-flag errors (`unrecognized option`, `unknown option`, `unknown argument`, `invalid option`):
  - `configs-list --json` falls back to the `configs-list` text table (v18–v20) and caches the result on the adapter instance.
  - `session-stats --json` falls back to plain-text dot-leader `session-stats` output and caches the result.
  - `sessions-list` parses both `Connected to:` (v24+) and `Session name:` (v18–v23), normalizing placeholders (`(None)`, `(not available)`, `-`) to omitted values.
- Permission errors, D-Bus errors, timeouts, and parse errors never trigger fallback.
- Mutation commands (`config-import --tag`, `config-manage --rename`) run at most once and never replay without unsupported flags; unsupported options return `unsupported_operation`.
- **Verification scope**: live-verified read-only against `OpenVPN3/Linux v27.2` (`OpenVPN core 3.11.8`) on Linux; `v20` and `v21`–`v23` formats are verified against sanitized upstream-format fixtures and fake CLI scripts.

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

OperetTUI is a Cargo workspace with one `operettui` executable. The root
composes the selected backend, CLI presentation, and optional TUI.

```text
Cargo.toml                      # Workspace and default-enabled tui feature
src/
  main.rs                       # Composition root
  lib.rs                        # Config, options, and registry modules
  config.rs                     # Persistent TOML v1 config loading and atomic updates
  options.rs                    # Runtime options and legacy override migration checks
  registry.rs                   # Backend factory registry and active-only wiring
crates/
  core/src/
    backend.rs                  # VpnBackend and fallible live LogStream
    domain.rs                   # VPN domain and opaque typed IDs
    error.rs                    # Shared operation and lookup errors
    service.rs                  # Shared execution, resolution, capabilities, observations
  backend-openvpn3/src/         # OpenVPN 3 Linux process, parser, and wire DTO implementation
  cli/src/                      # Clap commands, stable JSON DTOs, text presentation, updates
  tui/src/
    app/                        # TUI state and commands/events
    key.rs                      # Internal key representation
    ports.rs                    # Import path and selection watcher ports for the state machine
    input.rs                    # Crossterm mapping
    paths.rs                    # Native import path handling
    runner.rs                   # Event loop using the shared VpnService
    ui/                         # Ratatui rendering
extensions/omarchy-shell/       # External CLI client and model tests
tests/                          # Binary and Unix process integration tests
```

Core depends on no workspace crate. Backend, CLI, and TUI modules depend on
core. CLI and TUI execute VPN operations through the same `VpnService`, which
owns an injected backend and enforces supported operations. UI affordances use
the shared capability rules. Backend-specific CLI options stay at the
composition root. Core contains no TUI state, key events, filesystem completion,
Clap, Serde/JSON, Tokio, Crossterm, or Ratatui.

Omarchy continues to invoke the CLI as subprocesses. Public JSON preserves
`path`, status tags, uppercase stats keys, and command outcomes. An additive
`observations` object identifies failed inventory reads and stats failures.
The plugin preserves opaque IDs separately from display strings and blocks
actions that need unavailable inventory. Additional OpenVPN session-stat fields
are passed through unchanged in value.

```bash
# Headless build with no Ratatui or Crossterm dependencies
cargo build -p operettui --no-default-features
cargo run -p operettui --no-default-features -- status --json
```

The default build keeps bare `operettui` as the TUI entry point. A CLI-only
build requires a subcommand. Installers and self-update still use the default
full build. Persistent config selection and `operettui backend show|use` are
implemented with OpenVPN 3 Linux as the current production adapter. Additional
adapters such as OpenVPN 2 Community and OpenVPN Connect remain follow-up work;
see the [architecture plan](docs/CLI_FIRST_ARCHITECTURE_PLAN.md).

## Development Checks

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
cargo clippy -p operettui --no-default-features --all-targets -- -D warnings
cargo test -p operettui --no-default-features --all-targets
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
cargo test -p operettui-backend-openvpn3 --test real_openvpn3 -- --ignored --nocapture
node --test extensions/omarchy-shell/tests/model.test.mjs
cargo build -p operettui
cargo build -p operettui --no-default-features --target-dir target-cli-only
OPERETTUI_BIN=target/debug/operettui OPERETTUI_CLI_ONLY_BIN=target-cli-only/debug/operettui node --test extensions/omarchy-shell/tests/cli_contract.test.mjs
bash -n install.sh extensions/omarchy-shell/install.sh && bash tests/install_scripts.sh
```

CI runs formatting, Clippy, Rust tests, and extension tests on Linux, macOS,
and Windows. Unix-only CLI integration tests are gated with `cfg(unix)`;
installer suites run on Linux.

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
