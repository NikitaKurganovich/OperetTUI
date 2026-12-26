.pragma library

const MAX_PAYLOAD_BYTES = 524288
const MAX_ITEMS = 256
const MAX_STRING_LEN = 256
const MAX_ERRORS = 16

function clampString(value, maxLen) {
  var limit = typeof maxLen === "number" && maxLen > 0 ? maxLen : MAX_STRING_LEN
  if (value === null || value === undefined) return ""
  var str = String(value)
    .replace(/[\u0000-\u001F\u007F]/g, " ")
    .replace(/\s+/g, " ")
    .trim()
  if (str.length > limit) return str.slice(0, limit - 1) + "…"
  return str
}

function neutralizeMarkup(value) {
  if (value === null || value === undefined) return ""
  return String(value)
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;")
}

function isValidBinaryName(value) {
  if (typeof value !== "string") return false
  var trimmed = value.trim()
  if (trimmed.length === 0 || trimmed.length > MAX_STRING_LEN) return false
  if (/[\u0000-\u001F\u007F]/.test(trimmed)) return false
  if (trimmed.charAt(0) === "-") return false
  return true
}

function toSafeNumber(value) {
  var n = Number(value)
  if (!isFinite(n) || n < 0) return 0
  return n
}

// IDs travel between the CLI and argv unchanged. Display strings are sanitized separately.
function opaqueId(value) {
  if (typeof value !== "string" || value.trim() === "" || value.charAt(0) === "-") return ""
  if (/[\u0000-\u001F\u007F]/.test(value)) return ""
  return value
}

function selectionId(value) {
  if (typeof value !== "string" || value.trim() === "" || value.charAt(0) === "-") return ""
  if (/[\u0000-\u001F\u007F]/.test(value)) return ""
  return value
}

function normalizeConfig(raw, selectionIdentity) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null
  var path = opaqueId(raw.path)
  if (!path) return null
  var name = clampString(raw.name, 128) || clampString(path, 128)
  return {
    path: path,
    name: name,
    useCount: Math.floor(toSafeNumber(raw.use_count)),
    dco: raw.dco === true,
    valid: raw.valid !== false,
    lastUsed: clampString(raw.last_used, 64),
    lastUsedTstamp: toSafeNumber(raw.last_used_tstamp),
    imported: clampString(raw.imported, 64),
    selectionIdentity: selectionId(selectionIdentity)
  }
}

function normalizeSession(raw, selectionIdentity) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null
  var path = opaqueId(raw.path)
  if (!path) return null
  var configName = clampString(raw.config_name, 128) || clampString(path, 128)
  return {
    path: path,
    configName: configName,
    device: clampString(raw.device, 32),
    connectedTo: clampString(raw.connected_to, 128),
    status: clampString(raw.status, 128),
    statusKind: clampString(raw.status_kind, 32) || "Unknown",
    pid: raw.pid !== null && raw.pid !== undefined ? Math.floor(toSafeNumber(raw.pid)) : 0,
    owner: clampString(raw.owner, 64),
    created: clampString(raw.created, 64),
    selectionIdentity: selectionId(selectionIdentity)
  }
}

function normalizeStats(raw) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null
  return {
    bytesIn: toSafeNumber(raw.BYTES_IN),
    bytesOut: toSafeNumber(raw.BYTES_OUT),
    tunBytesIn: toSafeNumber(raw.TUN_BYTES_IN),
    tunBytesOut: toSafeNumber(raw.TUN_BYTES_OUT),
    packetsIn: toSafeNumber(raw.PACKETS_IN),
    packetsOut: toSafeNumber(raw.PACKETS_OUT),
    tunPacketsIn: toSafeNumber(raw.TUN_PACKETS_IN),
    tunPacketsOut: toSafeNumber(raw.TUN_PACKETS_OUT),
    keepaliveTimeout: Math.floor(toSafeNumber(raw.KEEPALIVE_TIMEOUT)),
    nReconnect: Math.floor(toSafeNumber(raw.N_RECONNECT))
  }
}

