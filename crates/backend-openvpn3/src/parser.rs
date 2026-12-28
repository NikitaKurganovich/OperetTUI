use std::collections::{BTreeMap, BTreeSet};

use operettui_core::domain::{
    ConfigId, ConfigProfile, LogEntry, LogLevel, Session, SessionId, SessionStats,
    SessionStatusKind,
};

use crate::dto::{RawConfigEntry, RawSessionStats};
use operettui_core::domain::ConfigAcl;
use operettui_core::error::{Error, Result};

/// Classifies `OpenVPN` 3 status text into a normalized domain status.
#[must_use]
pub fn classify_status_text(status: &str) -> SessionStatusKind {
    let lower = status.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return SessionStatusKind::Unknown;
    }
    // Check "disconnected" before "connected" since it contains the substring.
    if lower.contains("disconnect") {
        SessionStatusKind::Disconnected
    } else if lower.contains("pause") || lower.contains("suspend") {
        SessionStatusKind::Paused
    } else if lower.contains("auth") || lower.contains("credential") || lower.contains("webauth") {
        SessionStatusKind::AuthRequired
    } else if lower.contains("error") || lower.contains("fail") || lower.contains("abort") {
        SessionStatusKind::Error
    } else if lower.contains("connecting")
        || lower.contains("reconnect")
        || lower.contains("initializ")
        || lower.contains("wait")
        || lower.contains("starting")
    {
        SessionStatusKind::Connecting
    } else if lower.contains("connected") {
        SessionStatusKind::Connected
    } else {
        SessionStatusKind::Unknown
    }
}

fn normalize_optional_timestamp_str(value: Option<String>) -> Option<String> {
    value.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("(never)") {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn is_standalone_empty_configs_message(text: &str) -> bool {
    let mut non_empty = text.lines().map(str::trim).filter(|l| !l.is_empty());
    match (non_empty.next(), non_empty.next()) {
        (Some(only_line), None) => only_line
            .trim_end_matches('.')
            .eq_ignore_ascii_case("no configurations available"),
        _ => false,
    }
}

/// Parses `openvpn3 configs-list --json` output into sorted [`ConfigProfile`] entries.
pub fn parse_configs_json(input: &str) -> Result<Vec<ConfigProfile>> {
    let trimmed = input.trim();
    if trimmed.is_empty() || trimmed == "{}" || is_standalone_empty_configs_message(trimmed) {
        return Ok(Vec::new());
    }

    let raw_map: BTreeMap<String, RawConfigEntry> =
        serde_json::from_str(trimmed).map_err(|err| Error::Parse {
            context: "configs-list JSON".to_string(),
            message: err.to_string(),
        })?;

    let mut profiles: Vec<ConfigProfile> = raw_map
        .into_iter()
        .map(|(path, raw)| {
            let fallback_name = path
                .rsplit('/')
                .next()
                .filter(|seg| !seg.is_empty())
                .unwrap_or(&path)
                .to_string();
            let name = raw
                .name
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
                .unwrap_or(fallback_name);
            let last_used = normalize_optional_timestamp_str(raw.lastused);
            let last_used_tstamp = if last_used.is_some() {
                raw.lastused_tstamp.filter(|&ts| ts > 0)
            } else {
                None
            };
            let imported = normalize_optional_timestamp_str(raw.imported);
            let imported_tstamp = raw.imported_tstamp.filter(|&ts| ts > 0);

            ConfigProfile {
                id: ConfigId::new(path),
                name,
                imported,
                imported_tstamp,
                last_used,
                last_used_tstamp,
                use_count: raw.use_count,
                dco: raw.dco,
                valid: raw.valid,
                transfer_owner_session: raw.transfer_owner_session,
                tags: raw.tags,
                acl: raw.acl.map(Into::into),
            }
        })
        .collect();

    profiles.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });

    Ok(profiles)
}

fn is_placeholder_value(value: &str) -> bool {
    let trimmed = value.trim();
    trimmed.is_empty()
        || trimmed == "-"
        || trimmed.eq_ignore_ascii_case("(none)")
        || trimmed.eq_ignore_ascii_case("(not available)")
}

fn split_at_space_run(line: &str, min_spaces: usize, from_right: bool) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    let mut best: Option<(usize, usize)> = None;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b' ' {
            let start = i;
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            if i - start >= min_spaces {
                if !from_right {
                    return Some((line[..start].trim(), line[i..].trim()));
                }
                best = Some((start, i));
            }
        } else {
            i += 1;
        }
    }
    best.map(|(start, end)| (line[..start].trim(), line[end..].trim()))
}

fn looks_like_iso_date_prefix(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 11
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && b[10] == b' '
}

fn split_config_timestamps(prefix: &str) -> (Option<String>, Option<String>) {
    let trimmed = prefix.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    // `asctime()` uses two spaces before single-digit days ("Wed Dec  4 ..."),
    // so separate columns on 3+ spaces first.
    if let Some((left, right)) = split_at_space_run(trimmed, 3, false) {
        return (
            normalize_optional_timestamp_str((!left.is_empty()).then(|| left.to_string())),
            normalize_optional_timestamp_str((!right.is_empty()).then(|| right.to_string())),
        );
    }
    // Fallback for narrow two-ISO-timestamp columns.
    if looks_like_iso_date_prefix(trimmed) {
        for (idx, _) in trimmed.match_indices("  ") {
            if idx >= 10 {
                let right = trimmed[idx..].trim();
                if looks_like_iso_date_prefix(right) {
                    let left = trimmed[..idx].trim();
                    return (
                        normalize_optional_timestamp_str(
                            (!left.is_empty()).then(|| left.to_string()),
                        ),
                        normalize_optional_timestamp_str(
                            (!right.is_empty()).then(|| right.to_string()),
                        ),
                    );
                }
            }
        }
    }
    (
        normalize_optional_timestamp_str(Some(trimmed.to_string())),
        None,
    )
}

fn detect_owner_column(header_lines: &[&str]) -> Option<usize> {
    for line in header_lines {
        let trimmed_end = line.trim_end();
        if let Some(prefix) = trimmed_end.strip_suffix("Owner")
            && !prefix.trim().is_empty()
            && prefix.ends_with(' ')
        {
            return Some(prefix.len());
        }
    }
    None
}

fn strip_trailing_owner_placeholder(line: &str, min_split_idx: usize) -> Option<(&str, &str)> {
    const PLACEHOLDERS: [&str; 2] = ["(not available)", "(none)"];
    let trimmed_end = line.trim_end();
    for placeholder in PLACEHOLDERS {
        if trimmed_end.len() > placeholder.len() {
            let split_idx = trimmed_end.len() - placeholder.len();
            if trimmed_end.is_char_boundary(split_idx)
                && trimmed_end[split_idx..].eq_ignore_ascii_case(placeholder)
            {
                let prefix = &trimmed_end[..split_idx];
                let left_trimmed = prefix.trim_end();
                if prefix.len() > left_trimmed.len() && left_trimmed.len() >= min_split_idx {
                    return Some((left_trimmed.trim(), &trimmed_end[split_idx..]));
                }
            }
        }
    }
    None
}

fn is_single_token_or_placeholder_owner(s: &str) -> bool {
    is_placeholder_value(s) || (!s.is_empty() && !s.chars().any(char::is_whitespace))
}

