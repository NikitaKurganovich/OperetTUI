//! Raw wire DTOs for `openvpn3` CLI output.
//!
//! These types own the `OpenVPN` JSON field names; they map into neutral core
//! domain models at the adapter seam.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;

use operettui_core::domain::{ConfigAcl, SessionStats};

/// Raw ACL object from `openvpn3 configs-list --json`.
#[derive(Debug, Deserialize)]
pub(crate) struct RawConfigAcl {
    owner: String,
    #[serde(default)]
    locked_down: Option<bool>,
    #[serde(default)]
    public_access: Option<bool>,
}

impl From<RawConfigAcl> for ConfigAcl {
    fn from(raw: RawConfigAcl) -> Self {
        Self {
            owner: raw.owner,
            locked_down: raw.locked_down,
            public_access: raw.public_access,
        }
    }
}

/// Raw per-config entry from `openvpn3 configs-list --json` (keyed by D-Bus path).
#[derive(Debug, Deserialize)]
pub(crate) struct RawConfigEntry {
    #[serde(default)]
    pub(crate) acl: Option<RawConfigAcl>,
    #[serde(default)]
    pub(crate) dco: bool,
    #[serde(default)]
    pub(crate) imported: Option<String>,
    #[serde(default)]
    pub(crate) imported_tstamp: Option<u64>,
    #[serde(default)]
    pub(crate) lastused: Option<String>,
    #[serde(default)]
    pub(crate) lastused_tstamp: Option<u64>,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) tags: Vec<String>,
    #[serde(default)]
    pub(crate) transfer_owner_session: bool,
    #[serde(default)]
    pub(crate) use_count: u64,
    #[serde(default = "default_true")]
    pub(crate) valid: bool,
}

const fn default_true() -> bool {
    true
}

/// Raw per-session stats from `openvpn3 session-stats --json` (uppercase fields).
#[derive(Debug, Deserialize)]
pub(crate) struct RawSessionStats {
    #[serde(rename = "BYTES_IN", default)]
    bytes_in: u64,
    #[serde(rename = "BYTES_OUT", default)]
    bytes_out: u64,
    #[serde(rename = "PACKETS_IN", default)]
    packets_in: u64,
    #[serde(rename = "PACKETS_OUT", default)]
    packets_out: u64,
    #[serde(rename = "TUN_BYTES_IN", default)]
    tun_bytes_in: u64,
    #[serde(rename = "TUN_BYTES_OUT", default)]
    tun_bytes_out: u64,
    #[serde(rename = "TUN_PACKETS_IN", default)]
    tun_packets_in: u64,
    #[serde(rename = "TUN_PACKETS_OUT", default)]
    tun_packets_out: u64,
    #[serde(rename = "KEEPALIVE_TIMEOUT", default)]
    keepalive_timeout: u64,
    #[serde(rename = "N_RECONNECT", default)]
    n_reconnect: u64,
    #[serde(flatten)]
    extra: BTreeMap<String, Value>,
}

impl From<RawSessionStats> for SessionStats {
    fn from(raw: RawSessionStats) -> Self {
        Self {
            bytes_in: raw.bytes_in,
            bytes_out: raw.bytes_out,
            packets_in: raw.packets_in,
            packets_out: raw.packets_out,
            tun_bytes_in: raw.tun_bytes_in,
            tun_bytes_out: raw.tun_bytes_out,
            tun_packets_in: raw.tun_packets_in,
            tun_packets_out: raw.tun_packets_out,
            keepalive_timeout: raw.keepalive_timeout,
            n_reconnect: raw.n_reconnect,
            extra: raw
                .extra
                .into_iter()
                .map(|(key, value)| (key, value.to_string()))
                .collect(),
        }
    }
}
