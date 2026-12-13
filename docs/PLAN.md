# OperetTUI Roadmap: Cross-Platform Support & Omarchy Shell Extension

This document captures the architectural decisions and milestone roadmap for **OperetTUI**.

## Confirmed Architectural Decisions

1. **Prioritize Omarchy Shell integration first**, powered by a headless `operettui` CLI bridge (`status --json`, `connect`, `disconnect`, `pause`, `resume`, `restart`) so QML/JS avoids duplicating `openvpn3` parsing logic.
2. **Single-repository packaging**: Root `manifest.json` declares `"entryPoints": { "barWidget": "extensions/omarchy-shell/Panel.qml" }` without symlinks, allowing both direct installation via `omarchy plugin add <git-url> --enable` and local developer installation via `extensions/omarchy-shell/install.sh`.
3. **Cross-platform support with fallback**:
   - **Linux**: `openvpn3` CLI (`CliBackend`, `openvpn3-linux`), full lifecycle + live stats + streaming logs.
   - **macOS & Windows (Primary)**: **OpenVPN Connect v3** (`OpenVPNConnect.exe` / `OpenVPN Connect`) via `--list-profiles`, `--connect-shortcut`, `--disconnect-shortcut`, OS tunnel checks, and async log-file tailing.
   - **macOS & Windows (Fallback)**: **OpenVPN Community** (`openvpn` / `openvpn.exe` via `--management` TCP/Unix socket) for headless profiles, real-time `state`/`bytecount`/`log` streaming, and full lifecycle control — plus optional Windows `ovpnconnector.exe` service mode.

---

## Phase A: Omarchy Shell Extension & Headless CLI Bridge (Current)

### Milestone A1 — Backend Capabilities & Headless CLI Subcommands
- Introduce `BackendCapabilities` (`pause_resume`, `restart`, `session_stats`, `multi_session`, `live_logs`), `StatusSnapshot`, and `CommandOutcome` in `src/openvpn3/models.rs`.
- Expose `backend_name()` and `capabilities()` on `OpenVpn3Backend`.
- Add global CLI options and subcommands in `src/cli.rs` + `src/headless.rs`:
  - `operettui` (no subcommand) → interactive Ratatui TUI
  - `operettui status [--json] [--no-stats]`
  - `operettui connect <config-path-or-name> [--json]`
  - `operettui disconnect <session-path-name-or-device> [--json]`
  - `operettui pause <session-path-name-or-device> [--json]`
  - `operettui resume <session-path-name-or-device> [--json]`
  - `operettui restart <session-path-name-or-device> [--json]`

### Milestone A2 — Single-Repo Omarchy Shell Bar Widget
- Root `manifest.json` (`id: "io.github.nikitakurganovich.operettui"`, `kinds: ["bar-widget"]`, settings schema for `refreshIntervalSec`, `showProfileName`, `operettuiBin`).
- `extensions/omarchy-shell/`:
  - `Panel.qml`: `BarIconButton` + `KeyboardPanel` with `PanelHero`, active sessions list (Pause/Resume/Restart/Disconnect), profiles list (Connect), full keyboard cursor navigation (`j`/`k`/arrows, `Enter`/`Space`, `p`, `R`, `d`, `r`, `o`, `Esc`), and **"Open TUI"** (`omarchy-launch-or-focus-tui`).
  - `Service.qml`: `Quickshell.Io.Process` polling (`--no-stats` when popup closed, full stats when open), argv-only action dispatch, watchdog timers, and change-signature diffing.
  - `Model.js`: bounded JSON parsing, markup neutralization (`&`, `<`, `>`, `"`, `'`), binary path validation, byte formatting, quick-toggle heuristics, and tooltip summarization.
  - `VpnIcon.qml`: theme-colored shield `Canvas` with connected, paused, disconnected slash, and `!` warning states.
  - `PlainText.qml` & `i18n/en.json`: `Text.PlainText` enforcement on all dynamic labels and live `Commons.Translations` support.
  - `install.sh` & `tests/model.test.mjs`: installer script + Node unit/XSS regression test suite.