fn split_config_name_and_owner(
    line: &str,
    owner_col: Option<usize>,
) -> Result<(String, Option<ConfigAcl>)> {
    let trimmed_end = line.trim_end();
    let trimmed = trimmed_end.trim();
    if trimmed.is_empty() {
        return Err(Error::Parse {
            context: "configs-list text".to_string(),
            message: "missing configuration name and owner line".to_string(),
        });
    }
    let (name, owner_opt) = if let Some(col) = owner_col.filter(|&c| c > 0) {
        if trimmed_end.len() <= col {
            (trimmed, None)
        } else if trimmed_end.is_char_boundary(col)
            && trimmed_end.as_bytes()[col - 1] == b' '
            && !trimmed_end.as_bytes()[col].is_ascii_whitespace()
            && is_single_token_or_placeholder_owner(trimmed_end[col..].trim())
        {
            (trimmed_end[..col].trim(), Some(trimmed_end[col..].trim()))
        } else if let Some((left, right)) = strip_trailing_owner_placeholder(trimmed_end, col) {
            (left, Some(right))
        } else if let Some((ws_idx, ch)) = trimmed_end
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            && ws_idx >= col
        {
            let right_start = ws_idx + ch.len_utf8();
            (
                trimmed_end[..ws_idx].trim(),
                Some(trimmed_end[right_start..].trim()),
            )
        } else {
            (trimmed, None)
        }
    } else if let Some((left, right)) = strip_trailing_owner_placeholder(trimmed, 1) {
        (left, Some(right))
    } else if let Some((left, right)) = split_at_space_run(trimmed, 2, true) {
        (left, Some(right))
    } else if let Some((left, right)) = trimmed.rsplit_once(char::is_whitespace) {
        (left.trim(), Some(right.trim()))
    } else {
        (trimmed, None)
    };
    let acl = owner_opt
        .filter(|owner| !is_placeholder_value(owner))
        .map(|owner| ConfigAcl {
            owner: owner.to_string(),
            locked_down: None,
            public_access: None,
        });
    Ok((name.to_string(), acl))
}

fn parse_config_text_block(block: &[&str], owner_col: Option<usize>) -> Result<ConfigProfile> {
    let id_str = block[0].trim();

    if block.len() < 3 {
        return Err(Error::Parse {
            context: "configs-list text".to_string(),
            message: format!("incomplete configuration block for `{id_str}`"),
        });
    }

    let ts_line = block[1].trim();
    let (ts_prefix, count_str) =
        ts_line
            .rsplit_once(char::is_whitespace)
            .ok_or_else(|| Error::Parse {
                context: "configs-list text".to_string(),
                message: format!("missing use count on line `{ts_line}`"),
            })?;
    let use_count = count_str
        .trim()
        .parse::<u64>()
        .map_err(|err| Error::Parse {
            context: "configs-list text".to_string(),
            message: format!("invalid use count `{count_str}`: {err}"),
        })?;
    let (imported, last_used) = split_config_timestamps(ts_prefix);

    let (parsed_name, acl) = split_config_name_and_owner(block[2], owner_col)?;
    let fallback_name = id_str
        .rsplit('/')
        .next()
        .filter(|seg| !seg.is_empty())
        .unwrap_or(id_str)
        .to_string();
    let name = if parsed_name.is_empty() {
        fallback_name
    } else {
        parsed_name
    };

    let mut valid = true;
    let mut tags = Vec::new();
    let mut in_tags = false;
    for raw_line in &block[3..] {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            in_tags = false;
            continue;
        }
        if let Some(_reason) = trimmed.strip_prefix("Invalid:") {
            valid = false;
            in_tags = false;
        } else if let Some(rest) = trimmed.strip_prefix("Tags:") {
            let value = rest.trim();
            if is_placeholder_value(value) {
                tags.clear();
                in_tags = false;
            } else {
                for tag in value.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                    tags.push(tag.to_string());
                }
                in_tags = true;
            }
        } else if in_tags && raw_line.starts_with(char::is_whitespace) {
            for tag in trimmed.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                tags.push(tag.to_string());
            }
        } else {
            in_tags = false;
        }
    }

    Ok(ConfigProfile {
        id: ConfigId::new(id_str),
        name,
        imported,
        imported_tstamp: None,
        last_used,
        last_used_tstamp: None,
        use_count,
        dco: false,
        valid,
        transfer_owner_session: false,
        tags,
        acl,
    })
}

/// Parses `openvpn3 configs-list` (v18–v20) and `configs-list --verbose` (v21+) text tables.
pub fn parse_configs_text(input: &str) -> Result<Vec<ConfigProfile>> {
    let trimmed = input.trim();
    if trimmed.is_empty() || is_standalone_empty_configs_message(trimmed) {
        return Ok(Vec::new());
    }

    let lines: Vec<&str> = input.lines().collect();
    let first_sep = lines.iter().position(|line| is_separator_line(line.trim()));
    let (owner_col, body) = if let Some(sep_idx) = first_sep {
        let owner_col = detect_owner_column(&lines[..sep_idx]);
        let after = &lines[sep_idx + 1..];
        let body =
            if let Some(end_idx) = after.iter().position(|line| is_separator_line(line.trim())) {
                &after[..end_idx]
            } else {
                after
            };
        (owner_col, body)
    } else if lines
        .iter()
        .any(|line| line.trim().starts_with("/net/openvpn/v3/configuration/"))
    {
        (None, &lines[..])
    } else {
        return Err(Error::Parse {
            context: "configs-list text".to_string(),
            message: "unrecognized configs-list output format".to_string(),
        });
    };

    if !body
        .iter()
        .any(|line| line.trim().starts_with("/net/openvpn/v3/configuration/"))
    {
        let body_text = body.join("\n");
        if body_text.trim().is_empty() || is_standalone_empty_configs_message(&body_text) {
            return Ok(Vec::new());
        }
    }

    let mut profiles = Vec::new();
    let mut current: Vec<&str> = Vec::new();

    for &line in body {
        let line_trimmed = line.trim();
        if line_trimmed.is_empty() {
            if !current.is_empty() {
                profiles.push(parse_config_text_block(&current, owner_col)?);
                current.clear();
            }
            continue;
        }
        if current.len() >= 3
            && !line.starts_with(char::is_whitespace)
            && line_trimmed.starts_with("/net/openvpn/v3/configuration/")
            && !line_trimmed.chars().any(char::is_whitespace)
        {
            profiles.push(parse_config_text_block(&current, owner_col)?);
            current.clear();
        }
        current.push(line);
    }

    if !current.is_empty() {
        profiles.push(parse_config_text_block(&current, owner_col)?);
    }

    profiles.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });

    Ok(profiles)
}

#[derive(Default)]
struct RawSessionBlock {
    path: Option<String>,
    created: Option<String>,
    pid: Option<u32>,
    owner: Option<String>,
    device: Option<String>,
    dco: Option<bool>,
    config_name: Option<String>,
    connected_to: Option<String>,
    session_name: Option<String>,
    status: Option<String>,
}

impl RawSessionBlock {
    fn into_session(self) -> Option<Session> {
        let path = self.path?;
        let status = self.status.unwrap_or_else(|| "Unknown".to_string());
        let status_kind = classify_status_text(&status);
        let config_name = self.config_name.unwrap_or_else(|| {
            path.rsplit('/')
                .next()
                .filter(|seg| !seg.is_empty())
                .unwrap_or(&path)
                .to_string()
        });
        let lookup_names = extract_session_lookup_names(&config_name);

        Some(Session {
            id: SessionId::new(path.clone()),
            config_name,
            lookup_names,
            created: self.created,
            pid: self.pid,
            owner: self.owner,
            device: self.device,
            dco: self.dco,
            connected_to: self.connected_to.or(self.session_name),
            status,
            status_kind,
        })
    }
}

