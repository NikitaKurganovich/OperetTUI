import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const modelPath = path.resolve(__dirname, "../Model.js");
const defaultBin = process.env.OPERETTUI_BIN
  ? path.resolve(process.env.OPERETTUI_BIN)
  : path.resolve(__dirname, "../../../target/debug/operettui");
const cliOnlyBin = process.env.OPERETTUI_CLI_ONLY_BIN
  ? path.resolve(process.env.OPERETTUI_CLI_ONLY_BIN)
  : "";

const SHARED_CONFIG_ID = "/net/openvpn/v3/configuration/shared";
const SHARED_SESSION_ID = "/net/openvpn/v3/sessions/shared";

function loadModel() {
  const raw = fs.readFileSync(modelPath, "utf8").replace(/^\s*\.pragma\s+library\s*/m, "");
  const context = vm.createContext({});
  return vm.runInContext(
    `${raw}\n;({ parseStatusPayload, parseErrorPayload, buildConnectArgs, buildSessionActionArgs, buildRemoveArgs, buildImportArgs, pickQuickToggleAction, createInitialState, beginPoll, applyStatusResponse, openRemoveConfirm, validatePendingConfirm, applyActionResponse });`,
    context,
    { filename: "Model.js" },
  );
}

const Model = loadModel();

function envFor(homeDir, xdgDir) {
  const env = { ...process.env };
  delete env.OPENVPN3_BIN;
  env.HOME = homeDir;
  env.XDG_CONFIG_HOME = xdgDir;
  return env;
}

function runCli(bin, args, env) {
  return spawnSync(bin, args, {
    env,
    encoding: "utf8",
  });
}

function writeFakeOpenvpn3(scriptPath, logPath, options = {}) {
  const failSessions = options.failSessions ? "true" : "false";
  const label = options.label || "fake";
  const script = `#!/bin/sh
set -eu
echo "$*" >> "${logPath}"
cmd="\${1:-}"
case "$cmd" in
  version)
    echo "OpenVPN3/Linux (${label})"
    ;;
  configs-list)
    cat <<'EOF'
{
  "${SHARED_CONFIG_ID}": {
    "name": "SharedProfile",
    "use_count": 1,
    "lastused": "2025-11-14 22:13:20",
    "lastused_tstamp": 1700000000,
    "valid": true,
    "dco": false
  }
}
EOF
    ;;
  sessions-list)
    if [ "${failSessions}" = "true" ]; then
      echo "sessions unavailable" >&2
      exit 1
    fi
    cat <<'EOF'
-----------------------------------------------------------------------------
        Path: ${SHARED_SESSION_ID}
     Created: Fri Nov 14 22:13:20 2025                  PID: 4242
       Owner: tester                                 Device: tun0
 Config name: SharedProfile
Connected to: udp:127.0.0.1:1194
      Status: Connection, Client connected
-----------------------------------------------------------------------------
EOF
    ;;
  session-stats)
    echo "{}"
    ;;
  session-start|session-manage|config-remove|config-import)
    echo "ok:${label}:$cmd"
    ;;
  *)
    echo "unknown:$cmd" >&2
    exit 1
    ;;
esac
`;
  fs.writeFileSync(scriptPath, script, { mode: 0o755 });
}

