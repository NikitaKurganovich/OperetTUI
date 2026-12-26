import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const modelPath = path.resolve(__dirname, "../Model.js");

function loadModel() {
  const raw = fs.readFileSync(modelPath, "utf8").replace(/^\s*\.pragma\s+library\s*/m, "");
  const context = vm.createContext({});
  return vm.runInContext(
    `${raw}\n;({ MAX_PAYLOAD_BYTES, MAX_ITEMS, MAX_STRING_LEN, MAX_ERRORS, clampString, neutralizeMarkup, isValidBinaryName, toSafeNumber, opaqueId, selectionId, normalizeConfig, normalizeSession, normalizeStats, normalizeCapabilities, parseStatusPayload, parseErrorPayload, formatBytes, pickQuickToggleAction, summarizeTooltip, deriveProfileName, validateImportInput, buildConnectArgs, buildSessionActionArgs, buildImportArgs, buildRemoveArgs, createInitialState, beginPoll, applyStatusResponse, openRemoveConfirm, validatePendingConfirm, validateRowAction, applyActionResponse });`,
    context,
    { filename: "Model.js" },
  );
}

const Model = loadModel();

test("parseStatusPayload normalizes valid status JSON", () => {
  const payload = JSON.stringify({
    version: "OpenVPN3/Linux v27.1",
    backend: "openvpn3-linux",
    selection_identity: "sel-a",
    capabilities: {
      pause_resume: true,
      restart: true,
      session_stats: true,
      multi_session: true,
      live_logs: true,
    },
    configs: [
      {
        path: "/net/openvpn/v3/configuration/c1",
        name: "RackNerd",
        use_count: 3,
        dco: true,
        valid: true,
        last_used: "2026-12-04 14:49:59",
        last_used_tstamp: 1796384999,
      },
    ],
    sessions: [
      {
        path: "/net/openvpn/v3/sessions/s1",
        config_name: "RackNerd",
        device: "tun0",
        connected_to: "udp:1.2.3.4:1194",
        status: "Connection, Client connected",
        status_kind: "Connected",
        pid: 4242,
      },
    ],
    stats: {
      "/net/openvpn/v3/sessions/s1": {
        BYTES_IN: 2048,
        BYTES_OUT: 1024,
        TUN_BYTES_IN: 1536,
        TUN_BYTES_OUT: 768,
      },
    },
    errors: [],
  });

  const res = Model.parseStatusPayload(payload);
  assert.equal(res.ok, true);
  assert.equal(res.data.backend, "openvpn3-linux");
  assert.equal(res.data.selectionIdentity, "sel-a");
  assert.equal(res.data.connectedCount, 1);
  assert.equal(res.data.pausedCount, 0);
  assert.equal(res.data.configs[0].name, "RackNerd");
  assert.equal(res.data.configs[0].dco, true);
  assert.equal(res.data.configs[0].selectionIdentity, "sel-a");
  assert.equal(res.data.sessions[0].device, "tun0");
  assert.equal(res.data.sessions[0].selectionIdentity, "sel-a");
  assert.equal(res.data.stats["/net/openvpn/v3/sessions/s1"].tunBytesIn, 1536);
});

test("parseStatusPayload rejects malformed, empty, and oversized inputs", () => {
  assert.equal(Model.parseStatusPayload("").ok, false);
  assert.equal(Model.parseStatusPayload("{not-json").ok, false);
  assert.equal(Model.parseStatusPayload("[]").ok, false);

  const oversized = "x".repeat(Model.MAX_PAYLOAD_BYTES + 1);
  const res = Model.parseStatusPayload(oversized);
  assert.equal(res.ok, false);
});

test("parseStatusPayload clamps long strings and caps collections", () => {
  const manyConfigs = [];
  for (let i = 0; i < 300; i++) {
    manyConfigs.push({
      path: `/net/openvpn/v3/configuration/${i}`,
      name: `Profile_${i}_${"a".repeat(200)}`,
      use_count: i,
    });
  }
  const res = Model.parseStatusPayload(
    JSON.stringify({ configs: manyConfigs, sessions: [], stats: {} })
  );
  assert.equal(res.ok, true);
  assert.equal(res.data.configs.length, Model.MAX_ITEMS);
  assert.equal(res.data.configsAvailable, false);
  assert.ok(res.data.configs[0].name.length <= 128);
});

