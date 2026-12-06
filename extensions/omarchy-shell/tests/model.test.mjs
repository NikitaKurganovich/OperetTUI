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
    `${raw}\n;({ MAX_PAYLOAD_BYTES, MAX_ITEMS, MAX_STRING_LEN, MAX_ERRORS, clampString, neutralizeMarkup, isValidBinaryName, toSafeNumber, normalizeConfig, normalizeSession, normalizeStats, normalizeCapabilities, parseStatusPayload, formatBytes, pickQuickToggleAction, summarizeTooltip });`,
    context,
    { filename: "Model.js" },
  );
}

const Model = loadModel();

test("parseStatusPayload normalizes valid status JSON", () => {
  const payload = JSON.stringify({
    version: "OpenVPN3/Linux v27.1",
    backend: "openvpn3-linux",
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
  assert.equal(res.data.connectedCount, 1);
  assert.equal(res.data.pausedCount, 0);
  assert.equal(res.data.configs[0].name, "RackNerd");
  assert.equal(res.data.configs[0].dco, true);
  assert.equal(res.data.sessions[0].device, "tun0");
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
  assert.ok(res.data.configs[0].name.length <= 128);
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
  const connected = Model.pickQuickToggleAction({
    sessions: [{ path: "/s/1", configName: "Work", statusKind: "Connected" }],
    configs: [{ path: "/c/1", name: "Work", valid: true, lastUsedTstamp: 100 }],
  });
  assert.equal(connected.kind, "disconnect");
  assert.equal(connected.target, "/s/1");

  const paused = Model.pickQuickToggleAction({
    sessions: [{ path: "/s/2", configName: "Home", statusKind: "Paused" }],
    configs: [],
  });
  assert.equal(paused.kind, "resume");
  assert.equal(paused.target, "/s/2");

  const connectMru = Model.pickQuickToggleAction({
    sessions: [],
    configs: [
      { path: "/c/old", name: "Old", valid: true, lastUsedTstamp: 10 },
      { path: "/c/invalid", name: "Broken", valid: false, lastUsedTstamp: 999 },
      { path: "/c/new", name: "New", valid: true, lastUsedTstamp: 200 },
    ],
  });
  assert.equal(connectMru.kind, "connect");
  assert.equal(connectMru.target, "/c/new");

  assert.equal(Model.pickQuickToggleAction({ sessions: [], configs: [] }), null);
});

test("isValidBinaryName rejects empty, control chars, and flag-like values", () => {
  assert.equal(Model.isValidBinaryName("operettui"), true);
  assert.equal(Model.isValidBinaryName("/home/user/.cargo/bin/operettui"), true);
  assert.equal(Model.isValidBinaryName(""), false);
  assert.equal(Model.isValidBinaryName("   "), false);
  assert.equal(Model.isValidBinaryName("--help"), false);
  assert.equal(Model.isValidBinaryName("foo\nbar"), false);
});
