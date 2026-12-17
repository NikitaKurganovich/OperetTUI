# Architecture Refactor Plan

**Status:** Phases 1–4 and the applicable Phase 6 cleanup are implemented. Phase 5 (TOML navigation and hot reload) is intentionally deferred; fixed keybindings remain active.

**Historical design.** The CLI-first review supersedes the workspace layout,
placement of `App`, and platform-based adapter taxonomy in this document.
TUI state and its import-path interface now live in `crates/tui`.
`crates/backend-openvpn3` identifies the implemented backend family, and both
clients execute through the shared core `VpnService`. Use
[the CLI-first plan](CLI_FIRST_ARCHITECTURE_PLAN.md) for current architecture,
backend selection contracts, and delivery order. The navigation design here
remains deferred TUI work and does not expand the VPN core.

**Date:** 2026-12-10

## 1. Purpose and confirmed decisions

Refactor OperetTUI into a Cargo workspace with an isolated core, adapter-side mappings, configurable navigation, and enforced application-state invariants.

The following decisions are confirmed:

1. Use a **Cargo workspace**, while retaining one final `operettui` binary.
2. Add explicit mappings between core domain models and external DTOs. Do not leak OpenVPN CLI, D-Bus, JSON, Tokio, Crossterm, or Ratatui types into core.
3. Keep dynamic async backend dispatch, but rename `OpenVpn3Backend` to **`VpnBackend`**.
4. Use **TOML** for keybindings. Start with keybindings rather than configurable pane layout. Support hot reload with validated, atomic, last-known-good updates.
5. Encapsulate `App` state and enforce its invariants through methods rather than public mutable fields.

Actual macOS and Windows backends are outside this refactor. Do not create empty placeholder crates for them; add sibling platform crates when real implementations exist.

## 2. Baseline and implementation prerequisite

The original review covered local `main` at `9bef61e`. During migration analysis, `origin/main` was found at `88bb3f9`, adding profile management, installer changes, and update support.

Before implementation:

1. Fast-forward or rebase the implementation branch onto the current `origin/main`.
2. Do not refactor the older local snapshot and merge later: the newer `src/app/mod.rs`, `src/headless.rs`, `src/openvpn3/cli_backend.rs`, and `src/update.rs` materially change the migration surface.
3. Run the unchanged baseline:

   ```bash
   cargo fmt --all -- --check
   cargo clippy --all-targets -- -D warnings
   cargo test --all-targets
   node --test extensions/omarchy-shell/tests/model.test.mjs
   tests/install_scripts.sh
   ```

4. Record the JSON output of `status`, `connect`, `pause`, `resume`, `restart`, `disconnect`, and all `config` subcommands against a fake backend. These are compatibility fixtures for the DTO work.

This plan includes migration notes for the newer profile-management and update code even though those files are not all present in the original reviewed commit.

## 3. Findings that drive the design

### 3.1 Core and port leaks

- `App` directly handles `crossterm::KeyEvent` in `src/app/mod.rs`.
- `LogStream` in `src/openvpn3/mod.rs` contains a Tokio channel receiver and `JoinHandle`.
- `src/headless.rs` knows OpenVPN 3 Linux D-Bus prefixes and special-cases `BinaryNotFound`.
- `SessionAction::as_flag()` in shared models returns OpenVPN CLI flags.
- Backend lifecycle methods return raw process-output strings.
- Shared models combine domain data, OpenVPN JSON field names, and headless output DTOs.

These are separate migrations. Renaming the trait or moving files alone will not isolate core.

### 3.2 Presentation and application logic are mixed

`execute_subcommand` accepts Clap `Commands` and returns formatted text or JSON. Reusable application operations should return domain results; Clap parsing and output formatting belong in the CLI adapter.

### 3.3 Capabilities are not consistently enforced

`BackendCapabilities` currently affects stats collection, but interactive actions and help do not consistently hide or disable unsupported pause, restart, log, import, remove, or rename operations. Backend capability state must reach `App` before additional platform backends are added.

### 3.4 Platform and CI gaps

- `src/app/runner.rs` declares `sigterm` only on Unix but references it unconditionally. Add the missing non-Unix `()` value before enabling Windows checks.
- `tests/cli_integration.rs` unconditionally uses `std::os::unix::fs::PermissionsExt` and shell scripts.
- CI currently runs only on Ubuntu. The existing tests are meaningful, but they cannot detect Windows compile failures.

### 3.5 Application invariants are externally mutable

