# CLI-first architecture plan

PR #4 establishes the shared Rust interface and preserves the existing OpenVPN 3
workflow. The next releases can add backend selection and more adapters in
independently testable steps. This document defines which behavior each step must
prove. [The original workspace plan](ARCHITECTURE_REFACTOR_PLAN.md) records the
earlier design and the deferred navigation work.

## 1. Product shape and ownership

- **CLI** is the user-facing tool for VPN status and control. It has a stable
  machine-readable interface. The root `operettui` executable reads the active
  backend from persistent config and passes it to the shared VPN application
  module.
- **Omarchy Shell plugin** is an external CLI client. It builds argv arrays and
  consumes JSON. It never selects an OpenVPN executable itself. The plugin can
  also launch the bundled TUI.
- **TUI** is a second client of the same Rust application module. It gets the
  backend selected by the same composition root and calls in-process. This keeps
  polling and log streaming direct. Bare `operettui` still launches the TUI in
  the default build. `cargo build -p operettui --no-default-features` builds the
  headless tool without terminal dependencies.

```mermaid
flowchart LR
    Omarchy["Omarchy Shell"] -->|"CLI argv and JSON"| Root["operettui executable"]
    Root --> CLI["CLI presentation"]
    Root --> TUI["TUI, optional Cargo feature"]
    Root --> Adapter["Selected backend adapter"]
    CLI --> Core["Core VPN use cases"]
    TUI --> Core
    Core --> Port["VpnBackend interface in core"]
    Adapter -->|"implements"| Port
```

The root owns adapter wiring and will own the selection workflow, including
reading user configuration and assembling the compiled-in adapters. CLI
presentation owns Clap and wire DTOs. Core owns the operations and types used by
every backend and neither depends on a client nor enumerates concrete backend
kinds. The TUI owns its key events, state machine, path completion, UI policy,
and polling. Backend crates own executable and protocol details. Registry and
target configuration can start as modules in the root when they acquire real
behavior. Add a crate when another consumer needs the same implementation.

The user has one active backend at a time. Edit OperetTUI's config or run the
built-in backend switch command to change it. Every VPN client inherits that
choice. There is no dynamic loading, adapter SDK, extra TUI binary, or
subprocess proxy in this plan. The Omarchy CLI interface remains available to
independent clients that need process isolation.

## 2. Foundation to land in PR #4

1. Bind one `VpnService` to one injected `VpnBackend`. Route CLI and TUI
   execution through it. Use adapter-recognized IDs, then exact listed IDs,
   exact aliases, and ASCII case-insensitive aliases in that order for legacy
   positional arguments. Ambiguous matches fail. In-process clients pass typed
   IDs obtained from the service and skip alias lookup.
2. Enforce capabilities when dispatching operations. UI affordances may use the
   same capability rules to show available controls. Each adapter remains
   responsible for checking dynamic constraints such as permissions, session
   state, and capacity at the point of mutation.
3. Keep failed inventory reads distinct from empty results in core. Preserve
   legacy JSON arrays and add inventory availability so Omarchy can disable
   actions that depend on missing data. A quick toggle requires usable session
   and profile inventories. Omarchy preserves accepted opaque IDs verbatim and
   keeps display sanitization separate.
4. Keep live logs fallible and cancel their source when the consumer drops.
   Clean EOF, startup failure, and failure after a log entry must be testable.
5. Preserve the root binary, existing commands, legacy OpenVPN 3 flags and
   environment variable, installer defaults, and CLI JSON fields. The renamed
   OpenVPN 3 crate identifies the adapter by its backend family. The production
   adapter in this PR is still OpenVPN 3 Linux.

This PR can land without runtime selection, persistent configuration, new CLI
commands, or production OpenVPN 2 and Connect support. The service is exercised
with a fake that uses a different ID scheme and supports fewer operations. That
proves client injection and capability dispatch. Production portability
requires verification with a real second adapter.

## 3. Backend selection and persistent configuration

### Read one active backend from config

Keep three concepts separate.

| Concept | Meaning |
| --- | --- |
| Backend kind | The adapter family, initially OpenVPN 3 Linux |
| Active backend | The single configured kind and its executable and adapter-specific settings |
| Selection identity | A value that identifies the backend and resource context that issued a status snapshot |

Read the same OperetTUI config from the platform config directory for headless
commands and the TUI. On Linux, use the XDG config directory. A missing config
uses the fixed default backend, OpenVPN 3 Linux on Linux. An unreadable,
invalid, or unsupported config produces a diagnostic. `--help`, `--version`
and `update` remain usable without a VPN executable or a valid VPN config.

Construct only the active adapter for VPN operations. Keep its settings
together in the config so a switch cannot carry an executable, profile store,
or launch setting from the previous backend by accident. There are no
per-invocation selection flags, OperetTUI-specific config-path or environment
overrides, per-widget backend settings, or automatic fallback between backends.

In PR #4, `--openvpn3-bin` and `OPENVPN3_BIN` remain executable overrides for
the only available adapter. When config-driven selection ships, migrate those
callers to the executable field in config. If a VPN command receives a legacy
override, explain how to migrate it. The override must have no effect on the
active backend or its settings. Use OS paths throughout and document schema
version, relative path resolution, and config file permissions.

