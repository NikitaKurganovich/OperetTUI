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

function normalizeConfig(raw) {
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
    imported: clampString(raw.imported, 64)
  }
}

function normalizeSession(raw) {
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
    created: clampString(raw.created, 64)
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

function buildImportArgs(filePath, name, persistent) {
  var validated = validateImportInput(filePath, name)
  if (!validated.ok) {
    return validated
  }
  var args = ["config", "import", validated.filePath]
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

function buildRemoveArgs(configTarget) {
  var id = opaqueId(configTarget)
  if (!id) return { ok: false, error: "Invalid profile target" }
  return {
    ok: true,
    args: ["config", "remove", id, "--json"]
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

  var rawConfigs = Array.isArray(parsed.configs) ? parsed.configs : []
  var configs = []
  for (var i = 0; i < rawConfigs.length && configs.length < MAX_ITEMS; i++) {
    var cfg = normalizeConfig(rawConfigs[i])
    if (cfg) configs.push(cfg)
  }

  var rawSessions = Array.isArray(parsed.sessions) ? parsed.sessions : []
  var sessions = []
  var connectedCount = 0
  var pausedCount = 0
  for (var j = 0; j < rawSessions.length && sessions.length < MAX_ITEMS; j++) {
    var ses = normalizeSession(rawSessions[j])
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
  var sessions = state && Array.isArray(state.sessions) ? state.sessions : []
  var configs = state && Array.isArray(state.configs) ? state.configs : []

  for (var i = 0; i < sessions.length; i++) {
    var s = sessions[i]
    if (opaqueId(s.path) && (s.statusKind === "Connected" || s.statusKind === "Connecting" || s.statusKind === "AuthRequired")) {
      return {
        kind: "disconnect",
        target: s.path,
        label: s.configName
      }
    }
  }

  for (var j = 0; j < sessions.length; j++) {
    var p = sessions[j]
    if (p.statusKind === "Paused") {
      if (!opaqueId(p.path) || (state.capabilities && !state.capabilities.pauseResume)) return null
      return {
        kind: "resume",
        target: p.path,
        label: p.configName
      }
    }
  }

  var best = null
  for (var k = 0; k < configs.length; k++) {
    var c = configs[k]
    if (!opaqueId(c.path) || c.valid === false) continue
    if (!best || toSafeNumber(c.lastUsedTstamp) > toSafeNumber(best.lastUsedTstamp)) {
      best = c
    }
  }

  if (best) {
    return {
      kind: "connect",
      target: best.path,
      label: best.name
    }
  }

  return null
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
