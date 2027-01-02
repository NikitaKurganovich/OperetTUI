import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import "Model.js" as Model

Item {
  id: root

  property var settings: ({})
  property bool panelOpen: false
  property string staleSelectionMessage: "Backend selection changed — refreshing…"

  property var _state: Model.createInitialState()
  readonly property bool installed: _state.installed
  readonly property bool refreshing: _state.refreshing
  readonly property bool configsAvailable: _state.configsAvailable
  readonly property bool sessionsAvailable: _state.sessionsAvailable
  readonly property string version: _state.version
  readonly property string backend: _state.backend
  readonly property string selectionIdentity: _state.selectionIdentity
  readonly property var capabilities: _state.capabilities
  readonly property var configs: _state.configs
  readonly property var sessions: _state.sessions
  readonly property var stats: _state.stats
  readonly property int connectedCount: _state.connectedCount
  readonly property int pausedCount: _state.pausedCount
  readonly property string lastError: _state.lastError

  property string actionStatus: ""

  readonly property int refreshIntervalSec: intSetting("refreshIntervalSec", 10, 5, 300)
  readonly property string resolvedBin: {
    var raw = String(setting("operettuiBin", "operettui") || "operettui").trim()
    return Model.isValidBinaryName(raw) ? raw : "operettui"
  }
  readonly property bool busy: statusProcess.running || actionProcess.running
  readonly property bool pickerRunning: pickerProbeProcess.running || filePickerProcess.running
  readonly property bool active: connectedCount > 0
  readonly property bool pausedOnly: !active && pausedCount > 0
  readonly property bool hasError: lastError !== "" || !installed
  readonly property string primaryProfileName: sessions.length > 0 ? String(sessions[0].configName || "") : ""

  readonly property string statusText: {
    if (!installed) return "Missing binary"
    if (!sessionsAvailable) return "Status unavailable"
    if (sessions.length === 0) return "Disconnected"
    var first = sessions[0]
    return String(first.configName || "VPN") + ": " + String(first.statusKind || "Unknown")
  }

  property string _statusBin: ""
  property int _statusPollGen: 0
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
  signal selectionChanged(string newIdentity)

  function setting(name, fallback) {
    var value = settings ? settings[name] : undefined
    return value === undefined || value === null ? fallback : value
  }

  function intSetting(name, fallback, min, max) {
    var n = parseInt(String(setting(name, fallback)), 10)
    if (!isFinite(n)) n = fallback
    return Math.max(min, Math.min(max, n))
  }

  onResolvedBinChanged: {
    _statusBin = ""
    _state = Model.createInitialState()
    refresh(panelOpen)
  }

  onPanelOpenChanged: {
    if (panelOpen) refresh(true)
  }

  Component.onCompleted: refresh(panelOpen)

  function refresh(forceStats) {
    if (statusProcess.running || actionProcess.running) {
      if (forceStats) _pendingFullStats = true
      return
    }
    _state = Model.beginPoll(_state)
    _statusOutput = ""
    _statusError = ""
    _statusBin = root.resolvedBin
    _statusPollGen = _state.activePollGen
    var args = [_statusBin, "status", "--json"]
    if (!forceStats && !root.panelOpen) args.push("--no-stats")
    statusProcess.command = args
    statusProcess.running = true
    pollWatchdog.restart()
  }

  function invalidateForSelectionChange(message) {
    var msg = message || root.staleSelectionMessage
    var next = Model.cloneState(_state)
    next.configsAvailable = false
    next.sessionsAvailable = false
    next.selectionIdentity = ""
    next.pollGeneration = (next.pollGeneration || 0) + 1
    next.lastError = msg
    _state = next
    actionStatus = msg
    actionStatusTimer.restart()
    root.selectionChanged("")
    if (actionProcess.running) delayedRefresh.restart()
    else refresh(true)
  }

  function runAction(args, statusLabel) {
    if (!installed || busy) return false
    var next = Model.cloneState(_state)
    next.configsAvailable = false
    next.sessionsAvailable = false
    _state = next
    _actionOutput = ""
    _actionError = ""
    actionStatus = statusLabel || ""
    actionStatusTimer.stop()
    actionProcess.command = [root.resolvedBin].concat(args)
    actionProcess.running = true
    actionWatchdog.restart()
    return true
  }

  function dispatchRowAction(kind, targetPath, label, expectedSelection) {
    if (!installed || busy) return false
    var res = Model.validateRowAction(_state, kind, {
      path: targetPath,
      selectionIdentity: expectedSelection || selectionIdentity
    })
    if (!res.ok) {
      if (res.stale) invalidateForSelectionChange(root.staleSelectionMessage)
      return false
    }
    return runAction(res.args, label || "")
  }

  function connectProfile(path, label, sel) { return dispatchRowAction("connect", path, label, sel) }
  function disconnectSession(path, label, sel) { return dispatchRowAction("disconnect", path, label, sel) }
  function pauseSession(path, label, sel) { return dispatchRowAction("pause", path, label, sel) }
  function resumeSession(path, label, sel) { return dispatchRowAction("resume", path, label, sel) }
  function restartSession(path, label, sel) { return dispatchRowAction("restart", path, label, sel) }

  function importConfig(filePath, name, persistent, label, expectedSelection) {
    if (!installed || busy || !configsAvailable || !capabilities.importConfig) return false
    var sel = Model.selectionId(root.selectionIdentity)
    if (!sel || (expectedSelection && Model.selectionId(expectedSelection) !== sel)) {
      invalidateForSelectionChange(root.staleSelectionMessage)
      return false
    }
    var built = Model.buildImportArgs(filePath, name, persistent, sel)
    if (!built.ok) {
      actionStatus = built.error
      actionStatusTimer.restart()
      return false
    }
    return runAction(built.args, label || "")
  }

  function removeConfig(configTarget, label, expectedSelection) {
    if (!installed || busy) return false
    var check = Model.validatePendingConfirm(_state, {
      kind: "remove",
      path: configTarget,
      name: "",
      selectionIdentity: expectedSelection || selectionIdentity
    })
    if (!check.ok) {
      if (check.stale) invalidateForSelectionChange(root.staleSelectionMessage)
      else { actionStatus = check.error; actionStatusTimer.restart() }
      return false
    }
    return runAction(check.args, label || "")
  }

  function toggleSessionPause(session, pauseLabel, resumeLabel) {
    if (!session) return
    var sel = session.selectionIdentity || root.selectionIdentity
    if (session.statusKind === "Paused") resumeSession(session.path, resumeLabel, sel)
    else pauseSession(session.path, pauseLabel, sel)
  }

  function quickToggle(labels) {
    if (busy) return false
    var action = Model.pickQuickToggleAction(_state)
    if (!action) return false
    var l = labels || {}
    var label = action.kind === "disconnect" ? l.disconnecting : (action.kind === "resume" ? l.resuming : l.connecting)
    return dispatchRowAction(action.kind, action.target, label || "", action.selectionIdentity)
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

  function openTui() {
    Util.execArgv(["omarchy-launch-or-focus-tui", root.resolvedBin])
  }

  Timer { id: refreshTimer; interval: root.refreshIntervalSec * 1000; repeat: true; running: true; onTriggered: root.refresh(root.panelOpen) }
  Timer { id: delayedRefresh; interval: 450; repeat: false; onTriggered: root.refresh(true) }
  Timer { id: actionStatusTimer; interval: 3000; repeat: false; onTriggered: root.actionStatus = "" }

  Timer {
    id: pollWatchdog
    interval: 15000
    repeat: false
    onTriggered: {
      root._statusBin = ""
      if (statusProcess.running) statusProcess.running = false
      var next = Model.cloneState(root._state)
      next.pollGeneration = (next.pollGeneration || 0) + 1
      next.refreshing = false
      next.configsAvailable = false
      next.sessionsAvailable = false
      next.selectionIdentity = ""
      next.lastError = "Status command timed out"
      root._state = next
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
    id: statusProcess
    running: false
    command: []
    stdout: StdioCollector { id: statusStdout; waitForEnd: true; onStreamFinished: root._statusOutput = text }
    stderr: StdioCollector { id: statusStderr; waitForEnd: true; onStreamFinished: root._statusError = text }
    onExited: function(exitCode) {
      pollWatchdog.stop()
      if (root._statusBin === root.resolvedBin) {
        var stdout = String(statusStdout.text || root._statusOutput || "")
        var stderr = String(statusStderr.text || root._statusError || "")
        var prevSel = root._state.selectionIdentity
        var res = Model.applyStatusResponse(root._state, stdout, stderr, exitCode, root._statusPollGen)
        if (res.applied) {
          root._state = res.state
          if (res.selectionChanged || (prevSel !== "" && res.state.selectionIdentity === "")) {
            root.selectionChanged(res.state.selectionIdentity)
          }
        }
      }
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
      var res = Model.applyActionResponse(
        root._state,
        String(actionStdout.text || root._actionOutput || ""),
        String(actionStderr.text || root._actionError || ""),
        exitCode
      )
      root._state = res.state
      if (res.stale) {
        root.invalidateForSelectionChange(root.staleSelectionMessage || res.error)
        return
      }
      root.actionStatus = res.ok ? "" : res.error
      if (!res.ok) actionStatusTimer.restart()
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
            "zenity", "--file-selection", "--title=" + root._pickerTitle,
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
          filePickerProcess.command = ["kdialog", "--getopenfilename", ".", "*.ovpn *.conf|" + root._pickerFilterLabel]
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
      var picked = (String(pickerStdout.text || root._pickerStdout || "").split(/\r?\n/)[0] || "").trim()
      if (exitCode === 0 && picked !== "") root.filePicked(picked)
    }
  }
}