test("status separates a failed inventory read from an empty inventory", () => {
  const partial = Model.parseStatusPayload(JSON.stringify({
    configs: [{ path: "config:valid", name: "Work" }],
    sessions: [],
    errors: ["sessions unavailable"],
    observations: { configs_available: true, sessions_available: false },
  })).data;
  assert.equal(partial.configsAvailable, true);
  assert.equal(partial.sessionsAvailable, false);
  assert.equal(Model.pickQuickToggleAction(partial), null);

  const legacy = Model.parseStatusPayload(JSON.stringify({
    configs: [{ path: "config:valid", name: "Work" }],
    sessions: [],
    errors: ["sessions unavailable"],
  })).data;
  assert.equal(Model.pickQuickToggleAction(legacy), null);

  const emptySessions = Model.parseStatusPayload(JSON.stringify({
    selection_identity: "sel-empty",
    configs: [{ path: "config:valid", name: "Work" }],
    sessions: [],
    errors: [],
  })).data;
  assert.equal(emptySessions.sessionsAvailable, true);
  assert.equal(Model.pickQuickToggleAction(emptySessions).target, "config:valid");
});

test("opaque IDs remain unchanged across status, stats keys, and action argv", () => {
  const id = "config:" + "x".repeat(280) + "  suffix ";
  const sessionId = "session:  suffix ";
  const sel = "sel-opaque";
  const data = Model.parseStatusPayload(JSON.stringify({
    selection_identity: sel,
    configs: [{ path: id, name: "Display" }],
    sessions: [{ path: sessionId, config_name: "Display", status_kind: "Connected" }],
    stats: { [sessionId]: { BYTES_IN: 42 } },
  })).data;
  assert.equal(data.configs[0].path, id);
  assert.equal(data.sessions[0].path, sessionId);
  assert.equal(data.stats[sessionId].bytesIn, 42);
  assert.deepEqual(Array.from(Model.buildRemoveArgs(id, sel).args), [
    "config",
    "remove",
    "--selection",
    sel,
    "--id",
    id,
    "--json",
  ]);
  assert.equal(Model.pickQuickToggleAction(data).target, sessionId);
});

test("neutralizeMarkup and summarizeTooltip neutralize markup-shaped input", () => {
  const xss = `<img src="https://example.invalid/tracker"> & 'test'`;
  const escaped = Model.neutralizeMarkup(xss);
  assert.ok(!escaped.includes("<"));
  assert.ok(!escaped.includes(">"));
  assert.ok(escaped.includes("&lt;img"));
  assert.ok(escaped.includes("&amp;"));
  assert.ok(escaped.includes("&quot;"));
  assert.ok(escaped.includes("&#39;"));

  const tooltip = Model.summarizeTooltip({
    installed: true,
    sessions: [
      {
        path: "/net/openvpn/v3/sessions/s1",
        configName: `<img src="https://example.invalid/t.png">`,
        device: "tun0",
        statusKind: "Connected",
      },
    ],
    stats: {},
  });
  assert.ok(!tooltip.includes("<img"));
  assert.ok(tooltip.includes("&lt;img"));
});

test("formatBytes formats IEC units with optional locale formatter", () => {
  assert.equal(Model.formatBytes(0), "0 B");
  assert.equal(Model.formatBytes(-10), "0 B");
  assert.equal(Model.formatBytes(512), "512 B");
  assert.equal(Model.formatBytes(1536), "1.5 KiB");
  assert.equal(Model.formatBytes(1048576), "1.0 MiB");

  const danishFmt = (n, decimals) => n.toFixed(decimals).replace(".", ",");
  assert.equal(Model.formatBytes(1536, danishFmt), "1,5 KiB");
});

