//! Direct `OpenVPN` 3 Linux D-Bus adapter (`net.openvpn.v3.*`) via `zbus`.
//!
//! Avoids spawning `openvpn3` subprocesses on the hot path (reads, stats,
//! pause/resume/restart/disconnect, remove, rename), reducing latency by ~10x–25x.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::sync::OnceLock;

use serde_json::Value;
use zbus::{Connection, ObjectPath, OwnedObjectPath, OwnedVariant, Variant};

use crate::error::{Error, Result};
use crate::model::{
    ConfigAcl, ConfigProfile, Session, SessionAction, SessionStats, SessionStatusKind,
};

const CFG_DEST: &str = "net.openvpn.v3.configuration";
const CFG_PATH: &str = "/net/openvpn/v3/configuration";
const SES_DEST: &str = "net.openvpn.v3.sessions";
const SES_PATH: &str = "/net/openvpn/v3/sessions";
const PROPS_IFACE: &str = "org.freedesktop.DBus.Properties";

const STATUS_MAJOR: [&str; 6] = [
    "(unset)",
    "Configuration",
    "Connection",
    "Session",
    "PKCS#11",
    "Process",
];

const STATUS_MINOR: [&str; 30] = [
    "(unset)",
    "Configuration error",
    "Configuration OK",
    "Configuration missing inline data",
    "Configuration requires user input",
    "Client initialized",
    "Client connecting",
    "Client connected",
    "Client disconnecting",
    "Client disconnected",
    "Client connection failed",
    "Client authentication failed",
    "Client reconnect",
    "Client pausing connection",
    "Client connection paused",
    "Client connection resuming",
    "Client process exited",
    "New session created",
    "Backend Session Object completed",
    "Session deleted",
    "User/password authentication",
    "Challenge/response authentication",
    "URL authentication",
    "PKCS#11 Sign",
    "PKCS#11 Encrypt",
    "PKCS#11 Decrypt",
    "PKCS#11 Verify",
    "Process started",
    "Process stopped",
    "Process killed",
];

pub async fn connect_system() -> Option<Connection> {
    Connection::system().await.ok()
}

fn map_dbus_err(context: &str, err: &zbus::Error) -> Error {
    let msg = err.to_string();
    if msg.contains("ServiceUnknown") || msg.contains("NameHasNoOwner") {
        Error::BackendUnavailable(format!(
            "OpenVPN 3 D-Bus service unavailable ({context}): {msg}"
        ))
    } else {
        Error::BackendFailure(format!("D-Bus {context} failed: {msg}"))
    }
}

pub async fn version(conn: &Connection) -> Result<String> {
    let reply = conn
        .call_method(
            Some(SES_DEST),
            SES_PATH,
            Some(PROPS_IFACE),
            "Get",
            &(SES_DEST, "version"),
        )
        .await
        .map_err(|e| map_dbus_err("version", &e))?;
    let val: OwnedVariant = reply
        .body()
        .deserialize()
        .map_err(|e| map_dbus_err("version body", &e))?;
    let ver = String::try_from(val).unwrap_or_else(|_| "unknown".into());
    Ok(format!("OpenVPN3/Linux {ver} (dbus)"))
}

pub async fn list_configs(conn: &Connection) -> Result<Vec<ConfigProfile>> {
    let reply = conn
        .call_method(
            Some(CFG_DEST),
            CFG_PATH,
            Some(CFG_DEST),
            "FetchAvailableConfigs",
            &(),
        )
        .await
        .map_err(|e| map_dbus_err("FetchAvailableConfigs", &e))?;
    let paths: Vec<OwnedObjectPath> = reply
        .body()
        .deserialize()
        .map_err(|e| map_dbus_err("configs body", &e))?;
    if paths.is_empty() {
        return Ok(Vec::new());
    }

    let uid_map = passwd_uids();
    let mut set = tokio::task::JoinSet::new();
    for path in paths {
        let conn = conn.clone();
        set.spawn(async move { fetch_config(&conn, path).await });
    }

    let mut profiles = Vec::new();
    while let Some(joined) = set.join_next().await {
        if let Ok(Ok(mut cfg)) = joined {
            if let Some(acl) = cfg.acl.as_mut()
                && let Ok(uid) = acl.owner.parse::<u32>()
                && let Some(name) = uid_map.get(&uid)
            {
                acl.owner.clone_from(name);
            }
            profiles.push(cfg);
        }
    }

    profiles.sort_by_cached_key(|c| (c.name.to_lowercase(), c.path.clone()));
    Ok(profiles)
}

