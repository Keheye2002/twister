import { useEffect, useRef, useState } from "react";
import { WhepPlayer } from "../lib/whep";
import type { ChatMessage, PlaybackMetrics, RoomInfo, ServerStatus } from "../types";
import {
  IconArrowLeft,
  IconChat,
  IconFullscreen,
  IconMegaphone,
  IconPiP,
  IconUsers,
  IconVolume,
} from "./Icons";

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

interface FloatingReaction {
  id: string;
  emoji: string;
  rightPct: number;
}

const DANMAKU_COLORS = ["#ffffff", "#38bdf8", "#4ade80", "#facc15", "#fb7185", "#c084fc"];
const REACTIONS = ["❤️", "🔥", "👏", "🎉"];

export function WatchView({ baseUrl, roomId, onBack }: WatchViewProps) {
  const [room, setRoom] = useState<RoomInfo | null>(null);
  const [needsAuth, setNeedsAuth] = useState(false);
  const [password, setPassword] = useState("");
  const [authError, setAuthError] = useState<string | null>(null);
  const [token, setToken] = useState<string | null>(null);
  const [kickedReason, setKickedReason] = useState<string | null>(null);

  const [connState, setConnState] = useState("初始化中");
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [chatNotice, setChatNotice] = useState<string | null>(null);
  const [reconnectingIn, setReconnectingIn] = useState<number | null>(null);
  const [metrics, setMetrics] = useState<PlaybackMetrics | null>(null);
  const [muted, setMuted] = useState(true);
  const [danmakuOn, setDanmakuOn] = useState(true);
  const [showChat, setShowChat] = useState(true);
  const [wakeLocked, setWakeLocked] = useState(false);
  const [floating, setFloating] = useState<FloatingDanmaku[]>([]);
  const [reactions, setReactions] = useState<FloatingReaction[]>([]);
  const [likeCount, setLikeCount] = useState(0);
  const [messages, setMessages] = useState<ChatMessage[]>([]);
  const [nick, setNick] = useState("局域网观众");
  const [draft, setDraft] = useState("");
  const [color, setColor] = useState("#ffffff");

  const videoRef = useRef<HTMLVideoElement | null>(null);
  const stageRef = useRef<HTMLDivElement | null>(null);
  const playerRef = useRef<WhepPlayer | null>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const chatEndRef = useRef<HTMLDivElement | null>(null);
  const retryAttemptRef = useRef(0);
  const retryTimerRef = useRef<number | null>(null);
  const wsRetryTimerRef = useRef<number | null>(null);
  const wakeLockRef = useRef<{ release: () => Promise<void> } | null>(null);
  const unmountedRef = useRef(false);
  const activeRoomIdRef = useRef(roomId);
  const activeTokenRef = useRef<string | null>(null);
  const danmakuOnRef = useRef(danmakuOn);
  danmakuOnRef.current = danmakuOn;

  const cleanBase = baseUrl.replace(/\/$/, "");

  useEffect(() => {
    let active = true;
    const requestWakeLock = async () => {
      try {
        const nav = navigator as Navigator & {
          wakeLock?: { request: (type: "screen") => Promise<{ release: () => Promise<void> }> };
        };
        if (nav.wakeLock && document.visibilityState === "visible") {
          const lock = await nav.wakeLock.request("screen");
          if (active) {
            wakeLockRef.current = lock;
            setWakeLocked(true);
          } else {
            await lock.release();
          }
        }
      } catch {
        setWakeLocked(false);
      }
    };
    requestWakeLock();
    const onVis = () => {
      if (document.visibilityState === "visible") requestWakeLock();
    };
    document.addEventListener("visibilitychange", onVis);
    return () => {
      active = false;
      document.removeEventListener("visibilitychange", onVis);
      wakeLockRef.current?.release().catch(() => {});
      wakeLockRef.current = null;
    };
  }, []);

  useEffect(() => {
    unmountedRef.current = false;
    retryAttemptRef.current = 0;
    setErrorMsg(null);
    setKickedReason(null);
    setReconnectingIn(null);

    fetch(`${cleanBase}/api/info`)
      .then((r) => {
        if (!r.ok) throw new Error(`无法连接主机 (${r.status})`);
        return r.json() as Promise<ServerStatus>;
      })
      .then((info) => {
        if (unmountedRef.current) return;
        setRoom(info.room);
        setLikeCount(info.room.likeCount || 0);
        activeRoomIdRef.current = info.room.id;
        if (info.room.hasPassword) {
          setNeedsAuth(true);
        } else {
          startSession(info.room.id, null);
        }
      })
      .catch((e) => {
        if (!unmountedRef.current) setErrorMsg(e instanceof Error ? e.message : String(e));
      });

    return () => {
      unmountedRef.current = true;
      clearTimers();
      playerRef.current?.disconnect();
      wsRef.current?.close();
    };
  }, [cleanBase, roomId]);

  useEffect(() => {
    chatEndRef.current?.scrollIntoView({ behavior: "smooth" });
  }, [messages.length]);

  const clearTimers = () => {
    if (retryTimerRef.current !== null) {
      window.clearTimeout(retryTimerRef.current);
      retryTimerRef.current = null;
    }
    if (wsRetryTimerRef.current !== null) {
      window.clearTimeout(wsRetryTimerRef.current);
      wsRetryTimerRef.current = null;
    }
  };

  const spawnReactionBubble = (emoji: string) => {
    const id = `${Date.now()}-${Math.random()}`;
    setReactions((prev) => [...prev.slice(-18), { id, emoji, rightPct: 6 + Math.random() * 14 }]);
    window.setTimeout(() => {
      setReactions((prev) => prev.filter((r) => r.id !== id));
    }, 2200);
  };

  const scheduleWhepReconnect = () => {
    if (unmountedRef.current || retryTimerRef.current !== null || kickedReason) return;
    const delays = [1500, 3000, 5000];
    const delayMs = delays[Math.min(retryAttemptRef.current, delays.length - 1)];
    retryAttemptRef.current += 1;
    setReconnectingIn(Math.ceil(delayMs / 1000));

    retryTimerRef.current = window.setTimeout(() => {
      retryTimerRef.current = null;
      if (!unmountedRef.current) {
        connectWhep(activeRoomIdRef.current, activeTokenRef.current);
      }
    }, delayMs);
  };

  const startSession = (rid: string, authTok: string | null) => {
    activeRoomIdRef.current = rid;
    activeTokenRef.current = authTok;
    connectWs(rid, authTok);
    connectWhep(rid, authTok);
  };

  const connectWhep = (rid: string, authTok: string | null) => {
    if (retryTimerRef.current !== null) {
      window.clearTimeout(retryTimerRef.current);
      retryTimerRef.current = null;
    }
    setReconnectingIn(null);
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
      onStateChange: (s) => {
        setConnState(s);
        if (s === "connected") {
          retryAttemptRef.current = 0;
          setReconnectingIn(null);
          setErrorMsg(null);
        } else if (s === "failed" || s === "disconnected") {
          scheduleWhepReconnect();
        }
      },
      onMetrics: (m) => setMetrics(m),
      onError: (msg) => {
        setErrorMsg(msg);
        scheduleWhepReconnect();
      },
    });
  };

  const connectWs = (rid: string, authTok: string | null) => {
    wsRef.current?.close();
    const wsBase = cleanBase.replace(/^http/, "ws");
    const q = authTok ? `?token=${encodeURIComponent(authTok)}` : "";
    const ws = new WebSocket(`${wsBase}/ws/rooms/${rid}${q}`);
    wsRef.current = ws;

    ws.onopen = () => {
      ws.send(JSON.stringify({ type: "join", payload: { nickname: nick || "局域网观众" } }));
    };

    ws.onclose = () => {
      if (unmountedRef.current || kickedReason) return;
      wsRetryTimerRef.current = window.setTimeout(() => {
        if (!unmountedRef.current) connectWs(rid, authTok);
      }, 3000);
    };

    ws.onmessage = (ev) => {
      try {
        const msg = JSON.parse(ev.data);
        if (msg.type === "roomState") {
          setRoom(msg.payload);
          setLikeCount(msg.payload.likeCount || 0);
        } else if (msg.type === "viewerCount") {
          setRoom((prev) => (prev ? { ...prev, viewerCount: msg.payload.count } : prev));
        } else if (msg.type === "streamStatus") {
          setRoom((prev) => (prev ? { ...prev, isLive: msg.payload.isLive } : prev));
        } else if (msg.type === "chatHistory") {
          setMessages(msg.payload);
        } else if (msg.type === "chatCleared") {
          setMessages([]);
        } else if (msg.type === "reaction") {
          setLikeCount(msg.payload.totalLikes);
          spawnReactionBubble(msg.payload.emoji);
        } else if (msg.type === "kicked") {
          setKickedReason(msg.payload.reason || "你已被主播移出直播间");
          clearTimers();
          playerRef.current?.disconnect();
          ws.close();
        } else if (msg.type === "error") {
          setChatNotice(msg.payload.message);
          window.setTimeout(() => setChatNotice(null), 2600);
        } else if (msg.type === "chat") {
          const item: ChatMessage = msg.payload;
          setMessages((prev) => [...prev.slice(-100), item]);
          if (danmakuOnRef.current) {
            const dm: FloatingDanmaku = {
              id: item.id,
              text: item.isHost ? `[主播] ${item.content}` : item.content,
              color: item.isHost ? "#22d3ee" : item.color || "#ffffff",
              topPct: 10 + Math.random() * 64,
            };
            setFloating((prev) => [...prev, dm]);
            window.setTimeout(() => {
              setFloating((prev) => prev.filter((x) => x.id !== dm.id));
            }, 7600);
          }
        }
      } catch {
        // ignore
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

  const sendReaction = (emoji: string) => {
    if (wsRef.current?.readyState === WebSocket.OPEN) {
      wsRef.current.send(JSON.stringify({ type: "reaction", payload: { emoji } }));
    } else {
      spawnReactionBubble(emoji);
    }
  };

  const toggleMute = () => {
    const next = !muted;
    setMuted(next);
    if (videoRef.current) videoRef.current.muted = next;
  };

  const togglePiP = async () => {
    try {
      if (document.pictureInPictureElement) {
        await document.exitPictureInPicture();
      } else if (videoRef.current && "requestPictureInPicture" in videoRef.current) {
        await videoRef.current.requestPictureInPicture();
      }
    } catch {
      // ignore
    }
  };

  const toggleFullscreen = () => {
    if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
    else stageRef.current?.requestFullscreen?.().catch(() => {});
  };

  const canPiP = typeof document !== "undefined" && !!document.pictureInPictureEnabled;
  const chatAllowed = room?.chatEnabled ?? true;

  return (
    <div className="watch-layout">
      <div className="watch-topbar">
        <div className="watch-left">
          <button className="btn ghost sm" onClick={onBack}>
            <IconArrowLeft size={14} />
            <span>大厅</span>
          </button>
          <span className={`live-pill ${room?.isLive ? "on" : ""}`}>
            <span className="dot" />
            {room?.isLive ? "LIVE" : "待开播"}
          </span>
          <strong className="watch-title-text">{room?.title || cleanBase}</strong>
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
          {wakeLocked && <span className="pill">常亮</span>}
          <span className="pill">
            <IconUsers size={12} /> {room?.viewerCount ?? 0}
          </span>
          <span className="pill">❤️ {likeCount}</span>
        </div>
      </div>

      {room?.announcement && (
        <div className="announcement-bar">
          <IconMegaphone size={14} />
          <span>{room.announcement}</span>
        </div>
      )}

      <div className={`watch-body ${showChat ? "" : "no-chat"}`}>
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

          <div className="reaction-layer">
            {reactions.map((r) => (
              <div key={r.id} className="reaction-float" style={{ right: `${r.rightPct}%` }}>
                {r.emoji}
              </div>
            ))}
          </div>

          {kickedReason && (
            <div className="stage-overlay">
              <div className="glass-card auth-box" style={{ textAlign: "center" }}>
                <h3>{kickedReason}</h3>
                <button className="btn primary" onClick={onBack}>
                  返回大厅
                </button>
              </div>
            </div>
          )}

          {!kickedReason && needsAuth && (
            <div className="stage-overlay">
              <form className="glass-card auth-box" onSubmit={handleUnlock}>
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

          {!kickedReason && !needsAuth && (errorMsg || connState !== "connected") && (
            <div className="stage-overlay subtle">
              <div>
                {errorMsg || `状态: ${connState}`}
                {reconnectingIn !== null ? ` · ${reconnectingIn}s 后自动重连...` : ""}
              </div>
              <button
                className="btn primary sm"
                onClick={() => {
                  retryAttemptRef.current = 0;
                  connectWhep(room?.id || roomId, token);
                }}
              >
                立即重连
              </button>
            </div>
          )}

          <div className="stage-controls">
            <div className="reaction-bar">
              {REACTIONS.map((emoji) => (
                <button
                  key={emoji}
                  type="button"
                  className="reaction-btn"
                  onClick={() => sendReaction(emoji)}
                  title="互动点赞"
                >
                  {emoji}
                </button>
              ))}
            </div>
            <div className="badge-group">
              <button className="btn ghost sm" onClick={toggleMute}>
                <IconVolume muted={muted} size={14} />
                <span>{muted ? "开声" : "静音"}</span>
              </button>
              <button className="btn ghost sm" onClick={() => setDanmakuOn((v) => !v)}>
                弹幕 {danmakuOn ? "开" : "关"}
              </button>
              <button className="btn ghost sm" onClick={() => setShowChat((v) => !v)}>
                <IconChat size={14} />
                <span>{showChat ? "收起" : "聊天"}</span>
              </button>
              {canPiP && (
                <button className="btn ghost sm" onClick={togglePiP}>
                  <IconPiP size={14} />
                </button>
              )}
              <button className="btn ghost sm" onClick={toggleFullscreen}>
                <IconFullscreen size={14} />
              </button>
            </div>
          </div>
        </div>

        {showChat && (
          <aside className="chat-sidebar">
            <div className="chat-top">
              <span>实时弹幕</span>
              <input
                className="input nick-input"
                value={nick}
                onChange={(e) => setNick(e.target.value)}
                onBlur={() => {
                  if (wsRef.current?.readyState === WebSocket.OPEN) {
                    wsRef.current.send(
                      JSON.stringify({ type: "join", payload: { nickname: nick || "局域网观众" } })
                    );
                  }
                }}
                placeholder="昵称"
              />
            </div>

            {chatNotice && <div className="chat-notice">{chatNotice}</div>}

            <div className="chat-messages">
              {messages.map((m) => (
                <div key={m.id} className="chat-line">
                  {m.isHost && <span className="host-badge">主播</span>}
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
                disabled={!chatAllowed}
                placeholder={
                  !chatAllowed
                    ? "主播已关闭弹幕"
                    : room?.slowModeSecs
                    ? `慢速模式 (${room.slowModeSecs}s)...`
                    : "发送弹幕..."
                }
                value={draft}
                onChange={(e) => setDraft(e.target.value)}
              />
              <button className="btn primary sm" type="submit" disabled={!chatAllowed}>
                发送
              </button>
            </form>
          </aside>
        )}
      </div>
    </div>
  );
}
