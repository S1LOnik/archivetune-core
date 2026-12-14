use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const CONNECT_DEFAULT_PORT: u16 = 27481;
pub const CONNECT_BEACON_PORT: u16 = 27482;
pub const CONNECT_PROTOCOL_VERSION: u32 = 1;
pub const CONNECT_PROTOCOL_V2_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialOrd, Ord, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrackSource {
    Youtube,
    Spotify,
    Local,
    Soundcloud,
    Tidal,
    Qobuz,
    Deezer,
    Jiosaavn,
    Apple,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RepeatMode {
    #[default]
    Off,
    One,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DevicePlatform {
    Desktop,
    Android,
    Rpi,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectInfoResponse {
    pub protocol_version: u32,
    pub device_id: String,
    pub device_name: String,
    pub platform: DevicePlatform,
    pub port: u16,
    pub auto_trust_local_network: bool,
    pub requires_pin: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    pub device_id: String,
    pub device_name: String,
    pub platform: DevicePlatform,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairResponse {
    pub auth_token: String,
    pub server_device_id: String,
    pub server_device_name: String,
    pub protocol_version: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectStateResponse {
    #[serde(default)]
    pub active_device_id: Option<String>,
    #[serde(default)]
    pub devices: Vec<ConnectDeviceInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectTrack {
    pub id: String,
    pub title: String,
    pub artist: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    #[serde(default)]
    pub duration_ms: u64,
    pub source: TrackSource,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_ready_minutes: Option<u32>,
    pub device_id: String,
    pub device_name: String,
    pub platform: DevicePlatform,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub current_track: Option<ConnectTrack>,
    #[serde(default)]
    pub position_ms: u64,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(default)]
    pub is_playing: bool,
    #[serde(default)]
    pub queue: Vec<ConnectTrack>,
    #[serde(default = "default_current_index")]
    pub current_index: i32,
    #[serde(default = "default_volume")]
    pub volume: f32,
    #[serde(default)]
    pub repeat_mode: RepeatMode,
    #[serde(default)]
    pub shuffle: bool,
}

fn default_current_index() -> i32 {
    -1
}

fn default_volume() -> f32 {
    1.0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectDeviceInfo {
    pub device_id: String,
    pub device_name: String,
    pub platform: DevicePlatform,
    #[serde(default)]
    pub is_online: bool,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub last_seen_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteAction {
    Play,
    Pause,
    TogglePlay,
    Next,
    Previous,
    Seek,
    SetVolume,
    SetRepeat,
    SetShuffle,
    JumpToIndex,
    AddToQueue,
    PlayNext,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum WsErrorCode {
    DeviceOffline,
    LocalTrackUnsupported,
    TransferFailed,
    Unauthorized,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsTransferPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
    pub transfer_id: String,
    pub from_device_id: String,
    pub target_device_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<PlaybackState>,
    #[serde(default = "default_true")]
    pub play_immediately: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsWireMessage {
    Hello {
        #[serde(rename = "protocolVersion")]
        protocol_version: u32,
        #[serde(rename = "deviceId")]
        device_id: String,
        #[serde(rename = "deviceName")]
        device_name: String,
        platform: DevicePlatform,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        state: Option<PlaybackState>,
    },
    Welcome {
        #[serde(rename = "protocolVersion")]
        protocol_version: u32,
        #[serde(rename = "serverTimeMs")]
        server_time_ms: u64,
        #[serde(rename = "activeDeviceId")]
        active_device_id: Option<String>,
        devices: Vec<ConnectDeviceInfo>,
        states: HashMap<String, PlaybackState>,
    },
    Ping {
        #[serde(rename = "clientSentAtMs")]
        client_sent_at_ms: u64,
    },
    Pong {
        #[serde(rename = "clientSentAtMs")]
        client_sent_at_ms: u64,
        #[serde(rename = "serverTimeMs")]
        server_time_ms: u64,
    },
    StateUpdate {
        state: PlaybackState,
    },
    DevicesUpdate {
        #[serde(rename = "activeDeviceId")]
        active_device_id: Option<String>,
        devices: Vec<ConnectDeviceInfo>,
    },
    Command {
        #[serde(rename = "commandId")]
        command_id: String,
        #[serde(rename = "fromDeviceId")]
        from_device_id: String,
        #[serde(rename = "targetDeviceId")]
        target_device_id: String,
        action: RemoteAction,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        track: Option<ConnectTrack>,
    },
    TransferRequest(WsTransferPayload),
    HandoffToDevice(WsTransferPayload),
    PauseForHandoff {
        #[serde(rename = "transferId")]
        transfer_id: String,
        #[serde(rename = "newActiveDeviceId")]
        new_active_device_id: String,
    },
    AssumePlayback {
        #[serde(rename = "transferId")]
        transfer_id: String,
        #[serde(rename = "sourceDeviceId")]
        source_device_id: String,
        snapshot: PlaybackState,
        #[serde(rename = "playImmediately", default = "default_true")]
        play_immediately: bool,
    },
    StatsSyncHint {},
    Error {
        code: WsErrorCode,
        message: String,
        #[serde(rename = "refId", default, skip_serializing_if = "Option::is_none")]
        ref_id: Option<String>,
    },
    // Connect v2 WS message extensions
    ClipSync(crate::v2::ClipSyncMessage),
    ScheduledHandoff(crate::v2::ScheduledHandoffMessage),
    Handoff(crate::v2::HandoffMessage),
}

#[derive(Debug, Clone, PartialOrd, Ord, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectStatsSongMeta {
    pub title: String,
    pub artist: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail_url: Option<String>,
    #[serde(default)]
    pub duration_ms: u64,
    pub source: TrackSource,
}

#[derive(Debug, Clone, PartialOrd, Ord, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectStatsEvent {
    pub event_uuid: String,
    pub source_device_id: String,
    pub song_id: String,
    pub timestamp_ms: u64,
    pub play_time_ms: u64,
    pub updated_at_ms: u64,
    pub song_meta: ConnectStatsSongMeta,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopStatsFile {
    pub schema_version: u32,
    pub device_id: String,
    pub events: Vec<ConnectStatsEvent>,
    #[serde(default)]
    pub peer_cursors: HashMap<String, u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsSyncRequest {
    pub device_id: String,
    pub since_server_cursor_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    #[serde(default)]
    pub events: Vec<ConnectStatsEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsSyncResponse {
    pub accepted_count: u32,
    pub updated_count: u32,
    pub skipped_count: u32,
    pub server_cursor_ms: u64,
    pub has_more: bool,
    pub events: Vec<ConnectStatsEvent>,
    pub total_unified_events: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedDeviceRecord {
    pub device_id: String,
    pub device_name: String,
    pub platform: DevicePlatform,
    pub auth_token: String,
    pub paired_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UdpBeaconPayload {
    #[serde(rename = "type")]
    pub kind: String,
    pub v: u32,
    pub device_id: String,
    pub device_name: String,
    pub port: u16,
}