pub async fn list_session_paths(conn: &Connection) -> Result<Vec<OwnedObjectPath>> {
    let reply = conn
        .call_method(
            Some(SES_DEST),
            SES_PATH,
            Some(SES_DEST),
            "FetchAvailableSessions",
            &(),
        )
        .await
        .map_err(|e| map_dbus_err("FetchAvailableSessions", &e))?;
    reply
        .body()
        .deserialize()
        .map_err(|e| map_dbus_err("sessions body", &e))
}

async fn get_prop(conn: &Connection, dest: &str, path: &str, prop: &str) -> Option<OwnedVariant> {
    let reply = conn
        .call_method(Some(dest), path, Some(PROPS_IFACE), "Get", &(dest, prop))
        .await
        .ok()?;
    reply.body().deserialize::<OwnedVariant>().ok()
}

async fn fetch_config(conn: &Connection, obj_path: OwnedObjectPath) -> Result<ConfigProfile> {
    let p = obj_path.as_str();
    // Query only metadata properties concurrently (avoids GetAll reading full .ovpn payload).
    let (
        name,
        imported_tstamp,
        last_used_tstamp,
        use_count,
        dco,
        valid,
        transfer_owner,
        tags,
        owner,
        locked_down,
        public_access,
    ) = tokio::join!(
        get_prop(conn, CFG_DEST, p, "name"),
        get_prop(conn, CFG_DEST, p, "import_timestamp"),
        get_prop(conn, CFG_DEST, p, "last_used_timestamp"),
        get_prop(conn, CFG_DEST, p, "used_count"),
        get_prop(conn, CFG_DEST, p, "dco"),
        get_prop(conn, CFG_DEST, p, "valid"),
        get_prop(conn, CFG_DEST, p, "transfer_owner_session"),
        get_prop(conn, CFG_DEST, p, "tags"),
        get_prop(conn, CFG_DEST, p, "owner"),
        get_prop(conn, CFG_DEST, p, "locked_down"),
        get_prop(conn, CFG_DEST, p, "public_access"),
    );

    let fallback = p.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(p);
    let name = name
        .and_then(|v| String::try_from(v).ok())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| fallback.to_string());
    let imported_tstamp = imported_tstamp.and_then(val_to_u64).filter(|&t| t > 0);
    let last_used_tstamp = last_used_tstamp.and_then(val_to_u64).filter(|&t| t > 0);
    let acl = owner.and_then(val_to_u64).map(|u| ConfigAcl {
        owner: u.to_string(),
        locked_down: locked_down.and_then(|v| bool::try_from(v).ok()),
        public_access: public_access.and_then(|v| bool::try_from(v).ok()),
    });

    Ok(ConfigProfile {
        path: p.to_string(),
        name,
        imported: imported_tstamp.map(format_unix_utc),
        imported_tstamp,
        last_used: last_used_tstamp.map(format_unix_utc),
        last_used_tstamp,
        use_count: use_count.and_then(val_to_u64).unwrap_or(0),
        dco: dco.and_then(|v| bool::try_from(v).ok()).unwrap_or(false),
        valid: valid.and_then(|v| bool::try_from(v).ok()).unwrap_or(true),
        transfer_owner_session: transfer_owner
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false),
        tags: tags
            .and_then(|v| Vec::<String>::try_from(v).ok())
            .unwrap_or_default(),
        acl,
    })
}

pub async fn list_sessions(conn: &Connection) -> Result<Vec<Session>> {
    list_sessions_and_stats(conn, false).await.map(|(s, _)| s)
}

pub async fn list_sessions_and_stats(
    conn: &Connection,
    include_stats: bool,
) -> Result<(Vec<Session>, BTreeMap<String, SessionStats>)> {
    let paths = list_session_paths(conn).await?;
    if paths.is_empty() {
        return Ok((Vec::new(), BTreeMap::new()));
    }

    let uid_map = passwd_uids();
    let mut set = tokio::task::JoinSet::new();
    for path in paths {
        let conn = conn.clone();
        set.spawn(async move { fetch_session(&conn, path, include_stats).await });
    }

    let mut sessions = Vec::new();
    let mut stats = BTreeMap::new();
    while let Some(joined) = set.join_next().await {
        if let Ok(Ok((mut s, st))) = joined {
            if let Some(ref mut owner) = s.owner
                && let Ok(uid) = owner.parse::<u32>()
                && let Some(name) = uid_map.get(&uid)
            {
                owner.clone_from(name);
            }
            if let Some(st) = st {
                stats.insert(s.path.clone(), st);
            }
            sessions.push(s);
        }
    }

    sessions.sort_by_cached_key(|s| (s.config_name.to_lowercase(), s.path.clone()));
    Ok((sessions, stats))
}