function normalizeCapabilities(raw) {
  var src = raw && typeof raw === "object" && !Array.isArray(raw) ? raw : {}
  return {
    pauseResume: src.pause_resume !== false,
    restart: src.restart !== false,
    sessionStats: src.session_stats !== false,
    multiSession: src.multi_session !== false,
    liveLogs: src.live_logs !== false,
    importConfig: src.import_config !== false,
    removeConfig: src.remove_config !== false,
    manageConfig: src.manage_config !== false
  }
}

function deriveProfileName(filePath) {
  if (typeof filePath !== "string") return ""
  var normalized = filePath.replace(/\\/g, "/").trim()
  if (normalized === "") return ""
  var parts = normalized.split("/")
  var base = ""
  for (var i = parts.length - 1; i >= 0; i--) {
    if (parts[i] !== "") {
      base = parts[i]
      break
    }
  }
  if (base === "") return ""
  var stem = base.replace(/\.(ovpn|conf)$/i, "")
  var cleaned = clampString(stem, 64).replace(/^-+/, "").trim()
  return clampString(cleaned, 64)
}

function validateImportInput(filePath, name) {
  if (typeof filePath !== "string") {
    return { ok: false, error: "File path is required" }
  }
  if (/[\u0000-\u001F\u007F]/.test(filePath)) {
    return { ok: false, error: "File path contains invalid control characters" }
  }
  var trimmedPath = filePath.trim()
  if (trimmedPath.length === 0) {
    return { ok: false, error: "File path is required" }
  }
  if (trimmedPath.length > 1024) {
    return { ok: false, error: "File path exceeds maximum length" }
  }

  var trimmedName = ""
  if (name !== undefined && name !== null) {
    var rawName = String(name)
    if (/[\u0000-\u001F\u007F]/.test(rawName)) {
      return { ok: false, error: "Profile name contains invalid control characters" }
    }
    trimmedName = rawName.trim()
    if (trimmedName.length > 128) {
      return { ok: false, error: "Profile name exceeds maximum length" }
    }
    if (trimmedName.charAt(0) === "-") {
      return { ok: false, error: "Profile name must not start with '-'" }
    }
  }

  return {
    ok: true,
    filePath: trimmedPath,
    name: trimmedName
  }
}

function parseErrorPayload(rawStderr, rawStdout) {
  var code = ""
  var message = ""
  var trimmed = typeof rawStderr === "string" ? rawStderr.trim() : ""
  if (trimmed !== "") {
    try {
      var parsed = JSON.parse(trimmed)
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        code = typeof parsed.code === "string" ? clampString(parsed.code, 64) : ""
        message = parsed.error ? clampString(parsed.error, 200) : ""
      }
    } catch (e) {}
  }
  if (!message) {
    message = clampString(rawStderr || rawStdout, 200)
  }
  return {
    code: code,
    message: message,
    staleSelection: code === "stale_selection"
  }
}

function buildConnectArgs(configId, selectionIdentity) {
  var sel = selectionId(selectionIdentity)
  if (!sel) return { ok: false, error: "Missing active backend selection" }
  var id = opaqueId(configId)
  if (!id) return { ok: false, error: "Invalid profile target" }
  return {
    ok: true,
    args: ["connect", "--selection", sel, "--id", id, "--json"]
  }
}

function buildSessionActionArgs(action, sessionId, selectionIdentity) {
  if (action !== "disconnect" && action !== "pause" && action !== "resume" && action !== "restart") {
    return { ok: false, error: "Invalid session action" }
  }
  var sel = selectionId(selectionIdentity)
  if (!sel) return { ok: false, error: "Missing active backend selection" }
  var id = opaqueId(sessionId)
  if (!id) return { ok: false, error: "Invalid session target" }
  return {
    ok: true,
    args: [action, "--selection", sel, "--id", id, "--json"]
  }
}

function buildImportArgs(filePath, name, persistent, selectionIdentity) {
  var sel = selectionId(selectionIdentity)
  if (!sel) return { ok: false, error: "Missing active backend selection" }
  var validated = validateImportInput(filePath, name)
  if (!validated.ok) {
    return validated
  }
  var args = ["config", "import", validated.filePath, "--selection", sel]
  if (validated.name !== "") {
    args.push("--name")
    args.push(validated.name)
  }
  if (persistent === false) {
    args.push("--ephemeral")
  }
  args.push("--json")
  var displayName = validated.name || deriveProfileName(validated.filePath) || clampString(validated.filePath, 64)
  return {
    ok: true,
    args: args,
    displayName: displayName
  }
}

