import { useEffect, useState } from "react";
import { HostStudio } from "./components/HostStudio";
import { IconBroadcast, IconRadar, TwisterLogo } from "./components/Icons";
import { LobbyView } from "./components/LobbyView";
import { WatchView } from "./components/WatchView";
import {
  getDiscoveredHosts,
  getHostStatus,
  getPlatformCapabilities,
  onHostStopped,
  onLanHostsUpdated,
  refreshLanDiscovery,
} from "./lib/tauri";
import type { DiscoveredHost, PlatformCapabilities } from "./types";

type ActiveTab = "lobby" | "host" | "watch";

export function App() {
  const [tab, setTab] = useState<ActiveTab>("lobby");
  const [caps, setCaps] = useState<PlatformCapabilities>({
    isDesktop: true,
    os: "unknown",
    hasFfmpeg: true,
    hasNativeCapture: false,
    hostname: "twister",
    lanIps: [],
  });
  const [hosts, setHosts] = useState<DiscoveredHost[]>([]);
  const [isHostingLive, setIsHostingLive] = useState(false);
  const [watchTarget, setWatchTarget] = useState<{ baseUrl: string; roomId: string } | null>(
    null
  );

  useEffect(() => {
    getPlatformCapabilities().then(setCaps);
    getDiscoveredHosts().then(setHosts);
    getHostStatus().then((st) => setIsHostingLive(!!st?.running));

    let unlistenHosts: (() => void) | null = null;
    let unlistenStop: (() => void) | null = null;
    onLanHostsUpdated((list) => setHosts(list)).then((fn) => {
      unlistenHosts = fn;
    });
    onHostStopped(() => setIsHostingLive(false)).then((fn) => {
      unlistenStop = fn;
    });

    return () => {
      unlistenHosts?.();
      unlistenStop?.();
    };
  }, []);

  const openWatch = (baseUrl: string, roomId = "live") => {
    setWatchTarget({ baseUrl, roomId });
    setTab("watch");
  };

  return (
    <div className="app-shell">
      {tab !== "watch" && (
        <header className="top-nav">
          <div className="brand" onClick={() => setTab("lobby")}>
            <TwisterLogo size={28} />
            <div className="brand-text">
              <span className="brand-name">Twister</span>
              <span className="brand-tag">LAN STUDIO</span>
            </div>
          </div>

          <nav className="nav-tabs">
            <button
              className={`nav-tab ${tab === "lobby" ? "active" : ""}`}
              onClick={() => setTab("lobby")}
            >
              <IconRadar size={15} />
              <span>局域网大厅</span>
              {hosts.length > 0 && <span className="tab-count">{hosts.length}</span>}
            </button>
            {caps.isDesktop && (
              <button
                className={`nav-tab ${tab === "host" ? "active" : ""}`}
                onClick={() => setTab("host")}
              >
                <IconBroadcast size={15} />
                <span>主播导播台</span>
                {isHostingLive && <span className="live-dot-mini" />}
              </button>
            )}
          </nav>

          <div className="nav-right">
            {isHostingLive && tab !== "host" && (
              <button className="live-chip-btn" onClick={() => setTab("host")}>
                <span className="dot" />
                正在直播中
              </button>
            )}
            <span className="pill os-pill">{caps.os}</span>
          </div>
        </header>
      )}

      <main className="main-area">
        {tab === "lobby" && (
          <LobbyView
            hosts={hosts}
            onRefresh={() => refreshLanDiscovery().then(setHosts)}
            onJoinUrl={openWatch}
            canHost={caps.isDesktop}
            onOpenHost={() => setTab("host")}
          />
        )}

        {tab === "host" && (
          <HostStudio
            caps={caps}
            onWatchSelf={openWatch}
            onHostingStateChange={setIsHostingLive}
          />
        )}

        {tab === "watch" && watchTarget && (
          <WatchView
            baseUrl={watchTarget.baseUrl}
            roomId={watchTarget.roomId}
            onBack={() => setTab("lobby")}
          />
        )}
      </main>
    </div>
  );
}

export default App;