function makeSandbox() {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "operettui-omarchy-contract-"));
  const home = path.join(root, "home");
  const xdg = path.join(root, "xdg");
  const ovpn = path.join(root, "sample.ovpn");
  fs.mkdirSync(home, { recursive: true });
  fs.mkdirSync(xdg, { recursive: true });
  fs.writeFileSync(ovpn, "client\nremote 127.0.0.1 1194\n");

  const logA = path.join(root, "a.log");
  const logB = path.join(root, "b.log");
  const logPartial = path.join(root, "partial.log");
  fs.writeFileSync(logA, "");
  fs.writeFileSync(logB, "");
  fs.writeFileSync(logPartial, "");

  const fakeA = path.join(root, "fake_a.sh");
  const fakeB = path.join(root, "fake_b.sh");
  const fakePartial = path.join(root, "fake_partial.sh");
  writeFakeOpenvpn3(fakeA, logA, { label: "A" });
  writeFakeOpenvpn3(fakeB, logB, { label: "B" });
  writeFakeOpenvpn3(fakePartial, logPartial, { label: "partial", failSessions: true });

  return {
    root,
    env: envFor(home, xdg),
    ovpn,
    fakeA,
    fakeB,
    fakePartial,
    logA,
    logB,
    logPartial,
    cleanup() {
      fs.rmSync(root, { recursive: true, force: true });
    },
  };
}

function readLog(filePath) {
  return fs.readFileSync(filePath, "utf8").trim();
}

function clearLog(filePath) {
  fs.writeFileSync(filePath, "");
}

