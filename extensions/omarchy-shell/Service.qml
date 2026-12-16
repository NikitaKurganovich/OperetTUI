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
  property bool configsAvailable: false
  property bool sessionsAvailable: false
  property string version: ""
  property string backend: ""
  property var capabilities: ({
    pauseResume: true,
    restart: true,
    sessionStats: true,
    multiSession: true,
    liveLogs: true,
    importConfig: true,
    removeConfig: true,
    manageConfig: true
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
  readonly property bool pickerRunning: pickerProbeProcess.running || filePickerProcess.running
  readonly property bool active: connectedCount > 0
  readonly property bool pausedOnly: !active && pausedCount > 0
  readonly property bool hasError: lastError !== "" || !installed
  readonly property string primaryProfileName: sessions.length > 0 ? String(sessions[0].configName || "") : ""

  // IPC status() string stays English for script callers.
  readonly property string statusText: {
    if (!installed) return "Missing binary"
    if (!sessionsAvailable) return "Status unavailable"
    if (sessions.length === 0) return "Disconnected"
    var first = sessions[0]
    return String(first.configName || "VPN") + ": " + String(first.statusKind || "Unknown")
  }

  property string _configsSig: "[]"
  property string _sessionsSig: "[]"
  property string _statusBin: ""
  property string _statusOutput: ""
  property string _statusError: ""
  property string _actionOutput: ""
  property string _actionError: ""
  property bool _pendingFullStats: false
  property string _pickerTitle: ""
  property string _pickerFilterLabel: ""
  property string _pickerProbeCandidate: ""
  property string _pickerStdout: ""

  signal filePickerUnavailable()
  signal filePicked(string filePath)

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
    _statusBin = ""
    configsAvailable = false
    sessionsAvailable = false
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
    if (statusProcess.running || actionProcess.running) {
      if (forceStats) _pendingFullStats = true
      return
    }
    refreshing = true
    _statusOutput = ""
    _statusError = ""
    _statusBin = root.resolvedBin
    var args = [_statusBin, "status", "--json"]
    if (!forceStats && !root.panelOpen) args.push("--no-stats")
    statusProcess.command = args
    statusProcess.running = true
    pollWatchdog.restart()
  }

  function currentId(items, id) {
    return items.some(function(item) { return item.path === id })
  }

  function runAction(args, statusLabel) {
    if (!installed || busy) return false
    configsAvailable = false
    sessionsAvailable = false
    _actionOutput = ""
    _actionError = ""
    actionStatus = statusLabel || ""
    actionStatusTimer.stop()
    actionProcess.command = [root.resolvedBin].concat(args)
    actionProcess.running = true
    actionWatchdog.restart()
    return true
  }

  function connectProfile(configPath, label) {
    if (!configsAvailable || !currentId(configs, configPath)) return false
    return runAction(["connect", String(configPath), "--json"], label || "")
  }

  function disconnectSession(sessionPath, label) {
    if (!sessionsAvailable || !currentId(sessions, sessionPath)) return false
    return runAction(["disconnect", String(sessionPath), "--json"], label || "")
  }

  function pauseSession(sessionPath, label) {
    if (!sessionsAvailable || !currentId(sessions, sessionPath) || !capabilities.pauseResume) return false
    return runAction(["pause", String(sessionPath), "--json"], label || "")
  }

  function resumeSession(sessionPath, label) {
    if (!sessionsAvailable || !currentId(sessions, sessionPath) || !capabilities.pauseResume) return false
    return runAction(["resume", String(sessionPath), "--json"], label || "")
  }

  function restartSession(sessionPath, label) {
    if (!sessionsAvailable || !currentId(sessions, sessionPath) || !capabilities.restart) return false
    return runAction(["restart", String(sessionPath), "--json"], label || "")
  }

  function importConfig(filePath, name, persistent, label) {
    if (!installed || busy || !configsAvailable || !capabilities.importConfig) return false
    var built = Model.buildImportArgs(filePath, name, persistent)
    if (!built.ok) {
      root.lastError = built.error
      root.actionStatus = built.error
      actionStatusTimer.restart()
      return false
    }
    return runAction(built.args, label || "")
  }

  function removeConfig(configTarget, label) {
    if (!installed || busy || !configsAvailable || !sessionsAvailable
        || !capabilities.removeConfig || !currentId(configs, configTarget)) return false
    var built = Model.buildRemoveArgs(configTarget)
    if (!built.ok) {
      root.lastError = built.error
      root.actionStatus = built.error
      actionStatusTimer.restart()
      return false
    }
    return runAction(built.args, label || "")
  }

  function pickConfigFile(title, filterLabel) {
    if (!installed || busy || pickerRunning) return false
    _pickerTitle = Model.clampString(title || "Import OpenVPN Profile", 128)
    _pickerFilterLabel = Model.clampString(filterLabel || "OpenVPN profiles", 64)
    _pickerProbeCandidate = "zenity"
    pickerProbeProcess.command = ["zenity", "--version"]
    pickerProbeProcess.running = true
    return true
  }

  function toggleSessionPause(session, pauseLabel, resumeLabel) {
    if (!session) return
    var target = session.path
    if (session.statusKind === "Paused") resumeSession(target, resumeLabel)
    else pauseSession(target, pauseLabel)
  }

  function quickToggle(labels) {
    if (busy) return false
    var action = Model.pickQuickToggleAction({
      sessions: sessions, configs: configs, capabilities: capabilities,
      configsAvailable: configsAvailable, sessionsAvailable: sessionsAvailable
    })
    if (!action) return false
    var l = labels || {}
    if (action.kind === "disconnect") return disconnectSession(action.target, l.disconnecting || "")
    if (action.kind === "resume") return resumeSession(action.target, l.resuming || "")
    return connectProfile(action.target, l.connecting || "")
  }

  function openTui() {
    Util.execArgv(["omarchy-launch-or-focus-tui", root.resolvedBin])
  }

  function applyStatus(rawStdout, rawStderr, exitCode) {
    pollWatchdog.stop()
    refreshing = false
    configsAvailable = false
    sessionsAvailable = false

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
    configsAvailable = data.configsAvailable
    sessionsAvailable = data.sessionsAvailable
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
      root._statusBin = ""
      if (statusProcess.running) statusProcess.running = false
      root.refreshing = false
      root.configsAvailable = false
      root.sessionsAvailable = false
      root.lastError = "Status command timed out"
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
        root._configsSig = "[]"
        root._sessionsSig = "[]"
        root.configsAvailable = false
        root.sessionsAvailable = false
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
      if (root._statusBin === root.resolvedBin) root.applyStatus(stdout, stderr, exitCode)
      else root.refreshing = false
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

  Process {
    id: pickerProbeProcess
    running: false
    command: []
    onExited: function(exitCode) {
      if (root._pickerProbeCandidate === "zenity") {
        if (exitCode === 0) {
          root._pickerStdout = ""
          filePickerProcess.command = [
            "zenity",
            "--file-selection",
            "--title=" + root._pickerTitle,
            "--file-filter=" + root._pickerFilterLabel + " | *.ovpn *.conf",
            "--file-filter=All files | *"
          ]
          filePickerProcess.running = true
        } else {
          root._pickerProbeCandidate = "kdialog"
          pickerProbeProcess.command = ["kdialog", "--version"]
          pickerProbeProcess.running = true
        }
      } else if (root._pickerProbeCandidate === "kdialog") {
        if (exitCode === 0) {
          root._pickerStdout = ""
          filePickerProcess.command = [
            "kdialog",
            "--getopenfilename",
            ".",
            "*.ovpn *.conf|" + root._pickerFilterLabel
          ]
          filePickerProcess.running = true
        } else {
          root.filePickerUnavailable()
        }
      }
    }
  }

  Process {
    id: filePickerProcess
    running: false
    command: []
    stdout: StdioCollector { id: pickerStdout; waitForEnd: true; onStreamFinished: root._pickerStdout = text }
    onExited: function(exitCode) {
      var raw = String(pickerStdout.text || root._pickerStdout || "")
      var firstLine = raw.split(/\r?\n/)[0] || ""
      var picked = firstLine.trim()
      if (exitCode === 0 && picked !== "") {
        root.filePicked(picked)
      }
    }
  }
}
