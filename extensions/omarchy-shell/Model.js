.pragma library

const MAX_PAYLOAD_BYTES = 524288
const MAX_ITEMS = 256
const MAX_STRING_LEN = 256
const MAX_ERRORS = 16
const CTRL_RE = /[\u0000-\u001F\u007F]/

function clampString(value, maxLen) {
  var limit = typeof maxLen === "number" && maxLen > 0 ? maxLen : MAX_STRING_LEN
  if (value === null || value === undefined) return ""
  var str = String(value).replace(/[\u0000-\u001F\u007F]/g, " ").replace(/\s+/g, " ").trim()
  return str.length > limit ? str.slice(0, limit - 1) + "…" : str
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

function opaqueId(value) {
  if (typeof value !== "string" || value.trim() === "" || value.charAt(0) === "-" || CTRL_RE.test(value)) return ""
  return value
}

function selectionId(value) { return opaqueId(value) }

function isValidBinaryName(value) {
  if (typeof value !== "string") return false
  var t = value.trim()
  return t.length > 0 && t.length <= MAX_STRING_LEN && !CTRL_RE.test(t) && t.charAt(0) !== "-"
}

function toSafeNumber(value) {
  var n = Number(value)
  return isFinite(n) && n >= 0 ? n : 0
}

function normalizeConfig(raw, sel) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null
  var path = opaqueId(raw.path)
  if (!path) return null
  return {
    path: path,
    name: clampString(raw.name, 128) || clampString(path, 128),
    useCount: Math.floor(toSafeNumber(raw.use_count)),
    dco: raw.dco === true,
    valid: raw.valid !== false,
    lastUsed: clampString(raw.last_used, 64),
    lastUsedTstamp: toSafeNumber(raw.last_used_tstamp),
    imported: clampString(raw.imported, 64),
    selectionIdentity: opaqueId(sel)
  }
}