if (process.platform === "win32") {
  test("Omarchy CLI contract tests require POSIX shell fakes", { skip: "POSIX shell fakes require Unix" }, () => {});
} else {
  test("two-target collision rejects stale actions without touching target_b", () => {
    const sb = makeSandbox();
    try {
      let res = runCli(defaultBin, ["backend", "use", "openvpn3-linux", "--executable", sb.fakeA, "--json"], sb.env);
      assert.equal(res.status, 0, res.stderr);

      let state = Model.beginPoll(Model.createInitialState());
      res = runCli(defaultBin, ["status", "--json"], sb.env);
      assert.equal(res.status, 0, res.stderr);

      const appliedA = Model.applyStatusResponse(state, res.stdout, res.stderr, res.status, state.activePollGen);
      assert.equal(appliedA.applied, true);
      state = appliedA.state;
      assert.ok(state.selectionIdentity !== "");
      assert.equal(state.configs[0].path, SHARED_CONFIG_ID);
      assert.equal(state.sessions[0].path, SHARED_SESSION_ID);

      // Switch to target_b with colliding IDs.
      res = runCli(defaultBin, ["backend", "use", "openvpn3-linux", "--executable", sb.fakeB, "--json"], sb.env);
      assert.equal(res.status, 0, res.stderr);
      clearLog(sb.logB);

      const staleCommands = [
        Model.buildConnectArgs(SHARED_CONFIG_ID, state.selectionIdentity).args,
        Model.buildSessionActionArgs("disconnect", SHARED_SESSION_ID, state.selectionIdentity).args,
        Model.buildRemoveArgs(SHARED_CONFIG_ID, state.selectionIdentity).args,
        Model.buildImportArgs(sb.ovpn, "StaleProfile", true, state.selectionIdentity).args,
      ];

      for (const argv of staleCommands) {
        const act = runCli(defaultBin, argv, sb.env);
        assert.notEqual(act.status, 0, `expected non-zero exit for ${argv.join(" ")}`);
        const parsedErr = Model.parseErrorPayload(act.stderr, act.stdout);
        assert.equal(parsedErr.code, "stale_selection", `stderr was: ${act.stderr}`);
        assert.equal(parsedErr.staleSelection, true);

        const next = Model.applyActionResponse(state, act.stdout, act.stderr, act.status);
        assert.equal(next.ok, false);
        assert.equal(next.stale, true);
        assert.equal(next.shouldRefresh, true);
      }

      assert.equal(readLog(sb.logB), "", "target_b must not be invoked by stale target_a actions");
    } finally {
      sb.cleanup();
    }
  });

  test("switch while confirmation pending clears pendingConfirm on colliding IDs", () => {
    const sb = makeSandbox();
    try {
      let res = runCli(defaultBin, ["backend", "use", "openvpn3-linux", "--executable", sb.fakeA, "--json"], sb.env);
      assert.equal(res.status, 0, res.stderr);

      let state = Model.beginPoll(Model.createInitialState());
      res = runCli(defaultBin, ["status", "--json"], sb.env);
      assert.equal(res.status, 0, res.stderr);
      state = Model.applyStatusResponse(state, res.stdout, res.stderr, res.status, state.activePollGen).state;

      const confirm = Model.openRemoveConfirm(state, state.configs[0]);
      assert.ok(confirm);
      state.pendingConfirm = confirm;

      res = runCli(defaultBin, ["backend", "use", "openvpn3-linux", "--executable", sb.fakeB, "--json"], sb.env);
      assert.equal(res.status, 0, res.stderr);

      state = Model.beginPoll(state);
      res = runCli(defaultBin, ["status", "--json"], sb.env);
      assert.equal(res.status, 0, res.stderr);
      const appliedB = Model.applyStatusResponse(state, res.stdout, res.stderr, res.status, state.activePollGen);
      assert.equal(appliedB.selectionChanged, true);
      assert.equal(appliedB.state.pendingConfirm, null);

      const check = Model.validatePendingConfirm(appliedB.state, confirm);
      assert.equal(check.ok, false);
      assert.equal(check.stale, true);
      assert.equal(check.shouldRefresh, true);
    } finally {
      sb.cleanup();
    }
  });

  test("switch while poll pending ignores late poll1 and executes quick toggle on target_b", () => {
    const sb = makeSandbox();
    try {
      let res = runCli(defaultBin, ["backend", "use", "openvpn3-linux", "--executable", sb.fakeA, "--json"], sb.env);
      assert.equal(res.status, 0, res.stderr);

      let state = Model.beginPoll(Model.createInitialState());
      const poll1Gen = state.activePollGen;
      const poll1Res = runCli(defaultBin, ["status", "--json"], sb.env);
      assert.equal(poll1Res.status, 0, poll1Res.stderr);

      res = runCli(defaultBin, ["backend", "use", "openvpn3-linux", "--executable", sb.fakeB, "--json"], sb.env);
      assert.equal(res.status, 0, res.stderr);

      state = Model.beginPoll(state);
      const poll2Gen = state.activePollGen;
      const poll2Res = runCli(defaultBin, ["status", "--json"], sb.env);
      assert.equal(poll2Res.status, 0, poll2Res.stderr);

      const appliedB = Model.applyStatusResponse(state, poll2Res.stdout, poll2Res.stderr, poll2Res.status, poll2Gen);
      assert.equal(appliedB.applied, true);
      state = appliedB.state;
      const selB = state.selectionIdentity;

      const late = Model.applyStatusResponse(state, poll1Res.stdout, poll1Res.stderr, poll1Res.status, poll1Gen);
      assert.equal(late.applied, false);
      assert.equal(late.stalePoll, true);
      assert.equal(late.state.selectionIdentity, selB);

      clearLog(sb.logA);
      clearLog(sb.logB);
      const qt = Model.pickQuickToggleAction(state);
      assert.ok(qt);
      assert.equal(qt.selectionIdentity, selB);

      const act = runCli(defaultBin, qt.args, sb.env);
      assert.equal(act.status, 0, act.stderr);
      assert.equal(readLog(sb.logA), "");
      assert.ok(readLog(sb.logB).includes("session-manage"));
    } finally {
      sb.cleanup();
    }
  });

  test("partial and full outages disable quick toggle", () => {
    const sb = makeSandbox();
    try {
      let res = runCli(defaultBin, ["backend", "use", "openvpn3-linux", "--executable", sb.fakePartial, "--json"], sb.env);
      assert.equal(res.status, 0, res.stderr);

      let state = Model.beginPoll(Model.createInitialState());
      res = runCli(defaultBin, ["status", "--json"], sb.env);
      assert.equal(res.status, 0, res.stderr);
      state = Model.applyStatusResponse(state, res.stdout, res.stderr, res.status, state.activePollGen).state;
      assert.equal(state.sessionsAvailable, false);
      assert.equal(Model.pickQuickToggleAction(state), null);

      const missingExe = path.join(sb.root, "disappearing.sh");
      fs.writeFileSync(missingExe, "#!/bin/sh\nexit 0\n", { mode: 0o755 });
      res = runCli(defaultBin, ["backend", "use", "openvpn3-linux", "--executable", missingExe, "--json"], sb.env);
      assert.equal(res.status, 0, res.stderr);
      fs.unlinkSync(missingExe);

      state = Model.beginPoll(state);
      res = runCli(defaultBin, ["status", "--json"], sb.env);
      assert.notEqual(res.status, 0);
      state = Model.applyStatusResponse(state, res.stdout, res.stderr, res.status, state.activePollGen).state;
      assert.equal(state.configsAvailable, false);
      assert.equal(state.sessionsAvailable, false);
      assert.equal(Model.pickQuickToggleAction(state), null);
    } finally {
      sb.cleanup();
    }
  });

  test("default vs cli-only build parity", { skip: !cliOnlyBin ? "OPERETTUI_CLI_ONLY_BIN not set" : false }, () => {
    const sb = makeSandbox();
    try {
      const useRes = runCli(defaultBin, ["backend", "use", "openvpn3-linux", "--executable", sb.fakeA, "--json"], sb.env);
      assert.equal(useRes.status, 0, useRes.stderr);

      const showD = JSON.parse(runCli(defaultBin, ["backend", "show", "--json"], sb.env).stdout);
      const showC = JSON.parse(runCli(cliOnlyBin, ["backend", "show", "--json"], sb.env).stdout);
      assert.equal(showD.kind, "openvpn3-linux");
      assert.equal(showD.config_exists, true);
      assert.equal(showD.schema_version, 1);
      assert.deepEqual(showD, showC);

      const statusD = JSON.parse(runCli(defaultBin, ["status", "--json"], sb.env).stdout);
      const statusC = JSON.parse(runCli(cliOnlyBin, ["status", "--json"], sb.env).stdout);
      assert.deepEqual(statusD, statusC);

      const connD = runCli(defaultBin, Model.buildConnectArgs(SHARED_CONFIG_ID, statusD.selection_identity).args, sb.env);
      const connC = runCli(cliOnlyBin, Model.buildConnectArgs(SHARED_CONFIG_ID, statusC.selection_identity).args, sb.env);
      assert.equal(connD.status, connC.status);
      assert.deepEqual(JSON.parse(connD.stdout), JSON.parse(connC.stdout));

      const staleD = runCli(defaultBin, Model.buildConnectArgs(SHARED_CONFIG_ID, "stale-sel").args, sb.env);
      const staleC = runCli(cliOnlyBin, Model.buildConnectArgs(SHARED_CONFIG_ID, "stale-sel").args, sb.env);
      assert.equal(staleD.status, staleC.status);
      assert.deepEqual(JSON.parse(staleD.stderr), JSON.parse(staleC.stderr));

      for (const readArgs of [
        ["configs", "--json"],
        ["config", "list", "--json"],
        ["sessions", "--json"],
        ["stats", "--json"],
      ]) {
        const outD = runCli(defaultBin, readArgs, sb.env);
        const outC = runCli(cliOnlyBin, readArgs, sb.env);
        assert.equal(outD.status, 0, outD.stderr);
        assert.equal(outC.status, 0, outC.stderr);
        assert.deepEqual(JSON.parse(outD.stdout), JSON.parse(outC.stdout));
      }

      const logsD = runCli(defaultBin, ["logs", SHARED_SESSION_ID, "--json"], sb.env);
      const logsC = runCli(cliOnlyBin, ["logs", SHARED_SESSION_ID, "--json"], sb.env);
      assert.equal(logsD.status, logsC.status);
      assert.notEqual(logsD.status, 0);
      assert.deepEqual(JSON.parse(logsD.stderr), JSON.parse(logsC.stderr));
    } finally {
      sb.cleanup();
    }
  });
}
