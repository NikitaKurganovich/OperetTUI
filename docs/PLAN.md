# OperetTUI Roadmap: Cross-Platform Support & Omarchy Shell Extension

This document captures the architectural decisions and milestone roadmap for **OperetTUI**.

## Confirmed Architectural Decisions

1. **Prioritize Omarchy Shell integration first**, powered by a headless `operettui` CLI bridge (`status --json`, `connect`, `disconnect`, `pause`, `resume`, `restart`) so QML/JS avoids duplicating `openvpn3` parsing logic.
2. **Single-repository packaging**: Root `manifest.json` declares `"entryPoints": { "barWidget": "extensions/omarchy-shell/Panel.qml" }` without symlinks, allowing both direct installation via `omarchy plugin add <git-url> --enable` and local developer installation via `extensions/omarchy-shell/install.sh`.
3. **Backend support grows through verified adapters.** OpenVPN 3 Linux is
   the current production backend. OpenVPN Community needs a runtime ownership
   proof, and OpenVPN Connect needs platform-specific automation validation.
   The [CLI-first plan](CLI_FIRST_ARCHITECTURE_PLAN.md) defines acceptance
   criteria before either is offered as a configurable backend.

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

## Architecture foundation in PR #4

The workspace keeps one root `operettui` executable.

- `operettui-core` owns VPN models, the `VpnBackend` interface, and
  `VpnService` for shared operations, capability enforcement, target lookup,
  and independent status observations.
- `operettui-backend-openvpn3` implements the OpenVPN 3 Linux process and
  parser behavior.
- `operettui-cli` owns Clap commands, presentation, external JSON DTOs, and
  update operations.
- `operettui-tui` owns all TUI state, input, filesystem completion, rendering,
  and runtime behavior. The default-enabled `tui` Cargo feature includes it.

The Omarchy plugin remains a CLI client. It preserves opaque identifiers and
uses inventory availability when deciding whether actions are safe to offer.
Rust builds and tests run on Linux, macOS and Windows. Actual VPN behavior is
currently supported through OpenVPN 3 Linux.

## Next delivery steps

The [CLI-first architecture plan](CLI_FIRST_ARCHITECTURE_PLAN.md) is the current
source for architecture and rollout order.

1. **Completed (PR #5):** Implemented one active backend in OperetTUI config
   and `operettui backend show|use`. All clients use the configured backend.
   Verified selection-scoped machine actions with colliding IDs through the
   Omarchy contract tests.
2. **Completed (Step 2):** Added observed OpenVPN 3 Linux capability detection
   and sanitized `v20`, `v21`, and `v27.2` upstream-format fixtures (plus a live read-only
   smoke test for `OpenVPN3/Linux v27.2` on Linux), confirmed-flag read-only
   fallbacks with no mutation replay, granular capabilities (`log_history`,
   `import_tags`, `import_ephemeral`), bounded per-session stats concurrency,
   finite read commands (`configs`, `config list|ls`, `sessions`, `stats`), and
   `logs --follow` with explicit NDJSON, `stderr` error envelope, and exit-code
   (`0`/`1`/`130`/`143`) contracts.
3. Prove OpenVPN Community lifecycle ownership and concurrent logs/control,
   authentication, profile references, and privilege requirements. Then add a
   production adapter with only its verified operations.
4. Investigate OpenVPN Connect automation and platform-specific observation and
   control. Distribute additional platform binaries after real-backend tests
   establish their support.
5. Add optional CLI-only installer/update handling when installation profiles
   can be preserved across upgrades. Defaults continue to install the TUI.

The earlier roadmap assumed fixed OpenVPN Connect command behavior and
independent Community management connections. Those assumptions are replaced
by the feasibility and lifecycle tests in the current plan.

## Deferred TUI navigation

Versioned TOML keybindings, help generated from a binding registry, and
last-known-good hot reload belong in the TUI. The historical
[workspace plan](ARCHITECTURE_REFACTOR_PLAN.md) retains the navigation proposal.
Fixed keybindings stay active until that work lands.