function buildRemoveArgs(configTarget, selectionIdentity) {
  var sel = selectionId(selectionIdentity)
  if (!sel) return { ok: false, error: "Missing active backend selection" }
  var id = opaqueId(configTarget)
  if (!id) return { ok: false, error: "Invalid profile target" }
  return {
    ok: true,
    args: ["config", "remove", "--selection", sel, "--id", id, "--json"]
  }
}

function parseStatusPayload(raw) {
  if (typeof raw !== "string" || raw.trim() === "") {
    return { ok: false, error: "Empty status response" }
  }
  if (raw.length > MAX_PAYLOAD_BYTES) {
    return { ok: false, error: "Status payload exceeded size limit" }
  }

  var parsed = null
  try {
    parsed = JSON.parse(raw)
  } catch (e) {
    return { ok: false, error: "Invalid JSON status payload" }
  }

  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
    return { ok: false, error: "Malformed status payload" }
  }

  var selectionIdentity = selectionId(parsed.selection_identity)

  var rawConfigs = Array.isArray(parsed.configs) ? parsed.configs : []
  var configs = []
  for (var i = 0; i < rawConfigs.length && configs.length < MAX_ITEMS; i++) {
    var cfg = normalizeConfig(rawConfigs[i], selectionIdentity)
    if (cfg) configs.push(cfg)
  }

  var rawSessions = Array.isArray(parsed.sessions) ? parsed.sessions : []
  var sessions = []
  var connectedCount = 0
  var pausedCount = 0
  for (var j = 0; j < rawSessions.length && sessions.length < MAX_ITEMS; j++) {
    var ses = normalizeSession(rawSessions[j], selectionIdentity)
    if (ses) {
      sessions.push(ses)
      if (ses.statusKind === "Connected") connectedCount += 1
      else if (ses.statusKind === "Paused") pausedCount += 1
    }
  }

  var stats = Object.create(null)
  if (parsed.stats && typeof parsed.stats === "object" && !Array.isArray(parsed.stats)) {
    var statKeys = Object.keys(parsed.stats)
    for (var k = 0; k < statKeys.length && k < MAX_ITEMS; k++) {
      var key = opaqueId(statKeys[k])
      if (!key) continue
      var st = normalizeStats(parsed.stats[statKeys[k]])
      if (st) stats[key] = st
    }
  }

  var rawErrors = Array.isArray(parsed.errors) ? parsed.errors : []
  var errors = []
  for (var m = 0; m < rawErrors.length && errors.length < MAX_ERRORS; m++) {
    var errStr = clampString(rawErrors[m], 256)
    if (errStr) errors.push(errStr)
  }

  // Legacy CLI builds only report a flat error list. Treat an error there
  // conservatively because it cannot identify which inventory read failed.
  var observations = parsed.observations
  var configsAvailable = Array.isArray(parsed.configs) && configs.length === rawConfigs.length
    && (observations ? observations.configs_available === true : rawErrors.length === 0)
  var sessionsAvailable = Array.isArray(parsed.sessions) && sessions.length === rawSessions.length
    && (observations ? observations.sessions_available === true : rawErrors.length === 0)

  return {
    ok: true,
    data: {
      configsAvailable: configsAvailable,
      sessionsAvailable: sessionsAvailable,
      version: clampString(parsed.version, 128),
      backend: clampString(parsed.backend, 64),
      selectionIdentity: selectionIdentity,
      capabilities: normalizeCapabilities(parsed.capabilities),
      configs: configs,
      sessions: sessions,
      stats: stats,
      connectedCount: connectedCount,
      pausedCount: pausedCount,
      errors: errors
    }
  }
}

function formatBytes(bytes, formatNumberFn) {
  var units = ["B", "KiB", "MiB", "GiB", "TiB"]
  var num = Number(bytes)
  if (!isFinite(num) || num < 0) num = 0
  var fmt = typeof formatNumberFn === "function" ? formatNumberFn : null

  if (num < 1024) {
    var whole = Math.round(num)
    return (fmt ? fmt(whole, 0) : String(whole)) + " B"
  }

  var unitIdx = 0
  while (num >= 1024 && unitIdx + 1 < units.length) {
    num /= 1024
    unitIdx += 1
  }

  var rendered = fmt ? fmt(num, 1) : num.toFixed(1)
  return rendered + " " + units[unitIdx]
}

