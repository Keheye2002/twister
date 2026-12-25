import { useEffect, useRef, useState } from "react";
import {
  generateQrSvg,
  getCaptureLogs,
  getHostStatus,
  listAudioDevices,
  listCaptureSources,
  onHostStopped,
  startHosting,
  stopHosting,
} from "../lib/tauri";
import { WhepPlayer } from "../lib/whep";
import type {
  AudioDeviceInfo,
  CaptureSourceInfo,
  PlatformCapabilities,
  ServerStatus,
} from "../types";

interface HostStudioProps {
  caps: PlatformCapabilities;
  onWatchSelf: (baseUrl: string, roomId: string) => void;
}

const PRESETS = [
  { label: "720p · 30fps (省流)", width: 1280, height: 720, fps: 30, bitrate: 3000 },
  { label: "1080p · 30fps (清晰)", width: 1920, height: 1080, fps: 30, bitrate: 5000 },
  { label: "1080p · 60fps (推荐)", width: 1920, height: 1080, fps: 60, bitrate: 8000 },
];

export function HostStudio({ caps, onWatchSelf }: HostStudioProps) {
  const [sources, setSources] = useState<CaptureSourceInfo[]>([]);
  const [audioDevices, setAudioDevices] = useState<AudioDeviceInfo[]>([]);
  const [selectedSourceId, setSelectedSourceId] = useState<string>("");
  const [selectedAudio, setSelectedAudio] = useState<string>("");
  const [roomTitle, setRoomTitle] = useState(`${caps.hostname || "我的电脑"} 的局域网直播`);
  const [port, setPort] = useState(17890);
  const [password, setPassword] = useState("");
  const [presetIdx, setPresetIdx] = useState(2);
  const [bitrateKbps, setBitrateKbps] = useState(8000);
  const [preferHardware, setPreferHardware] = useState(true);
  const [captureSystemAudio, setCaptureSystemAudio] = useState(true);
  const [enableTls, setEnableTls] = useState(false);

  const [status, setStatus] = useState<ServerStatus | null>(null);
  const [qrSvg, setQrSvg] = useState<string>("");
  const [logs, setLogs] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const [previewState, setPreviewState] = useState<string>("idle");

  const previewVideoRef = useRef<HTMLVideoElement | null>(null);
  const previewPlayerRef = useRef<WhepPlayer | null>(null);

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

  const sourceKey = (s: CaptureSourceInfo) => `${s.kind}:${s.id}`;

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
      if (st) setStatus(st);
    });
    let unlisten: (() => void) | null = null;
    onHostStopped(() => {
      previewPlayerRef.current?.disconnect();
      setStatus(null);
      setLogs([]);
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
      previewPlayerRef.current?.disconnect();
      previewPlayerRef.current = null;
      return;
    }

    generateQrSvg(status.primaryUrl).then(setQrSvg).catch(() => {});

    // Poll server telemetry & capture logs every 2s
    const timer = window.setInterval(async () => {
      const latest = await getHostStatus();
      if (latest) setStatus(latest);
      const capLogs = await getCaptureLogs();
      setLogs(capLogs);
    }, 2000);

    // Connect local WHEP preview with host auth token
    const currentStatus = status;
    const previewTimer = window.setTimeout(() => {
      connectLocalPreview(currentStatus);
    }, 600);

    return () => {
      window.clearInterval(timer);
      window.clearTimeout(previewTimer);
      previewPlayerRef.current?.disconnect();
      previewPlayerRef.current = null;
    };
  }, [status?.running, status?.port, status?.room.id]);

  const selectedSource = sources.find((s) => sourceKey(s) === selectedSourceId);

  const handleStart = async () => {
    setBusy(true);
    setError(null);
    try {
      const preset = PRESETS[presetIdx];
      const st = await startHosting({
        port,
        roomTitle,
        password: password.trim() ? password.trim() : null,
        enableTls,
        capture: selectedSource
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
          : null,
      });
      setStatus(st);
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
      await stopHosting();
      setStatus(null);
      setLogs([]);
    } finally {
      setBusy(false);
    }
  };

  const copyText = (key: string, text: string) => {
    navigator.clipboard?.writeText(text).then(() => {
      setCopiedKey(key);
      window.setTimeout(() => setCopiedKey(null), 1500);
    });
  };

  return (
    <div className="page">
      <div className="hero-bar">
        <div>
          <h1 className="page-title">桌面一键开播控制台</h1>
          <p className="page-sub">
            内置 Rust WebRTC SFU 服务端（零转码转发、极低占用），启动后自动广播 mDNS，任意手机/电脑扫码即看。
          </p>
        </div>
        <div className="hero-actions">
          {caps.hasNativeCapture ? (
            <span className="pill ok">⚡ 原生硬编引擎 (零 FFmpeg)</span>
          ) : (
            !caps.hasFfmpeg && (
              <span className="warn-pill">未检测到 FFmpeg（仅支持 OBS WHIP 推流）</span>
            )
          )}
          {status?.running ? (
            <button className="btn danger" disabled={busy} onClick={handleStop}>
              {busy ? "正在停止..." : "停止直播与服务"}
            </button>
          ) : (
            <button className="btn primary" disabled={busy} onClick={handleStart}>
              {busy ? "正在启动..." : "一键开服并开始直播"}
            </button>
          )}
        </div>
      </div>

      {error && <div className="error-banner">{error}</div>}

      <div className="studio-grid">
        <div className="card studio-form">
          <h3>房间与采集设置</h3>

          <label className="field">
            <span>直播间名称</span>
            <input
              className="input"
              disabled={!!status?.running}
              value={roomTitle}
              onChange={(e) => setRoomTitle(e.target.value)}
            />
          </label>

          <div className="field-row">
            <label className="field flex-1">
              <span>服务端口</span>
              <input
                className="input"
                type="number"
                disabled={!!status?.running}
                value={port}
                onChange={(e) => setPort(Number(e.target.value) || 17890)}
              />
            </label>
            <label className="field flex-1">
              <span>房间密码（留空公开）</span>
              <input
                className="input"
                type="password"
                placeholder="可选 PIN"
                disabled={!!status?.running}
                value={password}
                onChange={(e) => setPassword(e.target.value)}
              />
            </label>
          </div>

          <label className="checkbox-row">
            <input
              type="checkbox"
              disabled={!!status?.running}
              checked={enableTls}
              onChange={(e) => setEnableTls(e.target.checked)}
            />
            <span>启用局域网 HTTPS（自签名证书，兼容严格模式手机浏览器）</span>
          </label>

          <label className="field">
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <span>画面采集源（支持屏幕 / 独立窗口）</span>
              <button
                type="button"
                className="btn sm"
                style={{ padding: "2px 8px", fontSize: 11 }}
                disabled={!!status?.running}
                onClick={refreshSources}
              >
                刷新窗口
              </button>
            </div>
            <select
              className="input"
              disabled={!!status?.running}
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

          {(selectedSource?.kind === "screen" || selectedSource?.kind === "window") && (
            <label className="checkbox-row">
              <input
                type="checkbox"
                disabled={!!status?.running}
                checked={captureSystemAudio}
                onChange={(e) => setCaptureSystemAudio(e.target.checked)}
              />
              <span>采集系统声音（原生内录，无需虚拟声卡，自动防回声）</span>
            </label>
          )}

          {audioDevices.length > 0 && selectedSource?.kind === "camera" && (
            <label className="field">
              <span>音频输入设备（可选）</span>
              <select
                className="input"
                disabled={!!status?.running}
                value={selectedAudio}
                onChange={(e) => setSelectedAudio(e.target.value)}
              >
                <option value="">不采集音频（仅画面）</option>
                {audioDevices.map((d) => (
                  <option key={d.id} value={d.id}>
                    [{d.id}] {d.name}
                  </option>
                ))}
              </select>
            </label>
          )}

          {selectedSource?.kind !== "obsWhip" && (
            <>
              <label className="field">
                <span>画质预设</span>
                <div className="preset-row">
                  {PRESETS.map((p, idx) => (
                    <button
                      key={p.label}
                      type="button"
                      disabled={!!status?.running}
                      className={`btn sm ${presetIdx === idx ? "primary" : ""}`}
                      onClick={() => {
                        setPresetIdx(idx);
                        setBitrateKbps(p.bitrate);
                      }}
                    >
                      {p.label}
                    </button>
                  ))}
                </div>
              </label>

              <label className="field">
                <span>目标码率: {(bitrateKbps / 1000).toFixed(1)} Mbps</span>
                <input
                  type="range"
                  min={1500}
                  max={20000}
                  step={500}
                  disabled={!!status?.running}
                  value={bitrateKbps}
                  onChange={(e) => setBitrateKbps(Number(e.target.value))}
                />
              </label>

              <label className="checkbox-row">
                <input
                  type="checkbox"
                  disabled={!!status?.running}
                  checked={preferHardware}
                  onChange={(e) => setPreferHardware(e.target.checked)}
                />
                <span>优先启用硬件编码器（VideoToolbox / NVENC / VAAPI）</span>
              </label>
            </>
          )}
        </div>

        <div className="studio-right">
          {status?.running ? (
            <>
              <div className="card preview-card">
                <div className="preview-header">
                  <span className={`live-pill ${status.room.isLive ? "on" : ""}`}>
                    <span className="dot" />
                    {status.room.isLive ? "推流正常" : "等待画面输入..."}
                  </span>
                  <div className="telemetry-inline">
                    <span>预览: {previewState}</span>
                    <span>{status.stats.viewerCount} 观众</span>
                    <span>{status.stats.estimatedBitrateKbps} kbps</span>
                    <span>{status.stats.videoPackets} 视频包</span>
                    <span>{status.stats.audioPackets} 音频包</span>
                    <button
                      className="btn sm"
                      style={{ padding: "2px 8px", fontSize: 11 }}
                      onClick={() => connectLocalPreview(status)}
                    >
                      刷新预览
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
              </div>

              <div className="card share-card">
                <div className="share-links">
                  <h3>局域网分享与推流地址</h3>
                  <div className="copy-row">
                    <div>
                      <small className="muted">手机/电脑浏览器免装观看</small>
                      <div className="mono">{status.primaryUrl}</div>
                    </div>
                    <button
                      className="btn sm"
                      onClick={() => copyText("watch", status.primaryUrl)}
                    >
                      {copiedKey === "watch" ? "已复制" : "复制"}
                    </button>
                  </div>
                  <div className="copy-row">
                    <div>
                      <small className="muted">OBS Studio WHIP 推流地址</small>
                      <div className="mono">{status.room.whipUrl}</div>
                    </div>
                    <button
                      className="btn sm"
                      onClick={() => copyText("whip", status.room.whipUrl)}
                    >
                      {copiedKey === "whip" ? "已复制" : "复制"}
                    </button>
                  </div>
                  <div style={{ display: "flex", gap: 8, marginTop: 8 }}>
                    <button
                      className="btn primary sm"
                      onClick={() =>
                        onWatchSelf(
                          `${status.tlsEnabled ? "https" : "http"}://127.0.0.1:${status.port}`,
                          status.room.id
                        )
                      }
                    >
                      在本机观看室打开（含弹幕）
                    </button>
                  </div>
                </div>
                {qrSvg && (
                  <div className="qr-box">
                    <div
                      className="qr-svg"
                      dangerouslySetInnerHTML={{ __html: qrSvg }}
                    />
                    <small className="muted">手机扫码即看</small>
                  </div>
                )}
              </div>

              {logs.length > 0 && (
                <details className="card log-card">
                  <summary>采集编码器诊断日志 ({logs.length})</summary>
                  <pre className="log-pre">{logs.join("\n")}</pre>
                </details>
              )}
            </>
          ) : (
            <div className="card empty-state" style={{ minHeight: 380 }}>
              <div className="empty-icon">🎬</div>
              <h3>准备就绪，随时一键开播</h3>
              <p>
                本机局域网 IP：{caps.lanIps.join(" / ") || "检测中..."}
              </p>
              <p>
                点击右上角「一键开服并开始直播」，Twister 会在本机进程内直接拉起 Rust
                高性能 WebRTC SFU 与 mDNS 广播，无需部署独立服务器。
              </p>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
