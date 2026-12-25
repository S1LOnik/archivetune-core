use crate::v1::{DevicePlatform, PlaybackState, TrackSource};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Capabilities {
    #[serde(default)]
    pub audio_handoff: bool,
    #[serde(default)]
    pub queue_crdt: bool,
    #[serde(default)]
    pub cache_transfer: bool,
    #[serde(default)]
    pub clip_sync: bool,
    #[serde(default)]
    pub noise_transport: bool,
    #[serde(default)]
    pub spake2_pairing: bool,
    #[serde(default)]
    pub scheduled_handoff: bool,
    #[serde(default)]
    pub transactional_handoff: bool,
}

impl Capabilities {
    pub fn full_v2() -> Self {
        Self {
            audio_handoff: true,
            queue_crdt: true,
            cache_transfer: true,
            clip_sync: true,
            noise_transport: true,
            spake2_pairing: true,
            scheduled_handoff: true,
            transactional_handoff: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointKind {
    UsbAdb,
    Lan,
    Tailscale,
    Relay,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    pub url: String,
    pub host: String,
    pub port: u16,
    pub kind: EndpointKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iface: Option<String>,
    #[serde(default)]
    pub priority: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectInfoV2Response {
    pub protocol_version: u32,
    pub device_id: String,
    pub device_name: String,
    pub platform: DevicePlatform,
    pub port: u16,
    pub auto_trust_local_network: bool,
    pub requires_pin: bool,
    #[serde(default)]
    pub capabilities: Capabilities,
    #[serde(default)]
    pub endpoints: Vec<Endpoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub public_key_fingerprint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipSyncMessage {
    pub clip_id: String,
    pub text: String,
    #[serde(default = "default_mime_text")]
    pub mime_type: String,
    pub source_device_id: String,
    pub created_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<u64>,
}

fn default_mime_text() -> String {
    "text/plain".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledHandoffMessage {
    pub transfer_id: String,
    pub source_device_id: String,
    pub target_device_id: String,
    pub target_server_time_ms: u64,
    pub snapshot: PlaybackState,
    #[serde(default = "default_true")]
    pub play_immediately: bool,
}

fn default_true() -> bool {
    true
}

/// Metadata for `GET /v2/cache/{atid}` audio cache transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheObjectMeta {
    pub atid: String,
    pub track_id: String,
    pub source: TrackSource,
    pub mime_type: String,
    pub size_bytes: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate_hz: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
}

/// Request descriptor for `GET /v2/cache/{atid}` with optional HTTP Range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheRangeRequest {
    pub atid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_start: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range_end_inclusive: Option<u64>,
}

/// Happy-Eyeballs style endpoint ranking:
/// 1. USB-ADB loopback/tunnel
/// 2. Physical LAN (RFC1918, non-virtual interface)
/// 3. Virtual bridge LAN (docker/veth/virbr/br-)
/// 4. Tailscale / CGNAT (100.64.0.0/10)
/// 5. Relay
///
/// Within the same tier, lower measured `latency_ms` wins, then `priority`, then `host`.
pub fn rank_endpoints(endpoints: &[Endpoint]) -> Vec<Endpoint> {
    let mut ranked = endpoints.to_vec();
    fn rank(ep: &Endpoint) -> (u8, u32, u16, &str, u16) {
        (
            endpoint_tier(ep),
            ep.latency_ms.unwrap_or(u32::MAX),
            ep.priority,
            &ep.host,
            ep.port,
        )
    }
    ranked.sort_by(|a, b| rank(a).cmp(&rank(b)));
    ranked
}

fn endpoint_tier(ep: &Endpoint) -> u8 {
    match ep.kind {
        EndpointKind::UsbAdb => 0,
        EndpointKind::Lan => {
            if is_virtual_iface(ep.iface.as_deref()) {
                2
            } else if is_cgnat_str(&ep.host) {
                3
            } else {
                1
            }
        }
        EndpointKind::Tailscale => 3,
        EndpointKind::Relay => 4,
    }
}

fn is_virtual_iface(iface: Option<&str>) -> bool {
    let Some(name) = iface else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    lower.starts_with("docker")
        || lower.starts_with("veth")
        || lower.starts_with("br-")
        || lower.starts_with("virbr")
        || lower.starts_with("vmnet")
        || lower.starts_with("vboxnet")
        || lower.starts_with("utun")
}

fn is_cgnat_str(host: &str) -> bool {
    let Ok(ip) = host.parse::<Ipv4Addr>() else {
        return false;
    };
    let octets = ip.octets();
    octets[0] == 100 && (64..=127).contains(&octets[1])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HandoffPhase {
    Prepare,
    Ready,
    Commit,
    Started,
    Rollback,
}

/// Server echoes Started to the target to release its provisional lease.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffMessage {
    pub transfer_id: String,
    pub from_device_id: String,
    pub target_device_id: String,
    pub phase: HandoffPhase,
    pub start_at_ms: u64,
    pub expires_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<PlaybackState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
}

#[test]
fn transaction_wire() {
    use crate::WsWireMessage;
    let json = r#"{"type":"handoff","phase":"started","transferId":"abc","fromDeviceId":"a","targetDeviceId":"b","startAtMs":123,"expiresAtMs":456}"#;
    let msg: WsWireMessage = serde_json::from_str(json).unwrap();
    assert_eq!(
        serde_json::to_value(msg).unwrap(),
        serde_json::from_str::<serde_json::Value>(json).unwrap()
    );
    assert!(
        !serde_json::from_str::<Capabilities>("{}")
            .unwrap()
            .transactional_handoff
    );
}