Public `App` fields allow inconsistent selections, log ownership, modal state, and in-flight flags. The UI needs read access, while tests and the runner need controlled mutations; neither requires unrestricted public field mutation.

### 3.6 Filesystem behavior in the newest application state

The newer remote revision adds import-modal path expansion and filesystem completion inside application code. Strict isolation requires a core port for these operations or movement of completion into an adapter. Do not accidentally leave filesystem discovery in core while removing the more obvious CLI and terminal dependencies.

## 4. Target workspace

Keep the root package named `operettui` so existing `cargo build --release`, installer, and update workflows continue to produce the same binary.

```mermaid
flowchart TD
    Root["operettui root package<br/>Cargo.toml · src/main.rs · tests/"]

    Root -. contains .-> Core["crates/core"]
    Core --> Domain["domain/<br/>Neutral models and typed identifiers"]
    Core --> Backend["backend.rs<br/>VpnBackend and neutral LogStream"]
    Core --> App["app/<br/>State transitions and invariants"]
    Core --> Input["input.rs<br/>Core key events"]
    Core --> Navigation["navigation.rs<br/>Bindings, scopes, validation, help metadata"]
    Core --> Error["error.rs<br/>Neutral application/backend errors"]

    Root -. contains .-> Linux["crates/platform-linux"]
    Linux --> CliBackend["cli_backend.rs<br/>Tokio process implementation"]
    Linux --> Parser["parser.rs<br/>OpenVPN output parsing"]
    Linux --> LinuxDto["dto.rs<br/>Raw OpenVPN mappings"]

    Root -. contains .-> Terminal["crates/terminal"]
    Terminal --> TerminalInput["input.rs<br/>Crossterm to core input mapping"]
    Terminal --> Runner["runner.rs<br/>Tokio event loop and backend dispatch"]
    Terminal --> Ui["ui/<br/>Ratatui rendering only"]

    Root -. contains .-> Config["crates/config"]
    Config --> ConfigNavigation["navigation.rs<br/>TOML DTO to core KeyBindings"]
    Config --> Watcher["watcher.rs<br/>notify integration and reload events"]

    Root -. contains .-> Cli["crates/cli"]
    Cli --> CliArgs["cli.rs<br/>Clap arguments"]
    Cli --> Headless["headless.rs<br/>Command execution and presentation"]
    Cli --> Output["output.rs<br/>Public JSON/text DTOs and mappings"]
    Cli --> Update["update.rs<br/>Update implementation"]
```

### Required dependency direction

```mermaid
flowchart LR
    Root["Root binary<br/>Composition root"]
    Linux["platform-linux"]
    Config["config"]
    Terminal["terminal"]
    Cli["cli"]
    Core["core"]

    Linux --> Core
    Config --> Core
    Terminal --> Config
    Terminal --> Core
    Cli --> Core

    Root --> Linux
    Root --> Config
    Root --> Terminal
    Root --> Cli
```

Additional rules:

- `core` depends on none of the other workspace crates.
- `terminal` must not depend on `platform-linux`; backend selection belongs in the composition root.
- `cli` must not depend on `terminal`.
- `platform-linux` must not depend on `cli`, `terminal`, or `config`.
- `config` maps TOML into core navigation types but contains no terminal rendering.
- Put shared dependency versions and lints in the root workspace manifest. Every member opts into workspace lints.
- Temporary root re-exports are acceptable during the file move, but remove them before completion so they do not hide incorrect dependency direction.

## 5. Core interface and mappings

### 5.1 Neutral domain identifiers

Introduce `ConfigId` and `SessionId` newtypes with `as_str()`, `Display`, and the required ordering/hash traits. Do not derive Serde traits on them.

Use these IDs in:

- `ConfigProfile` and `Session`.
- `VpnBackend` methods.
- `BackendCommand` and `BackendEvent`.
- Selection and statistics maps in `App`.

The Linux adapter may represent an ID as a D-Bus path internally. Core must treat it only as an opaque backend-issued identifier. Headless target resolution compares domain IDs verbatim and resolves aliases through listings. A backend may recognize its own explicit IDs to bypass listing; `/net/openvpn/v3/...` prefix recognition belongs only in the Linux adapter.

### 5.2 `VpnBackend`

Retain `async_trait` and `Arc<dyn VpnBackend>`; dynamic dispatch is appropriate for runtime backend selection and is negligible beside IPC.

Use a platform-neutral stream:

```rust
pub type LogStream = Pin<Box<dyn Stream<Item = LogEntry> + Send + 'static>>;
```