### Milestone A3 — Add / Import & Manage Configuration Profiles (Completed)
Enable users to import new `.ovpn` configuration profiles, remove unused profiles, and manage basic profile metadata across the TUI, headless CLI, and Omarchy Shell extension, alongside remote upgrade and built-in update checks:

1. **Backend Trait & Models (`src/openvpn3/`)**:
   - **Models (`src/openvpn3/models.rs`)**:
     - `ImportConfigRequest { file_path: PathBuf, name: Option<String>, persistent: bool, tags: Vec<String> }`
     - `ImportedConfig { path: String, name: String }`
     - Extend `BackendCapabilities` with `import_config: bool`, `remove_config: bool`, and `manage_config: bool`.
   - **Trait (`src/openvpn3/mod.rs`)**:
     - `async fn import_config(&self, req: &ImportConfigRequest) -> Result<ImportedConfig>;`
     - `async fn remove_config(&self, config_path: &str) -> Result<String>;`
     - `async fn rename_config(&self, config_path: &str, new_name: &str) -> Result<String>;`
   - **Linux `CliBackend` (`src/openvpn3/cli_backend.rs` + `src/openvpn3/parser.rs`)**:
     - Pre-validate that the local `.ovpn` file exists and is readable before invoking `openvpn3`.
     - `import_config`: run `openvpn3 config-import --config <file_path> [--name <name>] [--persistent] [--tag <tag>...]` (`persistent` enabled by default so profiles survive service restarts) and parse the resulting D-Bus config path via `parse_config_import_output()`.
     - `remove_config`: run `openvpn3 config-remove --path <config_path> --force` (`--force` prevents interactive TTY prompts under `Stdio::null()`; confirmation lives in the UI).
     - `rename_config`: run `openvpn3 config-manage --path <config_path> --rename <new_name>` (extensible to `--dco`, `--tag`, and `--remove-tag`).
2. **Headless CLI Subcommands (`src/cli.rs`, `src/headless.rs`)**:
   - `operettui config import <FILE> [--name <NAME>] [--ephemeral] [--tag <TAG>...] [--json]`
   - `operettui config remove <TARGET> [--json]` (resolves by D-Bus path or unique profile name)
   - `operettui config rename <TARGET> <NEW_NAME> [--json]`
3. **Interactive TUI UX (`src/app/`, `src/ui/`)**:
   - Add `ImportModal` state in `App` with fields: `file_path` (supporting `~` home expansion and `Tab` filesystem path completion for directories / `.ovpn` / `.conf` files), `name` (optional override, defaulting to file stem placeholder), `persistent` (default `true`, toggled with `Space`), `tags` (comma-separated), and inline `validation_error`.
   - Keybindings in `[3] Configs`: `a` / `i` opens the Import Config modal; `x` / `Delete` opens `ConfirmAction::RemoveConfig` (warning when an active session references that profile).
   - Inside `ImportModal`: `Up`/`Down` cycle fields, `Tab` completes filesystem paths on `file_path` (moves fields elsewhere), `Enter` submits, and `Esc` cancels.
   - Emit `BackendCommand::ImportConfig` / `BackendCommand::RemoveConfig`; on completion display a toast, trigger an immediate refresh, and auto-select the newly imported profile.
   - Update `[3] Configs` empty state, footer hints, and Help overlay (`?`).
4. **Omarchy Shell Bar Extension (`extensions/omarchy-shell/`)**:
   - Add a `+` `PanelActionButton` (shortcut `a`) in the Profiles section header.
   - Launch a desktop file picker (`zenity --file-selection --file-filter="OpenVPN profiles | *.ovpn *.conf"` with `kdialog` fallback) or fall back to an inline `TextField` path + name + persistent toggle form when no GUI chooser is installed.
   - Dispatch `[resolvedBin, "config", "import", filePath, "--name", name, "--json"]` strictly via argv array (never shell interpolation), validate/clamp inputs in `Model.js`, render dynamic strings with `PlainText.qml`, and optionally support removing inactive profiles behind `ConfirmDialog` (`qs.Ui`).
