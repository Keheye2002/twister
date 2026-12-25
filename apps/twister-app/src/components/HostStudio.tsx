import { useEffect, useRef, useState } from "react";
import {
  clearRoomChat,
  forceKeyframe,
  generateQrSvg,
  getCaptureLogs,
  getHostStatus,
  kickRoomViewer,
  listAudioDevices,
  listCaptureSources,
  listRoomViewers,
  onHostStopped,
  sendHostChat,
  startHosting,
  startRecording,
  stopHosting,
  stopRecording,
  switchCaptureSource,
  updateRoomSettings,
} from "../lib/tauri";
import { WhepPlayer } from "../lib/whep";
import type {
  AudioDeviceInfo,
  CaptureSourceInfo,
  ChatMessage,
  PlatformCapabilities,
  ServerStatus,
  ViewerEntry,
} from "../types";
import {
  IconBroadcast,
  IconCheck,
  IconCopy,
  IconMegaphone,
  IconRecord,
  IconRefresh,
  IconStop,
  IconSwap,
  IconTrash,
  IconUsers,
} from "./Icons";

interface HostStudioProps {
  caps: PlatformCapabilities;
  onWatchSelf: (baseUrl: string, roomId: string) => void;
  onHostingStateChange?: (running: boolean) => void;
}

const PRESETS = [
  { label: "720p · 30", width: 1280, height: 720, fps: 30, bitrate: 3000 },
  { label: "1080p · 30", width: 1920, height: 1080, fps: 30, bitrate: 5500 },
  { label: "1080p · 60", width: 1920, height: 1080, fps: 60, bitrate: 8000 },
];

type StudioTab = "share" | "interact" | "telemetry";