function pickQuickToggleAction(state) {
  if (!state || state.configsAvailable === false || state.sessionsAvailable === false) return null
  var sel = selectionId(state.selectionIdentity)
  if (!sel) return null
  var sessions = state && Array.isArray(state.sessions) ? state.sessions : []
  var configs = state && Array.isArray(state.configs) ? state.configs : []

  for (var i = 0; i < sessions.length; i++) {
    var s = sessions[i]
    if (s.selectionIdentity && s.selectionIdentity !== sel) continue
    if (opaqueId(s.path) && (s.statusKind === "Connected" || s.statusKind === "Connecting" || s.statusKind === "AuthRequired")) {
      var discArgs = buildSessionActionArgs("disconnect", s.path, sel)
      if (!discArgs.ok) return null
      return {
        kind: "disconnect",
        target: s.path,
        label: s.configName,
        selectionIdentity: sel,
        args: discArgs.args
      }
    }
  }

  for (var j = 0; j < sessions.length; j++) {
    var p = sessions[j]
    if (p.selectionIdentity && p.selectionIdentity !== sel) continue
    if (p.statusKind === "Paused") {
      if (!opaqueId(p.path) || (state.capabilities && !state.capabilities.pauseResume)) return null
      var resArgs = buildSessionActionArgs("resume", p.path, sel)
      if (!resArgs.ok) return null
      return {
        kind: "resume",
        target: p.path,
        label: p.configName,
        selectionIdentity: sel,
        args: resArgs.args
      }
    }
  }

  var best = null
  for (var k = 0; k < configs.length; k++) {
    var c = configs[k]
    if (c.selectionIdentity && c.selectionIdentity !== sel) continue
    if (!opaqueId(c.path) || c.valid === false) continue
    if (!best || toSafeNumber(c.lastUsedTstamp) > toSafeNumber(best.lastUsedTstamp)) {
      best = c
    }
  }

  if (best) {
    var connArgs = buildConnectArgs(best.path, sel)
    if (!connArgs.ok) return null
    return {
      kind: "connect",
      target: best.path,
      label: best.name,
      selectionIdentity: sel,
      args: connArgs.args
    }
  }

  return null
}

function createInitialState() {
  return {
    installed: true,
    refreshing: false,
    configsAvailable: false,
    sessionsAvailable: false,
    version: "",
    backend: "",
    selectionIdentity: "",
    capabilities: normalizeCapabilities({}),
    configs: [],
    sessions: [],
    stats: Object.create(null),
    connectedCount: 0,
    pausedCount: 0,
    lastError: "",
    pollGeneration: 0,
    activePollGen: 0,
    pendingConfirm: null
  }
}

function cloneState(state) {
  return {
    installed: state.installed,
    refreshing: state.refreshing,
    configsAvailable: state.configsAvailable,
    sessionsAvailable: state.sessionsAvailable,
    version: state.version,
    backend: state.backend,
    selectionIdentity: state.selectionIdentity,
    capabilities: state.capabilities,
    configs: state.configs,
    sessions: state.sessions,
    stats: state.stats,
    connectedCount: state.connectedCount,
    pausedCount: state.pausedCount,
    lastError: state.lastError,
    pollGeneration: state.pollGeneration,
    activePollGen: state.activePollGen,
    pendingConfirm: state.pendingConfirm
  }
}

function hasProfile(items, path) {
  if (!Array.isArray(items)) return false
  for (var i = 0; i < items.length; i++) {
    if (items[i] && items[i].path === path) return true
  }
  return false
}

function isProfileActiveInSessions(sessions, configName) {
  if (!Array.isArray(sessions)) return false
  for (var i = 0; i < sessions.length; i++) {
    if (sessions[i] && sessions[i].configName === configName) return true
  }
  return false
}

function beginPoll(state) {
  var next = cloneState(state)
  var nextGen = (state.pollGeneration || 0) + 1
  next.pollGeneration = nextGen
  next.activePollGen = nextGen
  next.refreshing = true
  return next
}

