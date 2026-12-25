# Twister 系统架构与跨端开发指南

## 1. 架构总览

Twister 的核心设计原则是 **“单机极轻服务端 + 零转码转发 + 全端统一协议”**：

```text
                       ┌─────────────────────────────────────────────┐
                       │          Twister Host (任意桌面电脑)         │
                       │                                             │
  桌面屏幕/窗口/测试源 ──▶ twister-capture (FFmpeg 硬编 H.264 + Opus) │
                       │         │ (127.0.0.1 UDP RTP 零拷贝回环)    │
  OBS / 浏览器 ────────┼─────────┼───▶ POST /api/rooms/live/whip     │
                       │         ▼                                   │
                       │   twister-core::sfu (Pure Rust WebRTC SFU)  │
                       │         ├── POST /api/rooms/live/whep       │
                       │         ├── GET  /ws/rooms/live (弹幕/状态)  │
                       │         ├── GET  / (内置免装 Web 播放页)     │
                       │         └── mDNS _twister._tcp.local 广播    │
                       └──────────────────┬──────────────────────────┘
                                          │ 局域网 UDP/HTTP/WS (100~300ms)
          ┌───────────────────────────────┼───────────────────────────────┐
          ▼                               ▼                               ▼
  Windows / macOS / Linux           Android / iOS                   任意设备浏览器
   (Tauri v2 原生应用)            (Tauri v2 原生应用)             (扫码即看，零安装)
```

## 2. 核心设计取舍

### 为什么选纯 Rust `webrtc-rs` SFU 而不是服务端转码？
- **极低 CPU / 内存占用**：服务端不解码也不编码任何视频帧，只将已编码的 H.264 / Opus RTP 包分发给所有订阅者（`TrackLocalStaticRTP`）。
- **无外部依赖**：与外部 MediaMTX/SRS 进程解耦，整个 SFU 编译进一个 Rust crate，桌面端一键开播时在进程内直接启停，不会残留孤儿进程。

### 为什么用 WHIP + WHEP + 本地回环 RTP？
- **桌面采集不依赖 WebView 的 `getDisplayMedia`**：macOS WKWebView 和 Linux WebKitGTK 对 `getDisplayMedia` 支持不完善；通过 `twister-capture` 走操作系统原生采集 + 硬件编码输出 RTP 到本机回环端口，稳定且低延迟。
- **对外全部标准 WebRTC (WHIP/WHEP)**：OBS Studio 原生支持 WHIP 推流，所有现代浏览器与 Tauri WebView 原生支持 WHEP 播放，无需任何私有播放器 SDK。
- **局域网直连 ICE 策略**：关闭公网 STUN 依赖，自动过滤 Docker/VPN/虚拟网卡，保留真实局域网 IPv4 与回环候选地址，ICE 收集在 20ms 内完成。

## 3. 移动端（Android / iOS）本地网络配置

执行 `pnpm tauri android init` 或 `pnpm tauri ios init` 后，需要确保以下系统权限以保证局域网 mDNS 发现和局域网 HTTP/WebRTC 连接正常：

### Android (`src-tauri/gen/android/app/src/main/AndroidManifest.xml`)
```xml
<uses-permission android:name="android.permission.INTERNET" />
<uses-permission android:name="android.permission.ACCESS_WIFI_STATE" />
<uses-permission android:name="android.permission.CHANGE_WIFI_MULTICAST_STATE" />
<uses-permission android:name="android.permission.ACCESS_NETWORK_STATE" />
```
并在 `<application>` 节点启用 `android:usesCleartextTraffic="true"` 以允许局域网纯 HTTP 连接。

### iOS (`src-tauri/gen/apple/twister-app_iOS/Info.plist`)
```xml
<key>NSLocalNetworkUsageDescription</key>
<string>Twister 需要访问局域网以自动发现并观看同一网络中的直播间。</string>
<key>NSBonjourServices</key>
<array>
    <string>_twister._tcp</string>
</array>
<key>NSAppTransportSecurity</key>
<dict>
    <key>NSAllowsLocalNetworking</key>
    <true/>
</dict>
```

## 4. 后续迭代路线图

- **v0.2**：桌面端零依赖原生 Rust 屏幕采集（ScreenCaptureKit / DXGI / PipeWire）与系统音频采集，摆脱外部 FFmpeg 依赖。
- **v0.3**：局域网自签名 TLS 证书支持（可选 HTTPS 模式，解决部分 iOS Safari 浏览器对非安全上下文的限制）与服务器端零拷贝 MP4 录像。
- **v0.4**：多房间/多机位导播台、移动端推流支持（Android MediaProjection + iOS ReplayKit）。