test("pickQuickToggleAction prioritizes connected -> paused -> MRU valid profile", () => {
  const sel = "sel-qt";
  const connected = Model.pickQuickToggleAction({
    selectionIdentity: sel,
    sessions: [{ path: "/s/1", configName: "Work", statusKind: "Connected", selectionIdentity: sel }],
    configs: [{ path: "/c/1", name: "Work", valid: true, lastUsedTstamp: 100, selectionIdentity: sel }],
  });
  assert.equal(connected.kind, "disconnect");
  assert.equal(connected.target, "/s/1");
  assert.equal(connected.selectionIdentity, sel);
  assert.deepEqual(Array.from(connected.args), ["disconnect", "--selection", sel, "--id", "/s/1", "--json"]);

  const paused = Model.pickQuickToggleAction({
    selectionIdentity: sel,
    sessions: [{ path: "/s/2", configName: "Home", statusKind: "Paused", selectionIdentity: sel }],
    configs: [],
  });
  assert.equal(paused.kind, "resume");
  assert.equal(paused.target, "/s/2");
  assert.deepEqual(Array.from(paused.args), ["resume", "--selection", sel, "--id", "/s/2", "--json"]);
  assert.equal(Model.pickQuickToggleAction({
    selectionIdentity: sel,
    capabilities: { pauseResume: false },
    sessions: [{ path: "/s/2", configName: "Home", statusKind: "Paused", selectionIdentity: sel }],
    configs: [{ path: "/c/2", name: "Home", valid: true, selectionIdentity: sel }],
  }), null);

  const connectMru = Model.pickQuickToggleAction({
    selectionIdentity: sel,
    sessions: [],
    configs: [
      { path: "/c/old", name: "Old", valid: true, lastUsedTstamp: 10, selectionIdentity: sel },
      { path: "/c/invalid", name: "Broken", valid: false, lastUsedTstamp: 999, selectionIdentity: sel },
      { path: "/c/new", name: "New", valid: true, lastUsedTstamp: 200, selectionIdentity: sel },
    ],
  });
  assert.equal(connectMru.kind, "connect");
  assert.equal(connectMru.target, "/c/new");
  assert.deepEqual(Array.from(connectMru.args), ["connect", "--selection", sel, "--id", "/c/new", "--json"]);

  assert.equal(Model.pickQuickToggleAction({ selectionIdentity: "", sessions: [], configs: [{ path: "/c/1", name: "Work", valid: true }] }), null);
  assert.equal(Model.pickQuickToggleAction({ selectionIdentity: sel, sessions: [{ path: "/s/other", configName: "Other", statusKind: "Connected", selectionIdentity: "other" }], configs: [] }), null);
  assert.equal(Model.pickQuickToggleAction({ selectionIdentity: sel, sessions: [], configs: [] }), null);
});

test("isValidBinaryName rejects empty, control chars, and flag-like values", () => {
  assert.equal(Model.isValidBinaryName("operettui"), true);
  assert.equal(Model.isValidBinaryName("/home/user/.cargo/bin/operettui"), true);
  assert.equal(Model.isValidBinaryName(""), false);
  assert.equal(Model.isValidBinaryName("   "), false);
  assert.equal(Model.isValidBinaryName("--help"), false);
  assert.equal(Model.isValidBinaryName("foo\nbar"), false);
});

test("normalizeCapabilities parses import/remove/manage flags with safe defaults", () => {
  const defaults = Model.normalizeCapabilities({});
  assert.equal(defaults.importConfig, true);
  assert.equal(defaults.removeConfig, true);
  assert.equal(defaults.manageConfig, true);

  const partial = Model.normalizeCapabilities({
    import_config: true,
    remove_config: false,
    manage_config: false,
  });
  assert.equal(partial.importConfig, true);
  assert.equal(partial.removeConfig, false);
  assert.equal(partial.manageConfig, false);
});

