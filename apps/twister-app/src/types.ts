export interface PlatformCapabilities {
  isDesktop: boolean;
  os: string;
  hasFfmpeg: boolean;
  hasNativeCapture: boolean;
  hostname: string;
  lanIps: string[];
}

export interface RecordingStatus {
  active: boolean;
  filePath: string | null;
  bytesWritten: number;
  videoFrames: number;
  audioFrames: number;
  durationSecs: number;
}

export interface ViewerEntry {
  id: string;
  nickname: string;
  joinedAtMs: number;
}

export interface RoomInfo {
  id: string;
  title: string;
  hostName: string;
  hasPassword: boolean;
  isLive: boolean;
  width: number;
  height: number;
  fps: number;
  bitrateKbps: number;
  viewerCount: number;
  startedAt: number | null;
  announcement?: string | null;
  chatEnabled?: boolean;
  slowModeSecs?: number;
  likeCount?: number;
  recording?: RecordingStatus;
  whipUrl: string;
  whepUrl: string;
  watchUrl: string;
  wsUrl: string;
}

export interface DiscoveredHost {
  instanceName: string;
  hostName: string;
  ip: string;
  port: number;
  scheme?: string;
  source?: string;
  baseUrl: string;
  roomId: string;
  roomTitle: string;
  hasPassword: boolean;
  isLive: boolean;
  viewerCount: number;
  lastSeenMs: number;
}

export interface SavedHost {
  baseUrl: string;
  roomId: string;
  label: string;
  starred: boolean;
  lastUsedMs: number;
}

export interface StreamStats {
  videoPackets: number;
  videoBytes: number;
  audioPackets: number;
  audioBytes: number;
  estimatedBitrateKbps: number;
  viewerCount: number;
  ingestMode: "idle" | "localRtp" | "whip";
}

export interface ServerStatus {
  running: boolean;
  port: number;
  lanIps: string[];
  primaryUrl: string;
  room: RoomInfo;
  localRtpVideoPort: number;
  localRtpAudioPort: number;
  stats: StreamStats;
  tlsEnabled?: boolean;
  hostToken?: string | null;
}

export type CaptureSourceKind = "screen" | "window" | "camera" | "testPattern" | "obsWhip";

export interface CaptureSourceInfo {
  id: string;
  name: string;
  kind: CaptureSourceKind;
  detail: string;
}

export interface AudioDeviceInfo {
  id: string;
  name: string;
}

export interface CaptureConfig {
  sourceId: string;
  sourceKind: CaptureSourceKind;
  audioDevice: string | null;
  captureSystemAudio: boolean;
  width: number;
  height: number;
  fps: number;
  bitrateKbps: number;
  preferHardware: boolean;
}

export interface StartHostRequest {
  port: number;
  roomTitle: string;
  password: string | null;
  enableTls?: boolean;
  capture: CaptureConfig | null;
}

export interface UpdateRoomSettingsRequest {
  title?: string;
  announcement?: string;
  chatEnabled?: boolean;
  slowModeSecs?: number;
}

export interface ChatMessage {
  id: string;
  sender: string;
  content: string;
  color: string;
  isHost?: boolean;
  timestampMs: number;
}

export interface ReactionEvent {
  emoji: string;
  totalLikes: number;
}

export interface PlaybackMetrics {
  connectionState: string;
  width: number;
  height: number;
  fps: number;
  bitrateKbps: number;
  rttMs: number | null;
}