function formatDuration(totalSecs: number): string {
  const h = Math.floor(totalSecs / 3600);
  const m = Math.floor((totalSecs % 3600) / 60);
  const s = totalSecs % 60;
  const pad = (n: number) => String(n).padStart(2, "0");
  return h > 0 ? `${pad(h)}:${pad(m)}:${pad(s)}` : `${pad(m)}:${pad(s)}`;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function HostStudio({
  caps,
  onWatchSelf,
  onHostingStateChange,
}: HostStudioProps) {
  const [sources, setSources] = useState<CaptureSourceInfo[]>([]);
  const [audioDevices, setAudioDevices] = useState<AudioDeviceInfo[]>([]);
  const [selectedSourceId, setSelectedSourceId] = useState<string>("");
  const [selectedAudio, setSelectedAudio] = useState<string>("");
  const [roomTitle, setRoomTitle] = useState(`${caps.hostname || "我的电脑"} 的局域网直播`);
  const [announcementDraft, setAnnouncementDraft] = useState("");
  const [port, setPort] = useState(17890);
  const [password, setPassword] = useState("");
  const [presetIdx, setPresetIdx] = useState(2);
  const [bitrateKbps, setBitrateKbps] = useState(8000);
  const [preferHardware, setPreferHardware] = useState(true);
  const [captureSystemAudio, setCaptureSystemAudio] = useState(true);
  const [enableTls, setEnableTls] = useState(false);

  const [status, setStatus] = useState<ServerStatus | null>(null);
  const [studioTab, setStudioTab] = useState<StudioTab>("share");
  const [qrSvg, setQrSvg] = useState<string>("");
  const [logs, setLogs] = useState<string[]>([]);
  const [viewers, setViewers] = useState<ViewerEntry[]>([]);
  const [chatFeed, setChatFeed] = useState<ChatMessage[]>([]);
  const [hostDraft, setHostDraft] = useState("");
  const [uptimeSecs, setUptimeSecs] = useState(0);

  const [busy, setBusy] = useState(false);
  const [switching, setSwitching] = useState(false);
  const [recordingBusy, setRecordingBusy] = useState(false);
  const [toast, setToast] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [previewState, setPreviewState] = useState<string>("idle");

  const previewVideoRef = useRef<HTMLVideoElement | null>(null);
  const previewPlayerRef = useRef<WhepPlayer | null>(null);
  const studioWsRef = useRef<WebSocket | null>(null);

  const sourceKey = (s: CaptureSourceInfo) => `${s.kind}:${s.id}`;
  const selectedSource = sources.find((s) => sourceKey(s) === selectedSourceId);

  const showToast = (msg: string) => {
    setToast(msg);
    window.setTimeout(() => setToast((cur) => (cur === msg ? null : cur)), 3200);
  };

  const connectLocalPreview = (st: ServerStatus) => {
    previewPlayerRef.current?.disconnect();
    const player = new WhepPlayer();
    previewPlayerRef.current = player;
    setPreviewState("connecting");
    const scheme = st.tlsEnabled ? "https" : "http";
    const localWhep = `${scheme}://127.0.0.1:${st.port}/api/rooms/${st.room.id}/whep`;
    player.connect(localWhep, st.hostToken ?? null, {
      onStream: (stream) => {
        if (previewVideoRef.current) {
          previewVideoRef.current.srcObject = stream;
          previewVideoRef.current.play().catch(() => {});
        }
      },
      onStateChange: (s) => setPreviewState(s),
      onError: (msg) => setPreviewState(`error: ${msg}`),
    });
  };

  const refreshSources = () => {
    listCaptureSources().then((list) => {
      setSources(list);
      if (list.length > 0 && !list.some((s) => sourceKey(s) === selectedSourceId)) {
        setSelectedSourceId(sourceKey(list[0]));
      }
    });
  };

  useEffect(() => {
    refreshSources();
    listAudioDevices().then(setAudioDevices);
    getHostStatus().then((st) => {
      if (st) {
        setStatus(st);
        setRoomTitle(st.room.title);
        setAnnouncementDraft(st.room.announcement || "");
        onHostingStateChange?.(true);
      }
    });
    let unlisten: (() => void) | null = null;
    onHostStopped(() => {
      previewPlayerRef.current?.disconnect();
      studioWsRef.current?.close();
      setStatus(null);
      setLogs([]);
      onHostingStateChange?.(false);
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  }, []);

  useEffect(() => {
    if (!status?.running) {
      setQrSvg("");
      setPreviewState("idle");
      setUptimeSecs(0);
      setChatFeed([]);
      setViewers([]);
      previewPlayerRef.current?.disconnect();
      previewPlayerRef.current = null;
      studioWsRef.current?.close();
      studioWsRef.current = null;
      return;
    }

    generateQrSvg(status.primaryUrl).then(setQrSvg).catch(() => {});

    // Poll telemetry, viewer roster & logs
    const pollTimer = window.setInterval(async () => {
      const latest = await getHostStatus();
      if (latest) {
        setStatus(latest);
        if (latest.room.startedAt) {
          setUptimeSecs(Math.max(0, Math.floor((Date.now() - latest.room.startedAt) / 1000)));
        }
      }
      const [capLogs, roster] = await Promise.all([getCaptureLogs(), listRoomViewers()]);
      setLogs(capLogs);
      setViewers(roster);
    }, 2000);

    // Connect studio WebSocket for live chat & moderation
    const wsScheme = status.tlsEnabled ? "wss" : "ws";
    const tok = status.hostToken ? `?token=${encodeURIComponent(status.hostToken)}` : "";
    const ws = new WebSocket(`${wsScheme}://127.0.0.1:${status.port}/ws/rooms/${status.room.id}${tok}`);
    studioWsRef.current = ws;
    ws.onmessage = (ev) => {
      try {
        const msg = JSON.parse(ev.data);
        if (msg.type === "chatHistory") setChatFeed(msg.payload);
        else if (msg.type === "chat") setChatFeed((prev) => [...prev.slice(-80), msg.payload]);
        else if (msg.type === "chatCleared") setChatFeed([]);
        else if (msg.type === "viewerList") setViewers(msg.payload);
      } catch {
        // ignore
      }
    };

    const currentStatus = status;
    const previewTimer = window.setTimeout(() => {
      connectLocalPreview(currentStatus);
    }, 550);

    return () => {
      window.clearInterval(pollTimer);
      window.clearTimeout(previewTimer);
      previewPlayerRef.current?.disconnect();
      previewPlayerRef.current = null;
      ws.close();
    };
  }, [status?.running, status?.port, status?.room.id]);

  const buildCaptureConfig = () => {
    const preset = PRESETS[presetIdx];
    return selectedSource
      ? {
          sourceId: selectedSource.id,
          sourceKind: selectedSource.kind,
          audioDevice: selectedSource.kind === "camera" ? selectedAudio || null : null,
          captureSystemAudio,
          width: preset.width,
          height: preset.height,
          fps: preset.fps,
          bitrateKbps,
          preferHardware,
        }
      : null;
  };

  const handleStart = async () => {
    setBusy(true);
    setError(null);
    try {
      const st = await startHosting({
        port,
        roomTitle,
        password: password.trim() ? password.trim() : null,
        enableTls,
        capture: buildCaptureConfig(),
      });
      setStatus(st);
      onHostingStateChange?.(true);
      showToast("直播服务已启动，局域网设备现在可直接观看");
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleStop = async () => {
    setBusy(true);
    try {
      previewPlayerRef.current?.disconnect();
      studioWsRef.current?.close();
      await stopHosting();
      setStatus(null);
      setLogs([]);
      onHostingStateChange?.(false);
    } finally {
      setBusy(false);
    }
  };

  const handleHotSwapSource = async () => {
    const cfg = buildCaptureConfig();
    if (!cfg) return;
    setSwitching(true);
    setError(null);
    try {
      const st = await switchCaptureSource(cfg);
      setStatus(st);
      showToast(`已无缝切换画面源：${selectedSource?.name}`);
    } catch (e) {
      setError(String(e));
    } finally {
      setSwitching(false);
    }
  };

  const handleToggleRecording = async () => {
    if (!status) return;
    setRecordingBusy(true);
    setError(null);
    try {
      if (status.room.recording?.active) {
        const res = await stopRecording();
        showToast(`录像已保存：${res.filePath || "Twister 录像目录"}`);
      } else {
        const res = await startRecording();
        showToast(`零拷贝 MKV 录像已开始：${res.filePath || ""}`);
      }
      const latest = await getHostStatus();
      if (latest) setStatus(latest);
    } catch (e) {
      setError(String(e));
    } finally {
      setRecordingBusy(false);
    }
  };

  const handleApplyRoomSettings = async () => {
    try {
      const updated = await updateRoomSettings({
        title: roomTitle,
        announcement: announcementDraft,
      });
      setStatus((prev) => (prev ? { ...prev, room: updated } : prev));
      showToast("房间标题与公告已实时同步给所有观众");
    } catch (e) {
      setError(String(e));
    }
  };

  const handleToggleChat = async () => {
    if (!status) return;
    const next = !(status.room.chatEnabled ?? true);
    const updated = await updateRoomSettings({ chatEnabled: next });
    setStatus((prev) => (prev ? { ...prev, room: updated } : prev));
    showToast(next ? "已开启观众弹幕" : "已暂停观众弹幕");
  };

  const handleCycleSlowMode = async () => {
    if (!status) return;
    const cur = status.room.slowModeSecs ?? 0;
    const next = cur === 0 ? 3 : cur === 3 ? 10 : 0;
    const updated = await updateRoomSettings({ slowModeSecs: next });
    setStatus((prev) => (prev ? { ...prev, room: updated } : prev));
    showToast(next === 0 ? "已关闭慢速模式" : `慢速模式：每人每 ${next} 秒发言一次`);
  };

  const handleClearChat = async () => {
    await clearRoomChat();
    setChatFeed([]);
    showToast("已清空所有端聊天记录");
  };

  const handleSendHostChat = async (e: React.FormEvent) => {
    e.preventDefault();
    const content = hostDraft.trim();
    if (!content) return;
    await sendHostChat(content);
    setHostDraft("");
  };

  const handleKick = async (v: ViewerEntry) => {
    await kickRoomViewer(v.id);
    showToast(`已将 ${v.nickname} 移出直播间`);
  };

  const copyText = (key: string, text: string) => {
    navigator.clipboard?.writeText(text).then(() => {
      setCopiedKey(key);
      window.setTimeout(() => setCopiedKey(null), 1600);
    });
  };

  const isRecording = !!status?.room.recording?.active;

  return (
    <div className="page studio-page">
      <div className="hero-banner compact">
        <div className="hero-content">
          <div className="hero-eyebrow">
            <IconBroadcast size={14} />
            <span>
              {caps.hasNativeCapture
                ? "原生 VideoToolbox + AudioToolbox 零 FFmpeg 引擎"
                : "纯 Rust 零转码 WebRTC SFU 引擎"}
            </span>
          </div>
          <h1 className="page-title">主播导播台</h1>
        </div>
        <div className="hero-actions">
          {!caps.hasNativeCapture && !caps.hasFfmpeg && (
            <span className="warn-pill">未检测到 FFmpeg（仅支持 OBS WHIP）</span>
          )}
          {status?.running ? (
            <button className="btn danger" disabled={busy} onClick={handleStop}>
              <IconStop size={14} />
              <span>{busy ? "正在停止..." : "结束直播"}</span>
            </button>
          ) : (
            <button className="btn primary glow" disabled={busy} onClick={handleStart}>
              <IconBroadcast size={15} />
              <span>{busy ? "正在启动..." : "一键开服并开始直播"}</span>
            </button>
          )}
        </div>
      </div>

      {toast && <div className="toast-banner">{toast}</div>}
      {error && <div className="error-banner">{error}</div>}

      {!status?.running ? (
        <div className="studio-setup-grid">
          <div className="glass-card studio-form">
            <div className="card-heading">
              <h3>画面源与编码配置</h3>
              <button type="button" className="btn ghost xs" onClick={refreshSources}>
                <IconRefresh size={13} />
                <span>刷新窗口</span>
              </button>
            </div>

            <label className="field">
              <span>采集源（整屏 / 独立窗口 / 摄像头 / OBS）</span>
              <select
                className="input"
                value={selectedSourceId}
                onChange={(e) => setSelectedSourceId(e.target.value)}
              >
                {sources.some((s) => s.kind === "screen") && (
                  <optgroup label="桌面屏幕">
                    {sources
                      .filter((s) => s.kind === "screen")
                      .map((s) => (
                        <option key={sourceKey(s)} value={sourceKey(s)}>
                          {s.name}
                        </option>
                      ))}
                  </optgroup>
                )}
                {sources.some((s) => s.kind === "window") && (
                  <optgroup label="独立应用窗口">
                    {sources
                      .filter((s) => s.kind === "window")
                      .map((s) => (
                        <option key={sourceKey(s)} value={sourceKey(s)}>
                          {s.name}
                        </option>
                      ))}
                  </optgroup>
                )}
                {sources.some((s) => s.kind === "camera") && (
                  <optgroup label="摄像头">
                    {sources
                      .filter((s) => s.kind === "camera")
                      .map((s) => (
                        <option key={sourceKey(s)} value={sourceKey(s)}>
                          {s.name}
                        </option>
                      ))}
                  </optgroup>
                )}
                <optgroup label="其他模式">
                  {sources
                    .filter((s) => s.kind === "testPattern" || s.kind === "obsWhip")
                    .map((s) => (
                      <option key={sourceKey(s)} value={sourceKey(s)}>
                        {s.name}
                      </option>
                    ))}
                </optgroup>
              </select>
              {selectedSource && <small className="muted">{selectedSource.detail}</small>}
            </label>

            {selectedSource?.kind !== "obsWhip" && (
              <>
                <div className="field">
                  <span>画质与帧率预设</span>
                  <div className="segmented">
                    {PRESETS.map((p, idx) => (
                      <button
                        key={p.label}
                        type="button"
                        className={`seg-btn ${presetIdx === idx ? "active" : ""}`}
                        onClick={() => {
                          setPresetIdx(idx);
                          setBitrateKbps(p.bitrate);
                        }}
                      >
                        {p.label}
                      </button>
                    ))}
                  </div>
                </div>

                <label className="field">
                  <div className="slider-head">
                    <span>目标视频码率</span>
                    <span className="accent-val">{(bitrateKbps / 1000).toFixed(1)} Mbps</span>
                  </div>
                  <input
                    className="range-slider"
                    type="range"
                    min={1500}
                    max={20000}
                    step={500}
                    value={bitrateKbps}
                    onChange={(e) => setBitrateKbps(Number(e.target.value))}
                  />
                </label>

                {(selectedSource?.kind === "screen" || selectedSource?.kind === "window") && (
                  <label className="switch-row">
                    <div>
                      <div className="switch-title">原生系统声音内录</div>
                      <small className="muted">自动排除本进程防回声，无需虚拟声卡</small>
                    </div>
                    <input
                      type="checkbox"
                      className="toggle-switch"
                      checked={captureSystemAudio}
                      onChange={(e) => setCaptureSystemAudio(e.target.checked)}
                    />
                  </label>
                )}

                {audioDevices.length > 0 && selectedSource?.kind === "camera" && (
                  <label className="field">
                    <span>麦克风输入设备</span>
                    <select
                      className="input"
                      value={selectedAudio}
                      onChange={(e) => setSelectedAudio(e.target.value)}
                    >
                      <option value="">不采集音频</option>
                      {audioDevices.map((d) => (
                        <option key={d.id} value={d.id}>
                          [{d.id}] {d.name}
                        </option>
                      ))}
                    </select>
                  </label>
                )}

                {!caps.hasNativeCapture && (
                  <label className="switch-row">
                    <div>
                      <div className="switch-title">优先硬件编码器</div>
                      <small className="muted">NVENC / QuickSync / VAAPI</small>
                    </div>
                    <input
                      type="checkbox"
                      className="toggle-switch"
                      checked={preferHardware}
                      onChange={(e) => setPreferHardware(e.target.checked)}
                    />
                  </label>
                )}
              </>
            )}
          </div>

          <div className="glass-card studio-form">
            <div className="card-heading">
              <h3>直播间与网络设置</h3>
              <span className="pill">{caps.lanIps[0] || "检测局域网 IP"}</span>
            </div>

            <label className="field">
              <span>直播间标题</span>
              <input
                className="input"
                value={roomTitle}
                onChange={(e) => setRoomTitle(e.target.value)}
              />
            </label>

            <div className="field-row">
              <label className="field flex-1">
                <span>监听端口</span>
                <input
                  className="input"
                  type="number"
                  value={port}
                  onChange={(e) => setPort(Number(e.target.value) || 17890)}
                />
              </label>
              <label className="field flex-1">
                <span>房间密码（可选）</span>
                <input
                  className="input"
                  type="password"
                  placeholder="留空则局域网公开"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                />
              </label>
            </div>

            <label className="switch-row">
              <div>
                <div className="switch-title">启用局域网 HTTPS (TLS)</div>
                <small className="muted">自动签发局域网自签名证书，兼容严格模式手机浏览器</small>
              </div>
              <input
                type="checkbox"
                className="toggle-switch"
                checked={enableTls}
                onChange={(e) => setEnableTls(e.target.checked)}
              />
            </label>

            <div className="ready-callout">
              <strong>开播后可实时操作</strong>
              <ul>
                <li>直播中无缝热切换屏幕 / 应用窗口，观众不断连</li>
                <li>一键开启零拷贝 MKV 本地录像（不额外消耗 CPU）</li>
                <li>实时发布房间置顶公告、弹幕慢速模式、清屏与移出观众</li>
                <li>关闭主窗口自动最小化到系统托盘，后台静默播流</li>
              </ul>
            </div>
          </div>
        </div>
      ) : (
        <div className="live-dashboard">
          <div className="live-main">
            <div className="glass-card monitor-card">
              <div className="monitor-hud-top">
                <div className="badge-group">
                  <span className={`live-pill ${status.room.isLive ? "on" : ""}`}>
                    <span className="dot" />
                    {status.room.isLive ? "LIVE" : "等待画面"}
                  </span>
                  <span className="pill dark">{formatDuration(uptimeSecs)}</span>
                  {isRecording && (
                    <span className="rec-pill">
                      <IconRecord size={10} />
                      REC {formatDuration(status.room.recording?.durationSecs || 0)} ·{" "}
                      {formatBytes(status.room.recording?.bytesWritten || 0)}
                    </span>
                  )}
                </div>
                <div className="badge-group">
                  <span className="pill dark">
                    <IconUsers size={12} /> {status.stats.viewerCount}
                  </span>
                  <span className="pill dark">{status.stats.estimatedBitrateKbps} kbps</span>
                  <span className="pill dark">❤️ {status.room.likeCount || 0}</span>
                  <button
                    className="btn ghost xs"
                    onClick={() => connectLocalPreview(status)}
                  >
                    <IconRefresh size={12} /> 预览
                  </button>
                </div>
              </div>

              <video
                ref={previewVideoRef}
                className="preview-video"
                autoPlay
                playsInline
                muted
              />

              <div className="studio-toolbar">
                <div className="hotswap-bar">
                  <select
                    className="input compact-select"
                    value={selectedSourceId}
                    onChange={(e) => setSelectedSourceId(e.target.value)}
                  >
                    {sources.map((s) => (
                      <option key={sourceKey(s)} value={sourceKey(s)}>
                        {s.name}
                      </option>
                    ))}
                  </select>
                  <button
                    className="btn ghost sm"
                    onClick={refreshSources}
                    title="刷新窗口列表"
                  >
                    <IconRefresh size={14} />
                  </button>
                  <button
                    className="btn primary sm"
                    disabled={switching}
                    onClick={handleHotSwapSource}
                  >
                    <IconSwap size={14} />
                    <span>{switching ? "切换中..." : "无缝热切换"}</span>
                  </button>
                </div>

                <div className="toolbar-actions">
                  <button
                    className={`btn sm ${isRecording ? "danger" : "ghost"}`}
                    disabled={recordingBusy}
                    onClick={handleToggleRecording}
                  >
                    {isRecording ? <IconStop size={13} /> : <IconRecord size={13} />}
                    <span>{isRecording ? "停止录像" : "零拷贝录像"}</span>
                  </button>
                  <button
                    className="btn ghost sm"
                    onClick={() => {
                      forceKeyframe();
                      showToast("已触发关键帧刷新");
                    }}
                  >
                    刷新关键帧
                  </button>
                </div>
              </div>
            </div>

            <div className="glass-card room-edit-card">
              <div className="card-heading">
                <span className="heading-with-icon">
                  <IconMegaphone size={15} />
                  <strong>实时播控与房间公告</strong>
                </span>
                <div className="badge-group">
                  <button className="btn ghost xs" onClick={handleToggleChat}>
                    弹幕: {(status.room.chatEnabled ?? true) ? "开" : "关"}
                  </button>
                  <button className="btn ghost xs" onClick={handleCycleSlowMode}>
                    慢速: {status.room.slowModeSecs ? `${status.room.slowModeSecs}s` : "关"}
                  </button>
                  <button className="btn ghost xs" onClick={handleClearChat}>
                    <IconTrash size={12} /> 清屏
                  </button>
                </div>
              </div>
              <div className="field-row">
                <input
                  className="input flex-1"
                  placeholder="直播间标题"
                  value={roomTitle}
                  onChange={(e) => setRoomTitle(e.target.value)}
                />
                <input
                  className="input flex-1"
                  placeholder="房间置顶公告（留空则清除公告）"
                  value={announcementDraft}
                  onChange={(e) => setAnnouncementDraft(e.target.value)}
                />
                <button className="btn primary sm" onClick={handleApplyRoomSettings}>
                  实时更新
                </button>
              </div>
            </div>
          </div>

          <aside className="glass-card studio-dock">
            <div className="dock-tabs">
              <button
                className={`dock-tab ${studioTab === "share" ? "active" : ""}`}
                onClick={() => setStudioTab("share")}
              >
                分享连接
              </button>
              <button
                className={`dock-tab ${studioTab === "interact" ? "active" : ""}`}
                onClick={() => setStudioTab("interact")}
              >
                弹幕与观众 ({viewers.length})
              </button>
              <button
                className={`dock-tab ${studioTab === "telemetry" ? "active" : ""}`}
                onClick={() => setStudioTab("telemetry")}
              >
                遥测日志
              </button>
            </div>

            {studioTab === "share" && (
              <div className="dock-pane">
                {qrSvg && (
                  <div className="qr-hero">
                    <div className="qr-svg" dangerouslySetInnerHTML={{ __html: qrSvg }} />
                    <small className="muted">手机扫码即可免装观看与互动</small>
                  </div>
                )}

                <div className="copy-box">
                  <small className="muted">局域网观看链接</small>
                  <div className="copy-line">
                    <span className="mono">{status.primaryUrl}</span>
                    <button
                      className="icon-btn"
                      onClick={() => copyText("watch", status.primaryUrl)}
                    >
                      {copiedKey === "watch" ? <IconCheck size={14} /> : <IconCopy size={14} />}
                    </button>
                  </div>
                </div>

                <div className="copy-box">
                  <small className="muted">OBS Studio WHIP 推流地址</small>
                  <div className="copy-line">
                    <span className="mono">{status.room.whipUrl}</span>
                    <button
                      className="icon-btn"
                      onClick={() => copyText("whip", status.room.whipUrl)}
                    >
                      {copiedKey === "whip" ? <IconCheck size={14} /> : <IconCopy size={14} />}
                    </button>
                  </div>
                </div>

                <button
                  className="btn primary full-width"
                  onClick={() =>
                    onWatchSelf(
                      `${status.tlsEnabled ? "https" : "http"}://127.0.0.1:${status.port}`,
                      status.room.id
                    )
                  }
                >
                  进入沉浸式观看室
                </button>
              </div>
            )}

            {studioTab === "interact" && (
              <div className="dock-pane interact-pane">
                {viewers.length > 0 && (
                  <div className="viewer-roster">
                    <small className="muted">在线观众 ({viewers.length})</small>
                    <div className="roster-chips">
                      {viewers.map((v) => (
                        <div key={v.id} className="roster-chip">
                          <span>{v.nickname}</span>
                          <button
                            className="kick-btn"
                            title="移出直播间"
                            onClick={() => handleKick(v)}
                          >
                            移出
                          </button>
                        </div>
                      ))}
                    </div>
                  </div>
                )}

                <div className="dock-chat-list">
                  {chatFeed.length === 0 ? (
                    <div className="muted" style={{ textAlign: "center", padding: "24px 0" }}>
                      暂无弹幕，发一条消息和观众打招呼吧
                    </div>
                  ) : (
                    chatFeed.map((m) => (
                      <div key={m.id} className="chat-line">
                        {m.isHost && <span className="host-badge">主播</span>}
                        <span className="chat-user">{m.sender}:</span>
                        <span>{m.content}</span>
                      </div>
                    ))
                  )}
                </div>

                <form className="chat-input-bar" onSubmit={handleSendHostChat}>
                  <input
                    className="input flex-1"
                    placeholder="以 [主播] 身份发送弹幕..."
                    value={hostDraft}
                    onChange={(e) => setHostDraft(e.target.value)}
                  />
                  <button className="btn primary sm" type="submit">
                    发送
                  </button>
                </form>
              </div>
            )}

            {studioTab === "telemetry" && (
              <div className="dock-pane">
                <div className="stat-grid">
                  <div className="stat-tile">
                    <small className="muted">实时码率</small>
                    <strong>{status.stats.estimatedBitrateKbps} kbps</strong>
                  </div>
                  <div className="stat-tile">
                    <small className="muted">本地预览</small>
                    <strong>{previewState}</strong>
                  </div>
                  <div className="stat-tile">
                    <small className="muted">视频 RTP 包</small>
                    <strong>{status.stats.videoPackets}</strong>
                  </div>
                  <div className="stat-tile">
                    <small className="muted">音频 RTP 包</small>
                    <strong>{status.stats.audioPackets}</strong>
                  </div>
                </div>
                {status.room.recording?.filePath && (
                  <div className="copy-box">
                    <small className="muted">当前/最近录像路径</small>
                    <div className="mono">{status.room.recording.filePath}</div>
                  </div>
                )}
                <div className="log-box">
                  <small className="muted">采集引擎诊断日志 ({logs.length})</small>
                  <pre className="log-pre">{logs.join("\n") || "运行平稳，暂无警告日志"}</pre>
                </div>
              </div>
            )}
          </aside>
        </div>
      )}
    </div>
  );
}