test("deriveProfileName and validateImportInput sanitize and validate inputs", () => {
  assert.equal(Model.deriveProfileName("/home/user/vpn/Office-EU.ovpn"), "Office-EU");
  assert.equal(Model.deriveProfileName("C:\\profiles\\Home.CONF"), "Home");
  assert.equal(Model.deriveProfileName("/tmp/--weird.ovpn"), "weird");
  assert.equal(Model.deriveProfileName(""), "");

  assert.equal(Model.validateImportInput("", "Work").ok, false);
  assert.equal(Model.validateImportInput("/tmp/a.ovpn\nrm", "").ok, false);
  assert.equal(Model.validateImportInput("/tmp/a.ovpn", "--flag").ok, false);
  assert.equal(Model.validateImportInput("/tmp/a.ovpn", "Bad\x00Name").ok, false);
  assert.equal(Model.validateImportInput(`/tmp/${"x".repeat(1030)}`, "").ok, false);

  const valid = Model.validateImportInput("  /tmp/work.ovpn ", " Work ");
  assert.equal(valid.ok, true);
  assert.equal(valid.filePath, "/tmp/work.ovpn");
  assert.equal(valid.name, "Work");
});

test("buildImportArgs, buildRemoveArgs, buildConnectArgs, and buildSessionActionArgs build strict argv arrays", () => {
  const sel = "sel-123";
  const persistentImport = Model.buildImportArgs("/tmp/corp.ovpn", "CorpVPN", true, sel);
  assert.equal(persistentImport.ok, true);
  assert.deepEqual(Array.from(persistentImport.args), [
    "config",
    "import",
    "/tmp/corp.ovpn",
    "--selection",
    sel,
    "--name",
    "CorpVPN",
    "--json",
  ]);
  assert.equal(persistentImport.displayName, "CorpVPN");

  const ephemeralImport = Model.buildImportArgs("/tmp/guest.ovpn", "", false, sel);
  assert.equal(ephemeralImport.ok, true);
  assert.deepEqual(Array.from(ephemeralImport.args), [
    "config",
    "import",
    "/tmp/guest.ovpn",
    "--selection",
    sel,
    "--ephemeral",
    "--json",
  ]);
  assert.equal(ephemeralImport.displayName, "guest");

  assert.equal(Model.buildImportArgs("/tmp/a.ovpn", "-bad", true, sel).ok, false);
  assert.equal(Model.buildImportArgs("/tmp/a.ovpn", "Work", true, "").ok, false);
  assert.equal(Model.buildImportArgs("/tmp/a.ovpn", "Work", true, "--flag").ok, false);

  const removeOk = Model.buildRemoveArgs("/net/openvpn/v3/configuration/c1", sel);
  assert.equal(removeOk.ok, true);
  assert.deepEqual(Array.from(removeOk.args), [
    "config",
    "remove",
    "--selection",
    sel,
    "--id",
    "/net/openvpn/v3/configuration/c1",
    "--json",
  ]);
  assert.equal(Model.buildRemoveArgs("", sel).ok, false);
  assert.equal(Model.buildRemoveArgs("--force", sel).ok, false);
  assert.equal(Model.buildRemoveArgs("bad\nline", sel).ok, false);
  assert.equal(Model.buildRemoveArgs("/net/openvpn/v3/configuration/c1", "").ok, false);

  const connectOk = Model.buildConnectArgs("/c/1", sel);
  assert.equal(connectOk.ok, true);
  assert.deepEqual(Array.from(connectOk.args), ["connect", "--selection", sel, "--id", "/c/1", "--json"]);
  assert.equal(Model.buildConnectArgs("/c/1", "").ok, false);
  assert.equal(Model.buildConnectArgs("--flag", sel).ok, false);

  const sesOk = Model.buildSessionActionArgs("restart", "/s/1", sel);
  assert.equal(sesOk.ok, true);
  assert.deepEqual(Array.from(sesOk.args), ["restart", "--selection", sel, "--id", "/s/1", "--json"]);
  assert.equal(Model.buildSessionActionArgs("delete", "/s/1", sel).ok, false);
  assert.equal(Model.buildSessionActionArgs("pause", "/s/1", "").ok, false);
});

