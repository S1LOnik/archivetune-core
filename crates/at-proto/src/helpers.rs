use crate::v1::{CONNECT_DEFAULT_PORT, PlaybackState};
use serde::{Deserialize, Serialize};
use std::cmp::{max, min};
use std::collections::HashMap;
use std::net::Ipv4Addr;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectPairingUriData {
    pub host: String,
    pub port: u16,
    pub pin: String,
}

pub fn compute_effective_position_ms(
    state: &PlaybackState,
    now_local_ms: u64,
    clock_offset_ms: i64,
) -> u64 {
    if !state.is_playing {
        return state.position_ms;
    }
    let now_in_sender_clock = (now_local_ms as i128 + clock_offset_ms as i128).max(0) as u64;
    let elapsed = now_in_sender_clock.saturating_sub(state.updated_at_ms);
    let max_dur = state
        .current_track
        .as_ref()
        .map(|t| t.duration_ms)
        .filter(|&d| d > 0)
        .unwrap_or(u64::MAX);
    min(max_dur, state.position_ms.saturating_add(elapsed))
}

pub fn ipv4_to_broadcast(ip: &str, netmask: &str) -> Option<String> {
    let addr: Ipv4Addr = ip.parse().ok()?;
    let mask: Ipv4Addr = netmask.parse().ok()?;
    let bcast = u32::from(addr) | !u32::from(mask);
    Some(Ipv4Addr::from(bcast).to_string())
}

pub fn parse_connect_pairing_input(raw_input: &str) -> Option<ConnectPairingUriData> {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() {
        return None;
    }

    if trimmed.starts_with('{') {
        let v: serde_json::Value = serde_json::from_str(trimmed).ok()?;
        let obj = v.as_object()?;
        let host = obj.get("host")?.as_str()?.trim().to_string();
        if host.is_empty() {
            return None;
        }
        let port = obj
            .get("port")
            .and_then(|p| p.as_u64())
            .and_then(|p| u16::try_from(p).ok())
            .filter(|&p| p > 0)
            .unwrap_or(CONNECT_DEFAULT_PORT);
        let pin = obj
            .get("pin")
            .and_then(|p| p.as_str())
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        return Some(ConnectPairingUriData { host, port, pin });
    }

    let (scheme, rest) = trimmed.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("archivetune-connect") {
        return None;
    }

    let (authority_raw, query) = rest.split_once('?')?;
    let authority_path = authority_raw.trim_matches('/');
    if !authority_path.is_empty() && !authority_path.to_ascii_lowercase().starts_with("pair") {
        return None;
    }

    let mut params = HashMap::new();
    for part in query.split('&') {
        let (k, v) = part.split_once('=')?;
        if k.is_empty() {
            return None;
        }
        let key = percent_decode(k).to_ascii_lowercase();
        let val = percent_decode(v).trim().to_string();
        params.insert(key, val);
    }

    let host = params.get("host")?.trim().to_string();
    if host.is_empty() {
        return None;
    }
    let port = params
        .get("port")
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(CONNECT_DEFAULT_PORT);
    let pin = params.get("pin").cloned().unwrap_or_default();

    Some(ConnectPairingUriData { host, port, pin })
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex_str = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(val) = u8::from_str_radix(hex_str, 16) {
                    out.push(val);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Validates and clamps a volume value into `[0.0, 1.0]`.
pub fn clamp_volume(volume: f32) -> f32 {
    if volume.is_nan() {
        1.0
    } else {
        max(0, min(1000, (volume * 1000.0).round() as i32)) as f32 / 1000.0
    }
}