The Linux adapter owns a concrete stream containing its Tokio receiver and task. Its `Drop` implementation retains the current abort/`kill_on_drop` behavior.

Return a typed `ActionOutcome` instead of raw `String` values from start/manage/remove/rename operations. Move user-facing message selection into the application or CLI presentation layer.

### 5.3 Errors

Split errors by layer:

- Core: neutral target, validation, backend-unavailable, backend-failure, and parsing categories.
- Linux: executable-not-found, command exit, timeout, stderr/stdout, and process I/O details, mapped to core errors at the port seam.
- CLI/update: Git, installer, HTTP/update, argument, and output-serialization errors.

Preserve current user-facing messages where practical, but do not retain CLI-specific variants in core merely to avoid updating tests.

### 5.4 DTO boundaries

| External shape | Owner | Mapping |
| --- | --- | --- |
| `openvpn3 configs-list --json` | Linux crate | Raw config/ACL DTO -> `ConfigProfile` |
| `openvpn3 sessions-list` text | Linux crate | Raw session block -> `Session`; raw status classification stays here |
| `openvpn3 session-stats --json` | Linux crate | Uppercase fields -> neutral `SessionStats` |
| `openvpn3 session-manage` flags | Linux crate | `SessionAction` -> CLI flag |
| `operettui status --json` | CLI crate | Core snapshot -> public output DTO |
| `CommandOutcome` JSON | CLI crate | Shared by headless and update code |
| TOML keybindings | Config crate | String keys/actions -> validated core registry |

Do not derive `Serialize` or `Deserialize` on core models. Preserve the existing public JSON names such as `path` and `BYTES_IN` in CLI DTOs even if core uses `id` and snake-case domain fields.

`SessionStats.extra` currently round-trips arbitrary OpenVPN JSON fields. Before removing it, check extension consumers. Preferred behavior is to document and test the supported metrics only. If unknown-field round-tripping is a compatibility requirement, enrich the CLI DTO in an adapter rather than reintroducing `serde_json::Value` into core.

## 6. Navigation configuration

### 6.1 Core model

Define platform-neutral `KeyCode`, `KeyEvent`, modifiers, `KeyChord`, `NavigationAction`, `BindingScope`, and `KeyBindings`.

`KeyBindings` owns:

- The default binding registry.
- Scope-aware key lookup.
- Duplicate and unknown-binding validation.
- Action descriptions and canonical key labels for footer/help rendering.
- Atomic replacement by a newly validated registry.

Crossterm release/repeat behavior is translated in the terminal crate. Preserve the import modal's control/alt checks when defining core modifiers; the newest code uses more than `CONTROL` alone.

### 6.2 TOML shape

Use versioned configuration with overrides merged into defaults:

```toml
version = 1

[bindings]
quit = ["q", "ctrl+c"]
help = ["?"]
next_pane = ["tab", "l", "right"]
previous_pane = ["backtab", "h", "left"]
focus_sessions = ["1"]
focus_stats = ["2"]
focus_configs = ["3"]
focus_logs = ["4"]
refresh = ["r"]
move_down = ["j", "down"]
move_up = ["k", "up"]
page_down = ["pagedown"]
page_up = ["pageup"]
jump_start = ["g", "home"]
jump_end = ["G", "end"]
start_config = ["enter", "s"]
import_config = ["a", "i"]
remove_config = ["x", "delete"]
pause_resume = ["p"]
restart = ["R"]
disconnect = ["d"]
toggle_follow = ["f"]
clear_logs = ["c"]

[confirmation]
confirm = ["y", "enter"]
cancel = ["n", "esc"]
```

Exact action names may follow Rust variant naming, but the file must be documented and stable.

Validation rules:

- Reject unsupported config versions, unknown actions, unknown keys, and empty binding lists where an action is mandatory.
- Reject duplicate chords within an overlapping scope. Allow intentional reuse only in disjoint scopes.
- Keep confirmation bindings separate from normal and text-input scopes.
- Keep `ctrl+c` as an emergency quit even if normal bindings are being edited.
- While text input is active, do not turn ordinary characters into global navigation actions. Only explicitly supported editing/cancel/control keys apply.
- Missing file: use defaults. Missing key in an existing file: inherit its default.

Add a global `--navigation-config <PATH>` option. Use the platform configuration directory for the default path, with an explicit override for tests.

### 6.3 Hot reload

Use `notify` in the config crate:

