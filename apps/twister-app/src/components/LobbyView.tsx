import { useState } from "react";
import type { DiscoveredHost } from "../types";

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
    onJoinUrl(normalized.replace(/\/$/, ""), "live");
  };

  return (
    <div className="page">
      <div className="hero-bar">
        <div>
          <h1 className="page-title">局域网直播大厅</h1>
          <p className="page-sub">
            通过 mDNS 自动发现同一局域网下的 Twister 直播间，无需公网与第三方服务器，毫秒级超低延迟观看。
          </p>
        </div>
        <div className="hero-actions">
          <button className="btn" onClick={onRefresh}>
            刷新列表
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
          placeholder="手动连接局域网主机，例如 192.168.1.100:17890 或 http://192.168.1.100:17890"
          value={manualAddr}
          onChange={(e) => setManualAddr(e.target.value)}
        />
        <button className="btn primary" type="submit">
          直连观看
        </button>
      </form>

      <div className="section-header">
        <h2>局域网自动发现 ({hosts.length})</h2>
        <span className="pill">_twister._tcp.local</span>
      </div>

      {hosts.length === 0 ? (
        <div className="card empty-state">
          <div className="empty-icon">📡</div>
          <h3>正在扫描局域网中的 Twister 直播间...</h3>
          <p>
            在任意一台同局域网电脑上点击「一键开服开播」，或运行 <code>twister-server</code>，
            房间将自动出现在这里。
          </p>
        </div>
      ) : (
        <div className="host-grid">
          {hosts.map((host) => (
            <div
              key={host.instanceName}
              className="card host-card"
              onClick={() => onJoinUrl(host.baseUrl, host.roomId)}
            >
              <div className="host-card-top">
                <span className={`live-pill ${host.isLive ? "on" : ""}`}>
                  <span className="dot" />
                  {host.isLive ? "直播中" : "待推流"}
                </span>
                {host.hasPassword && <span className="pill">🔒 密码房</span>}
              </div>
              <h3 className="host-title">{host.roomTitle}</h3>
              <div className="host-meta">
                <span>主机：{host.hostName}</span>
                <span>{host.ip}:{host.port}</span>
              </div>
              <div className="host-card-bottom">
                <span className="muted">{host.viewerCount} 人在线</span>
                <button className="btn primary sm">进入观看</button>
              </div>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
