# Twister 🌀

> 基于 **Rust + Tauri v2** 构建的高性能、极低占用、跨端局域网超低延迟直播软件。  
> **任意桌面电脑打开即一键当服务端，全平台（Windows / macOS / Linux / Android / iOS + 任意浏览器）自动发现、扫码即看。**

## 核心特性

- **纯 Rust 零转码 WebRTC SFU (`twister-core`)**：基于 `webrtc-rs` + `axum` + `tokio`，服务器端只做 RTP 零拷贝转发，不做转码，无 GC 停顿，常驻内存占用极低。
- **任意桌面一键开服**：无需部署独立服务器或 Docker，桌面端内嵌完整服务端与 mDNS 广播，点「一键开服并开始直播」即可开播。
- **双路径推流**：
  - **内置硬件加速桌面采集 (`twister-capture`)**：自动优先启用 `h264_videotoolbox` (macOS) / `h264_nvenc` & `h264_qsv` & `h264_mf` (Windows) / `h264_vaapi` (Linux)，毫秒级回环 RTP 推入进程内 SFU。
  - **标准 WHIP 推流接口**：原生兼容 OBS Studio（自定义 WHIP）及浏览器推流。
- **全五端 + 零安装网页观看**：
  - **Tauri v2 统一客户端**（Windows / macOS / Linux / Android / iOS）：内置 Rust mDNS 局域网自动发现大厅、WHEP 低延迟播放、实时弹幕/聊天、延迟/码率/帧率监控。
  - **嵌入式免装 Web 播放页**：服务端二进制内置响应式 HTML5 播放器，手机扫一眼二维码即可直接通过浏览器看直播、发弹幕。
- **独立无头 CLI (`twister-server`)**：可单文件部署在 Linux / NAS / 树莓派上，启动后终端直接打印局域网二维码。

## 仓库结构

```text
twister/
├── Cargo.toml                     # Rust Workspace
├── docs/ROADMAP.md                # 分阶段开发规划 (v0.1 ~ v1.0)
├── docs/ARCHITECTURE.md           # 系统架构、协议与移动端打包说明
├── crates/
│   ├── twister-protocol/          # 共享协议模型（房间、信令、弹幕、mDNS、采集配置）
│   ├── twister-core/              # Rust WebRTC SFU (WHIP/WHEP + 本地RTP)、Axum、WebSocket、mDNS、嵌入式 Web 播放器
│   ├── twister-capture/           # 跨平台桌面采集与硬件编码推流（macOS / Windows / Linux + 测试信号源）
│   └── twister-server/            # 独立无头命令行服务端（含终端二维码）
├── apps/
│   └── twister-app/               # Tauri v2 五端统一应用（React + TypeScript + Vite）
└── .github/workflows/ci.yml       # 跨平台自动化检查与构建工作流
```

## 快速开始

### 前置依赖
- Rust (`stable`, 推荐 1.80+)
- Node.js 20+ & `pnpm`（运行桌面/移动端 Tauri UI 时需要）
- `ffmpeg`（使用内置桌面屏幕采集时需要；如仅使用 OBS WHIP 推流则无需安装）
  - macOS: `brew install ffmpeg`
  - Windows: `winget install Gyan.FFmpeg`
  - Linux: `sudo apt install ffmpeg`

### 1. 运行无头服务端快速体验（无需前端构建）

```bash
# 使用内置 60fps 测试信号源快速验证局域网直播与手机扫码观看
cargo run -p twister-server -- --capture-test --title "我的局域网测试直播"

# 查看本机可用的屏幕采集源
cargo run -p twister-server -- --list-sources

# 直接采集桌面屏幕（例如 macOS 屏幕索引 1，Windows 使用 desktop）
cargo run -p twister-server -- --capture-screen 1 --fps 60 --bitrate 8000
```

启动后终端会打印**局域网观看地址**与**二维码**，同一 Wi-Fi 下的手机扫码即可直接观看并发送弹幕。

### 2. 运行 Tauri v2 桌面端应用（一键开服 + 局域网大厅 + 观看室）

```bash
cd apps/twister-app
pnpm install
pnpm tauri dev
```

### 3. 编译移动端（Android / iOS 观看端 + mDNS 自动发现）

```bash
cd apps/twister-app
# Android
pnpm tauri android init
pnpm tauri android build

# iOS (需 macOS + Xcode)
pnpm tauri ios init
pnpm tauri ios build
```

> 移动端本地网络与 mDNS 权限配置详见 [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)。

### 4. 运行测试

```bash
cargo test --workspace
```