Provide a command such as `operettui backend use <kind>` that validates the
requested selection and writes the same config file atomically. Serialize
concurrent writes from the command and preserve unrelated settings. A
`backend show` command reports the active selection. If the active backend
is missing, unhealthy, or inaccessible, the VPN command reports the error
without attempting another adapter.

A switch applies to operations started with the new config. An operation
already dispatched may finish on the backend it started with. Existing VPN
tunnels stay owned by their original backend. To manage them through
OperetTUI again, change the active backend back through config.

### Probe the adapter and resource context separately

Keep harmless, bounded detection inside the configured adapter. Detect installation,
executable identity/version, runtime readiness, and supported operations
separately. The OpenVPN 3 Linux CLI is a client of D-Bus services. Selecting a
different executable does not select the daemon version or create a second
inventory. Describe both the client and service context when available. Reuse
short-lived probe data only where its validity can be justified, and avoid
launching repeated discovery subprocesses on the normal status polling path.
Fallback parsing is for confirmed unsupported flags or known formats.
Permission errors and arbitrary parse failures remain visible. Mutation
commands run once, with no fallback replay.

**Release tests.** Prove that editing config and running the switch command
affect the same active setting, a missing file uses the fixed default, and an
unavailable selected backend never contacts the inactive adapter. Test that
legacy overrides cannot change the config selection. Verify that CLI, Omarchy,
and TUI use the same config and that help, version, and update work with broken
VPN configuration.

## 4. Safe client contracts for switching

### Scope IDs to their issuing selection

Existing `path` fields are opaque IDs, including where their spelling looks like
a native path. Names and tunnel devices are display or interactive lookup
values. Two targets can issue the same opaque IDs. Plugin status and actions
run in separate processes, so reading fresh settings at the start of each
process does not protect an action based on an older status result.

Before exposing switching to Omarchy, add a machine action form with both an
explicit ID and an expected selection identity from the status response. The
CLI compares the identity with the effective selected context and uses that
same backend object for the action. On mismatch it returns a stable stale
selection error before dispatch. It must never retry as an alias or against a
newly selected target. The identity is an opaque comparison value scoped to
the selected adapter and resource context, without credentials. The contract
does not grant authorization. Backends still validate object existence and
permissions, and must document ID stability and reuse.

Omarchy associates rows, pending confirmations, and responses with the
selection that produced them. On mismatch, invalidate old actions and refresh.
Switching between two targets with identical row IDs, switching while a
confirmation or poll is pending, and an outage during quick toggle are required
integration cases. The TUI uses the same config at startup and checks for a
change before dispatching new VPN operations. In the first implementation, a
change stops old polling and log subscriptions, invalidates pending actions,
and prompts the user to restart the TUI. A future in-app switch must write
config through the same selection workflow and clear state from the previous
backend before displaying the new one.

### Define what can be observed and controlled

| Concern | Contract needed before the second production adapter |
| --- | --- |
| Status | Distinguish unavailable, successful empty, stale, and omitted. Keep per-section errors and distinguish zero sessions from unknown. Bound polling time and stats concurrency. |
| Capabilities | Describe operation support independently of readiness and authorization. Define distinct capabilities for optional import arguments and distinguish live logs from retrievable history. An unimplemented feature must report an unsupported operation, never a successful no-op. |
| Profiles and sessions | Use backend-issued IDs stable for the resource lifecycle. Add an optional config ID to sessions when the backend knows the relationship. Avoid deciding profile membership by matching display names. Make backend-specific metadata such as ACLs and DCO optional so each adapter can report what it knows. |
| Counters | Specify units, counter scope, reset behavior, and whether a metric is unavailable. Keep legacy OpenVPN 3 numeric fields, and define missing metrics before another backend emits them. Throughput uses same-session deltas and tolerates reconnect or reset. |
| Lifecycle | State whether connect accepts a request or confirms a tunnel. Report busy and authentication-required conditions explicitly. Test one-session limits and concurrent invocations at the adapter. |
| CLI JSON | Preserve `path`, status tags, and uppercase stats keys. Keep one JSON document on stdout for finite commands, current nonzero error behavior, and use additive stable codes when new clients need to branch on errors. Put user-readable diagnostics in the existing envelope. |
| Live logs | `logs --follow` is live, fallible, and cancellable. NDJSON records on `stdout` use `{"type":"log","backend","selection_identity","session","level","message"}` (`level`: `error`, `warn`, `status`, `info`, `debug`, `plain`) with optional `"fragment"` (`"first"`, `"middle"`, `"last"`) when an oversized pipe record is split atomically; diagnostics use `stderr` (`ErrorEnvelope` with `--json`); exit statuses are `0` (clean EOF / broken pipe), `1` (error), `130` (`SIGINT`), and `143` (`SIGTERM`). Implement `--lines` and finite history only for an adapter that provides a bounded history source (`log_history` is `false` on OpenVPN 3 Linux; `logs` without `--follow` returns `unsupported_operation`). |

