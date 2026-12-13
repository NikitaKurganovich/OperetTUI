# CLI-First Multi-Version Architecture Plan

**Status:** Proposed (builds on PR #4 workspace isolation)

**Date:** 2026-12-13

## 1. Purpose and Three-Layer Target

Reshape OperetTUI around a **CLI-first, multi-version OpenVPN architecture** with three strict layers:

1. **Layer 1 — `operettui` CLI:** A friendly, uniform command-line wrapper and alias layer over OpenVPN CLIs that supports multiple OpenVPN flavors and release versions, and can be persistently pointed to a specific OpenVPN binary or named target.
2. **Layer 2 — Omarchy Shell plugin:** Stays strictly on top of the `operettui` CLI (`--json` subprocesses), inheriting the configured OpenVPN target automatically and adapting its controls to reported backend capabilities.
3. **Layer 3 — TUI app:** Sits cleanly on top of the shared VPN core/service (or optionally on top of the `operettui` CLI) rather than owning `crates/core`, with support for feature-gated CLI-only builds.

---

## 2. Why Reshape Instead of Starting Over (Baseline Assessment)

### 2.1 Existing asset assessment on `main` (`dc5f79e`)

On `main` (`dc5f79e`, ~11k LOC across Rust, QML/JS, shell, and tests), roughly **80–85% of the codebase is directly reusable**:

| Component | Approx. LOC (`main`) | Reuse value | Notes |
| --- | ---: | --- | --- |
| Omarchy Shell plugin (`manifest.json`, `extensions/omarchy-shell/*`) | ~2,780 | ~95% | Already strictly CLI-backed via `Service.qml` + `Model.js`; XSS-tested and capability-aware. |
| Ratatui TUI (`src/app/`, `src/ui/`) | ~3,120 | ~85–90% | 4-quadrant UI, throughput math, live log stream viewer, confirmation & `.ovpn` import modals. |
| Installers, updater & test suites (`install.sh`, `src/update.rs`, `build.rs`, `tests/`) | ~2,480 | ~85–90% | Atomic upgrades, Hyprland shortcut injection, `git ls-remote` self-update, fake-CLI test harness. |
| `openvpn3` adapter & parsers (`src/openvpn3/*`) | ~1,335 | ~85% | Real-fixture-tested JSON/text/import/log parsers, timeouts, `kill_on_drop`, arg validation. |
| CLI & headless orchestration (`src/cli.rs`, `src/headless.rs`, `src/main.rs`) | ~1,240 | ~65% | Needs generic backend selection, persistent pointer config, capability checks, and missing commands. |

Rebuilding from scratch would still require implementing 100% of the new multi-version/config machinery while rewriting ~8,500+ LOC of battle-tested UI, QML, parser, and installer logic. Adjusting the existing codebase is substantially faster and lower risk.

### 2.2 What PR #4 (`feat/architecture-refactor`) already solved vs. what remains misaligned

PR #4 (`d9a5f4c`) solved critical isolation prerequisites that we **keep**:

- Neutral `VpnBackend` trait and boxed `LogStream` in `crates/core/src/backend.rs`.
- Opaque `ConfigId` / `SessionId` newtypes and `ActionOutcome` in `crates/core/src/domain.rs`.
- Raw `openvpn3` wire DTO extraction in `crates/platform-linux/src/dto.rs`.
- Stable public CLI JSON DTOs in `crates/cli/src/output.rs` (preserving `path` and uppercase `BYTES_IN`-style keys).
- Encapsulated `App` state invariants and capability gating in `App` + `ui/widgets.rs`.
- Non-Unix `sigterm` compile fix, `#[cfg(unix)]` test gating, and 3-OS GitHub Actions CI.

However, PR #4 remains **TUI-centric** and does not yet deliver Requirement 1:

1. **`crates/core` is mostly TUI state, not a lean VPN core:** Of 2,745 LOC in `crates/core/src/`, **2,361 LOC** (`app/mod.rs`, `app/action.rs`, `input.rs`, `ports.rs`) belong exclusively to the TUI, while only **384 LOC** (`domain.rs`, `backend.rs`, `error.rs`) define the VPN domain and backend port. Neither `crates/cli` nor `crates/platform-linux` imports `operettui_core::{app, input, ports}`.
2. **Wrong adapter taxonomy:** `crates/platform-linux` conflates the OS with one VPN CLI flavor (`openvpn3`). A Linux user can switch between different `openvpn3` releases and `openvpn` 2.x Community on the same machine.
3. **Hardcoded single backend and missing CLI wrapper features:**
   - `crates/cli/src/cli.rs` and `src/main.rs` still construct `CliBackend::new(cli.openvpn3_bin)` unconditionally.
   - No persistent config/pointer (`~/.config/operettui/config.toml`) or `backend` management subcommands exist.
   - `crates/cli/src/headless.rs` does not validate `BackendCapabilities` before executing `pause`, `resume`, `restart`, or `config` operations, and lacks `logs`, `configs`, `sessions`, `stats`, and `backend` commands.
   - `crates/cli/src/error.rs` still hardcodes `"openvpn3 binary not found"` and `"pass the full D-Bus path"`.
4. **Always-linked TUI dependencies:** Root `Cargo.toml` unconditionally links `operettui-terminal` (`ratatui`, `crossterm`) into every build of `operettui`.

---

## 3. Target Three-Layer Workspace Architecture

### 3.1 Workspace layout

Keep the root package named `operettui` so `cargo build --release`, `install.sh`, `operettui update`, and Omarchy's `operettuiBin` setting continue to produce and invoke the `operettui` binary seamlessly.

```mermaid
flowchart TD
    Root["Root Package operettui - Cargo.toml, src/main.rs, tests/"]

    Root --> Core["crates/core - operettui-core"]
    Core --> Domain["domain.rs - ConfigId, SessionId, ConfigProfile, Session, Stats, Capabilities"]
    Core --> BackendPort["backend.rs - VpnBackend, BackendDescriptor, ProbedBackend, LogStream"]
    Core --> Service["service.rs - VpnService: target resolution, capability checks, status"]
    Core --> ConfigModel["config.rs - OperettuiConfig, TargetSpec, resolution precedence"]
    Core --> CoreErr["error.rs - Neutral core and UnsupportedCapability errors"]

    Root --> B3["crates/backend-openvpn3 - operettui-backend-openvpn3"]
    B3 --> B3Impl["cli_backend.rs, parser.rs, dto.rs, probe.rs, error.rs"]

    Root --> B2["crates/backend-openvpn2 - operettui-backend-openvpn2"]
    B2 --> B2Impl["backend.rs, management.rs, profile_store.rs, parser.rs, error.rs"]

    Root --> Cli["crates/cli - operettui-cli"]
    Cli --> CliModules["cli.rs, config_io.rs, registry.rs, headless.rs, output.rs, update.rs, build.rs"]

    Root -. "default feature tui" .-> Tui["crates/tui - operettui-tui"]
    Tui --> TuiModules["app/, input.rs, ports.rs, paths.rs, runner.rs, ui/"]

    Omarchy["Layer 2: manifest.json + extensions/omarchy-shell/"] -. "subprocesses operettui --json" .-> Root
```

*(Future sibling backend crates such as `crates/backend-connect` for OpenVPN Connect v3 on macOS/Windows plug in alongside `backend-openvpn3` and `backend-openvpn2` when implemented; do not add empty placeholder crates before real code exists.)*

### 3.2 Strict dependency direction

```mermaid
flowchart LR
    Root["operettui binary - Composition root"]
    Cli["operettui-cli"]
    Tui["operettui-tui - optional feature"]
    B3["operettui-backend-openvpn3"]
    B2["operettui-backend-openvpn2"]
    Core["operettui-core"]

    B3 --> Core
    B2 --> Core
    Tui --> Core
    Cli --> Core
    Cli --> B3
    Cli --> B2

    Root --> Cli
    Root -. "feature tui" .-> Tui
```

Enforced crate-boundary rules:

1. **`operettui-core` depends on no other workspace crate.** It contains zero `ratatui`, `crossterm`, `clap`, `serde_json`, `tokio::process`, or OpenVPN wire/CLI types.
2. **Backend crates (`backend-openvpn3`, `backend-openvpn2`, future `backend-connect`) depend only on `operettui-core`.** They never import `cli` or `tui`.
3. **`operettui-tui` depends only on `operettui-core`** (plus terminal/async crates `ratatui`, `crossterm`, `tokio`). It never depends directly on `backend-openvpn3`, `backend-openvpn2`, or `operettui-cli`.
4. **`operettui-cli` depends on `operettui-core` and backend adapters** (or a `BackendFactory` trait provided by the composition root) so `operettui backend list` / `show` / `use` and all CLI subcommands can probe and instantiate any selected OpenVPN backend. It must **never** depend on `operettui-tui`.
5. **Root `operettui` (`Cargo.toml`, `src/main.rs`)** wires CLI + backend registry + optional `tui = ["dep:operettui-tui"]` feature (enabled by default). Building with `cargo build --no-default-features` yields a lean CLI-only binary free of `ratatui` and `crossterm`. An optional `operettui-tui` bin target can also be exposed from the root or `crates/tui` without duplicating logic.

### 3.3 Core `VpnService` seam (`crates/core/src/service.rs`)

Move target resolution, status aggregation, and **capability enforcement** out of `crates/cli/src/headless.rs` into a shared `VpnService` in `operettui-core`:

- `VpnService::new(backend: Arc<dyn VpnBackend>)` (optionally constructed alongside probed metadata `ProbedBackend { kind, binary, version, capabilities }`).
- Owns `status(include_stats: bool) -> Result<StatusSnapshot>`.
- Owns `resolve_config_id(target: &str) -> Result<ConfigId>` and `resolve_session_id(target: &str) -> Result<SessionId>` (comparing opaque IDs, names, and tunnel interfaces — never D-Bus prefixes).
- Enforces `BackendCapabilities` **before** calling `manage_session`, `stream_logs`, `session_stats`, `import_config`, `remove_config`, or `rename_config`, returning a structured `CoreError::UnsupportedCapability { backend, capability, action }` error.
- Both `crates/cli` (headless commands) and `crates/tui` (`runner.rs`) invoke `VpnService` so capability checks, resolution semantics, and status math never diverge.

---

## 4. Layer 1 Design — Friendly Multi-Version OpenVPN CLI

### 4.1 Persistent Configuration & Target Pointer (`~/.config/operettui/config.toml`)

Users can point `operettui` to a specific OpenVPN CLI flavor, path, or version once and have CLI invocations, Omarchy Shell, and the TUI all respect it automatically.

- **Default config path:** `${XDG_CONFIG_HOME:-$HOME/.config}/operettui/config.toml` (platform config dir on macOS/Windows), overridable via `--config <PATH>` or `OPERETTUI_CONFIG`.
- **Missing config file:** Treated as defaults (`backend = "auto"`, no explicit binary override).
- **TOML schema (versioned):**

```toml
version = 1

# Active selector: "auto", a built-in backend kind ("openvpn3" | "openvpn2" | "openvpn-connect"),
# or the name of a user-defined [targets.<name>] entry.
active = "auto"

# Optional overrides applied when active refers directly to a built-in backend kind:
# binary = "/usr/local/bin/openvpn3"
# profile_dir = "~/.config/operettui/profiles"

# Optional named OpenVPN installations / versions for fast switching:
[targets.ovpn3-system]
backend = "openvpn3"
binary = "/usr/bin/openvpn3"

[targets.ovpn3-legacy]
backend = "openvpn3"
binary = "/opt/openvpn3-21/bin/openvpn3"

[targets.ovpn2-local]
backend = "openvpn2"
binary = "/usr/bin/openvpn"
profile_dir = "~/.config/operettui/profiles"
# Optional command prefix (e.g. ["sudo", "-n"] or ["doas"]) when TUN setup requires privilege elevation:
# launch_prefix = ["sudo", "-n"]
```

- **Target resolution precedence (highest to lowest):**
  1. Explicit CLI flags: `--target <NAME>`, `--backend <KIND>`, `--openvpn-bin <PATH>` (and legacy alias `--openvpn3-bin <PATH>`).
  2. Environment variables: `OPERETTUI_TARGET`, `OPERETTUI_BACKEND`, `OPERETTUI_OPENVPN_BIN` (and legacy alias `OPENVPN3_BIN`).
  3. Active target / overrides in `config.toml`.
  4. Auto-detection on `PATH` (and standard platform locations).

> **Rule for `--openvpn-bin` without `--backend`:** If the user passes `--openvpn-bin /path/to/bin` (or `--openvpn3-bin`) without `--backend`, probe the binary (`--version` / `version`) to infer `openvpn3` vs. `openvpn2` vs. `openvpn-connect` when possible, defaulting legacy `--openvpn3-bin` to `openvpn3` if probing is inconclusive.

### 4.2 Backend Registry, Auto-Detection & Version Probing

Define neutral metadata in `operettui-core`:

- `BackendKind`: `OpenVpn3`, `OpenVpn2`, `OpenVpnConnect` (serialized stably as `"openvpn3"`, `"openvpn2"`, `"openvpn-connect"`).
- `BackendVersion`: raw string plus optional parsed `(major, minor, patch)` semver-like tuple for capability/parser selection.
- `ProbedBackend`: `{ kind: BackendKind, binary: PathBuf, version: Option<String>, capabilities: BackendCapabilities, available: bool, note: Option<String> }`.

**Auto-detection order (`backend = "auto"`):**
- **Linux:** prefer `openvpn3` if found on `PATH` (and D-Bus/binary responsive), otherwise fall back to `openvpn` (`openvpn2`).
- **macOS / Windows:** probe `OpenVPN Connect` first, falling back to `openvpn` (`openvpn2`) as documented in [docs/PLAN.md](PLAN.md).

#### A. OpenVPN 3 Adapter (`crates/backend-openvpn3`)

Supports multiple `openvpn3-linux` CLI versions by probing `openvpn3 version` (cached per backend instance) and checking feature support rather than assuming the newest CLI surface:

| Capability / Operation | Modern `openvpn3` | Legacy / Restricted `openvpn3` Fallback |
| --- | --- | --- |
| `list_configs` | `configs-list --json` | Detect `--json` rejection / non-JSON output; fall back to `configs-list` text parser. |
| `session_stats` | `session-stats --json --path <id>` | Fall back to `session-stats --path <id>` text key-value parser; mark `session_stats = false` if unavailable. |
| `import_config` | `config-import --config ... [--name ...] [--persistent] [--tag ...]` | Omit `--tag` (or report clear unsupported error if tags were passed) when CLI lacks `--tag`. |
| `rename_config` | `config-manage --path <id> --rename <name>` | Probe `--help` / version; set `manage_config = false` if `config-manage --rename` is absent. |
| `start_session` / `manage_session` / `stream_logs` | `session-start`, `session-manage`, `log --session-path ... --log-level ...` | Adapt `--path` vs `--session-path` flag differences by probed version where needed. |

Retain all existing security/correctness guarantees from `cli_backend.rs`: leading `-` argument rejection (`validate_cli_arg`), `./` prefixing for paths starting with `-`, timeouts, and `CliLogStream` `kill_on_drop(true)`.

#### B. OpenVPN 2.x Community Adapter (`crates/backend-openvpn2`)

Implements `VpnBackend` over standard `openvpn` 2.5 / 2.6+ binaries:

- **Version probing:** `openvpn --version` → parse `OpenVPN 2.x.y ...` and validate binary availability.
- **Profile store (`profile_dir`, default `~/.config/operettui/profiles`):**
  - `list_configs()`: enumerate `*.ovpn` / `*.conf` files sorted by stem; opaque `ConfigId` is the canonical profile identifier/filename.
  - `import_config()`: validate file readability, expand `~`, copy into `profile_dir` with restrictive permissions (`0600` on Unix), handle name conflicts deterministically.
  - `remove_config()` / `rename_config()`: remove or rename managed `.ovpn` file (rejecting path traversal or invalid names).
- **Session management via `--management` interface:**
  - Spawn `openvpn --config <file> --management <socket_or_host> <port> [--management-hold] [--management-query-passwords] ...` (optionally prefixed with `launch_prefix` when TUN creation requires elevation).
  - Runtime metadata + Unix domain sockets stored under `${XDG_RUNTIME_DIR:-/tmp}/operettui/sessions/<id>.json` & `<id>.sock` (or loopback TCP `127.0.0.1:<ephemeral_port>` with management password token on Windows).
  - Map management protocol commands to `VpnBackend`:
    - `list_sessions()`: probe active PIDs + query `state` over each live management socket; auto-clean stale socket/metadata files for exited processes.
    - `session_stats()`: query `status` / `bytecount` counters into `SessionStats`.
    - `stream_logs()`: open management connection and issue `log on` into `LogStream`, classifying log lines into `LogLevel`.
    - `manage_session(Disconnect | Restart)`: send `signal SIGTERM` or `signal SIGHUP` cleanly.
- **Capabilities:**
  - `pause_resume: false` (OpenVPN 2.x has no `openvpn3`-style session pause/resume)
  - `restart: true`
  - `session_stats: true`
  - `multi_session: true`
  - `live_logs: true`
  - `import_config: true`, `remove_config: true`, `manage_config: true`

### 4.3 Friendly CLI Subcommand Surface (`crates/cli`)

Preserve every existing subcommand and flag contract while expanding into a complete CLI wrapper:

| Command | Aliases | Purpose & Behavior |
| --- | --- | --- |
| `operettui` | `operettui tui` | Launches interactive TUI when built with `tui` feature (CLI-only builds print usage + note when invoked without subcommand, or error cleanly on `tui`). |
| `operettui status [--json] [--no-stats]` | `st`, `ls` | Full backend version, capabilities, configs, active sessions, and stats snapshot. |
| `operettui configs [--json]` | `config list` | List known VPN configuration profiles. |
| `operettui sessions [--json]` | `ps` | List active VPN sessions with status, device, endpoint, and PID. |
| `operettui stats <target> [--json]` | — | Query single-session traffic & health metrics (`SessionStats`). |
| `operettui logs <target> [--follow] [--level <0..=6>] [--lines <N>] [--json]` | — | Stream or snapshot live logs for a session (exposes `VpnBackend::stream_logs` directly to CLI users). |
| `operettui connect <target> [--json]` | `up` | Start a session from profile name or ID. |
| `operettui disconnect <target> [--json]` | `down` | Disconnect a session by ID, profile name, or tunnel device. |
| `operettui pause <target> [--json]` | — | Pause a session (capability-gated; returns clear error on `openvpn2`). |
| `operettui resume <target> [--json]` | — | Resume a paused session (capability-gated). |
| `operettui restart <target> [--json]` | — | Restart an active session (capability-gated). |
| `operettui config list\|import\|remove\|rename ...` | — | Profile management (`import` supports `--name`, `--ephemeral`, `--tag`, `--json`). |
| `operettui backend list [--json]` | — | Probe and list available OpenVPN backends/versions and named `[targets.*]`. |
| `operettui backend show [--json]` | — | Print currently resolved backend kind, binary path, probed version, capabilities, and source (`cli`/`env`/`config`/`auto`). |
| `operettui backend use <kind-or-target> [--bin <PATH>] [--profile-dir <DIR>] [--json]` | — | Persist active backend/target selection into `config.toml` after validating availability (optional `--no-verify` if offline). |
| `operettui update [--check] [--force] [--with-omarchy] [--json]` | — | Self-check / self-upgrade from GitHub. |

**Global flags:**
- `--config <PATH>` (`OPERETTUI_CONFIG`)
- `--target <NAME>` (`OPERETTUI_TARGET`)
- `--backend <auto|openvpn3|openvpn2|openvpn-connect>` (`OPERETTUI_BACKEND`)
- `--openvpn-bin <PATH>` (`OPERETTUI_OPENVPN_BIN`) + hidden/legacy alias `--openvpn3-bin <PATH>` (`OPENVPN3_BIN`)
- `--refresh-ms <MS>`, `--log-level <0..=6>`

**Compatibility & Neutrality Rules:**
- Preserve public JSON field names in `crates/cli/src/output.rs`: `path` on configs/sessions, uppercase `BYTES_IN`… keys in `stats`, `capabilities` snake_case booleans, and `CommandOutcome { ok, action, target, message }`. Optional additive fields on `StatusSnapshot` (e.g. `binary`, `backend_version`) must be backwards-compatible for existing `Model.js` consumers.
- Replace backend-specific wording in `crates/cli/src/error.rs` (`"backend binary not found: ..."` instead of `"openvpn3 binary not found"`, `"pass the full ID"` instead of `"pass the full D-Bus path"`).

---

## 5. Layer 2 Design — Omarchy Shell Plugin on Top of CLI

The Omarchy plugin (`manifest.json` + `extensions/omarchy-shell/`) already uses `operettui` solely as a subprocess CLI (`Service.qml`) and needs only targeted polish to align with multi-version backends:

1. **Zero duplicate backend logic:** `Service.qml` continues calling `[resolvedBin, "status", "--json"]`, `[resolvedBin, "connect", ...]`, `[resolvedBin, "config", ...]`, etc. Because `operettui` reads `~/.config/operettui/config.toml`, switching backends via `operettui backend use ...` updates the Omarchy widget automatically with no plugin changes.
2. **Optional widget-level overrides in `manifest.json`:** Keep `operettuiBin` (`"operettui"`), and optionally add empty-by-default `backend` and `openvpnBin` settings passed as `--backend` / `--openvpn-bin` only when non-empty.
3. **Neutralize hardcoded `"OpenVPN 3"` copy:** Update `manifest.json`, `extensions/omarchy-shell/i18n/en.json`, and `extensions/omarchy-shell/Model.js` (`summarizeTooltip`) so labels refer neutrally to OpenVPN / OperetTUI (or display `vpn.backend` / `vpn.version` from `status --json`).
4. **Enforce `vpn.capabilities` in `Panel.qml`:**
   - Hide/disable Pause/Resume buttons and `p` shortcut when `!vpn.capabilities.pauseResume`.
   - Hide/disable Restart button and `R` shortcut when `!vpn.capabilities.restart`.
   - Hide/disable `+` import (`a` shortcut) when `!vpn.capabilities.importConfig` and remove (`x`/`Del`) when `!vpn.capabilities.removeConfig`.
   - Hide throughput stats rows when `!vpn.capabilities.sessionStats`.
5. **TUI Launcher:** `Service.qml::openTui()` keeps invoking `["omarchy-launch-or-focus-tui", root.resolvedBin]` (which launches TUI via bare `operettui`, or `operettui tui` if overridden).

---

## 6. Layer 3 Design — TUI App on Top of Layer 0/1

`crates/tui` (`operettui-tui`, renamed from `crates/terminal`) owns everything interactive: `app/` (`App`, `ConfirmAction`, `ImportModal`, `FocusPane`), `input.rs`, `ports.rs` (`ImportPathPort`), `paths.rs` (`LocalImportPaths`), `runner.rs`, and `ui/`.

### 6.1 Primary mode: Shared `VpnService` + Feature-Gated Binary (Recommended)

- `crates/tui/src/runner.rs` receives a `VpnService` (resolved via the exact same `OperettuiConfig` + CLI flags + backend probe used by headless commands).
- **Benefits:** zero subprocess spawning / JSON parsing overhead on every 500ms–2s poll cycle, direct in-process `LogStream` streaming (especially important for OpenVPN 2 `--management` sockets), and shared capability/target logic.
- **Separation:** `crates/tui` depends **only** on `operettui-core`, never on backend crates or `operettui-cli`. Root `Cargo.toml` puts `operettui-tui` behind `default = ["tui"]` so CLI-only builds (`cargo install --no-default-features`) compile without `ratatui` or `crossterm`. An optional `operettui-tui` binary target can invoke the runner directly.

### 6.2 Optional strict-CLI mode: `CliProxyBackend`

Because `App` and `runner.rs` only talk to `VpnBackend` / `VpnService`, an optional `CliProxyBackend` can also be implemented inside `crates/tui` (or a thin adapter) that implements `VpnBackend` by spawning:

- `operettui status --json [--no-stats]`
- `operettui connect|disconnect|pause|resume|restart <id> --json`
- `operettui config import|remove|rename ... --json`
- `operettui logs <id> --follow --level <N> --json`

This enables a 100% standalone `operettui-tui` binary with zero OpenVPN backend dependencies if strict process isolation between TUI and CLI is ever desired.

### 6.3 TUI UX & Future Navigation Config

- Show the resolved backend name and probed version in the TUI header/footer (e.g., `openvpn3 v27.1` or `openvpn2 2.6.12`).
- Existing `BackendCapabilities` gating in `App` and `ui/widgets.rs` automatically hides unsupported actions/hints/help rows per backend.
- **Deferred TOML keybindings & hot reload** (Phase 5 of [ARCHITECTURE_REFACTOR_PLAN.md](ARCHITECTURE_REFACTOR_PLAN.md#L203-L282)) belong strictly inside `crates/tui` (or a future `crates/tui-config` crate depended on only by `crates/tui`) — never in `crates/core`.

---

## 7. Incremental Implementation Sequence

Execute as separately reviewable phases; every phase must end green on formatting, Clippy, Rust tests, Omarchy model tests, and installer scripts.

### Phase 0 — Baseline & Compatibility Fixtures

- Align with PR #4 (`feat/architecture-refactor`) or `main` + PR #4 commits.
- Capture JSON fixtures for `status --json`, `status --json --no-stats`, `connect`, `pause`, `config import/remove/rename`, and error outputs (`{"ok":false,"error":...}`).
- Verify baseline checks pass before structural changes.

### Phase 1 — Re-center Workspace Around Lean Core + `VpnService`

- Move `app/`, `input.rs`, and `ports.rs` out of `crates/core` into `crates/tui` (renaming `crates/terminal` → `crates/tui`).
- Rename `crates/platform-linux` → `crates/backend-openvpn3` (keeping room for sibling `backend-openvpn2` and future `backend-connect`).
- Add `crates/core/src/service.rs` (`VpnService`) with target resolution, status aggregation, and `CoreError::UnsupportedCapability` checks.
- Add `crates/core/src/config.rs` (neutral `OperettuiConfig`, `BackendKind`, `TargetSpec`, `ProbedBackend` models — no TOML/Serde crate required in `core` if config serialization lives in `crates/cli`, or use minimal traits/DTOs at the `cli` boundary).
- Gate `operettui-tui` in root `Cargo.toml` behind `default = ["tui"]` (`tui = ["dep:operettui-tui"]`).
- **Exit criterion:** `crates/core` has zero TUI/input/port code; `crates/tui` depends only on `crates/core`; `cargo check --no-default-features` compiles a CLI-only `operettui` with no `ratatui` or `crossterm`.

### Phase 2 — Persistent Config, Target Pointer & Backend Registry

- Add TOML config loader/writer in `crates/cli/src/config_io.rs` (`~/.config/operettui/config.toml`, `--config`, `OPERETTUI_CONFIG`).
- Add backend registry and binary probing in `crates/cli/src/registry.rs`.
- Add global flags `--target`, `--backend`, `--openvpn-bin` (keeping `--openvpn3-bin` / `OPENVPN3_BIN` aliases).
- Implement `operettui backend list`, `operettui backend show`, and `operettui backend use`.
- Neutralize `openvpn3`/D-Bus wording in `crates/cli/src/error.rs` and `headless.rs`.
- **Exit criterion:** Precedence (`CLI > env > config.toml > auto`) and persistent `backend use` work across headless CLI and TUI invocations, covered by unit and integration tests.

### Phase 3 — Complete Friendly CLI Alias Surface

- Add `operettui configs` (alias `config list`), `operettui sessions`, `operettui stats <target>`, `operettui logs <target> [--follow] [--level] [--lines] [--json]`, and `operettui tui`.
- Add Clap `visible_alias` shortcuts (`up` → `connect`, `down` → `disconnect`, `ls` → `status`, `ps` → `sessions`).
- Route all mutating/log/stats headless commands through `VpnService` so capability errors surface uniformly in text and `--json`.
- **Exit criterion:** Every capability exposed in TUI/Omarchy is reachable directly from `operettui` CLI with documented `--json` output.

### Phase 4 — OpenVPN 3 Version Probing & Legacy Fallbacks

- Implement `crates/backend-openvpn3/src/probe.rs` to probe `openvpn3 version` (and optional command capabilities) once per backend instance.
- Add text-table fallback parser for `configs-list` without `--json` and key-value fallback parser for `session-stats` without `--json`.
- Reflect missing `--rename` / `--tag` support in `BackendCapabilities` and argument building.
- **Exit criterion:** Fake-binary tests verify modern JSON `openvpn3`, legacy text-only `openvpn3`, and partial-capability `openvpn3` builds.

### Phase 5 — OpenVPN 2.x (`openvpn`) Backend

- Implement `crates/backend-openvpn2`:
  - `openvpn --version` probe + `profile_dir` config CRUD (`import`, `remove`, `rename`, `list`).
  - Session spawning with `--management` Unix socket (Unix) / loopback TCP (Windows) + runtime state metadata + stale-session cleanup.
  - Management protocol client for `state`, `bytecount`/`status`, `log on`, `signal SIGTERM`, and `signal SIGHUP`.
  - Optional `launch_prefix` support for environments requiring `sudo -n` / `doas` or wrapper binaries.
- Wire `openvpn2` into `crates/cli/src/registry.rs` (`auto` fallback on Linux when `openvpn3` is absent, explicit `--backend openvpn2` / `backend use openvpn2`).
- **Exit criterion:** Fake-`openvpn` (script + mock management server) integration tests pass for full lifecycle, live logs, stats, and `pause` rejection (`UnsupportedCapability`).

### Phase 6 — Omarchy Plugin, Docs, Installers & Portability Polish

- Neutralize `"OpenVPN 3"` strings in `manifest.json`, `extensions/omarchy-shell/i18n/en.json`, and `Model.js`.
- Enforce `vpn.capabilities` in `extensions/omarchy-shell/Panel.qml` for buttons and keyboard shortcuts; optionally add `backend` / `openvpnBin` widget settings.
- Add optional `--cli-only` flag to `install.sh` (building with `--no-default-features`) while preserving default full installation; ensure `operettui update` remains compatible.
- Update `README.md`, `docs/PLAN.md`, and `docs/CLI_FIRST_ARCHITECTURE_PLAN.md` status; verify 3-OS CI (`ubuntu-latest`, `macos-latest`, `windows-latest`).
- **Exit criterion:** Full workspace, CLI-only, Omarchy Node, and installer test suites pass across supported CI targets.

---

## 8. Migration Hazards & Compatibility Risks

1. **Omarchy JSON contract breakages:** `Model.js` and `Service.qml` depend on `path` (not `id`) and uppercase stats keys (`BYTES_IN`, `TUN_BYTES_IN`, etc.). Keep all field names stable in `crates/cli/src/output.rs` and verify with `node --test extensions/omarchy-shell/tests/model.test.mjs`.
2. **Existing flag & entrypoint compatibility:** Users and `omarchy-launch-or-focus-tui operettui` expect bare `operettui` to launch the TUI by default and `--openvpn3-bin` / `OPENVPN3_BIN` to keep working. Keep `tui` in Cargo `default` features and retain `--openvpn3-bin` as an alias.
3. **`--no-default-features` vs. workspace tests & `install.sh`:** Guard `#[cfg(feature = "tui")]` paths cleanly in `src/main.rs` and `tests/cli_integration.rs` so `cargo test --no-default-features` and `cargo test --workspace --all-targets` both compile cleanly.
4. **Build-script version metadata (`crates/cli/build.rs`):** `OPERETTUI_CLAP_VERSION`, `OPERETTUI_GIT_SHA`, and `OPERETTUI_GIT_DIRTY` are emitted in `crates/cli/build.rs` and consumed by `crates/cli/src/update.rs`. Keep that build script coupled to `crates/cli` rather than splitting version env vars across crates.
5. **OpenVPN 2.x privilege & socket lifecycle:** Starting `openvpn` on Linux typically requires `CAP_NET_ADMIN` or root. Design `backend-openvpn2` cleanly around `launch_prefix` / setuid wrappers, avoid storing plaintext credentials in world-readable files (`0600` for imported `.ovpn` files and runtime socket dirs `0700`), and clean up orphan sockets/PID files when a process dies unexpectedly.
6. **Duplicated service logic:** Never let `crates/cli/src/headless.rs` and `crates/tui/src/runner.rs` reimplement separate target resolution or capability checks — keep both thin over `operettui_core::service::VpnService`.

---

## 9. Test & Acceptance Checklist

### Architecture

- [ ] `crates/core` contains no TUI state (`app/`), terminal input (`input.rs`), or filesystem import ports (`ports.rs`).
- [ ] `cargo tree --workspace` shows `operettui-core` has zero workspace dependencies and `operettui-tui` has zero dependencies on `backend-*` or `cli`.
- [ ] `cargo check --no-default-features` builds `operettui` CLI without `ratatui` or `crossterm`.
- [ ] No empty placeholder crates exist for unimplemented backends.

### Layer 1 — Multi-Version CLI & Target Pointer

- [ ] Precedence order (`CLI flags > env > config.toml > auto`) is tested end-to-end.
- [ ] `operettui backend list|show|use` persists `~/.config/operettui/config.toml` atomically and validates targets.
- [ ] Legacy `--openvpn3-bin` and `OPENVPN3_BIN` continue to work alongside `--backend` and `--openvpn-bin`.
- [ ] `operettui configs`, `sessions`, `stats`, `logs [--follow]`, `connect`/`up`, `disconnect`/`down` work in text and `--json`.
- [ ] Unsupported backend actions (e.g., `pause` on `openvpn2`) fail cleanly via `VpnService` capability checks.
- [ ] `backend-openvpn3` passes tests against both modern JSON and legacy text-only mock `openvpn3` scripts.
- [ ] `backend-openvpn2` passes tests against mock `openvpn` + management socket lifecycle/stats/logs.

### Layer 2 & 3 — Omarchy Plugin & TUI

- [ ] Omarchy `Model.js` tests (`node --test extensions/omarchy-shell/tests/model.test.mjs`) pass without JSON regressions.
- [ ] Omarchy `Panel.qml` hides/disables controls not supported by `capabilities` and avoids hardcoded `"OpenVPN 3"` labels when using other backends.
- [ ] TUI header displays active backend + probed version and gates unsupported actions/help.
- [ ] Bare `operettui` and `operettui tui` launch the TUI using the same resolved target as CLI commands.

### Quality & CI

- [ ] `cargo fmt --all -- --check` passes.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes.
- [ ] `cargo test --workspace --all-targets` and `cargo test --no-default-features` pass.
- [ ] `bash -n install.sh extensions/omarchy-shell/install.sh` and `bash tests/install_scripts.sh` pass.
- [ ] 3-OS CI (`ubuntu-latest`, `macos-latest`, `windows-latest`) builds and tests green.