test("parseErrorPayload extracts code, message, and staleSelection", () => {
  const stale = Model.parseErrorPayload(JSON.stringify({
    ok: false,
    code: "stale_selection",
    error: "Active backend selection changed",
  }), "");
  assert.equal(stale.code, "stale_selection");
  assert.equal(stale.staleSelection, true);
  assert.equal(stale.message, "Active backend selection changed");

  const plain = Model.parseErrorPayload("plain stderr failure", "");
  assert.equal(plain.code, "");
  assert.equal(plain.staleSelection, false);
  assert.equal(plain.message, "plain stderr failure");
});

test("state machine handles stale polls, selection changes, confirmations, and row actions", () => {
  let state = Model.createInitialState();
  state = Model.beginPoll(state);
  const poll1 = state.activePollGen;

  const payloadA = JSON.stringify({
    selection_identity: "sel-a",
    configs: [{ path: "/c/shared", name: "Work", valid: true }],
    sessions: [],
    observations: { configs_available: true, sessions_available: true },
  });
  const res1 = Model.applyStatusResponse(state, payloadA, "", 0, poll1);
  assert.equal(res1.applied, true);
  assert.equal(res1.selectionChanged, false);
  state = res1.state;

  const confirm = Model.openRemoveConfirm(state, state.configs[0]);
  assert.ok(confirm);
  state.pendingConfirm = confirm;
  assert.equal(Model.validatePendingConfirm(state, confirm).ok, true);

  // Switch to sel-b with colliding config ID.
  state = Model.beginPoll(state);
  const poll2 = state.activePollGen;
  const payloadB = JSON.stringify({
    selection_identity: "sel-b",
    configs: [{ path: "/c/shared", name: "Work", valid: true }],
    sessions: [],
    observations: { configs_available: true, sessions_available: true },
  });
  const res2 = Model.applyStatusResponse(state, payloadB, "", 0, poll2);
  assert.equal(res2.applied, true);
  assert.equal(res2.selectionChanged, true);
  assert.equal(res2.state.pendingConfirm, null);
  state = res2.state;
  assert.equal(Model.validatePendingConfirm(state, confirm).stale, true);

  // Late poll1 must be ignored.
  const late = Model.applyStatusResponse(state, payloadA, "", 0, poll1);
  assert.equal(late.applied, false);
  assert.equal(late.stalePoll, true);
  assert.equal(late.state.selectionIdentity, "sel-b");

  // Row action validation.
  assert.equal(Model.validateRowAction(state, "connect", state.configs[0]).ok, true);
  assert.equal(Model.validateRowAction(state, "connect", { path: "/c/shared", selectionIdentity: "sel-a", valid: true }).stale, true);

  // stale_selection action error invalidates availability and asks for refresh.
  const staleAct = Model.applyActionResponse(
    state,
    "",
    JSON.stringify({ ok: false, code: "stale_selection", error: "selection changed" }),
    1,
  );
  assert.equal(staleAct.ok, false);
  assert.equal(staleAct.stale, true);
  assert.equal(staleAct.shouldRefresh, true);
  assert.equal(staleAct.state.configsAvailable, false);
  assert.equal(staleAct.state.sessionsAvailable, false);
});

test("markup-shaped profile names are neutralized when summarized for tooltips", () => {
  const xssName = `<img src="https://example.invalid/p.png">`;
  const payload = JSON.stringify({
    configs: [{ path: "/c/xss", name: xssName, valid: true }],
    sessions: [{ path: "/s/xss", config_name: xssName, status_kind: "Connected" }],
    stats: {},
  });
  const parsed = Model.parseStatusPayload(payload);
  assert.equal(parsed.ok, true);
  const tip = Model.summarizeTooltip({ installed: true, sessions: parsed.data.sessions, stats: {} });
  assert.ok(!tip.includes("<img"));
  assert.ok(tip.includes("&lt;img"));

  const tipWithHint = Model.summarizeTooltip(
    { installed: true, sessions: [], stats: {} },
    { disconnected: "Disconnected", shortcutHint: "Shortcut: <b>Super+Alt+O</b>" },
  );
  assert.ok(!tipWithHint.includes("<b>"));
  assert.ok(tipWithHint.includes("&lt;b&gt;Super+Alt+O&lt;/b&gt;"));
});