fn extract_session_lookup_names(config_name: &str) -> Vec<String> {
    let trimmed = config_name.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let bytes = trimmed.as_bytes();

    // Case 1: renamed session, e.g. "OldName  (Current name: NewName)".
    let marker = b"  (current name:";
    // An old name containing this exact delimiter is inherently ambiguous.
    if trimmed.ends_with(')')
        && let Some(marker_pos) = bytes
            .windows(marker.len())
            .position(|part| part.eq_ignore_ascii_case(marker))
        && marker_pos + marker.len() < bytes.len()
    {
        let orig = trimmed[..marker_pos].trim_end();
        let curr = trimmed[marker_pos + marker.len()..trimmed.len() - 1].trim();
        let mut names = Vec::new();
        if !curr.is_empty() {
            names.push(curr.to_string());
        }
        if !orig.is_empty() && orig != curr {
            names.push(orig.to_string());
        }
        return names;
    }

    // Case 2: deleted profile suffix.
    for suffix in [
        b"(config not available)".as_slice(),
        b"(configuration deleted)".as_slice(),
    ] {
        if bytes.len() > suffix.len()
            && bytes[bytes.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
        {
            let before = &trimmed[..bytes.len() - suffix.len()];
            if before.ends_with(char::is_whitespace) {
                let orig = before.trim_end();
                if !orig.is_empty() {
                    return vec![orig.to_string()];
                }
            }
        }
    }

    Vec::new()
}

fn parse_session_device(raw: &str) -> (Option<String>, Option<bool>) {
    let trimmed = raw.trim();
    if is_placeholder_value(trimmed) {
        return (None, None);
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() > 5 && bytes[bytes.len() - 5..].eq_ignore_ascii_case(b"(dco)") {
        let prefix = &trimmed[..bytes.len() - 5];
        if prefix.ends_with(char::is_whitespace) {
            let iface = prefix.trim_end();
            if iface.is_empty() || is_placeholder_value(iface) {
                return (None, None);
            }
            return (Some(iface.to_string()), Some(true));
        }
    }
    (Some(trimmed.to_string()), None)
}

fn is_separator_line(trimmed: &str) -> bool {
    trimmed.len() >= 10 && trimmed.bytes().all(|b| b == b'-')
}

fn split_secondary_field<'a>(rest: &'a str, key: &str) -> (&'a str, Option<&'a str>) {
    let bytes = rest.as_bytes();
    let key_bytes = key.as_bytes();
    if rest.len() <= key.len() {
        return (rest.trim(), None);
    }

    for (idx, _) in rest.match_indices(key) {
        if idx > 0 && bytes[idx - 1].is_ascii_whitespace() {
            let left = rest[..idx].trim();
            let right = rest[idx + key_bytes.len()..].trim();
            return (left, (!right.is_empty()).then_some(right));
        }
    }

    (rest.trim(), None)
}

/// Parses `openvpn3 sessions-list` text output into sorted [`Session`] entries.
#[must_use]
pub fn parse_sessions_list(input: &str) -> Vec<Session> {
    let mut sessions = Vec::new();
    let mut current = RawSessionBlock::default();

    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if is_separator_line(trimmed) {
            if let Some(session) = std::mem::take(&mut current).into_session() {
                sessions.push(session);
            }
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("Path:") {
            if current.path.is_some()
                && let Some(session) = std::mem::take(&mut current).into_session()
            {
                sessions.push(session);
            }
            let val = rest.trim();
            if !val.is_empty() {
                current.path = Some(val.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("Created:") {
            let (created, pid_str) = split_secondary_field(rest, "PID:");
            if !created.is_empty() {
                current.created = Some(created.to_string());
            }
            current.pid = pid_str.and_then(|s| s.parse::<u32>().ok());
        } else if let Some(rest) = trimmed.strip_prefix("Owner:") {
            let (owner, device) = split_secondary_field(rest, "Device:");
            if !is_placeholder_value(owner) {
                current.owner = Some(owner.to_string());
            }
            if let Some(dev) = device {
                let (parsed_device, parsed_dco) = parse_session_device(dev);
                current.device = parsed_device;
                current.dco = parsed_dco;
            }
        } else if let Some(rest) = trimmed.strip_prefix("Config name:") {
            let val = rest.trim();
            if !val.is_empty() {
                current.config_name = Some(val.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("Connected to:") {
            let val = rest.trim();
            if !is_placeholder_value(val) {
                current.connected_to = Some(val.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("Session name:") {
            let val = rest.trim();
            if !is_placeholder_value(val) {
                current.session_name = Some(val.to_string());
            }
        } else if let Some(rest) = trimmed.strip_prefix("Status:") {
            let val = rest.trim();
            if !val.is_empty() {
                current.status = Some(val.to_string());
            }
        }
    }

    if let Some(session) = current.into_session() {
        sessions.push(session);
    }

    sessions.sort_by(|a, b| {
        a.config_name
            .to_lowercase()
            .cmp(&b.config_name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });

    sessions
}

/// Parses `openvpn3 session-stats --json` output into [`SessionStats`].
pub fn parse_session_stats_json(input: &str) -> Result<SessionStats> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(Error::Parse {
            context: "session-stats JSON".to_string(),
            message: "empty output".to_string(),
        });
    }

    let raw: RawSessionStats = serde_json::from_str(trimmed).map_err(|err| Error::Parse {
        context: "session-stats JSON".to_string(),
        message: err.to_string(),
    })?;
    Ok(SessionStats::from(raw))
}

/// Parses plain-text `openvpn3 session-stats` dot-leader output into [`SessionStats`].
pub fn parse_session_stats_text(input: &str) -> Result<SessionStats> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(Error::Parse {
            context: "session-stats text".to_string(),
            message: "empty output".to_string(),
        });
    }

    let mut stats = SessionStats::default();
    let mut matched = 0_usize;

    for line in input.lines() {
        let line_trimmed = line.trim();
        if line_trimmed.is_empty() || line_trimmed.eq_ignore_ascii_case("Connection statistics:") {
            continue;
        }
        let Some(dot_idx) = line_trimmed.find('.') else {
            continue;
        };
        let key = line_trimmed[..dot_idx].trim();
        let value_str = line_trimmed[dot_idx..].trim_start_matches('.').trim();
        if key.is_empty()
            || !key
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            continue;
        }
        let value = value_str.parse::<u64>().map_err(|err| Error::Parse {
            context: "session-stats text".to_string(),
            message: format!("invalid counter value `{value_str}` for `{key}`: {err}"),
        })?;
        matched += 1;
        match key {
            "BYTES_IN" => stats.bytes_in = value,
            "BYTES_OUT" => stats.bytes_out = value,
            "PACKETS_IN" => stats.packets_in = value,
            "PACKETS_OUT" => stats.packets_out = value,
            "TUN_BYTES_IN" => stats.tun_bytes_in = value,
            "TUN_BYTES_OUT" => stats.tun_bytes_out = value,
            "TUN_PACKETS_IN" => stats.tun_packets_in = value,
            "TUN_PACKETS_OUT" => stats.tun_packets_out = value,
            "KEEPALIVE_TIMEOUT" => stats.keepalive_timeout = value,
            "N_RECONNECT" => stats.n_reconnect = value,
            other => {
                stats.extra.insert(other.to_string(), value.to_string());
            }
        }
    }

    if matched == 0 {
        return Err(Error::Parse {
            context: "session-stats text".to_string(),
            message: "no statistics counters found".to_string(),
        });
    }

    Ok(stats)
}

/// Extracts long CLI option names from an `openvpn3 <subcommand> --help` screen.
///
/// Returns `None` when the output does not look like an `openvpn3` help screen so
/// minimal fake scripts that ignore `--help` do not poison capability detection.
#[must_use]
pub fn parse_help_flags(help_stdout: &str) -> Option<BTreeSet<String>> {
    let mut flags = BTreeSet::new();
    let mut saw_help_flag = false;

    for line in help_stdout.lines() {
        let trimmed = line.trim();
        // Skip wrapped description lines (`- Explanation ...`) so words like `--path`
        // inside prose descriptions are never mistaken for supported options.
        if trimmed.is_empty() || trimmed.starts_with("- ") {
            continue;
        }
        let opt_col = trimmed.split(" - ").next().unwrap_or(trimmed);
        for token in opt_col.split(|c: char| c.is_whitespace() || c == '|') {
            if token == "-h" {
                saw_help_flag = true;
                continue;
            }
            if let Some(rest) = token.strip_prefix("--") {
                let name_len = rest
                    .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
                    .unwrap_or(rest.len());
                let name = &rest[..name_len];
                if !name.is_empty() && name.as_bytes()[0].is_ascii_lowercase() {
                    if name == "help" {
                        saw_help_flag = true;
                    }
                    flags.insert(name.to_string());
                }
            }
        }
    }

    (saw_help_flag && !flags.is_empty()).then_some(flags)
}

fn is_hh_mm_ss(b: &[u8]) -> bool {
    b.len() == 8
        && b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && b[2] == b':'
        && b[3].is_ascii_digit()
        && b[4].is_ascii_digit()
        && b[5] == b':'
        && b[6].is_ascii_digit()
        && b[7].is_ascii_digit()
}

fn is_month_abbr(b: &[u8]) -> bool {
    matches!(
        b,
        b"Jan"
            | b"Feb"
            | b"Mar"
            | b"Apr"
            | b"May"
            | b"Jun"
            | b"Jul"
            | b"Aug"
            | b"Sep"
            | b"Oct"
            | b"Nov"
            | b"Dec"
    )
}

fn is_weekday_abbr(b: &[u8]) -> bool {
    matches!(
        b,
        b"Mon" | b"Tue" | b"Wed" | b"Thu" | b"Fri" | b"Sat" | b"Sun"
    )
}

fn consume_iso_timestamp(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    if b.len() < 10
        || !b[0..4].iter().all(u8::is_ascii_digit)
        || b[4] != b'-'
        || !b[5..7].iter().all(u8::is_ascii_digit)
        || b[7] != b'-'
        || !b[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let mut rest = &s[10..];
    // Optional time portion: [ T]HH:MM:SS(.frac)?(Z|[+-]HH:MM)?
    if rest.len() >= 9
        && matches!(rest.as_bytes()[0], b' ' | b'T')
        && is_hh_mm_ss(&rest.as_bytes()[1..9])
    {
        rest = &rest[9..];
        if let Some(after_dot) = rest.strip_prefix('.') {
            let digits = after_dot.bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0 {
                rest = &after_dot[digits..];
            }
        }
        if let Some(after_z) = rest.strip_prefix('Z') {
            rest = after_z;
        } else if rest.len() >= 6
            && matches!(rest.as_bytes()[0], b'+' | b'-')
            && rest.as_bytes()[1..3].iter().all(u8::is_ascii_digit)
            && rest.as_bytes()[3] == b':'
            && rest.as_bytes()[4..6].iter().all(u8::is_ascii_digit)
        {
            rest = &rest[6..];
        }
    }
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        Some(rest.trim_start())
    } else {
        None
    }
}

fn consume_asctime_timestamp(s: &str) -> Option<&str> {
    // Format: "Wed Dec  4 14:49:49 2024 ..." or "Wed Dec 14 14:49:49 2024 ..."
    let b = s.as_bytes();
    if b.len() < 24 {
        return None;
    }
    if !is_weekday_abbr(&b[0..3]) || b[3] != b' ' || !is_month_abbr(&b[4..7]) || b[7] != b' ' {
        return None;
    }
    let day_ok =
        (b[8] == b' ' && b[9].is_ascii_digit()) || (b[8].is_ascii_digit() && b[9].is_ascii_digit());
    if !day_ok
        || b[10] != b' '
        || !is_hh_mm_ss(&b[11..19])
        || b[19] != b' '
        || !b[20..24].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let rest = &s[24..];
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        Some(rest.trim_start())
    } else {
        None
    }
}

fn consume_syslog_timestamp(s: &str) -> Option<&str> {
    // Format: "Dec  4 14:49:49 ..." or "Dec 14 14:49:49 ..."
    let b = s.as_bytes();
    if b.len() < 15 {
        return None;
    }
    if !is_month_abbr(&b[0..3]) || b[3] != b' ' {
        return None;
    }
    let day_ok =
        (b[4] == b' ' && b[5].is_ascii_digit()) || (b[4].is_ascii_digit() && b[5].is_ascii_digit());
    if !day_ok || b[6] != b' ' || !is_hh_mm_ss(&b[7..15]) {
        return None;
    }
    let rest = &s[15..];
    if rest.is_empty() || rest.starts_with(char::is_whitespace) {
        Some(rest.trim_start())
    } else {
        None
    }
}

fn strip_leading_log_metadata(line: &str) -> &str {
    let mut rest = line.trim_start();
    if let Some(after) = consume_iso_timestamp(rest)
        .or_else(|| consume_asctime_timestamp(rest))
        .or_else(|| consume_syslog_timestamp(rest))
    {
        rest = after;
    }
    if let Some(after_brace) = rest.strip_prefix('{')
        && let Some(end) = after_brace.find('}')
    {
        rest = after_brace[end + 1..].trim_start();
    }
    rest
}

fn classify_bracket_tag(s: &str) -> Option<LogLevel> {
    let inner = s.strip_prefix('[')?.split_once(']')?.0.trim();
    let upper = inner.to_ascii_uppercase();
    match upper.as_str() {
        "CRIT" | "CRITICAL" | "FATAL" | "ERROR" => Some(LogLevel::Error),
        "WARN" | "WARNING" => Some(LogLevel::Warn),
        "STATUS" => Some(LogLevel::Status),
        "INFO" => Some(LogLevel::Info),
        "DEBUG" => Some(LogLevel::Debug),
        tag if tag.starts_with("VERB") => Some(LogLevel::Debug),
        _ => None,
    }
}

fn ends_with_token(prefix: &str, token: &str) -> bool {
    if prefix == token {
        return true;
    }
    if let Some(before) = prefix.strip_suffix(token) {
        return before.ends_with(char::is_whitespace);
    }
    false
}

fn classify_colon_prefix(prefix: &str) -> Option<LogLevel> {
    const ERROR_TOKENS: [&str; 7] = [
        "**!! FATAL !!**",
        "!! CRITICAL !!",
        "-- ERROR --",
        "FATAL ERROR",
        "FATAL",
        "CRITICAL",
        "ERROR",
    ];
    const WARN_TOKENS: [&str; 2] = ["WARNING", "WARN"];
    const DEBUG_TOKENS: [&str; 3] = ["VERB1", "VERB2", "DEBUG"];

    let upper = prefix.trim().to_ascii_uppercase();
    if upper.is_empty() {
        return None;
    }
    if ERROR_TOKENS.iter().any(|tok| ends_with_token(&upper, tok)) {
        return Some(LogLevel::Error);
    }
    if WARN_TOKENS.iter().any(|tok| ends_with_token(&upper, tok)) {
        return Some(LogLevel::Warn);
    }
    if ends_with_token(&upper, "STATUS") {
        return Some(LogLevel::Status);
    }
    if ends_with_token(&upper, "INFO") {
        return Some(LogLevel::Info);
    }
    if DEBUG_TOKENS.iter().any(|tok| ends_with_token(&upper, tok)) {
        return Some(LogLevel::Debug);
    }
    None
}

fn find_bracket_tag_level(s: &str) -> Option<LogLevel> {
    let bytes = s.as_bytes();
    for (idx, _) in s.match_indices('[') {
        if (idx == 0 || bytes[idx - 1].is_ascii_whitespace())
            && let Some(level) = classify_bracket_tag(&s[idx..])
        {
            return Some(level);
        }
    }
    None
}

/// Wraps a raw log line from `openvpn3 log` with a classified [`LogLevel`].
#[must_use]
pub fn parse_log_line(line: &str) -> LogEntry {
    let rest = strip_leading_log_metadata(line);
    let level = if let Some(level) = classify_bracket_tag(rest) {
        level
    } else if let Some((prefix, _body)) = rest.split_once(':') {
        classify_colon_prefix(prefix)
            .or_else(|| find_bracket_tag_level(prefix))
            .unwrap_or(LogLevel::Plain)
    } else {
        find_bracket_tag_level(rest).unwrap_or(LogLevel::Plain)
    };

    LogEntry {
        raw: line.to_string(),
        level,
    }
}

/// Extracts the primary version string from `openvpn3 version` output.
#[must_use]
pub fn parse_version_output(input: &str) -> String {
    input
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("openvpn3")
        .to_string()
}

/// Extracts the CLI version line and optional `OpenVPN core` line from `openvpn3 version` output.
#[must_use]
pub fn parse_version_details(stdout: &str) -> (String, Option<String>) {
    let mut lines = stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let client_version = lines.next().unwrap_or_default().to_string();
    let core_line = if client_version.contains("OpenVPN core") {
        Some(client_version.clone())
    } else {
        lines
            .find(|line| line.contains("OpenVPN core"))
            .map(str::to_string)
    };
    (client_version, core_line)
}

/// Parses the D-Bus configuration path printed by `openvpn3 config-import`.
pub fn parse_config_import_output(input: &str) -> Result<String> {
    const DBUS_PREFIX: &str = "/net/openvpn/v3/configuration/";

    for line in input.lines() {
        if let Some(idx) = line.find(DBUS_PREFIX) {
            let candidate = line[idx..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches(['.', ',', ';', ':']);
            if let Some(suffix) = candidate.strip_prefix(DBUS_PREFIX)
                && !suffix.is_empty()
            {
                return Ok(candidate.to_string());
            }
        }
    }

    for line in input.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(idx) = lower.find("configuration path:") {
            let rest = line[idx + "configuration path:".len()..]
                .trim()
                .trim_end_matches(['.', ',', ';', ':']);
            if !rest.is_empty() && !rest.chars().any(char::is_whitespace) {
                return Ok(rest.to_string());
            }
        }
    }

    Err(Error::Parse {
        context: "config-import output".to_string(),
        message: if input.trim().is_empty() {
            "empty output".to_string()
        } else {
            format!(
                "missing configuration D-Bus path in output `{}`",
                input.trim()
            )
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_CONFIGS_JSON: &str = r#"{
	"/net/openvpn/v3/configuration/7341ce64xea66x499bxb077x63311882051d" : 
	{
		"acl" : 
		{
			"locked_down" : false,
			"owner" : "babananick",
			"public_access" : false
		},
		"dco" : false,
		"imported" : "2026-12-04 14:49:49",
		"imported_tstamp" : 1796384989,
		"lastused" : "2026-12-04 14:49:59",
		"lastused_tstamp" : 1796384999,
		"name" : "RackNerd",
		"transfer_owner_session" : false,
		"use_count" : 1,
		"valid" : true
	}
}"#;

    const SAMPLE_SESSIONS_TEXT: &str = "\
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/97bb5d82s8f33s4d1as878as6ca97920cc73
     Created: 2026-12-04 14:49:59                       PID: 241999
       Owner: babananick                             Device: tun0
 Config name: RackNerd
Connected to: udp:142.11.255.34:1194
      Status: Connection, Client connected
-----------------------------------------------------------------------------";

    const SAMPLE_STATS_JSON: &str = r#"{
	"BYTES_IN" : 1779684398,
	"BYTES_OUT" : 1435793632,
	"KEEPALIVE_TIMEOUT" : 2,
	"N_RECONNECT" : 2,
	"PACKETS_IN" : 2338121,
	"PACKETS_OUT" : 2470929,
	"TUN_BYTES_IN" : 1366602049,
	"TUN_BYTES_OUT" : 1714162243,
	"TUN_PACKETS_IN" : 2470786,
	"TUN_PACKETS_OUT" : 2337983
}"#;

    #[test]
    fn parses_real_configs_json_fixture() {
        let configs = parse_configs_json(SAMPLE_CONFIGS_JSON).expect("sample configs parse");
        assert_eq!(configs.len(), 1);
        let cfg = &configs[0];
        assert_eq!(
            cfg.id.as_str(),
            "/net/openvpn/v3/configuration/7341ce64xea66x499bxb077x63311882051d"
        );
        assert_eq!(cfg.name, "RackNerd");
        assert_eq!(cfg.imported.as_deref(), Some("2026-12-04 14:49:49"));
        assert_eq!(cfg.last_used.as_deref(), Some("2026-12-04 14:49:59"));
        assert_eq!(cfg.use_count, 1);
        assert!(!cfg.dco);
        assert!(cfg.valid);
        let acl = cfg.acl.as_ref().expect("acl present");
        assert_eq!(acl.owner, "babananick");
        assert_eq!(acl.locked_down, Some(false));
        assert_eq!(acl.public_access, Some(false));
    }

    #[test]
    fn parses_empty_configs_variants() {
        assert_eq!(
            parse_configs_json("").expect("empty"),
            Vec::<ConfigProfile>::new()
        );
        assert_eq!(
            parse_configs_json("{}").expect("empty object"),
            Vec::<ConfigProfile>::new()
        );
        assert_eq!(
            parse_configs_json("No configurations available").expect("text fallback"),
            Vec::<ConfigProfile>::new()
        );
    }

    #[test]
    fn parses_configs_sorted_and_normalizes_never_lastused() {
        let raw = r#"{
            "/net/openvpn/v3/configuration/b": { "name": "zeta", "lastused": "(never)", "lastused_tstamp": 0, "tags": ["corp"] },
            "/net/openvpn/v3/configuration/a": { "name": "Alpha", "lastused": "", "dco": true }
        }"#;
        let configs = parse_configs_json(raw).expect("parses multiple configs");
        assert_eq!(configs.len(), 2);
        assert_eq!(configs[0].name, "Alpha");
        assert!(configs[0].dco);
        assert_eq!(configs[0].last_used, None);
        assert_eq!(configs[1].name, "zeta");
        assert_eq!(configs[1].last_used, None);
        assert_eq!(configs[1].last_used_tstamp, None);
        assert_eq!(configs[1].tags, vec!["corp".to_string()]);
    }

    #[test]
    fn parses_real_sessions_list_fixture() {
        let sessions = parse_sessions_list(SAMPLE_SESSIONS_TEXT);
        assert_eq!(sessions.len(), 1);
        let s = &sessions[0];
        assert_eq!(
            s.id.as_str(),
            "/net/openvpn/v3/sessions/97bb5d82s8f33s4d1as878as6ca97920cc73"
        );
        assert_eq!(s.created.as_deref(), Some("2026-12-04 14:49:59"));
        assert_eq!(s.pid, Some(241_999));
        assert_eq!(s.owner.as_deref(), Some("babananick"));
        assert_eq!(s.device.as_deref(), Some("tun0"));
        assert_eq!(s.config_name, "RackNerd");
        assert_eq!(s.connected_to.as_deref(), Some("udp:142.11.255.34:1194"));
        assert_eq!(s.status, "Connection, Client connected");
        assert_eq!(s.status_kind, SessionStatusKind::Connected);
    }

    #[test]
    fn parses_multiple_and_partial_sessions() {
        let text = "\
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/s2
     Created: 2026-12-05 10:00:00
       Owner: alice
 Config name: WorkVPN (Configuration deleted)
      Status: Connection, Client paused
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/s1
     Created: 2026-12-05 11:00:00                       PID: 42
       Owner: alice                                  Device: tun1
 Config name: AlphaVPN
Connected to: tcp:10.0.0.1:443
      Status: Web authentication required
-----------------------------------------------------------------------------";
        let sessions = parse_sessions_list(text);
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].config_name, "AlphaVPN");
        assert_eq!(sessions[0].pid, Some(42));
        assert_eq!(sessions[0].device.as_deref(), Some("tun1"));
        assert_eq!(sessions[0].status_kind, SessionStatusKind::AuthRequired);

        assert_eq!(sessions[1].config_name, "WorkVPN (Configuration deleted)");
        assert_eq!(sessions[1].pid, None);
        assert_eq!(sessions[1].device, None);
        assert_eq!(sessions[1].connected_to, None);
        assert_eq!(sessions[1].status_kind, SessionStatusKind::Paused);
    }

    #[test]
    fn parses_no_sessions_available() {
        assert_eq!(
            parse_sessions_list("No sessions available\n"),
            Vec::<Session>::new()
        );
        assert_eq!(parse_sessions_list(""), Vec::<Session>::new());
    }

    #[test]
    fn parses_real_session_stats_fixture() {
        let stats = parse_session_stats_json(SAMPLE_STATS_JSON).expect("stats parse");
        assert_eq!(stats.bytes_in, 1_779_684_398);
        assert_eq!(stats.bytes_out, 1_435_793_632);
        assert_eq!(stats.tun_bytes_in, 1_366_602_049);
        assert_eq!(stats.tun_bytes_out, 1_714_162_243);
        assert_eq!(stats.packets_in, 2_338_121);
        assert_eq!(stats.packets_out, 2_470_929);
        assert_eq!(stats.tun_packets_in, 2_470_786);
        assert_eq!(stats.tun_packets_out, 2_337_983);
        assert_eq!(stats.keepalive_timeout, 2);
        assert_eq!(stats.n_reconnect, 2);
    }

    #[test]
    fn preserves_additional_session_stats_values() {
        let stats = parse_session_stats_json(
            r#"{
                "BYTES_IN": 4096,
                "EXTRA_DECIMAL": 1.2345678901234567890123456789,
                "EXTRA_LARGE_INT": 9007199254740993,
                "EXTRA_NESTED": {"attempts": [1, null, false]},
                "EXTRA_NULL": null
            }"#,
        )
        .expect("additional stats parse");

        assert_eq!(stats.bytes_in, 4096);
        assert_eq!(
            stats.extra.get("EXTRA_DECIMAL").map(String::as_str),
            Some("1.2345678901234567890123456789")
        );
        assert_eq!(
            stats.extra.get("EXTRA_LARGE_INT").map(String::as_str),
            Some("9007199254740993")
        );
        assert_eq!(
            stats.extra.get("EXTRA_NESTED").map(String::as_str),
            Some(r#"{"attempts":[1,null,false]}"#)
        );
        assert_eq!(
            stats.extra.get("EXTRA_NULL").map(String::as_str),
            Some("null")
        );
    }

    #[test]
    fn classifies_log_lines_and_version_output() {
        assert_eq!(
            parse_log_line("2026-12-05 [STATUS] Connected").level,
            LogLevel::Status
        );
        assert_eq!(
            parse_log_line("2026-12-05 [ERROR] Auth failed").level,
            LogLevel::Error
        );
        assert_eq!(
            parse_log_line("2026-12-05 [WARN] Retrying").level,
            LogLevel::Warn
        );
        assert_eq!(
            parse_log_line("2026-12-05 [INFO] DNS set").level,
            LogLevel::Info
        );
        assert_eq!(
            parse_log_line("2026-12-05 [VERB 2] Packet").level,
            LogLevel::Debug
        );
        assert_eq!(
            parse_log_line("Attaching to session /net/openvpn/v3/sessions/abc").level,
            LogLevel::Plain
        );
        assert_eq!(
            parse_version_output("OpenVPN3/Linux v27.1 (openvpn3)\nOpenVPN core 3.11.7\n"),
            "OpenVPN3/Linux v27.1 (openvpn3)"
        );
    }

    #[test]
    fn parses_version_details_variants() {
        assert_eq!(
            parse_version_details(
                "OpenVPN3/Linux v27.1 (openvpn3)\nOpenVPN core 3.11.7 linux x86_64 64-bit\n"
            ),
            (
                "OpenVPN3/Linux v27.1 (openvpn3)".to_string(),
                Some("OpenVPN core 3.11.7 linux x86_64 64-bit".to_string())
            )
        );
        assert_eq!(
            parse_version_details("OpenVPN core 3.11.7 linux x86_64 64-bit\n"),
            (
                "OpenVPN core 3.11.7 linux x86_64 64-bit".to_string(),
                Some("OpenVPN core 3.11.7 linux x86_64 64-bit".to_string())
            )
        );
        assert_eq!(
            parse_version_details("OpenVPN3/Linux v27.1 (openvpn3)\n"),
            ("OpenVPN3/Linux v27.1 (openvpn3)".to_string(), None)
        );
        assert_eq!(parse_version_details("   \n\n"), (String::new(), None));
    }

    #[test]
    fn parses_config_import_output_variants() {
        assert_eq!(
            parse_config_import_output(
                "Configuration imported.  Configuration path: /net/openvpn/v3/configuration/7341ce64xea66x499bxb077x63311882051d\n"
            )
            .expect("standard import line"),
            "/net/openvpn/v3/configuration/7341ce64xea66x499bxb077x63311882051d"
        );

        assert_eq!(
            parse_config_import_output(
                "Importing profile...\n    Configuration path: /net/openvpn/v3/configuration/abc123.\n"
            )
            .expect("indented import line"),
            "/net/openvpn/v3/configuration/abc123"
        );

        assert_eq!(
            parse_config_import_output("/net/openvpn/v3/configuration/bare_id")
                .expect("bare dbus path"),
            "/net/openvpn/v3/configuration/bare_id"
        );

        assert!(matches!(
            parse_config_import_output(""),
            Err(Error::Parse { .. })
        ));
        assert!(matches!(
            parse_config_import_output("Configuration failed"),
            Err(Error::Parse { .. })
        ));
    }

    #[test]
    fn profile_named_no_configurations_available_does_not_hide_inventory() {
        let json = r#"{
            "/net/openvpn/v3/configuration/a": { "name": "No configurations available", "valid": true },
            "/net/openvpn/v3/configuration/b": { "name": "OfficeVPN", "valid": true }
        }"#;
        let json_profiles = parse_configs_json(json).expect("json with sentinel profile name");
        assert_eq!(json_profiles.len(), 2);
        assert_eq!(json_profiles[0].name, "No configurations available");
        assert_eq!(json_profiles[1].name, "OfficeVPN");

        let text = "\
Configuration path
Imported                        Last used                 Used
Name                                                      Owner
------------------------------------------------------------------------------
/net/openvpn/v3/configuration/a
Wed Dec  4 14:49:49 2024                                  1
No configurations available                               alice

/net/openvpn/v3/configuration/b
Thu Dec  5 08:15:00 2024                                  2
OfficeVPN                                                 bob
------------------------------------------------------------------------------";
        let text_profiles = parse_configs_text(text).expect("text with sentinel profile name");
        assert_eq!(text_profiles.len(), 2);
        assert_eq!(text_profiles[0].name, "No configurations available");
        assert_eq!(text_profiles[1].name, "OfficeVPN");

        assert_eq!(
            parse_configs_text("No configurations available.\n").expect("standalone empty text"),
            Vec::<ConfigProfile>::new()
        );
        let boxed_empty = "\
Configuration path
------------------------------------------------------------------------------
No configurations available
------------------------------------------------------------------------------";
        assert_eq!(
            parse_configs_text(boxed_empty).expect("boxed empty text"),
            Vec::<ConfigProfile>::new()
        );
    }

    #[test]
    fn separates_dco_display_annotation_from_session_device() {
        let text = "\
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/s1
     Created: 2026-12-05 10:00:00                       PID: 10
       Owner: alice                                  Device: tun0 (DCO)
 Config name: DcoVpn
      Status: Connection, Client connected
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/s2
     Created: 2026-12-05 10:01:00                       PID: 11
       Owner: alice                                  Device: ovpn0  (dco)
 Config name: DcoVpn2
      Status: Connection, Client connected
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/s3
     Created: 2026-12-05 10:02:00                       PID: 12
       Owner: alice                                  Device: tun1
 Config name: PlainTun
      Status: Connection, Client connected
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/s4
     Created: 2026-12-05 10:03:00                       PID: -
       Owner: alice                                  Device: (None)
 Config name: NoDev
      Status: Connection, Client connected
-----------------------------------------------------------------------------";
        let sessions = parse_sessions_list(text);
        assert_eq!(sessions.len(), 4);
        assert_eq!(sessions[0].device.as_deref(), Some("tun0"));
        assert_eq!(sessions[0].dco, Some(true));
        assert_eq!(sessions[1].device.as_deref(), Some("ovpn0"));
        assert_eq!(sessions[1].dco, Some(true));
        assert_eq!(sessions[2].device, None);
        assert_eq!(sessions[2].dco, None);
        assert_eq!(sessions[3].device.as_deref(), Some("tun1"));
        assert_eq!(sessions[3].dco, None);
    }

    #[test]
    fn splits_legacy_config_table_using_fixed_owner_column_and_overflow_fallback() {
        let name_57 = format!("Corp  VPN {}", "x".repeat(47));
        assert_eq!(name_57.len(), 57);
        let row_57 = format!("{name_57} alice");
        assert_eq!(row_57.find("alice"), Some(58));

        // 58-byte name containing a space at byte 57 (so col - 1 == ' ') and overflow owner.
        let name_58 = format!("Edge  VPN {} end", "y".repeat(44));
        assert_eq!(name_58.len(), 58);
        assert_eq!(name_58.as_bytes()[57], b'd');
        let name_65 = format!("Long  Name {} trail", "z".repeat(48));
        assert_eq!(name_65.len(), 65);
        assert_eq!(name_65.as_bytes()[57], b'z');

        let name_space_at_57 = format!("Space  At{} {}", "a".repeat(48), "rest");
        assert_eq!(name_space_at_57.as_bytes()[57], b' ');
        let name_no_owner = "Double  Space Without Owner";

        let table = format!(
            "\
Configuration path
Imported                        Last used                 Used
Name                                                      Owner
------------------------------------------------------------------------------
/net/openvpn/v3/configuration/c1
Wed Dec  4 14:49:49 2024                                  1
{row_57}

/net/openvpn/v3/configuration/c2
Wed Dec  4 14:49:49 2024                                  1
{name_58} alice

/net/openvpn/v3/configuration/c3
Wed Dec  4 14:49:49 2024                                  1
{name_65} (not available)

/net/openvpn/v3/configuration/c4
Wed Dec  4 14:49:49 2024                                  1
{name_space_at_57} bob

/net/openvpn/v3/configuration/c5
Wed Dec  4 14:49:49 2024                                  1
{name_no_owner}
------------------------------------------------------------------------------"
        );
        let parsed = parse_configs_text(&table).expect("parse fixed-column table");
        let by_id: BTreeMap<&str, &ConfigProfile> =
            parsed.iter().map(|p| (p.id.as_str(), p)).collect();

        let c1 = by_id["/net/openvpn/v3/configuration/c1"];
        assert_eq!(c1.name, name_57);
        assert_eq!(c1.acl.as_ref().map(|a| a.owner.as_str()), Some("alice"));

        let c2 = by_id["/net/openvpn/v3/configuration/c2"];
        assert_eq!(c2.name, name_58);
        assert_eq!(c2.acl.as_ref().map(|a| a.owner.as_str()), Some("alice"));

        let c3 = by_id["/net/openvpn/v3/configuration/c3"];
        assert_eq!(c3.name, name_65);
        assert_eq!(c3.acl, None);

        let c4 = by_id["/net/openvpn/v3/configuration/c4"];
        assert_eq!(c4.name, name_space_at_57);
        assert_eq!(c4.acl.as_ref().map(|a| a.owner.as_str()), Some("bob"));

        let c5 = by_id["/net/openvpn/v3/configuration/c5"];
        assert_eq!(c5.name, name_no_owner);
        assert_eq!(c5.acl, None);
    }

    #[test]
    fn classifies_upstream_log_prefixes_without_body_false_positives() {
        assert_eq!(
            parse_log_line("Client -- ERROR --: TLS handshake failed").level,
            LogLevel::Error
        );
        assert_eq!(
            parse_log_line("Client !! CRITICAL !!: Failed setting up TUN").level,
            LogLevel::Error
        );
        assert_eq!(
            parse_log_line("Client **!! FATAL !!**: Aborted").level,
            LogLevel::Error
        );
        assert_eq!(
            parse_log_line("Session Manager WARNING: Slow response").level,
            LogLevel::Warn
        );
        assert_eq!(
            parse_log_line("Client INFO: Ignoring WARNING: and ERROR: in body").level,
            LogLevel::Info
        );
        assert_eq!(
            parse_log_line("Client VERB1: cipher negotiated").level,
            LogLevel::Debug
        );
        assert_eq!(
            parse_log_line("Network Configuration VERB2: DNS updated").level,
            LogLevel::Debug
        );
        assert_eq!(
            parse_log_line("Logger DEBUG: subscribed").level,
            LogLevel::Debug
        );
        assert_eq!(
            parse_log_line("Wed Dec  4 14:49:49 2024 Client -- ERROR --: Timeout").level,
            LogLevel::Error
        );
        assert_eq!(
            parse_log_line("Dec  4 14:49:49 {ses1} [STATUS] Connected").level,
            LogLevel::Status
        );
        assert_eq!(
            parse_log_line("Client [STATUS] Connection, Client connected").level,
            LogLevel::Status
        );
        assert_eq!(
            parse_log_line("2026-12-18T22:19:15.123Z Client INFO: started").level,
            LogLevel::Info
        );
    }

    #[test]
    fn handles_multibyte_utf8_in_device_and_log_timestamps_without_panicking() {
        let sessions = parse_sessions_list(
            "\
        Path: /net/openvpn/v3/sessions/u1
       Owner: alice                                  Device: tün123
 Config name: Utf8Vpn
      Status: Connection, Client connected
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/u2
       Owner: alice                                  Device: tün0 (DCO)
 Config name: Utf8Dco
      Status: Connection, Client connected",
        );
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].device.as_deref(), Some("tün0"));
        assert_eq!(sessions[0].dco, Some(true));
        assert_eq!(sessions[1].device.as_deref(), Some("tün123"));
        assert_eq!(sessions[1].dco, None);

        let _ = parse_log_line("éééééééééééééééé [INFO] msg");
        let _ = parse_log_line("éééééééé [WARN] syslog");
        let _ = parse_log_line("2026-12-05 aééééé [ERROR] iso");
    }

    #[test]
    fn distinguishes_unknown_text_acl_flags_from_explicit_json_flags() {
        let legacy = "\
Configuration path
Imported                          Last used                 Used
Name                                                        Owner
-----------------------------------------------------------------------------
/net/openvpn/v3/configuration/a1
2026-12-04 14:49:49               (never)                   0
LegacyProfile                                               alice
-----------------------------------------------------------------------------";
        let profiles = parse_configs_text(legacy).expect("legacy table");
        let acl = profiles[0].acl.as_ref().expect("acl present");
        assert_eq!(acl.owner, "alice");
        assert_eq!(acl.locked_down, None);
        assert_eq!(acl.public_access, None);

        let omitted_json = r#"{
            "/net/openvpn/v3/configuration/a1": {
                "name": "Omitted",
                "acl": { "owner": "alice" }
            }
        }"#;
        let omitted = parse_configs_json(omitted_json).expect("omitted acl flags");
        let omitted_acl = omitted[0].acl.as_ref().expect("acl present");
        assert_eq!(omitted_acl.locked_down, None);
        assert_eq!(omitted_acl.public_access, None);

        let explicit_json = r#"{
            "/net/openvpn/v3/configuration/a1": {
                "name": "Explicit",
                "acl": { "owner": "alice", "locked_down": false, "public_access": false }
            }
        }"#;
        let explicit = parse_configs_json(explicit_json).expect("explicit acl flags");
        let explicit_acl = explicit[0].acl.as_ref().expect("acl present");
        assert_eq!(explicit_acl.locked_down, Some(false));
        assert_eq!(explicit_acl.public_access, Some(false));
    }

    #[test]
    fn parses_config_name_matching_path_prefix_and_wrapped_tag_continuations() {
        let text_with_blank = "\
/net/openvpn/v3/configuration/c1
2026-12-04 14:49:49               (never)                   1
/net/openvpn/v3/configuration/team                          alice
Tags: prod,
      /net/openvpn/v3/configuration/tag-continuation

/net/openvpn/v3/configuration/c2
2026-12-04 15:00:00               (never)                   2
/net/openvpn/v3/configuration/no-owner";
        let profiles = parse_configs_text(text_with_blank).expect("configs with blank sep");
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[0].name, "/net/openvpn/v3/configuration/no-owner");
        assert_eq!(profiles[0].acl, None);
        assert_eq!(profiles[1].name, "/net/openvpn/v3/configuration/team");
        assert_eq!(
            profiles[1].acl.as_ref().map(|a| a.owner.as_str()),
            Some("alice")
        );
        assert_eq!(
            profiles[1].tags,
            vec!["prod", "/net/openvpn/v3/configuration/tag-continuation"]
        );

        let text_adjacent = "\
/net/openvpn/v3/configuration/c1
2026-12-04 14:49:49               (never)                   1
/net/openvpn/v3/configuration/team                          alice
/net/openvpn/v3/configuration/c2
2026-12-04 15:00:00               (never)                   2
NormalProfile                                               bob";
        let adjacent = parse_configs_text(text_adjacent).expect("adjacent configs");
        assert_eq!(adjacent.len(), 2);
        assert_eq!(adjacent[0].name, "/net/openvpn/v3/configuration/team");
        assert_eq!(adjacent[1].name, "NormalProfile");
    }

    #[test]
    fn extracts_renamed_session_with_unbalanced_old_name() {
        assert_eq!(
            extract_session_lookup_names("Old (draft  (Current name: NewName)"),
            vec!["NewName", "Old (draft"]
        );
    }

    #[test]
    fn extracts_session_lookup_names_safely() {
        assert_eq!(
            extract_session_lookup_names("Old  (Current name: New (Current name: EU))"),
            vec!["New (Current name: EU)", "Old"]
        );
        assert_eq!(
            extract_session_lookup_names("Old  (Current name: New  (Current name: EU))"),
            vec!["New  (Current name: EU)", "Old"]
        );
        assert_eq!(
            extract_session_lookup_names("OldName (Current name: NewName)"),
            Vec::<String>::new()
        );
        assert_eq!(
            extract_session_lookup_names("Office (EU)"),
            Vec::<String>::new()
        );
        assert_eq!(
            extract_session_lookup_names("Old (EU)  (Current name: New (US))"),
            vec!["New (US)".to_string(), "Old (EU)".to_string()]
        );
        assert_eq!(
            extract_session_lookup_names("Büro  (Current name: Hauptbüro)"),
            vec!["Hauptbüro".to_string(), "Büro".to_string()]
        );
        assert_eq!(
            extract_session_lookup_names("Legacy  (Config not available)"),
            vec!["Legacy".to_string()]
        );
    }

    #[test]
    fn normalizes_placeholder_connected_to_and_session_name() {
        let text = "\
        Path: /net/openvpn/v3/sessions/p1
 Config name: PlaceholderSessionName
Session name: (None)
      Status: Connection, Client connected
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/p2
 Config name: DashSessionName
Session name: -
      Status: Connection, Client connected
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/p3
 Config name: NotAvailSessionName
Session name: (not available)
      Status: Connection, Client connected
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/p4
 Config name: ConnectedToNoneOnly
Connected to: (None)
      Status: Connection, Client connected
-----------------------------------------------------------------------------
        Path: /net/openvpn/v3/sessions/p5
 Config name: FallbackToRealSessionName
Connected to: (None)
Session name: 198.51.100.30:1194 (udp)
      Status: Connection, Client connected";
        let sessions = parse_sessions_list(text);
        assert_eq!(sessions.len(), 5);
        assert_eq!(sessions[0].connected_to, None);
        assert_eq!(sessions[1].connected_to, None);
        assert_eq!(
            sessions[2].connected_to.as_deref(),
            Some("198.51.100.30:1194 (udp)")
        );
        assert_eq!(sessions[3].connected_to, None);
        assert_eq!(sessions[4].connected_to, None);
    }
}
