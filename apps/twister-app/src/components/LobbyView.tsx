import { useEffect, useState } from "react";
import type { DiscoveredHost, SavedHost } from "../types";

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
      return [updated, ...rest].sort((a, b) => Number(b.starred) - Number(a.starred) || b.lastUsedMs - a.lastUsedMs);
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
    window.setTimeout(() => setRefreshing(false), 450);
  };

  return (
    <div className="page">
      <div className="hero-bar">
        <div>
          <h1 className="page-title">局域网直播大厅</h1>
          <p className="page-sub">
            双引擎发现（mDNS + UDP 局域网广播），自动适配企业/家庭路由器，毫秒级低延迟观看。
          </p>
        </div>
        <div className="hero-actions">
          <button className="btn" disabled={refreshing} onClick={handleRefresh}>
            {refreshing ? "探测中..." : "主动刷新"}
          </button>
          {canHost && (
            <button className="btn primary" onClick={onOpenHost}>
              一键开服开播
            </button>
          )}
        </div>
      </div>

      <form className="card join-bar" onSubmit={handleManualSubmit}>
        <input
          className="input flex-1"
          placeholder="手动直连主机，例如 192.168.1.100:17890 或 https://192.168.1.100:17890"
          value={manualAddr}
          onChange={(e) => setManualAddr(e.target.value)}
        />
        <button className="btn primary" type="submit">
          直连观看
        </button>
      </form>

      <div className="section-header">
        <h2>局域网自动发现 ({hosts.length})</h2>
        <span className="pill">mDNS + UDP:17891</span>
      </div>

      {hosts.length === 0 ? (
        <div className="card empty-state">
          <div className="empty-icon">📡</div>
          <h3>正在扫描局域网中的 Twister 直播间...</h3>
          <p>
            在任意一台同局域网电脑上点击「一键开服开播」，或运行 <code>twister-server</code>，
            房间将通过 mDNS 或 UDP 广播自动出现在这里。
          </p>
        </div>
      ) : (
        <div className="host-grid">
          {hosts.map((host) => (
            <div
              key={`${host.ip}:${host.port}`}
              className="card host-card"
              onClick={() => recordAndJoin(host.baseUrl, host.roomId, host.roomTitle)}
            >
              <div className="host-card-top">
                <span className={`live-pill ${host.isLive ? "on" : ""}`}>
                  <span className="dot" />
                  {host.isLive ? "直播中" : "待推流"}
                </span>
                <div style={{ display: "flex", gap: 6 }}>
                  {host.scheme === "https" && <span className="pill ok">HTTPS</span>}
                  {host.source && <span className="pill">{host.source.toUpperCase()}</span>}
                  {host.hasPassword && <span className="pill">🔒</span>}
                </div>
              </div>
              <h3 className="host-title">{host.roomTitle}</h3>
              <div className="host-meta">
                <span>主机：{host.hostName}</span>
                <span>
                  {host.ip}:{host.port}
                </span>
              </div>
              <div className="host-card-bottom">
                <span className="muted">{host.viewerCount} 人在线</span>
                <button className="btn primary sm">进入观看</button>
              </div>
            </div>
          ))}
        </div>
      )}

      {savedHosts.length > 0 && (
        <>
          <div className="section-header" style={{ marginTop: 8 }}>
            <h2>收藏与最近访问 ({savedHosts.length})</h2>
            <span className="muted">跨网段或组播受限时可一键直连</span>
          </div>
          <div className="host-grid">
            {savedHosts.map((item) => (
              <div
                key={item.baseUrl}
                className="card host-card"
                onClick={() => recordAndJoin(item.baseUrl, item.roomId, item.label)}
              >
                <div className="host-card-top">
                  <strong style={{ fontSize: 15 }}>{item.label}</strong>
                  <div style={{ display: "flex", gap: 6 }}>
                    <button
                      className="btn sm"
                      style={{ padding: "2px 8px" }}
                      title={item.starred ? "取消收藏" : "置顶收藏"}
                      onClick={(e) => toggleStar(item.baseUrl, e)}
                    >
                      {item.starred ? "★" : "☆"}
                    </button>
                    <button
                      className="btn sm"
                      style={{ padding: "2px 8px" }}
                      title="删除记录"
                      onClick={(e) => removeSaved(item.baseUrl, e)}
                    >
                      ×
                    </button>
                  </div>
                </div>
                <div className="mono">{item.baseUrl}</div>
              </div>
            ))}
          </div>
        </>
      )}
    </div>
  );
}
