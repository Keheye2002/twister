use serde::{Deserialize, Serialize};

/// mDNS service type advertised by Twister servers on the LAN.
pub const MDNS_SERVICE_TYPE: &str = "_twister._tcp.local.";

/// Default HTTP / WebSocket / WHIP / WHEP port.
pub const DEFAULT_PORT: u16 = 17890;

/// UDP broadcast discovery port (fallback when routers block mDNS multicast).
pub const UDP_DISCOVERY_PORT: u16 = 17891;

/// Default room identifier for single-room one-click hosting.
pub const DEFAULT_ROOM_ID: &str = "live";

/// Metadata describing an active streaming room on a Twister server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoomInfo {
    pub id: String,
    pub title: String,
    pub host_name: String,
    pub has_password: bool,
    pub is_live: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub viewer_count: usize,
    pub started_at: Option<i64>,
    pub whip_url: String,
    pub whep_url: String,
    pub watch_url: String,
    pub ws_url: String,
}

/// A Twister host discovered on the local area network via mDNS or UDP broadcast.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredHost {
    pub instance_name: String,
    pub host_name: String,
    pub ip: String,
    pub port: u16,
    #[serde(default = "default_scheme")]
    pub scheme: String,
    #[serde(default = "default_source")]
    pub source: String,
    pub base_url: String,
    pub room_id: String,
    pub room_title: String,
    pub has_password: bool,
    pub is_live: bool,
    pub viewer_count: usize,
    pub last_seen_ms: i64,
}

fn default_scheme() -> String {
    "http".to_string()
}

fn default_source() -> String {
    "mdns".to_string()
}

/// Live server status returned by `/api/info` and Tauri host commands.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerStatus {
    pub running: bool,
    pub port: u16,
    pub lan_ips: Vec<String>,
    pub primary_url: String,
    pub room: RoomInfo,
    pub local_rtp_video_port: u16,
    pub local_rtp_audio_port: u16,
    pub stats: StreamStats,
    #[serde(default)]
    pub tls_enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_token: Option<String>,
}

/// Live media packet and bitrate statistics from the SFU.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamStats {
    pub video_packets: u64,
    pub video_bytes: u64,
    pub audio_packets: u64,
    pub audio_bytes: u64,
    pub estimated_bitrate_kbps: u32,
    pub viewer_count: usize,
    pub ingest_mode: IngestMode,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum IngestMode {
    #[default]
    Idle,
    LocalRtp,
    Whip,
}

/// Real-time chat / danmaku message.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: String,
    pub sender: String,
    pub content: String,
    pub color: String,
    pub timestamp_ms: i64,
}

/// Events pushed from server to clients over WebSocket `/ws/rooms/{id}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "camelCase")]
pub enum WsServerEvent {
    RoomState(RoomInfo),
    ChatHistory(Vec<ChatMessage>),
    Chat(ChatMessage),
    ViewerCount { count: usize },
    StreamStatus { is_live: bool },
    Stats(StreamStats),
    Error { message: String },
}

/// Commands sent from clients to server over WebSocket `/ws/rooms/{id}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "camelCase")]
pub enum WsClientCommand {
    Chat {
        sender: String,
        content: String,
        color: Option<String>,
    },
    Ping,
}

/// Password verification request/response.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyPasswordRequest {
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifyPasswordResponse {
    pub valid: bool,
    pub token: Option<String>,
}

/// Supported capture source types for desktop streaming.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum CaptureSourceKind {
    Screen,
    Window,
    Camera,
    TestPattern,
    ObsWhip,
}

/// An enumerated capture source on the host machine.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureSourceInfo {
    pub id: String,
    pub name: String,
    pub kind: CaptureSourceKind,
    pub detail: String,
}

/// Audio input device info.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
}

/// Desktop capture & encoding configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureConfig {
    pub source_id: String,
    pub source_kind: CaptureSourceKind,
    pub audio_device: Option<String>,
    #[serde(default)]
    pub capture_system_audio: bool,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub prefer_hardware: bool,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            source_id: "0".to_string(),
            source_kind: CaptureSourceKind::Screen,
            audio_device: None,
            capture_system_audio: true,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 6000,
            prefer_hardware: true,
        }
    }
}

/// Configuration for starting an embedded or standalone Twister server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartHostRequest {
    pub port: u16,
    pub room_title: String,
    pub password: Option<String>,
    #[serde(default)]
    pub enable_tls: bool,
    pub capture: Option<CaptureConfig>,
}