async fn fetch_session(
    conn: &Connection,
    obj_path: OwnedObjectPath,
    include_stats: bool,
) -> Result<(Session, Option<SessionStats>)> {
    let p = obj_path.as_str();
    // Query only the needed properties concurrently; GetAll triggers ~30ms of slow backend IPC.
    let stats_fut = async {
        if include_stats {
            get_prop(conn, SES_DEST, p, "statistics").await
        } else {
            None
        }
    };
    let (config_name, created, pid, owner, device, dco, connected_to, status, raw_stats) = tokio::join!(
        get_prop(conn, SES_DEST, p, "config_name"),
        get_prop(conn, SES_DEST, p, "session_created"),
        get_prop(conn, SES_DEST, p, "backend_pid"),
        get_prop(conn, SES_DEST, p, "owner"),
        get_prop(conn, SES_DEST, p, "device_name"),
        get_prop(conn, SES_DEST, p, "dco"),
        get_prop(conn, SES_DEST, p, "connected_to"),
        get_prop(conn, SES_DEST, p, "status"),
        stats_fut,
    );

    let fallback = p.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(p);
    let config_name = config_name
        .and_then(|v| String::try_from(v).ok())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| fallback.to_string());
    let created = created
        .and_then(val_to_u64)
        .filter(|&t| t > 0)
        .map(format_unix_utc);
    let pid = pid
        .and_then(val_to_u64)
        .and_then(|v| u32::try_from(v).ok())
        .filter(|&v| v > 0);
    let owner = owner.and_then(val_to_u64).map(|u| u.to_string());
    let device = device
        .and_then(|v| String::try_from(v).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let dco = dco.and_then(|v| bool::try_from(v).ok());

    let connected_to = if let Some(endpoint) = connected_to
        .and_then(|v| <(String, String, u32)>::try_from(v).ok())
        .filter(|(_, host, port)| !host.is_empty() && *port > 0)
        .map(|(proto, host, port)| format!("{proto}:{host}:{port}"))
    {
        Some(endpoint)
    } else {
        get_prop(conn, SES_DEST, p, "session_name")
            .await
            .and_then(|v| String::try_from(v).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };

    let (status_str, status_kind) = status
        .and_then(|v| <(u32, u32, String)>::try_from(v).ok())
        .map_or_else(
            || ("Unknown".to_string(), SessionStatusKind::Unknown),
            |(maj, min, msg)| decode_status(maj, min, &msg),
        );

    let metrics = raw_stats
        .and_then(|v| HashMap::<String, i64>::try_from(v).ok())
        .map(parse_stats_map);

    Ok((
        Session {
            path: p.to_string(),
            config_name,
            lookup_names: Vec::new(),
            created,
            pid,
            owner,
            device,
            dco,
            connected_to,
            status: status_str,
            status_kind,
        },
        metrics,
    ))
}

pub async fn session_stats(conn: &Connection, session_path: &str) -> Result<SessionStats> {
    let obj = ObjectPath::try_from(session_path)
        .map_err(|e| Error::InvalidInput(format!("invalid session path `{session_path}`: {e}")))?;
    let reply = conn
        .call_method(
            Some(SES_DEST),
            obj,
            Some(PROPS_IFACE),
            "Get",
            &(SES_DEST, "statistics"),
        )
        .await
        .map_err(|e| map_dbus_err("session statistics", &e))?;
    let val: OwnedVariant = reply
        .body()
        .deserialize()
        .map_err(|e| map_dbus_err("statistics body", &e))?;
    let map: HashMap<String, i64> = HashMap::try_from(val).map_err(|e| Error::Parse {
        context: "D-Bus statistics".into(),
        message: e.to_string(),
    })?;
    Ok(parse_stats_map(map))
}

fn parse_stats_map(map: HashMap<String, i64>) -> SessionStats {
    let mut stats = SessionStats::default();
    for (key, raw) in map {
        let u = u64::try_from(raw).unwrap_or(0);
        match key.as_str() {
            "BYTES_IN" => stats.bytes_in = u,
            "BYTES_OUT" => stats.bytes_out = u,
            "PACKETS_IN" => stats.packets_in = u,
            "PACKETS_OUT" => stats.packets_out = u,
            "TUN_BYTES_IN" => stats.tun_bytes_in = u,
            "TUN_BYTES_OUT" => stats.tun_bytes_out = u,
            "TUN_PACKETS_IN" => stats.tun_packets_in = u,
            "TUN_PACKETS_OUT" => stats.tun_packets_out = u,
            "KEEPALIVE_TIMEOUT" => stats.keepalive_timeout = u,
            "N_RECONNECT" => stats.n_reconnect = u,
            _ => {
                stats.extra.insert(key, Value::from(raw));
            }
        }
    }
    stats
}

pub async fn manage_session(
    conn: &Connection,
    session_path: &str,
    action: SessionAction,
) -> Result<String> {
    let obj = ObjectPath::try_from(session_path)
        .map_err(|e| Error::InvalidInput(format!("invalid session path `{session_path}`: {e}")))?;
    match action {
        SessionAction::Pause => {
            conn.call_method(
                Some(SES_DEST),
                obj,
                Some(SES_DEST),
                "Pause",
                &("Paused by OperetTUI",),
            )
            .await
            .map_err(|e| map_dbus_err("Pause", &e))?;
        }
        SessionAction::Resume => {
            conn.call_method(Some(SES_DEST), obj, Some(SES_DEST), "Resume", &())
                .await
                .map_err(|e| map_dbus_err("Resume", &e))?;
        }
        SessionAction::Restart => {
            conn.call_method(Some(SES_DEST), obj, Some(SES_DEST), "Restart", &())
                .await
                .map_err(|e| map_dbus_err("Restart", &e))?;
        }
        SessionAction::Disconnect => {
            conn.call_method(Some(SES_DEST), obj, Some(SES_DEST), "Disconnect", &())
                .await
                .map_err(|e| map_dbus_err("Disconnect", &e))?;
        }
    }
    Ok(String::new())
}

pub async fn remove_config(conn: &Connection, config_path: &str) -> Result<String> {
    let obj = ObjectPath::try_from(config_path)
        .map_err(|e| Error::InvalidInput(format!("invalid config path `{config_path}`: {e}")))?;
    conn.call_method(Some(CFG_DEST), obj, Some(CFG_DEST), "Remove", &())
        .await
        .map_err(|e| map_dbus_err("Remove", &e))?;
    Ok(String::new())
}

pub async fn rename_config(conn: &Connection, config_path: &str, new_name: &str) -> Result<String> {
    let obj = ObjectPath::try_from(config_path)
        .map_err(|e| Error::InvalidInput(format!("invalid config path `{config_path}`: {e}")))?;
    conn.call_method(
        Some(CFG_DEST),
        obj,
        Some(PROPS_IFACE),
        "Set",
        &(CFG_DEST, "name", Variant::from(new_name)),
    )
    .await
    .map_err(|e| map_dbus_err("rename config", &e))?;
    Ok(String::new())
}

fn decode_status(major: u32, minor: u32, msg: &str) -> (String, SessionStatusKind) {
    let maj_s = STATUS_MAJOR
        .get(major as usize)
        .copied()
        .unwrap_or("Unknown");
    let min_s = STATUS_MINOR
        .get(minor as usize)
        .copied()
        .unwrap_or("Unknown");
    let text = if msg.trim().is_empty() {
        format!("{maj_s}, {min_s}")
    } else {
        format!("{maj_s}, {min_s}: {}", msg.trim())
    };
    let kind = match (major, minor) {
        (2, 7) => SessionStatusKind::Connected,
        (2, 13 | 14) => SessionStatusKind::Paused,
        (2, 5 | 6 | 12 | 15) => SessionStatusKind::Connecting,
        (2, 8 | 9 | 16) => SessionStatusKind::Disconnected,
        (1, 4) | (2, 11) | (3, 20..=22) => SessionStatusKind::AuthRequired,
        (1, 1 | 3) | (2, 10) | (5, 29) => SessionStatusKind::Error,
        _ => crate::backend::cli::classify_status_text(&text),
    };
    (text, kind)
}

fn val_to_u64(val: OwnedVariant) -> Option<u64> {
    u64::try_from(val.try_clone().ok()?)
        .ok()
        .or_else(|| u32::try_from(val.try_clone().ok()?).ok().map(u64::from))
        .or_else(|| i64::try_from(val).ok().and_then(|n| u64::try_from(n).ok()))
}

fn passwd_uids() -> &'static BTreeMap<u32, String> {
    static CACHE: OnceLock<BTreeMap<u32, String>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut map = BTreeMap::new();
        let Ok(content) = fs::read_to_string("/etc/passwd") else {
            return map;
        };
        for line in content.lines() {
            let mut parts = line.split(':');
            let (Some(name), Some(_), Some(uid_s)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            if let Ok(uid) = uid_s.parse::<u32>() {
                map.insert(uid, name.to_string());
            }
        }
        map
    })
}

/// Formats a Unix epoch timestamp (seconds) as `YYYY-MM-DD HH:MM:SS` UTC (Howard Hinnant algorithm).
fn format_unix_utc(secs: u64) -> String {
    let days = (secs / 86_400).cast_signed();
    let rem = secs % 86_400;
    let (hour, min, sec) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let doe = shifted.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let base_year = yoe.cast_signed() + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = base_year + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02}")
}