function applyStatusResponse(state, rawStdout, rawStderr, exitCode, responsePollGen) {
  if (responsePollGen !== undefined && responsePollGen !== state.activePollGen) {
    return { applied: false, stalePoll: true, selectionChanged: false, state: state }
  }

  var next = cloneState(state)
  next.refreshing = false
  next.configsAvailable = false
  next.sessionsAvailable = false

  if (exitCode !== 0) {
    var parsedErr = parseErrorPayload(rawStderr, rawStdout)
    if (/not found/i.test(parsedErr.message) && /operettui/i.test(parsedErr.message)) {
      next.installed = false
    }
    next.lastError = parsedErr.message || "Status command failed"
    next.pendingConfirm = null
    return {
      applied: true,
      stalePoll: false,
      selectionChanged: false,
      errorCode: parsedErr.code,
      state: next
    }
  }

  var parsed = parseStatusPayload(rawStdout)
  if (!parsed.ok) {
    next.lastError = parsed.error
    next.pendingConfirm = null
    return { applied: true, stalePoll: false, selectionChanged: false, state: next }
  }

  var data = parsed.data
  var selChanged = state.selectionIdentity !== "" && data.selectionIdentity !== state.selectionIdentity
  next.installed = true
  next.version = data.version
  next.backend = data.backend
  next.selectionIdentity = data.selectionIdentity
  next.capabilities = data.capabilities
  next.configs = data.configs
  next.sessions = data.sessions
  next.stats = data.stats
  next.connectedCount = data.connectedCount
  next.pausedCount = data.pausedCount
  next.configsAvailable = data.configsAvailable
  next.sessionsAvailable = data.sessionsAvailable
  next.lastError = data.errors.length > 0 ? data.errors[0] : ""

  if (selChanged) {
    next.pendingConfirm = null
  } else if (next.pendingConfirm) {
    if (!next.configsAvailable || !next.sessionsAvailable
        || next.pendingConfirm.selectionIdentity !== next.selectionIdentity
        || !hasProfile(next.configs, next.pendingConfirm.path)
        || isProfileActiveInSessions(next.sessions, next.pendingConfirm.name)) {
      next.pendingConfirm = null
    }
  }

  return { applied: true, stalePoll: false, selectionChanged: selChanged, state: next }
}

function openRemoveConfirm(state, profile) {
  if (!profile || !opaqueId(profile.path)) return null
  var sel = selectionId(profile.selectionIdentity || (state ? state.selectionIdentity : ""))
  if (!sel) return null
  return {
    kind: "remove",
    path: profile.path,
    name: profile.name,
    selectionIdentity: sel
  }
}

function validatePendingConfirm(state, pendingConfirm) {
  if (!pendingConfirm) {
    return { ok: false, stale: true, shouldRefresh: true, error: "No pending confirmation" }
  }
  var sel = selectionId(state ? state.selectionIdentity : "")
  if (!sel || pendingConfirm.selectionIdentity !== sel) {
    return { ok: false, stale: true, shouldRefresh: true, error: "Backend selection changed" }
  }
  if (!state.configsAvailable || !state.sessionsAvailable) {
    return { ok: false, stale: true, shouldRefresh: true, error: "Inventory unavailable" }
  }
  if (state.capabilities && !state.capabilities.removeConfig) {
    return { ok: false, stale: false, shouldRefresh: false, error: "Remove not supported" }
  }
  if (!hasProfile(state.configs, pendingConfirm.path) || isProfileActiveInSessions(state.sessions, pendingConfirm.name)) {
    return { ok: false, stale: true, shouldRefresh: true, error: "Profile state changed" }
  }
  var built = buildRemoveArgs(pendingConfirm.path, sel)
  if (!built.ok) {
    return { ok: false, stale: false, shouldRefresh: false, error: built.error }
  }
  return { ok: true, args: built.args, stale: false, shouldRefresh: false }
}

