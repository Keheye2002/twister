import { useEffect, useState } from "react";
import type { DiscoveredHost, SavedHost } from "../types";
import {
  IconBroadcast,
  IconLock,
  IconRadar,
  IconRefresh,
  IconShield,
  IconStar,
  IconUsers,
} from "./Icons";

const SAVED_HOSTS_KEY = "twister.savedHosts.v1";

function loadSavedHosts(): SavedHost[] {
  try {
    const raw = localStorage.getItem(SAVED_HOSTS_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed : [];
  } catch {
    return [];
  }
}

function persistSavedHosts(list: SavedHost[]) {
  try {
    localStorage.setItem(SAVED_HOSTS_KEY, JSON.stringify(list.slice(0, 12)));
  } catch {
    // ignore storage quota errors
  }
}

interface LobbyViewProps {
  hosts: DiscoveredHost[];
  onRefresh: () => void;
  onJoinUrl: (baseUrl: string, roomId?: string) => void;
  canHost: boolean;
  onOpenHost: () => void;
}

export function LobbyView({
  hosts,
  onRefresh,
  onJoinUrl,
  canHost,
  onOpenHost,
}: LobbyViewProps) {
  const [manualAddr, setManualAddr] = useState("");
  const [savedHosts, setSavedHosts] = useState<SavedHost[]>(() => loadSavedHosts());
  const [refreshing, setRefreshing] = useState(false);

  useEffect(() => {
    persistSavedHosts(savedHosts);
  }, [savedHosts]);

  const recordAndJoin = (baseUrl: string, roomId = "live", label?: string) => {
    const clean = baseUrl.replace(/\/$/, "");
    setSavedHosts((prev) => {
      const existing = prev.find((h) => h.baseUrl === clean);
      const updated: SavedHost = {
        baseUrl: clean,
        roomId,
        label: label || existing?.label || clean.replace(/^https?:\/\//, ""),
        starred: existing?.starred ?? false,
        lastUsedMs: Date.now(),
      };
      const rest = prev.filter((h) => h.baseUrl !== clean);
      return [updated, ...rest].sort(
        (a, b) => Number(b.starred) - Number(a.starred) || b.lastUsedMs - a.lastUsedMs
      );
    });
    onJoinUrl(clean, roomId);
  };

  const toggleStar = (baseUrl: string, e: React.MouseEvent) => {
    e.stopPropagation();
    setSavedHosts((prev) =>
      prev
        .map((h) => (h.baseUrl === baseUrl ? { ...h, starred: !h.starred } : h))
        .sort((a, b) => Number(b.starred) - Number(a.starred) || b.lastUsedMs - a.lastUsedMs)
    );
  };

  const removeSaved = (baseUrl: string, e: React.MouseEvent) => {
    e.stopPropagation();
    setSavedHosts((prev) => prev.filter((h) => h.baseUrl !== baseUrl));
  };

  const handleManualSubmit = (e: React.FormEvent) => {
    e.preventDefault();
    const raw = manualAddr.trim();
    if (!raw) return;
    let normalized = raw;
    if (!normalized.startsWith("http://") && !normalized.startsWith("https://")) {
      normalized = `http://${normalized}`;
    }
    if (!/:\d+(\/|$)/.test(normalized.replace(/^https?:\/\//, ""))) {
      normalized = `${normalized.replace(/\/$/, "")}:17890`;
    }
    recordAndJoin(normalized.replace(/\/$/, ""), "live");
  };

  const handleRefresh = () => {
    setRefreshing(true);
    onRefresh();
    window.setTimeout(() => setRefreshing(false), 500);
  };

  return (
    <div className="page">
      <div className="hero-banner">
        <div className="hero-content">
          <div className="hero-eyebrow">
            <IconRadar size={14} />
            <span>mDNS + UDP 局域网双引擎自动发现</span>
          </div>
          <h1 className="page-title">局域网超低延迟直播大厅</h1>
          <p className="page-sub">
            同一 Wi-Fi / 局域网零公网直连，纯 Rust 零转码转发，毫秒级画质同步。
          </p>
        </div>
        <div className="hero-actions">
          <button className="btn ghost" disabled={refreshing} onClick={handleRefresh}>
            <IconRefresh size={15} className={refreshing ? "spin" : ""} />
            <span>{refreshing ? "探测中" : "刷新发现"}</span>
          </button>
          {canHost && (
            <button className="btn primary glow" onClick={onOpenHost}>
              <IconBroadcast size={15} />
              <span>进入主播导播台</span>
            </button>
          )}
        </div>
      </div>

      <form className="glass-card join-bar" onSubmit={handleManualSubmit}>
        <input
          className="input flex-1"
          placeholder="输入局域网主机地址直连，例如 192.168.1.100:17890 或 https://..."
          value={manualAddr}
          onChange={(e) => setManualAddr(e.target.value)}
        />
        <button className="btn primary" type="submit">
          直连进入
        </button>
      </form>

      <div className="section-header">
        <h2>在线直播间 ({hosts.length})</h2>
        <span className="pill">_twister._tcp · UDP 17891</span>
      </div>

      {hosts.length === 0 ? (
        <div className="glass-card empty-state">
          <div className="radar-pulse-ring">
            <IconRadar size={28} />
          </div>
          <h3>正在扫描局域网内的 Twister 直播间</h3>
          <p>
            在任意一台同局域网电脑打开 Twister 点击「一键开服开播」，或终端运行{" "}
            <code>twister-server</code>，直播间将自动出现在这里。
          </p>
        </div>
      ) : (
        <div className="host-grid">
          {hosts.map((host) => (
            <div
              key={`${host.ip}:${host.port}`}
              className="glass-card stream-card"
              onClick={() => recordAndJoin(host.baseUrl, host.roomId, host.roomTitle)}
            >
              <div className="stream-card-thumb">
                <div className="stream-thumb-badges">
                  <span className={`live-pill ${host.isLive ? "on" : ""}`}>
                    <span className="dot" />
                    {host.isLive ? "LIVE" : "待推流"}
                  </span>
                  <div className="badge-group">
                    {host.scheme === "https" && (
                      <span className="pill ok">
                        <IconShield size={11} />
                        HTTPS
                      </span>
                    )}
                    {host.hasPassword && (
                      <span className="pill">
                        <IconLock size={11} />
                      </span>
                    )}
                  </div>
                </div>
                <div className="stream-thumb-center">
                  <IconBroadcast size={30} />
                </div>
                <div className="stream-thumb-footer">
                  <span className="pill dark">
                    <IconUsers size={12} />
                    {host.viewerCount}
                  </span>
                  {host.source && (
                    <span className="pill dark">{host.source.toUpperCase()}</span>
                  )}
                </div>
              </div>
              <div className="stream-card-body">
                <h3 className="host-title">{host.roomTitle}</h3>
                <div className="host-meta">
                  <span>{host.hostName}</span>
                  <span className="mono-dim">
                    {host.ip}:{host.port}
                  </span>
                </div>
              </div>
            </div>
          ))}
        </div>
      )}

      {savedHosts.length > 0 && (
        <>
          <div className="section-header" style={{ marginTop: 10 }}>
            <h2>收藏与最近访问 ({savedHosts.length})</h2>
            <span className="muted">跨子网或路由器屏蔽组播时可一键回连</span>
          </div>
          <div className="saved-grid">
            {savedHosts.map((item) => (
              <div
                key={item.baseUrl}
                className="glass-card saved-card"
                onClick={() => recordAndJoin(item.baseUrl, item.roomId, item.label)}
              >
                <div className="saved-card-main">
                  <strong className="saved-label">{item.label}</strong>
                  <span className="mono-dim">{item.baseUrl}</span>
                </div>
                <div className="saved-actions">
                  <button
                    className={`icon-btn ${item.starred ? "starred" : ""}`}
                    title={item.starred ? "取消收藏" : "置顶收藏"}
                    onClick={(e) => toggleStar(item.baseUrl, e)}
                  >
                    <IconStar filled={item.starred} size={14} />
                  </button>
                  <button
                    className="icon-btn"
                    title="移除"
                    onClick={(e) => removeSaved(item.baseUrl, e)}
                  >
                    ×
                  </button>
                </div>
              </div>
            ))}
          </div>
        </>
      )}
    </div>
  );
}
