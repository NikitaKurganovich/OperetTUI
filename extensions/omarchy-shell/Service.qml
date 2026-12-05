import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import "Model.js" as Model

Item {
  id: root

  property var settings: ({})
  property bool panelOpen: false

  property bool installed: true
  property bool probeDone: false
  property bool refreshing: false
  property string version: ""
  property string backend: ""
  property var capabilities: ({
    pauseResume: true,
    restart: true,
    sessionStats: true,
    multiSession: true,
    liveLogs: true
  })
  property var configs: []
  property var sessions: []
  property var stats: ({})
  property int connectedCount: 0
  property int pausedCount: 0
  property string actionStatus: ""
  property string lastError: ""

  readonly property int refreshIntervalSec: intSetting("refreshIntervalSec", 10, 5, 300)
  readonly property string resolvedBin: {
    var raw = String(setting("operettuiBin", "operettui") || "operettui").trim()
    return Model.isValidBinaryName(raw) ? raw : "operettui"
  }
  readonly property bool busy: probeProcess.running || statusProcess.running || actionProcess.running
  readonly property bool active: connectedCount > 0
  readonly property bool pausedOnly: !active && pausedCount > 0
  readonly property bool hasError: lastError !== "" || !installed
  readonly property string primaryProfileName: sessions.length > 0 ? String(sessions[0].configName || "") : ""

  // IPC status() string stays English for script callers.
  readonly property string statusText: {
    if (!installed) return "Missing binary"
    if (sessions.length === 0) return "Disconnected"
    var first = sessions[0]
    return String(first.configName || "VPN") + ": " + String(first.statusKind || "Unknown")
  }

  property string _configsSig: "[]"
  property string _sessionsSig: "[]"
  property string _statusOutput: ""
  property string _statusError: ""
  property string _actionOutput: ""
  property string _actionError: ""
  property bool _pendingFullStats: false

  function setting(name, fallback) {
    var value = settings ? settings[name] : undefined
    return value === undefined || value === null ? fallback : value
  }

  function intSetting(name, fallback, min, max) {
    var n = parseInt(String(setting(name, fallback)), 10)
    if (!isFinite(n)) n = fallback
    if (n < min) n = min
    if (n > max) n = max
    return n
  }

  onResolvedBinChanged: {
    probeDone = false
    probeBinary()
  }

  onPanelOpenChanged: {
    if (panelOpen) refresh(true)
  }

  Component.onCompleted: probeBinary()

  function probeBinary() {
    if (probeProcess.running) return
    probeProcess.command = [root.resolvedBin, "--version"]
    probeProcess.running = true
  }

  function refresh(forceStats) {
    if (!installed && probeDone) {
      probeBinary()
      return
    }
    if (statusProcess.running) {
      if (forceStats) _pendingFullStats = true
      return
    }
    refreshing = true
    _statusOutput = ""
    _statusError = ""
    var args = [root.resolvedBin, "status", "--json"]
    if (!forceStats && !root.panelOpen) args.push("--no-stats")
    statusProcess.command = args
    statusProcess.running = true
    pollWatchdog.restart()
  }

  function runAction(args, statusLabel) {
    if (!installed || actionProcess.running) return
    _actionOutput = ""
    _actionError = ""
    actionStatus = statusLabel || ""
    actionStatusTimer.stop()
    actionProcess.command = [root.resolvedBin].concat(args)
    actionProcess.running = true
    actionWatchdog.restart()
  }

  function connectProfile(configPath, label) {
    if (!configPath) return
    runAction(["connect", String(configPath), "--json"], label || "")
  }

  function disconnectSession(sessionPath, label) {
    if (!sessionPath) return
    runAction(["disconnect", String(sessionPath), "--json"], label || "")
  }

  function pauseSession(sessionPath, label) {
    if (!sessionPath) return
    runAction(["pause", String(sessionPath), "--json"], label || "")
  }

  function resumeSession(sessionPath, label) {
    if (!sessionPath) return
    runAction(["resume", String(sessionPath), "--json"], label || "")
  }

  function restartSession(sessionPath, label) {
    if (!sessionPath) return
    runAction(["restart", String(sessionPath), "--json"], label || "")
  }

  function toggleSessionPause(session, pauseLabel, resumeLabel) {
    if (!session) return
    var target = session.path || session.configName
    if (session.statusKind === "Paused") resumeSession(target, resumeLabel)
    else pauseSession(target, pauseLabel)
  }

  function quickToggle(labels) {
    var action = Model.pickQuickToggleAction({ sessions: root.sessions, configs: root.configs })
    if (!action) return false
    var l = labels || {}
    if (action.kind === "disconnect") disconnectSession(action.target, l.disconnecting || "")
    else if (action.kind === "resume") resumeSession(action.target, l.resuming || "")
    else if (action.kind === "connect") connectProfile(action.target, l.connecting || "")
    return true
  }

  function openTui() {
    Util.execArgv(["omarchy-launch-or-focus-tui", root.resolvedBin])
  }

  function applyStatus(rawStdout, rawStderr, exitCode) {
    pollWatchdog.stop()
    refreshing = false

    if (exitCode !== 0) {
      var errMsg = Model.clampString(rawStderr || rawStdout, 200)
      try {
        var errJson = JSON.parse(rawStderr || "{}")
        if (errJson && errJson.error) errMsg = Model.clampString(errJson.error, 200)
      } catch (e) {}
      if (/not found/i.test(errMsg) && /operettui/i.test(errMsg)) {
        installed = false
      }
      lastError = errMsg || "Status command failed"
      return
    }

    var parsed = Model.parseStatusPayload(rawStdout)
    if (!parsed.ok) {
      lastError = parsed.error
      return
    }

    var data = parsed.data
    installed = true
    version = data.version
    backend = data.backend
    capabilities = data.capabilities
    stats = data.stats
    connectedCount = data.connectedCount
    pausedCount = data.pausedCount
    lastError = data.errors.length > 0 ? data.errors[0] : ""

    var cSig = JSON.stringify(data.configs)
    if (cSig !== _configsSig) {
      _configsSig = cSig
      configs = data.configs
    }

    var sSig = JSON.stringify(data.sessions)
    if (sSig !== _sessionsSig) {
      _sessionsSig = sSig
      sessions = data.sessions
    }
  }

  Timer {
    id: refreshTimer
    interval: root.refreshIntervalSec * 1000
    repeat: true
    running: true
    onTriggered: root.refresh(root.panelOpen)
  }

  Timer {
    id: delayedRefresh
    interval: 450
    repeat: false
    onTriggered: root.refresh(true)
  }

  Timer {
    id: actionStatusTimer
    interval: 3000
    repeat: false
    onTriggered: root.actionStatus = ""
  }

  Timer {
    id: pollWatchdog
    interval: 15000
    repeat: false
    onTriggered: {
      if (statusProcess.running) statusProcess.running = false
      root.refreshing = false
    }
  }

  Timer {
    id: actionWatchdog
    interval: 30000
    repeat: false
    onTriggered: {
      if (actionProcess.running) actionProcess.running = false
      root.actionStatus = ""
    }
  }

  Process {
    id: probeProcess
    running: false
    command: []
    onExited: function(exitCode) {
      root.probeDone = true
      root.installed = (exitCode === 0)
      if (root.installed) root.refresh(root.panelOpen)
      else {
        root.configs = []
        root.sessions = []
        root.stats = ({})
        root.connectedCount = 0
        root.pausedCount = 0
      }
    }
  }

  Process {
    id: statusProcess
    running: false
    command: []
    stdout: StdioCollector { id: statusStdout; waitForEnd: true; onStreamFinished: root._statusOutput = text }
    stderr: StdioCollector { id: statusStderr; waitForEnd: true; onStreamFinished: root._statusError = text }
    onExited: function(exitCode) {
      var stdout = String(statusStdout.text || root._statusOutput || "")
      var stderr = String(statusStderr.text || root._statusError || "")
      root.applyStatus(stdout, stderr, exitCode)
      if (root._pendingFullStats) {
        root._pendingFullStats = false
        root.refresh(true)
      }
    }
  }

  Process {
    id: actionProcess
    running: false
    command: []
    stdout: StdioCollector { id: actionStdout; waitForEnd: true; onStreamFinished: root._actionOutput = text }
    stderr: StdioCollector { id: actionStderr; waitForEnd: true; onStreamFinished: root._actionError = text }
    onExited: function(exitCode) {
      actionWatchdog.stop()
      var stdout = String(actionStdout.text || root._actionOutput || "")
      var stderr = String(actionStderr.text || root._actionError || "")
      if (exitCode !== 0) {
        var msg = Model.clampString(stderr || stdout, 200)
        try {
          var errJson = JSON.parse(stderr || "{}")
          if (errJson && errJson.error) msg = Model.clampString(errJson.error, 200)
        } catch (e) {}
        root.lastError = msg || "Action failed"
        root.actionStatus = root.lastError
        actionStatusTimer.restart()
      } else {
        root.lastError = ""
        root.actionStatus = ""
      }
      delayedRefresh.restart()
    }
  }
}
