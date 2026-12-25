# Twister v1.0 🌀

> 基于 **Rust + Tauri v2** 构建的高性能、极低占用、跨端局域网超低延迟直播软件。  
> **任意桌面电脑打开一键当服务端，全五端（Windows / macOS / Linux / Android / iOS）+ 任意浏览器扫码即看。**

## 核心特性

- **极致轻量的纯 Rust 零转码 WebRTC SFU (`twister-core`)**：Release 单文件仅 **11 MB**；实测 **50 并发 60fps WebRTC 拉流** 达 **263.4 Mbps** 零丢包、P99 握手 **2.1 ms**、单机服务端常驻内存仅 **~14 MB**（详见 [docs/BENCHMARKS.md](docs/BENCHMARKS.md)）。
- **macOS 零 FFmpeg 原生全链路 (`twister-capture`)**：`ScreenCaptureKit`（整屏 / 独立应用窗口 / 原生系统声音内录，无需虚拟声卡）+ `VideoToolbox` H.264 硬编 + `AudioToolbox` 48kHz 立体声 Opus 编码，直发回环 RTP。
- **双引擎局域网自动发现**：同时运行 **mDNS (`_twister._tcp.local.`)** 与 **UDP 局域网广播 (`UDP:17891`)**，自动过滤虚拟网卡，支持收藏与历史常用主机。
- **现代直播间播控与零拷贝录像**：
  - 直播中**无缝热切换画面源**（不断开观众连接）；
  - 纯 Rust **零拷贝 Matroska (`.mkv`) 边播边录**（断电安全、几乎零 CPU 增量）；
  - 实时房间标题与置顶公告、弹幕开关、慢速模式、一键清屏、`[主播]` 徽章、在线观众名册与移出控制、互动点赞粒子；
  - 可选局域网自签名 **HTTPS (`--tls`)** 与系统托盘后台静默开播。
- **全五端 + 零安装网页观看**：Tauri v2 覆盖 Windows / macOS / Linux / Android / iOS（支持断网自动重连、防息屏、画中画），同时内嵌免装 HTML5 播放页，手机扫码即看。

## 仓库结构

```text
twister/
├── Cargo.toml                     # Rust Workspace (v1.0.0 + LTO Release 配置)
├── Dockerfile                     # 无头服务端多阶段极简镜像
├── docker-compose.yml             # NAS / Linux 一键 host 网络部署
├── docs/
│   ├── ROADMAP.md                 # 分阶段演进规划 (v0.1 ~ v1.0 全部完成)
│   ├── ARCHITECTURE.md            # 系统架构与移动端权限指南
│   └── BENCHMARKS.md              # v1.0 并发压测报告
├── crates/
│   ├── twister-protocol/          # 共享协议模型
│   ├── twister-core/              # Rust WebRTC SFU、零拷贝 MKV 录像、mDNS+UDP 发现、自签名 TLS、嵌入式 Web 播放器
│   ├── twister-capture/           # macOS 原生零 FFmpeg 引擎 + Win/Linux 采集
│   └── twister-server/            # 独立无头 CLI (`twister-server`) + 并发压测工具 (`twister-bench`)
├── apps/
│   └── twister-app/               # Tauri v2 五端统一应用（现代玻璃拟态 Studio UI + 全平台图标）
├── scripts/
│   ├── setup-mobile.sh            # iOS / Android 一键初始化与权限注入脚本
│   └── generate-icon.swift        # 1024x1024 矢量品牌图标渲染脚本
└── .github/workflows/
    ├── ci.yml                     # 跨平台测试与 iOS ARM64 交叉编译校验
    └── release.yml                # Tag 自动发布多平台安装包与 APK
```

## 快速开始

### 1. 桌面端一键开播（推荐）
```bash
cd apps/twister-app
pnpm install
pnpm tauri dev
```

### 2. 无头命令行服务端 / NAS / 树莓派
```bash
# 直接直播屏幕（macOS 零 FFmpeg，自动启用原生系统声音内录）
cargo run --release -p twister-server -- --capture-screen 0

# 开启局域网自签名 HTTPS + 零拷贝 MKV 录像
cargo run --release -p twister-server -- --capture-screen 0 --tls --record

# 或 Docker 一键部署（Linux / NAS）
docker compose up -d
```

### 3. iOS / Android 移动端
```bash
./scripts/setup-mobile.sh ios      # 初始化 Xcode iOS 工程并注入本地网络权限
./scripts/setup-mobile.sh android  # 初始化 Android 工程并注入组播/明文权限
```

### 4. 运行测试与并发压测
```bash
cargo test --workspace --exclude twister-app
cargo run --release -p twister-server --bin twister-bench -- --viewers 50 --duration 5
```