5. **Testing & Verification**:
   - Unit tests for `parse_config_import_output`, `ImportModal` validation/completion, and headless `config import`/`remove`/`rename`.
   - Integration tests in `tests/cli_integration.rs` extending the fake `openvpn3` script for `config-import` and `config-remove --force` plus `ratatui::backend::TestBackend` modal render tests.
   - Node tests in `extensions/omarchy-shell/tests/model.test.mjs` for import path/name validation and markup neutralization.
6. **Installer Upgrade Support & Built-in Update Check**:
   - Embedded build commit metadata (`build.rs`), `operettui update [--check] [--force] [--with-omarchy] [--json]` (`src/update.rs`), and `--upgrade` / `--check` / `--force` support with atomic replacement in `install.sh` and `extensions/omarchy-shell/install.sh`, verified by `tests/install_scripts.sh`.

### Milestone A4 — Omarchy Global Keybinding & Quick-Toggle Shortcut (Completed)
Add global Hyprland shortcut support for the Omarchy Shell extension (`io.github.nikitakurganovich.operettui`):
- **Verified conflict-free defaults** (checked against Omarchy's default bindings in `/usr/share/omarchy/default/hypr/bindings/`, where `SUPER + O`, `SUPER + SHIFT + O`, and `SUPER + CTRL + O` are already assigned):
  - `SUPER + ALT + O`: Toggle the OperetTUI VPN popup/panel (`{ panel = "io.github.nikitakurganovich.operettui" }` -> `omarchy-shell shell toggle io.github.nikitakurganovich.operettui`, routing to the focused monitor's bar widget).
  - `SUPER + CTRL + ALT + O`: Trigger quick connect/disconnect without opening the popup (`{ ipc = "io.github.nikitakurganovich.operettui.quickToggle" }`).
- **Extension IPC & Panel Wiring (`extensions/omarchy-shell/`)**:
  - `ShellIpc` exposes `toggle`, `quickToggle` (returning `triggerQuickToggle()` boolean result), `refresh`, `openTui`, and `status`.
- **Installer Opt-In (`--bind-shortcut` / `--unbind-shortcut`)**:
  - Extended `install.sh` (`--bind-shortcut` / `--unbind-shortcut`) and `extensions/omarchy-shell/install.sh` to atomically manage a `-- operettui` / `-- end operettui` block in `~/.config/hypr/bindings.lua`, skipping existing conflicting bindings, checking syntax via `luac -p` when available, and reloading Hyprland.
- **Documentation & Verification**:
  - Added the shortcut hint (`bar.shortcutHint`) in the bar icon tooltip, updated `README.md`, and added idempotency/conflict/unbind coverage in `tests/install_scripts.sh`.

---

## Architecture Refactor: Workspace Isolation (Completed Except Navigation)

The application now builds as a Cargo workspace while retaining the single root
`operettui` binary:

- `operettui-core`: neutral domain models, typed config/session IDs, `VpnBackend`,
  boxed log streams, platform-neutral input, encapsulated `App` state, backend
  capability gating, and an import-filesystem port.
- `operettui-platform-linux`: OpenVPN 3 process execution, parsing, raw JSON DTOs,
  CLI flag mapping, and Linux process-to-core error conversion.
- `operettui-terminal`: Crossterm input mapping, Ratatui rendering, the Tokio
  runner, and the real import-filesystem implementation.
- `operettui-cli`: Clap arguments, headless presentation, stable public JSON DTOs,
  and Git/update operations.

The old root compatibility re-exports have been removed. Core has no Serde/JSON,
Tokio, Crossterm, Ratatui, OpenVPN CLI/D-Bus, or direct filesystem-discovery
dependency. Linux, macOS, and Windows checks run in CI; Unix-specific integration
tests are gated appropriately.

**Deferred:** versioned TOML keybindings, generated navigation help from a binding
registry, and `notify` hot reload (Phase 5 of `ARCHITECTURE_REFACTOR_PLAN.md`).
The current fixed keybindings remain unchanged.

Actual OpenVPN Connect and OpenVPN Community backends remain future work; no empty
macOS/Windows placeholder crates were added.

See [CLI-First Multi-Version Architecture Plan](CLI_FIRST_ARCHITECTURE_PLAN.md)
for the updated architectural blueprint that centers the project around a
multi-version `operettui` CLI with persistent target/binary selection, keeps
the Omarchy Shell plugin strictly on top of that CLI, and decouples the TUI
from `crates/core`.

---

## Phase B: Cross-Platform Core, macOS & Windows Backends (Next)

### Milestone B1 — Cross-Platform Compilation & 3-OS CI Matrix
1. **Fix non-Unix signal handling in `src/app/runner.rs`**:
   - Add `#[cfg(not(unix))] let mut sigterm = ();` alongside the existing `#[cfg(unix)]` branch so Windows builds compile without errors.
2. **Suppress Windows subprocess console flashes**:
   - Apply `Command::creation_flags(0x0800_0000)` (`CREATE_NO_WINDOW`) under `#[cfg(windows)]` when spawning background CLI commands.
3. **Portable integration tests**:
   - Replace Unix-only `PermissionsExt` + `/bin/sh` mock scripts in `tests/cli_integration.rs` with cross-platform test doubles (`#[cfg(unix)]` `.sh` / `#[cfg(windows)]` `.cmd` or a compiled mock binary).
4. **3-OS GitHub Actions Matrix**:
   - Expand `.github/workflows/ci.yml` to build, `clippy`, and `test` on `ubuntu-latest`, `macos-latest`, and `windows-latest`.

### Milestone B2 — Backend Selection, Discovery & Capability Adaptation
1. Add `--backend <auto|openvpn3-linux|openvpn-connect|openvpn-community>` to `Cli`:
   - `auto`: Linux → `openvpn3-linux`; macOS/Windows → `openvpn-connect` (falling back to `openvpn-community` if Connect is absent and `openvpn` is found).
2. Add platform-aware default binary resolution when `--openvpn3-bin` is omitted:
   - **Linux**: `openvpn3` on `PATH`
   - **macOS**: `/Applications/OpenVPN Connect/OpenVPN Connect.app/Contents/MacOS/OpenVPN Connect` and `/Applications/OpenVPN Connect.app/Contents/MacOS/OpenVPN Connect`
   - **Windows**: `%ProgramFiles%\OpenVPN Connect\OpenVPNConnect.exe` (and `%ProgramFiles(x86)%` fallback)
3. Update `App` and Ratatui widgets (`src/app/mod.rs`, `src/ui/widgets.rs`) to inspect `BackendCapabilities`:
   - Disable/hide `p` (pause/resume) and `R` (restart) when unsupported (`capabilities.pause_resume == false` / `capabilities.restart == false`).
   - Display clear unavailable notices when per-session stats or multi-session views are not provided by the active backend.

### Milestone B3 — Primary macOS & Windows Backend: OpenVPN Connect v3
Create `src/openvpn3/connect_backend.rs`, `src/openvpn3/connect_parser.rs`, and `src/openvpn3/log_tailer.rs`:
- **`list_configs()`**: Execute `<OpenVPN Connect> --list-profiles`, parse JSON (`id`, `name`, `host`, `type`, `username`, `serverOverride`) into `ConfigProfile`.
- **`import_config()` / `remove_config()` (Milestone A3 cross-platform)**: Map `import_config` to `--import-profile=<path> --name=<name>` (`import_config: true`, `remove_config: false` since Connect CLI does not expose profile removal).
- **`start_session(profile_id)` / `manage_session(_, Disconnect)`**: Invoke `--connect-shortcut=<id>` (with `--minimize`) and `--disconnect-shortcut`.
- **`list_sessions()`**: Derive active session status from recent OpenVPN Connect log state lines (`CONNECTED`, `DISCONNECTED`, `RECONNECTING`, `AUTH_FAILED`) cross-checked with OS tunnel interfaces (`utun*` on macOS, Wintun/TAP/DCO adapters on Windows).
- **`stream_logs()`**: Cross-platform async `tokio::fs` tailer watching `~/Library/Application Support/OpenVPN Connect/log/` (macOS) or `%APPDATA%\OpenVPN Connect\log\` (Windows), handling rotation and truncation.
- **Optional Windows service mode**: Support `ovpnconnector.exe` (`install`, `start`, `stop`, `set-config`) for elevated headless Windows deployments.

### Milestone B4 — Fallback macOS & Windows Backend: OpenVPN Community (`--management`)
Create `src/openvpn3/community_backend.rs`:
- Discover `.ovpn` profiles in a configured profile directory (e.g., `~/.config/operettui/profiles` or `%USERPROFILE%\OpenVPN\config`) and spawn `openvpn`/`openvpn.exe` with `--management <addr> <port>` (or Unix socket on macOS) and `--management-hold` / `--management-query-passwords`.
- **Profile management (Milestone A3 cross-platform)**: `import_config` validates and copies `.ovpn` profiles into the managed directory with restricted permissions (`import_config: true`, `remove_config: true`).
- Speak the OpenVPN management protocol over TCP/Unix stream to support:
  - Real-time `state` polling (`CONNECTED`, `RECONNECTING`, `AUTH`, `EXITING`)
  - Live `bytecount <n>` throughput updates (feeding `SessionStats`)
  - Real-time `log on` streaming into `LogStream`
  - Clean `signal SIGTERM` / `SIGHUP` disconnect & restart lifecycle control

### Milestone B5 — Cross-Platform OpenVPN Installation Scripts & Distribution
Create companion dependency setup scripts `scripts/install-openvpn.sh` (Linux & macOS) and `scripts/install-openvpn.ps1` (Windows), integrate them with `./install.sh --install-deps`, and ship prebuilt release archives so end users do not need a Rust toolchain or heavy GUI OpenVPN bundles:
- **Prefer CLI-Only / Headless OpenVPN Installations Where Supported**:
  - **Linux**: Detect package manager (`pacman`, `apt`, `dnf`, `zypper`) and install the headless `openvpn3` / `openvpn3-linux` CLI + D-Bus service packages from official OpenVPN 3 repositories without desktop NetworkManager GUI plugins, then verify `openvpn3 version` and `net.openvpn.v3.*` D-Bus readiness.
  - **macOS (`darwin`)**: Prefer CLI-only **Homebrew `openvpn`** (`brew install openvpn`, consumed by Milestone B4 `community_backend.rs`) across Apple Silicon (`/opt/homebrew/opt/openvpn/sbin/openvpn`) and Intel (`/usr/local/opt/openvpn/sbin/openvpn`), avoiding the GUI **OpenVPN Connect** `.dmg` bundle (`--cask openvpn-connect`) unless explicitly requested via `--connect` for Milestone B3 CLI features.
  - **Windows (`windows`)**: Prefer quiet CLI/service installation via `winget`, `choco`, or MSI properties:
    - **Community CLI + Service (default)**: Install `OpenVPNTechnologies.OpenVPN` silently with `ADDLOCAL` excluding `OpenVPN.GUI`, keeping `openvpn.exe`, `openvpnserv2.exe`, and `Wintun`/`TAP` drivers only.
    - **OpenVPN Connect v3 (optional `--connect`)**: Silent install of `OpenVPNTechnologies.OpenVPNConnect` exposing `OpenVPNConnect.exe` CLI and `ovpnconnector.exe` service without requiring interactive GUI onboarding.
- **Prebuilt Release Binaries for `install.sh` / PowerShell Installer**:
  - Publish tagged GitHub Release archives (`x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-apple-darwin`, `aarch64-apple-darwin`, `x86_64-pc-windows-msvc`) so remote installers can download verified prebuilt binaries first and fall back to `cargo build --release` when building from source.
- **Verification**:
  - Add `--dry-run` mode on `scripts/install-openvpn.sh` and `scripts/install-openvpn.ps1`, CI shell/PowerShell linting, and post-install `operettui` backend discovery checks.