function validateRowAction(state, kind, row) {
  if (!row) {
    return { ok: false, stale: true, shouldRefresh: true, error: "Missing target row" }
  }
  var sel = selectionId(state ? state.selectionIdentity : "")
  var rowSel = selectionId(row.selectionIdentity || sel)
  if (!sel || rowSel !== sel) {
    return { ok: false, stale: true, shouldRefresh: true, error: "Backend selection changed" }
  }
  if (kind === "connect") {
    if (!state.configsAvailable || !hasProfile(state.configs, row.path)) {
      return { ok: false, stale: true, shouldRefresh: true, error: "Profile unavailable" }
    }
    if (row.valid === false) {
      return { ok: false, stale: false, shouldRefresh: false, error: "Profile is invalid" }
    }
    var conn = buildConnectArgs(row.path, sel)
    return conn.ok
      ? { ok: true, args: conn.args, stale: false, shouldRefresh: false }
      : { ok: false, stale: false, shouldRefresh: false, error: conn.error }
  }
  if (kind === "disconnect" || kind === "pause" || kind === "resume" || kind === "restart") {
    if (!state.sessionsAvailable || !hasProfile(state.sessions, row.path)) {
      return { ok: false, stale: true, shouldRefresh: true, error: "Session unavailable" }
    }
    if ((kind === "pause" || kind === "resume") && state.capabilities && !state.capabilities.pauseResume) {
      return { ok: false, stale: false, shouldRefresh: false, error: "Pause/resume not supported" }
    }
    if (kind === "restart" && state.capabilities && !state.capabilities.restart) {
      return { ok: false, stale: false, shouldRefresh: false, error: "Restart not supported" }
    }
    var ses = buildSessionActionArgs(kind, row.path, sel)
    return ses.ok
      ? { ok: true, args: ses.args, stale: false, shouldRefresh: false }
      : { ok: false, stale: false, shouldRefresh: false, error: ses.error }
  }
  return { ok: false, stale: false, shouldRefresh: false, error: "Unknown action" }
}

function applyActionResponse(state, rawStdout, rawStderr, exitCode) {
  var next = cloneState(state)
  if (exitCode === 0) {
    next.lastError = ""
    return { ok: true, stale: false, shouldRefresh: false, error: "", code: "", state: next }
  }
  var parsedErr = parseErrorPayload(rawStderr, rawStdout)
  if (parsedErr.staleSelection) {
    next.configsAvailable = false
    next.sessionsAvailable = false
    next.pendingConfirm = null
    next.lastError = parsedErr.message || "Backend selection changed"
    return {
      ok: false,
      stale: true,
      shouldRefresh: true,
      error: next.lastError,
      code: parsedErr.code,
      state: next
    }
  }
  next.lastError = parsedErr.message || "Action failed"
  return {
    ok: false,
    stale: false,
    shouldRefresh: false,
    error: next.lastError,
    code: parsedErr.code,
    state: next
  }
}

function summarizeTooltip(state, labels) {
  var l = labels || {}
  var lines = []

  if (!state || state.installed === false) {
    lines.push(l.notInstalled || "OperetTUI: operettui binary not found")
  } else {
    var sessions = Array.isArray(state.sessions) ? state.sessions : []
    var stats = state.stats && typeof state.stats === "object" ? state.stats : {}

    if (sessions.length === 0) {
      if (state.lastError) {
        var errMsg = clampString(state.lastError, 160)
        lines.push((l.errorPrefix || "OpenVPN 3 error: ") + errMsg)
      } else {
        lines.push(l.disconnected || "OpenVPN 3: Disconnected")
      }
    } else {
      for (var i = 0; i < sessions.length && i < 4; i++) {
        var s = sessions[i]
        var head = clampString(s.configName, 64)
        if (s.device) head += " (" + clampString(s.device, 16) + ")"
        head += " — " + clampString(s.statusKind, 24)
        var st = stats[s.path]
        if (st) {
          head += " [↓ " + formatBytes(st.tunBytesIn || st.bytesIn) + " ↑ " + formatBytes(st.tunBytesOut || st.bytesOut) + "]"
        }
        lines.push(head)
      }

      if (sessions.length > 4) {
        lines.push("+" + (sessions.length - 4) + " more")
      }
    }
  }

  var shortcutHint = clampString(l.shortcutHint, 64)
  if (shortcutHint !== "") {
    lines.push(shortcutHint)
  }

  return neutralizeMarkup(lines.join("\n"))
}
