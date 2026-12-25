import { useEffect, useState } from "react";
import { HostStudio } from "./components/HostStudio";
import { LobbyView } from "./components/LobbyView";
import { WatchView } from "./components/WatchView";
import {
  getDiscoveredHosts,
  getPlatformCapabilities,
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
  const [watchTarget, setWatchTarget] = useState<{ baseUrl: string; roomId: string } | null>(
    null
  );

  useEffect(() => {
    getPlatformCapabilities().then(setCaps);
    getDiscoveredHosts().then(setHosts);

    let unlisten: (() => void) | null = null;
    onLanHostsUpdated((list) => setHosts(list)).then((fn) => {
      unlisten = fn;
    });

    return () => {
      unlisten?.();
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
            <span className="brand-logo">🌀</span>
            <span>Twister</span>
            <span className="version-tag">LAN Live · Rust</span>
          </div>

          <nav className="nav-tabs">
            <button
              className={`nav-tab ${tab === "lobby" ? "active" : ""}`}
              onClick={() => setTab("lobby")}
            >
              局域网大厅 ({hosts.length})
            </button>
            {caps.isDesktop && (
              <button
                className={`nav-tab ${tab === "host" ? "active" : ""}`}
                onClick={() => setTab("host")}
              >
                一键开播
              </button>
            )}
          </nav>

          <div className="nav-right">
            <span className="pill">{caps.os}</span>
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
          <HostStudio caps={caps} onWatchSelf={openWatch} />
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