1. Parse and validate into a temporary `KeyBindings`.
2. Replace the application's registry only after complete success.
3. On any error, retain the previous registry and show a non-destructive error toast/log message.
4. Watch the parent directory so atomic editor rename/replace works.
5. Debounce duplicate filesystem events.
6. Handle a missing initial file and later file creation.
7. Drop/shut down the watcher cleanly with the terminal runner.

Generate footer hints and the help overlay from the active registry. Do not leave a second hard-coded key list in `ui/widgets.rs`.

## 7. `App` invariants and interface

Make fields private and expose focused read-only getters or a render snapshot. Public mutations should be named operations, not field assignments.

Enforce at least these invariants:

- `selected_config_id`, when present, refers to an item in `configs` or a documented pending-import selection.
- `selected_session_id`, when present, refers to an item in `sessions`.
- `active_log_session` is consistent with the selected session and is cleared when that session disappears.
- Stats/rates contain entries only for live sessions.
- Log scroll remains within the current buffer bounds.
- At most one disruptive action is in flight.
- Refresh state cannot be stuck after a completed snapshot; pending refresh behavior remains coherent.
- Help, confirmation, and import-modal states cannot contradict one another.
- Unsupported backend actions cannot be dispatched.
- Quit is changed through `request_quit()`, and toast expiry through application methods.

Update tests to drive public transitions (`handle_key`, `apply_backend_event`, named modal operations) instead of assigning fields. If fixture construction needs shortcuts, keep them under `#[cfg(test)]` rather than adding production setters.

## 8. Incremental implementation sequence

Each phase should end with formatting, Clippy, Rust tests, and extension tests passing. Keep phases separately reviewable.

### Phase 0 — Align and capture compatibility

- Move to current `origin/main`.
- Run baseline checks.
- Capture CLI JSON fixtures and fake-backend invocation logs.
- Add no architecture code yet.

### Phase 1 — Mechanical workspace move

- Create the workspace and move modules without changing behavior.
- Keep the root binary package and installer behavior unchanged.
- Use narrow temporary compatibility re-exports only if needed.
- Verify the dependency direction with `cargo tree --workspace` and manifest inspection.

**Exit criterion:** the workspace builds and all pre-existing behavior/tests pass without domain changes.

### Phase 2 — Neutralize the backend port

Perform these as small steps rather than one large edit:

1. Rename `OpenVpn3Backend` -> `VpnBackend`.
2. Replace concrete Tokio `LogStream` with boxed `Stream`; add Linux `CliLogStream` and preserve drop cancellation.
3. Add `ActionOutcome`; update runner, headless code, mocks, and application tests together.
4. Move `SessionAction::as_flag()` into the Linux adapter.
5. Split neutral core errors from Linux process errors and CLI/update errors.

**Exit criterion:** core manifests contain no Tokio process/channel dependency and no OpenVPN CLI error/flag types.

### Phase 3 — Separate domain models and DTOs

- Add typed IDs and update selection/stat maps.
- Remove Serde derives and wire attributes from core.
- Add Linux raw DTOs for config ACL and stats.
- Add CLI output DTOs shared by headless and update code.
- Remove D-Bus prefix recognition from headless resolution.
- Compare JSON compatibility fixtures and run extension tests.

**Exit criterion:** core has no Serde/JSON dependency and the external CLI/extension contract is unchanged or explicitly documented.

### Phase 4 — Isolate application input and filesystem operations

- Add core input types and Crossterm mapping.
- Route import-path expansion/completion through a core port with a terminal/platform implementation and deterministic test fake.
- Pass backend capabilities into `App`; gate actions and help accordingly.
- Encapsulate `App` state and enforce the invariants in section 7.
- Fix non-Unix `sigterm` initialization.

**Exit criterion:** core has no Crossterm, Ratatui, direct process, or direct filesystem-discovery dependency, and tests no longer mutate arbitrary `App` fields.

### Phase 5 — Static TOML navigation, then reload

First land static behavior:

- Defaults and validation in core.
- TOML parsing in config.
- Keybindings injected into `App`.
- Footer/help generated from active bindings.
- Unit tests for conflicts, unknown keys, scopes, and text-input behavior.

Then add `notify` hot reload, last-known-good replacement, and watcher integration tests.

**Exit criterion:** valid edits take effect without restart; invalid edits leave the previous bindings active and visible help remains accurate.

### Phase 6 — Portability, cleanup, and documentation