function normalizeSession(raw, sel) {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return null
  var path = opaqueId(raw.path)
  if (!path) return null
  return {
    path: path,
    configName: clampString(raw.config_name, 128) || clampString(path, 128),
    device: clampString(raw.device, 32),
    connectedTo: clampString(raw.connected_to, 128),
    status: clampString(raw.status, 128),
    statusKind: clampString(raw.status_kind, 32) || "Unknown",
    pid: raw.pid !== null && raw.pid !== undefined ? Math.floor(toSafeNumber(raw.pid)) : 0,
    owner: clampString(raw.owner, 64),
    created: clampString(raw.created, 64),
    selectionIdentity: opaqueId(sel)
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
  var s = raw && typeof raw === "object" && !Array.isArray(raw) ? raw : {}
  return {
    pauseResume: s.pause_resume !== false,
    restart: s.restart !== false,
    sessionStats: s.session_stats !== false,
    multiSession: s.multi_session !== false,
    liveLogs: s.live_logs !== false,
    importConfig: s.import_config !== false,
    removeConfig: s.remove_config !== false,
    manageConfig: s.manage_config !== false
  }
}

function deriveProfileName(filePath) {
  if (typeof filePath !== "string") return ""
  var parts = filePath.replace(/\\/g, "/").trim().split("/").filter(function(p) { return p !== "" })
  if (parts.length === 0) return ""
  var stem = parts[parts.length - 1].replace(/\.(ovpn|conf)$/i, "")
  return clampString(clampString(stem, 64).replace(/^-+/, "").trim(), 64)
}

function validateImportInput(filePath, name) {
  if (typeof filePath !== "string") return { ok: false, error: "File path is required" }
  if (CTRL_RE.test(filePath)) return { ok: false, error: "File path contains invalid control characters" }
  var p = filePath.trim()
  if (p.length === 0) return { ok: false, error: "File path is required" }
  if (p.length > 1024) return { ok: false, error: "File path exceeds maximum length" }

  var n = ""
  if (name !== undefined && name !== null) {
    var rawName = String(name)
    if (CTRL_RE.test(rawName)) return { ok: false, error: "Profile name contains invalid control characters" }
    n = rawName.trim()
    if (n.length > 128) return { ok: false, error: "Profile name exceeds maximum length" }
    if (n.charAt(0) === "-") return { ok: false, error: "Profile name must not start with '-'" }
  }
  return { ok: true, filePath: p, name: n }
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
  if (!message) message = clampString(rawStderr || rawStdout, 200)
  return { code: code, message: message, staleSelection: code === "stale_selection" }
}

function buildScopedArgs(prefix, targetId, selId, errLabel) {
  var sel = opaqueId(selId)
  if (!sel) return { ok: false, error: "Missing active backend selection" }
  var id = opaqueId(targetId)
  if (!id) return { ok: false, error: errLabel }
  return { ok: true, args: prefix.concat(["--selection", sel, "--id", id, "--json"]) }
}

function buildConnectArgs(configId, sel) {
  return buildScopedArgs(["connect"], configId, sel, "Invalid profile target")
}

function buildSessionActionArgs(action, sessionId, sel) {
  if (action !== "disconnect" && action !== "pause" && action !== "resume" && action !== "restart") {
    return { ok: false, error: "Invalid session action" }
  }
  return buildScopedArgs([action], sessionId, sel, "Invalid session target")
}

function buildRemoveArgs(configTarget, sel) {
  return buildScopedArgs(["config", "remove"], configTarget, sel, "Invalid profile target")
}

function buildImportArgs(filePath, name, persistent, selId) {
  var sel = opaqueId(selId)
  if (!sel) return { ok: false, error: "Missing active backend selection" }
  var v = validateImportInput(filePath, name)
  if (!v.ok) return v
  var args = ["config", "import", v.filePath, "--selection", sel]
  if (v.name !== "") args.push("--name", v.name)
  if (persistent === false) args.push("--ephemeral")
  args.push("--json")
  return {
    ok: true,
    args: args,
    displayName: v.name || deriveProfileName(v.filePath) || clampString(v.filePath, 64)
  }
}

function parseStatusPayload(raw) {
  if (typeof raw !== "string" || raw.trim() === "") return { ok: false, error: "Empty status response" }
  if (raw.length > MAX_PAYLOAD_BYTES) return { ok: false, error: "Status payload exceeded size limit" }

  var parsed = null
  try { parsed = JSON.parse(raw) } catch (e) { return { ok: false, error: "Invalid JSON status payload" } }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return { ok: false, error: "Malformed status payload" }

  var sel = opaqueId(parsed.selection_identity)
  var rawConfigs = Array.isArray(parsed.configs) ? parsed.configs : []
  var configs = []
  for (var i = 0; i < rawConfigs.length && configs.length < MAX_ITEMS; i++) {
    var cfg = normalizeConfig(rawConfigs[i], sel)
    if (cfg) configs.push(cfg)
  }

  var rawSessions = Array.isArray(parsed.sessions) ? parsed.sessions : []
  var sessions = []
  var connectedCount = 0
  var pausedCount = 0
  for (var j = 0; j < rawSessions.length && sessions.length < MAX_ITEMS; j++) {
    var ses = normalizeSession(rawSessions[j], sel)
    if (ses) {
      sessions.push(ses)
      if (ses.statusKind === "Connected") connectedCount += 1
      else if (ses.statusKind === "Paused") pausedCount += 1
    }
  }

  var stats = Object.create(null)
  if (parsed.stats && typeof parsed.stats === "object" && !Array.isArray(parsed.stats)) {
    var keys = Object.keys(parsed.stats)
    for (var k = 0; k < keys.length && k < MAX_ITEMS; k++) {
      var key = opaqueId(keys[k])
      var st = key ? normalizeStats(parsed.stats[keys[k]]) : null
      if (st) stats[key] = st
    }
  }

  var rawErrors = Array.isArray(parsed.errors) ? parsed.errors : []
  var errors = []
  for (var m = 0; m < rawErrors.length && errors.length < MAX_ERRORS; m++) {
    var errStr = clampString(rawErrors[m], 256)
    if (errStr) errors.push(errStr)
  }

  var obs = parsed.observations
  var configsAvailable = Array.isArray(parsed.configs) && configs.length === rawConfigs.length
    && (obs ? obs.configs_available === true : rawErrors.length === 0)
  var sessionsAvailable = Array.isArray(parsed.sessions) && sessions.length === rawSessions.length
    && (obs ? obs.sessions_available === true : rawErrors.length === 0)

  return {
    ok: true,
    data: {
      configsAvailable: configsAvailable,
      sessionsAvailable: sessionsAvailable,
      version: clampString(parsed.version, 128),
      backend: clampString(parsed.backend, 64),
      selectionIdentity: sel,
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

function formatBytes(bytes, fmt) {
  var units = ["B", "KiB", "MiB", "GiB", "TiB"]
  var num = toSafeNumber(bytes)
  var hasFmt = typeof fmt === "function"
  if (num < 1024) {
    var whole = Math.round(num)
    return (hasFmt ? fmt(whole, 0) : String(whole)) + " B"
  }
  var idx = 0
  while (num >= 1024 && idx + 1 < units.length) { num /= 1024; idx += 1 }
  return (hasFmt ? fmt(num, 1) : num.toFixed(1)) + " " + units[idx]
}

function pickQuickToggleAction(state) {
  if (!state || state.configsAvailable === false || state.sessionsAvailable === false) return null
  var sel = opaqueId(state.selectionIdentity)
  if (!sel) return null
  var sessions = Array.isArray(state.sessions) ? state.sessions : []
  var configs = Array.isArray(state.configs) ? state.configs : []

  for (var i = 0; i < sessions.length; i++) {
    var s = sessions[i]
    if (s.selectionIdentity && s.selectionIdentity !== sel) continue
    if (opaqueId(s.path) && (s.statusKind === "Connected" || s.statusKind === "Connecting" || s.statusKind === "AuthRequired")) {
      var disc = buildSessionActionArgs("disconnect", s.path, sel)
      return disc.ok ? { kind: "disconnect", target: s.path, label: s.configName, selectionIdentity: sel, args: disc.args } : null
    }
  }
  for (var j = 0; j < sessions.length; j++) {
    var p = sessions[j]
    if (p.selectionIdentity && p.selectionIdentity !== sel) continue
    if (p.statusKind === "Paused") {
      if (!opaqueId(p.path) || (state.capabilities && !state.capabilities.pauseResume)) return null
      var res = buildSessionActionArgs("resume", p.path, sel)
      return res.ok ? { kind: "resume", target: p.path, label: p.configName, selectionIdentity: sel, args: res.args } : null
    }
  }
  var best = null
  for (var k = 0; k < configs.length; k++) {
    var c = configs[k]
    if ((c.selectionIdentity && c.selectionIdentity !== sel) || !opaqueId(c.path) || c.valid === false) continue
    if (!best || toSafeNumber(c.lastUsedTstamp) > toSafeNumber(best.lastUsedTstamp)) best = c
  }
  if (!best) return null
  var conn = buildConnectArgs(best.path, sel)
  return conn.ok ? { kind: "connect", target: best.path, label: best.name, selectionIdentity: sel, args: conn.args } : null
}

function createInitialState() {
  return {
    installed: true, refreshing: false, configsAvailable: false, sessionsAvailable: false,
    version: "", backend: "", selectionIdentity: "", capabilities: normalizeCapabilities({}),
    configs: [], sessions: [], stats: Object.create(null), connectedCount: 0, pausedCount: 0,
    lastError: "", pollGeneration: 0, activePollGen: 0, pendingConfirm: null
  }
}

function cloneState(s) { return Object.assign({}, s) }

function hasItem(items, path) {
  return Array.isArray(items) && items.some(function(x) { return x && x.path === path })
}

function isProfileActiveInSessions(sessions, configName) {
  return Array.isArray(sessions) && sessions.some(function(x) { return x && x.configName === configName })
}

function beginPoll(state) {
  var next = cloneState(state)
  next.pollGeneration = (state.pollGeneration || 0) + 1
  next.activePollGen = next.pollGeneration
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
    var err = parseErrorPayload(rawStderr, rawStdout)
    if (/not found/i.test(err.message) && /operettui/i.test(err.message)) next.installed = false
    next.lastError = err.message || "Status command failed"
    next.pendingConfirm = null
    return { applied: true, stalePoll: false, selectionChanged: false, errorCode: err.code, state: next }
  }

  var parsed = parseStatusPayload(rawStdout)
  if (!parsed.ok) {
    next.lastError = parsed.error
    next.pendingConfirm = null
    return { applied: true, stalePoll: false, selectionChanged: false, state: next }
  }

  var d = parsed.data
  var selChanged = state.selectionIdentity !== "" && d.selectionIdentity !== state.selectionIdentity
  Object.assign(next, {
    installed: true, version: d.version, backend: d.backend, selectionIdentity: d.selectionIdentity,
    capabilities: d.capabilities, configs: d.configs, sessions: d.sessions, stats: d.stats,
    connectedCount: d.connectedCount, pausedCount: d.pausedCount,
    configsAvailable: d.configsAvailable, sessionsAvailable: d.sessionsAvailable,
    lastError: d.errors.length > 0 ? d.errors[0] : ""
  })
  if (selChanged || (next.pendingConfirm && (
    !next.configsAvailable || !next.sessionsAvailable
    || next.pendingConfirm.selectionIdentity !== next.selectionIdentity
    || !hasItem(next.configs, next.pendingConfirm.path)
    || isProfileActiveInSessions(next.sessions, next.pendingConfirm.name)
  ))) {
    next.pendingConfirm = null
  }
  return { applied: true, stalePoll: false, selectionChanged: selChanged, state: next }
}

function openRemoveConfirm(state, profile) {
  if (!profile || !opaqueId(profile.path)) return null
  var sel = opaqueId(profile.selectionIdentity || (state ? state.selectionIdentity : ""))
  return sel ? { kind: "remove", path: profile.path, name: profile.name, selectionIdentity: sel } : null
}

function failAction(error, stale) {
  return { ok: false, stale: !!stale, shouldRefresh: !!stale, error: error }
}

function validatePendingConfirm(state, pending) {
  if (!pending) return failAction("No pending confirmation", true)
  var sel = opaqueId(state ? state.selectionIdentity : "")
  if (!sel || pending.selectionIdentity !== sel) return failAction("Backend selection changed", true)
  if (!state.configsAvailable || !state.sessionsAvailable) return failAction("Inventory unavailable", true)
  if (state.capabilities && !state.capabilities.removeConfig) return failAction("Remove not supported", false)
  if (!hasItem(state.configs, pending.path) || isProfileActiveInSessions(state.sessions, pending.name)) {
    return failAction("Profile state changed", true)
  }
  var built = buildRemoveArgs(pending.path, sel)
  return built.ok ? { ok: true, args: built.args, stale: false, shouldRefresh: false } : failAction(built.error, false)
}

function validateRowAction(state, kind, row) {
  if (!row) return failAction("Missing target row", true)
  var sel = opaqueId(state ? state.selectionIdentity : "")
  var rowSel = opaqueId(row.selectionIdentity || sel)
  if (!sel || rowSel !== sel) return failAction("Backend selection changed", true)

  if (kind === "connect") {
    if (!state.configsAvailable || !hasItem(state.configs, row.path)) return failAction("Profile unavailable", true)
    if (row.valid === false) return failAction("Profile is invalid", false)
    var conn = buildConnectArgs(row.path, sel)
    return conn.ok ? { ok: true, args: conn.args, stale: false, shouldRefresh: false } : failAction(conn.error, false)
  }
  if (kind === "disconnect" || kind === "pause" || kind === "resume" || kind === "restart") {
    if (!state.sessionsAvailable || !hasItem(state.sessions, row.path)) return failAction("Session unavailable", true)
    if ((kind === "pause" || kind === "resume") && state.capabilities && !state.capabilities.pauseResume) {
      return failAction("Pause/resume not supported", false)
    }
    if (kind === "restart" && state.capabilities && !state.capabilities.restart) {
      return failAction("Restart not supported", false)
    }
    var ses = buildSessionActionArgs(kind, row.path, sel)
    return ses.ok ? { ok: true, args: ses.args, stale: false, shouldRefresh: false } : failAction(ses.error, false)
  }
  return failAction("Unknown action", false)
}

function applyActionResponse(state, rawStdout, rawStderr, exitCode) {
  var next = cloneState(state)
  if (exitCode === 0) {
    next.lastError = ""
    return { ok: true, stale: false, shouldRefresh: false, error: "", code: "", state: next }
  }
  var err = parseErrorPayload(rawStderr, rawStdout)
  if (err.staleSelection) {
    next.configsAvailable = false
    next.sessionsAvailable = false
    next.pendingConfirm = null
    next.lastError = err.message || "Backend selection changed"
    return { ok: false, stale: true, shouldRefresh: true, error: next.lastError, code: err.code, state: next }
  }
  next.lastError = err.message || "Action failed"
  return { ok: false, stale: false, shouldRefresh: false, error: next.lastError, code: err.code, state: next }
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
      lines.push(state.lastError
        ? (l.errorPrefix || "OpenVPN 3 error: ") + clampString(state.lastError, 160)
        : (l.disconnected || "OpenVPN 3: Disconnected"))
    } else {
      for (var i = 0; i < sessions.length && i < 4; i++) {
        var s = sessions[i]
        var head = clampString(s.configName, 64) + (s.device ? " (" + clampString(s.device, 16) + ")" : "") + " — " + clampString(s.statusKind, 24)
        var st = stats[s.path]
        if (st) head += " [↓ " + formatBytes(st.tunBytesIn || st.bytesIn) + " ↑ " + formatBytes(st.tunBytesOut || st.bytesOut) + "]"
        lines.push(head)
      }
      if (sessions.length > 4) lines.push("+" + (sessions.length - 4) + " more")
    }
  }
  var hint = clampString(l.shortcutHint, 64)
  if (hint !== "") lines.push(hint)
  return neutralizeMarkup(lines.join("\n"))
}