Use fixtures from the built CLI in the plugin tests. A Node fixture that invents
its own status shape cannot catch wire changes in Rust. The plugin should
exercise its action argv, health transitions, and quick-toggle decisions in
addition to its rendering model. A default build and a CLI-only build should
produce the same headless responses.

## 5. Adding real backends

### OpenVPN 3 Linux version compatibility

Capture real `version`, `configs-list`, stats, session and import outputs from
each version the project claims to support. Use fixtures to decide which
parser and command-argument variations are needed. Prefer observed feature
support to parsing version strings alone. Unsupported options such as tags
or rename must be surfaced explicitly when requested. Keep parsing, argument
validation, process timeouts, and cancellation inside the adapter. Run one
test against a real supported Linux setup before claiming version compatibility.

### OpenVPN 2 Community

OpenVPN 2 starts and owns individual tunnel processes. OpenVPN 2.6 allows one
active management client per instance. A CLI process for each status, log,
and control command cannot use independent management connections concurrently.
See the upstream [management protocol notes](https://github.com/OpenVPN/openvpn/blob/release/2.6/doc/management-notes.txt).

Before registering the backend, prove a runtime owner can survive CLI exit and
serialize management protocol commands while distributing events, logs, and
counters to multiple clients. A small per-user controller is one option.
An existing service with equivalent ownership and control guarantees is another.
The implementation must choose and validate one ownership model before it
promises the full CLI feature set.

Prove these behaviors in the first supported environment, then establish
platform-specific transport requirements.

- A tunnel outlives the initiating command. Status and disconnect use subsequent
  independent CLI invocations. Polling and disconnect still work while a log
  follower is connected. Cancellation stops that subscription and leaves the
  tunnel and other clients alone.
- Define start, restart, hold/release, and authentication. An unattended
  connect either proceeds with an explicitly supported credential flow or fails
  with a clear reason. Handle startup races, supervisor restart, stale endpoint
  cleanup and concurrent mutations, and make disconnect independent of a
  process ID that could have been reused.
- Use per-user endpoint ownership, authorization, and restricted state.
  A shared temporary directory or unauthenticated loopback socket is
  insufficient. Define Windows access controls before advertising Windows
  management support. Design least privilege before enabling a privileged
  launcher. An imported profile can reference files, scripts, plugins, or
  management directives, so arbitrary profile import and unrestricted
  elevation must not share a trust policy.
- Define a managed profile ID independent of its display name and filename.
  Decide how to handle relative certificates, keys, included files, and
  working-directory directives. Either support the referenced assets as a unit
  or reject unsupported profiles with a reason. Define ownership, restrictive
  permissions, atomic writes, and rename/delete semantics with active sessions.

Use a management protocol fake for race and failure tests. Also test the actual
OpenVPN version and operating system before making the backend selectable. A mock
alone cannot establish lifecycle, privilege, or protocol parity.

### OpenVPN Connect and platform support

Treat OpenVPN Connect as a separate feasibility investigation. Verify its
documented automation interfaces on each intended platform, account for GUI,
service and profile ownership, and prove session observation and targeted
control. Infer a session from logs or tunnel interfaces only if the association
can be established and stale data is detectable. Advertise only operations with
a verified contract. A green Cargo matrix establishes Rust build portability
and does not establish that a VPN backend runs on those hosts.

## 6. Delivery order and acceptance

| Step | Deliverable | Exit criteria |
| --- | --- | --- |
| PR #4 | Shared core, CLI presentation, feature-gated TUI, one OpenVPN 3 Linux adapter | Existing CLI and installer regressions pass. Typed fake exercises unsupported actions and opaque IDs. Partial inventory and log failures are observable. CLI-only graph excludes Ratatui and Crossterm. |
| 1 (PR #5) | Implement persistent backend selection and machine actions using fakes and OpenVPN 3 | Done. One active backend from config, `backend show|use` atomic writes, no per-invocation overrides or fallback, and a two-target collision test through the Omarchy contract. |
| 2 | Expand OpenVPN 3 version support and fill CLI read gaps | Done. Real `v27.2` read-only smoke test plus sanitized `v20`/`v21`/`v27.2` upstream-format fixtures establish observed capability differences (`log_history`, `import_tags`, `import_ephemeral`, `manage_config`) and confirmed-flag read-only fallbacks with no mutation replay. Added `configs` / `config list` (`ls`), `sessions`, bounded-concurrency `stats`, and `logs --follow` NDJSON/signal/exit contracts. |
| 3 | OpenVPN 2 lifecycle proof and then production adapter | Separate invocations and simultaneous log/control work with the real runtime. Verify ownership, profile portability, security, and supported capability claims before making it selectable. |
| 4 | Additional platforms and packaging | Enable only verified adapters on each OS. Preserve default install/update behavior and test distribution and launch behavior before offering a separate CLI-only install option. |

Deferred TUI keybindings, hot reload, installer improvements, and UI polish can
proceed in separate changes without redefining VPN contracts. Keep workspace
and CLI-only lint and test checks, Rust documentation checks, plugin tests,
installer checks, and real-backend compatibility tests distinct so each
reports what it actually verifies.
