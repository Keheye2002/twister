import type { PlaybackMetrics } from "../types";

export interface WhepCallbacks {
  onStream: (stream: MediaStream) => void;
  onStateChange: (state: string) => void;
  onMetrics?: (metrics: PlaybackMetrics) => void;
  onError?: (message: string) => void;
}

export class WhepPlayer {
  private pc: RTCPeerConnection | null = null;
  private resourceUrl: string | null = null;
  private statsTimer: number | null = null;
  private lastBytes = 0;
  private lastStatsTs = 0;

  async connect(whepUrl: string, token: string | null, callbacks: WhepCallbacks): Promise<void> {
    this.disconnect();

    const pc = new RTCPeerConnection({ iceServers: [] });
    this.pc = pc;

    pc.addTransceiver("video", { direction: "recvonly" });
    pc.addTransceiver("audio", { direction: "recvonly" });

    pc.ontrack = (event) => {
      if (event.streams && event.streams[0]) {
        callbacks.onStream(event.streams[0]);
      }
    };

    pc.onconnectionstatechange = () => {
      callbacks.onStateChange(pc.connectionState);
    };

    try {
      const offer = await pc.createOffer();
      await pc.setLocalDescription(offer);
      await waitIceGathering(pc, 400);
      const localSdp = pc.localDescription?.sdp || offer.sdp;

      const url = new URL(whepUrl);
      if (token) {
        url.searchParams.set("token", token);
      }

      const headers: Record<string, string> = {
        "Content-Type": "application/sdp",
      };
      if (token) {
        headers["Authorization"] = `Bearer ${token}`;
      }

      const res = await fetch(url.toString(), {
        method: "POST",
        headers,
        body: localSdp,
      });

      if (!res.ok) {
        const text = await res.text();
        throw new Error(`HTTP ${res.status}: ${text || "WHEP 握手失败"}`);
      }

      const location = res.headers.get("Location");
      if (location) {
        this.resourceUrl = new URL(location, url.origin).toString();
      }

      const answerSdp = await res.text();
      await pc.setRemoteDescription({ type: "answer", sdp: answerSdp });

      if (callbacks.onMetrics) {
        this.startStatsLoop(pc, callbacks.onMetrics);
      }
    } catch (err) {
      const msg = err instanceof Error ? err.message : String(err);
      callbacks.onError?.(msg);
      this.disconnect();
    }
  }

  private startStatsLoop(pc: RTCPeerConnection, onMetrics: (m: PlaybackMetrics) => void) {
    this.lastBytes = 0;
    this.lastStatsTs = performance.now();

    this.statsTimer = window.setInterval(async () => {
      if (pc.connectionState === "closed") return;
      try {
        const report = await pc.getStats();
        let bytes = 0;
        let width = 0;
        let height = 0;
        let fps = 0;
        let rttMs: number | null = null;

        report.forEach((stat) => {
          if (stat.type === "inbound-rtp" && stat.kind === "video") {
            bytes += stat.bytesReceived || 0;
            width = stat.frameWidth || width;
            height = stat.frameHeight || height;
            fps = Math.round(stat.framesPerSecond || 0);
          }
          if (stat.type === "candidate-pair" && stat.state === "succeeded") {
            if (typeof stat.currentRoundTripTime === "number") {
              rttMs = Math.round(stat.currentRoundTripTime * 1000);
            }
          }
        });

        const now = performance.now();
        const elapsedSec = Math.max((now - this.lastStatsTs) / 1000, 0.2);
        const bitrateKbps = Math.round(((bytes - this.lastBytes) * 8) / elapsedSec / 1000);
        this.lastBytes = bytes;
        this.lastStatsTs = now;

        onMetrics({
          connectionState: pc.connectionState,
          width,
          height,
          fps,
          bitrateKbps: Math.max(0, bitrateKbps),
          rttMs,
        });
      } catch {
        // ignore transient stats errors
      }
    }, 1000);
  }

  disconnect(): void {
    if (this.statsTimer !== null) {
      window.clearInterval(this.statsTimer);
      this.statsTimer = null;
    }
    if (this.resourceUrl) {
      const target = this.resourceUrl;
      this.resourceUrl = null;
      fetch(target, { method: "DELETE" }).catch(() => {});
    }
    if (this.pc) {
      try {
        this.pc.close();
      } catch {
        // ignore
      }
      this.pc = null;
    }
  }
}

function waitIceGathering(pc: RTCPeerConnection, timeoutMs: number): Promise<void> {
  if (pc.iceGatheringState === "complete") {
    return Promise.resolve();
  }
  return new Promise((resolve) => {
    const timer = window.setTimeout(() => {
      pc.removeEventListener("icegatheringstatechange", onChange);
      resolve();
    }, timeoutMs);
    const onChange = () => {
      if (pc.iceGatheringState === "complete") {
        window.clearTimeout(timer);
        pc.removeEventListener("icegatheringstatechange", onChange);
        resolve();
      }
    };
    pc.addEventListener("icegatheringstatechange", onChange);
  });
}
