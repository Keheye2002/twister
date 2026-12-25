import { useEffect, useRef, useState } from "react";
import { WhepPlayer } from "../lib/whep";
import type { ChatMessage, PlaybackMetrics, RoomInfo, ServerStatus } from "../types";

interface WatchViewProps {
  baseUrl: string;
  roomId: string;
  onBack: () => void;
}

interface FloatingDanmaku {
  id: string;
  text: string;
  color: string;
  topPct: number;
}

const DANMAKU_COLORS = ["#ffffff", "#38bdf8", "#4ade80", "#facc15", "#fb7185", "#c084fc"];

export function WatchView({ baseUrl, roomId, onBack }: WatchViewProps) {
  const [room, setRoom] = useState<RoomInfo | null>(null);
  const [needsAuth, setNeedsAuth] = useState(false);
  const [password, setPassword] = useState("");
  const [authError, setAuthError] = useState<string | null>(null);
  const [token, setToken] = useState<string | null>(null);

  const [connState, setConnState] = useState("初始化中");
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [metrics, setMetrics] = useState<PlaybackMetrics | null>(null);
  const [muted, setMuted] = useState(true);
  const [danmakuOn, setDanmakuOn] = useState(true);
  const [floating, setFloating] = useState<FloatingDanmaku[]>([]);
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [nick, setNick] = useState("局域网观众");
  const [draft, setDraft] = useState("");
  const [color, setColor] = useState("#ffffff");

  const videoRef = useRef<HTMLVideoElement | null>(null);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const playerRef = useRef<WhepPlayer | null>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const chatEndRef = useRef<HTMLDivElement | null>(null);

  const cleanBase = baseUrl.replace(/\/$/, "");

  useEffect(() => {
    let cancelled = false;
    setErrorMsg(null);
    fetch(`${cleanBase}/api/info`)
      .then((r) => {
        if (!r.ok) throw new Error(`无法连接主机 (${r.status})`);
        return r.json() as Promise<ServerStatus>;
      })
      .then((info) => {
        if (cancelled) return;
        setRoom(info.room);
        if (info.room.hasPassword) {
          setNeedsAuth(true);
        } else {
          startSession(info.room.id, null);
        }
      })
      .catch((e) => {
        if (!cancelled) setErrorMsg(e instanceof Error ? e.message : String(e));
      });

    return () => {
      cancelled = true;
      playerRef.current?.disconnect();
      wsRef.current?.close();
    };
  }, [cleanBase, roomId]);

  useEffect(() => {
    chatEndRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [messages.length]);

  const startSession = (rid: string, authTok: string | null) => {
    connectWs(rid, authTok);
    connectWhep(rid, authTok);
  };

  const connectWhep = (rid: string, authTok: string | null) => {
    setErrorMsg(null);
    setConnState("连接中");
    playerRef.current?.disconnect();
    const player = new WhepPlayer();
    playerRef.current = player;

    player.connect(`${cleanBase}/api/rooms/${rid}/whep`, authTok, {
      onStream: (stream) => {
        if (videoRef.current) {
          videoRef.current.srcObject = stream;
          videoRef.current.play().catch(() => {});
        }
      },
      onStateChange: (s) => setConnState(s),
      onMetrics: (m) => setMetrics(m),
      onError: (msg) => setErrorMsg(msg),
    });
  };

  const connectWs = (rid: string, authTok: string | null) => {
    wsRef.current?.close();
    const wsBase = cleanBase.replace(/^http/, "ws");
    const q = authTok ? `?token=${encodeURIComponent(authTok)}` : "";
    const ws = new WebSocket(`${wsBase}/ws/rooms/${rid}${q}`);
    wsRef.current = ws;

    ws.onmessage = (ev) => {
      try {
        const msg = JSON.parse(ev.data);
        if (msg.type === "roomState") {
          setRoom(msg.payload);
        } else if (msg.type === "viewerCount") {
          setRoom((prev) => (prev ? { ...prev, viewerCount: msg.payload.count } : prev));
        } else if (msg.type === "streamStatus") {
          setRoom((prev) => (prev ? { ...prev, isLive: msg.payload.isLive } : prev));
        } else if (msg.type === "chatHistory") {
          setMessages(msg.payload);
        } else if (msg.type === "chat") {
          const item: ChatMessage = msg.payload;
          setMessages((prev) => [...prev.slice(-100), item]);
          if (danmakuOn) {
            const dm: FloatingDanmaku = {
              id: item.id,
              text: item.content,
              color: item.color || "#ffffff",
              topPct: 8 + Math.random() * 68,
            };
            setFloating((prev) => [...prev, dm]);
            window.setTimeout(() => {
              setFloating((prev) => prev.filter((x) => x.id !== dm.id));
            }, 7600);
          }
        }
      } catch {
        // ignore malformed frames
      }
    };
  };

  const handleUnlock = async (e: React.FormEvent) => {
    e.preventDefault();
    setAuthError(null);
    const targetRoom = room?.id || roomId;
    const res = await fetch(`${cleanBase}/api/rooms/${targetRoom}/verify`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ password }),
    });
    if (res.ok) {
      const data = await res.json();
      setToken(data.token || null);
      setNeedsAuth(false);
      startSession(targetRoom, data.token || null);
    } else {
      setAuthError("密码错误，请重新输入");
    }
  };

  const sendChat = (e: React.FormEvent) => {
    e.preventDefault();
    const content = draft.trim();
    if (!content || wsRef.current?.readyState !== WebSocket.OPEN) return;
    wsRef.current.send(
      JSON.stringify({
        type: "chat",
        payload: {
          sender: nick.trim() || "局域网观众",
          content,
          color,
        },
      })
    );
    setDraft("");
  };

  const toggleMute = () => {
    const next = !muted;
    setMuted(next);
    if (videoRef.current) {
      videoRef.current.muted = next;
    }
  };

  const toggleFullscreen = () => {
    if (document.fullscreenElement) {
      document.exitFullscreen().catch(() => {});
    } else {
      stageRef.current?.requestFullscreen?.().catch(() => {});
    }
  };

  return (
    <div className="watch-layout">
      <div className="watch-topbar">
        <div className="watch-left">
          <button className="btn sm" onClick={onBack}>
            ← 返回大厅
          </button>
          <span className={`live-pill ${room?.isLive ? "on" : ""}`}>
            <span className="dot" />
            {room?.isLive ? "LIVE" : "待开播"}
          </span>
          <strong>{room?.title || cleanBase}</strong>
        </div>
        <div className="watch-stats">
          {metrics && metrics.width > 0 && (
            <span className="pill">
              {metrics.width}×{metrics.height} · {metrics.fps}fps
            </span>
          )}
          {metrics && <span className="pill">{metrics.bitrateKbps} kbps</span>}
          {metrics?.rttMs !== null && metrics?.rttMs !== undefined && (
            <span className="pill ok">RTT {metrics.rttMs}ms</span>
          )}
          <span className="pill">{room?.viewerCount ?? 0} 人在线</span>
        </div>
      </div>

      <div className="watch-body">
        <div className="watch-stage" ref={stageRef}>
          <video
            ref={videoRef}
            className="watch-video"
            autoPlay
            playsInline
            muted={muted}
            controls
          />

          {danmakuOn && (
            <div className="danmaku-layer">
              {floating.map((dm) => (
                <div
                  key={dm.id}
                  className="dm-item"
                  style={{ top: `${dm.topPct}%`, color: dm.color }}
                >
                  {dm.text}
                </div>
              ))}
            </div>
          )}

          {needsAuth && (
            <div className="stage-overlay">
              <form className="card auth-box" onSubmit={handleUnlock}>
                <h3>该直播间需要密码</h3>
                <input
                  className="input"
                  type="password"
                  placeholder="请输入房间密码"
                  value={password}
                  onChange={(e) => setPassword(e.target.value)}
                />
                {authError && <div className="error-text">{authError}</div>}
                <button className="btn primary" type="submit">
                  解锁观看
                </button>
              </form>
            </div>
          )}

          {!needsAuth && (errorMsg || connState !== "connected") && (
            <div className="stage-overlay subtle">
              <div>{errorMsg || `状态: ${connState}`}</div>
              <button
                className="btn primary sm"
                onClick={() => connectWhep(room?.id || roomId, token)}
              >
                重新连接
              </button>
            </div>
          )}

          <div className="stage-controls">
            <span className="muted">WebRTC · {connState}</span>
            <div style={{ display: "flex", gap: 8 }}>
              <button className="btn sm" onClick={toggleMute}>
                {muted ? "🔇 开启声音" : "🔊 静音"}
              </button>
              <button className="btn sm" onClick={() => setDanmakuOn((v) => !v)}>
                弹幕: {danmakuOn ? "开" : "关"}
              </button>
              <button className="btn sm" onClick={toggleFullscreen}>
                全屏
              </button>
            </div>
          </div>
        </div>

        <aside className="chat-sidebar">
          <div className="chat-top">
            <span>实时弹幕 / 聊天</span>
            <input
              className="input nick-input"
              value={nick}
              onChange={(e) => setNick(e.target.value)}
              placeholder="昵称"
            />
          </div>

          <div className="chat-messages">
            {messages.map((m) => (
              <div key={m.id} className="chat-line">
                <span className="chat-user">{m.sender}:</span>
                <span>{m.content}</span>
              </div>
            ))}
            <div ref={chatEndRef} />
          </div>

          <div className="color-picker">
            {DANMAKU_COLORS.map((c) => (
              <button
                key={c}
                type="button"
                className={`color-dot ${color === c ? "active" : ""}`}
                style={{ backgroundColor: c }}
                onClick={() => setColor(c)}
              />
            ))}
          </div>

          <form className="chat-input-bar" onSubmit={sendChat}>
            <input
              className="input flex-1"
              placeholder="发送弹幕..."
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
            />
            <button className="btn primary sm" type="submit">
              发送
            </button>
          </form>
        </aside>
      </div>
    </div>
  );
}