- Gate or replace Unix-only integration helpers; use a compiled cross-platform fake executable where practical.
- Add Linux/macOS/Windows build checks, then tests where supported.
- Remove compatibility re-exports and unused dependencies.
- Update README architecture, configuration location/format, reload behavior, and development commands.
- Update `docs/PLAN.md` to distinguish completed architecture work from future backend implementations.

## 9. Migration hazards found during analysis

These are concrete issues to handle deliberately rather than discover late in implementation:

1. **Stale branch risk:** local `main` was behind remote and lacked profile/update code. Align first.
2. **Build-script environment:** `OPERETTUI_CLAP_VERSION`, `OPERETTUI_GIT_SHA`, and related values are produced by `build.rs`. Moving `update.rs` into a CLI crate means the root build script's `rustc-env` values are not automatically available when compiling that dependency. Move/share version generation intentionally; do not leave `env!` failures for the end.
3. **Core input is a prerequisite for the workspace move:** without a core input type, the moved application crate immediately fails on `crossterm` imports.
4. **Modifier parity:** preserve `CONTROL`, `ALT`, `contains`, `intersects`, and bitwise composition used by import editing. Map repeat/press/release explicitly.
5. **Stream call sites:** changing `LogStream::recv()` to `Stream::next()` affects the runner and integration tests and requires `futures::StreamExt` at those call sites.
6. **Typed outcome call sites:** `ActionOutcome` affects real backends, headless formatting, mock backends, and app tests that construct `ActionFinished` with `String`.
7. **Shared output type:** `update.rs` also uses `CommandOutcome`; place it in CLI output code, not privately inside headless code.
8. **Hidden raw deserialization:** Linux config parsing currently deserializes ACL directly into a shared model, and stats rely on shared Serde attributes. Both need raw adapter DTOs.
9. **JSON compatibility:** the Omarchy extension consumes headless JSON. Rust tests alone are insufficient; run the Node tests and compare captured fixtures.
10. **Unknown stats fields:** `SessionStats.extra` is easy to lose accidentally during DTO extraction. Make and document the compatibility decision explicitly.
11. **Compatibility facades can conceal mistakes:** root `openvpn3::models` re-exports mixing core and DTO types may make tests pass while the architecture remains wrong. Remove them in the final phase.
12. **Workspace lint inheritance:** each new crate needs `[lints] workspace = true`; otherwise strict Clippy coverage silently differs by crate.
13. **Watcher lifecycle:** watching only a file can miss atomic replacement. Watch the parent, debounce, and test creation/rename as well as direct writes.
14. **Navigation/modal conflicts:** global configurable keys must not intercept profile-name/path text entry. Test this before enabling reload.
15. **Test platform assumptions:** Unix permissions and shell fixtures must be gated or replaced before adding a three-OS CI matrix.

## 10. Test and acceptance checklist

### Architecture

- [ ] `cargo metadata` shows the intended workspace members.
- [ ] Core has no dependency on CLI, terminal, config, or platform crates.
- [ ] Core has no Crossterm, Ratatui, Tokio process/channel, Serde JSON, TOML, or OpenVPN CLI/D-Bus types.
- [ ] Linux process and parser code is confined to the Linux crate.
- [ ] No empty macOS/Windows placeholder crates were added.

### Behavior

- [ ] Existing headless JSON and fake CLI invocation fixtures match the baseline.
- [ ] Existing profile import/remove/rename behavior works on current `origin/main`.
- [ ] Log streaming still cancels child processes on selection change and shutdown.
- [ ] Unsupported capabilities cannot produce interactive actions.
- [ ] Omarchy extension tests pass without JSON contract regressions.

### Navigation

- [ ] Missing config uses all documented defaults.
- [ ] Partial config overrides only listed actions.
- [ ] Unknown actions/keys and overlapping duplicates fail validation.
- [ ] Text entry is not intercepted by global bindings.
- [ ] Help and footer reflect active custom bindings.
- [ ] Valid reload swaps bindings atomically.
- [ ] Malformed/conflicting reload keeps the previous valid bindings and reports the error.
- [ ] Atomic editor replacement and initial file creation are covered.

### State and quality

- [ ] No production `App` fields are publicly mutable.
- [ ] Tests exercise transitions rather than arbitrary state assignment.
- [ ] No dummy or unrelated tests were introduced.
- [ ] `cargo fmt --all -- --check` passes.
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes.
- [ ] `cargo test --workspace --all-targets` passes.
- [ ] Extension and installer tests pass.
- [ ] Windows at least compiles in CI; Linux and macOS tests run where their adapters support them.
