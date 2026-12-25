import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  AudioDeviceInfo,
  CaptureSourceInfo,
  DiscoveredHost,
  PlatformCapabilities,
  ServerStatus,
  StartHostRequest,
} from "../types";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export async function getPlatformCapabilities(): Promise<PlatformCapabilities> {
  if (!isTauriRuntime()) {
    return {
      isDesktop: false,
      os: "web",
      hasFfmpeg: false,
      hasNativeCapture: false,
      hostname: window.location.hostname || "browser",
      lanIps: [],
    };
  }
  return invoke<PlatformCapabilities>("get_platform_capabilities");
}

export async function getDiscoveredHosts(): Promise<DiscoveredHost[]> {
  if (!isTauriRuntime()) return [];
  return invoke<DiscoveredHost[]>("get_discovered_hosts");
}

export async function refreshLanDiscovery(): Promise<DiscoveredHost[]> {
  if (!isTauriRuntime()) return [];
  return invoke<DiscoveredHost[]>("refresh_lan_discovery");
}

export async function onLanHostsUpdated(
  cb: (hosts: DiscoveredHost[]) => void
): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return () => {};
  return listen<DiscoveredHost[]>("lan-hosts-updated", (event) => {
    cb(event.payload);
  });
}

export async function onHostStopped(cb: () => void): Promise<UnlistenFn> {
  if (!isTauriRuntime()) return () => {};
  return listen("host-stopped", () => cb());
}

export async function listCaptureSources(): Promise<CaptureSourceInfo[]> {
  if (!isTauriRuntime()) return [];
  return invoke<CaptureSourceInfo[]>("list_capture_sources");
}

export async function listAudioDevices(): Promise<AudioDeviceInfo[]> {
  if (!isTauriRuntime()) return [];
  return invoke<AudioDeviceInfo[]>("list_audio_devices");
}

export async function startHosting(req: StartHostRequest): Promise<ServerStatus> {
  return invoke<ServerStatus>("start_hosting", { req });
}

export async function stopHosting(): Promise<void> {
  return invoke<void>("stop_hosting");
}

export async function getHostStatus(): Promise<ServerStatus | null> {
  if (!isTauriRuntime()) return null;
  return invoke<ServerStatus | null>("get_host_status");
}

export async function getCaptureLogs(): Promise<string[]> {
  if (!isTauriRuntime()) return [];
  return invoke<string[]>("get_capture_logs");
}

export async function generateQrSvg(content: string): Promise<string> {
  if (!isTauriRuntime()) return "";
  return invoke<string>("generate_qr_svg", { content });
}
