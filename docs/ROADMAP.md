# Twister 开发阶段规划 (Roadmap)

本文档记录 Twister 跨端局域网直播软件的分阶段演进路线与验收目标。

---

## v0.1 — 最小可用闭环（已完成 ✅）

> 目标：跑通“纯 Rust 零转码服务端 + 桌面一键开播 + 局域网自动发现 + 跨端低延迟观看”。

- [x] **纯 Rust WebRTC SFU (`twister-core`)**：基于 `webrtc-rs` + `axum` + `tokio`，支持本机回环 RTP 与标准 WHIP 推流、标准 WHEP 低延迟拉流（~14MB 常驻内存）。
- [x] **局域网零配置发现 (`mdns-sd`)**：广播/扫描 `_twister._tcp.local.`，自动过滤 Docker/VPN 虚拟网卡。
- [x] **嵌入式免装 Web 播放页**：扫码即看，支持房间密码、弹幕与聊天。
- [x] **Tauri v2 跨端客户端骨架**：局域网大厅、一键开播控制台、沉浸式观看室（RTT/FPS/码率统计 + 弹幕）。
- [x] **独立无头 CLI (`twister-server`)**：支持终端直接打印局域网二维码。
- [x] **macOS ScreenCaptureKit 初版采集**：支持 macOS 13~27 屏幕采集与非阻塞安全停播。

---

## v0.2 — 桌面端体验打磨 & 零外部依赖（已完成 ✅）

> 目标：让桌面端真正做到**双击打开即用、带原生系统声音内录、支持窗口级采集、支持托盘后台静默开播**，在 macOS 上彻底摆脱外部 FFmpeg 依赖。

- [x] **macOS 零 FFmpeg 原生全链路（ScreenCaptureKit + VideoToolbox + AudioToolbox）**
  - GPU `CVPixelBuffer` 直接送入 `VTCompressionSession` 硬编 H.264，按 RFC 6184 打包直发回环 UDP RTP（省去跨进程 rawvideo 拷贝，降低 CPU 与延迟）；
  - 开启 `ScreenCaptureKit` 原生系统声音内录（`capturesAudio = true` + `excludesCurrentProcessAudio = true` 防回声，**无需安装虚拟声卡**），通过 Apple `AudioToolbox` 原生编码 48kHz 立体声 Opus，按 RFC 7587 直发回环 UDP RTP；
  - 静态桌面帧心跳机制，保证画面静止时新观众加入也能 1 秒内出图。
- [x] **窗口级采集（保护桌面隐私）**
  - 支持枚举桌面可共享应用窗口（名称 + 所属应用 + 分辨率），通过 `SCContentFilter(desktopIndependentWindow:)` 仅直播单个应用窗口（如 IDE / PPT / 游戏）。
- [x] **Windows / Linux 采集能力补齐**
  - Linux 自动识别 Wayland / X11 会话，补充 PulseAudio/PipeWire 系统音频采集；
  - Windows 补充 `gdigrab` 与音频采集参数及硬件编码自动探测（NVENC / QSV / MF）。
- [x] **桌面系统托盘（System Tray）与后台静默开服**
  - 集成 Tauri v2 原生系统托盘：显示菜单、一键显示窗口/停止直播/退出；
  - 直播中关闭主窗口自动最小化到托盘，避免误触中断直播。

---

## v0.3 — 全五端真机打通（已完成 ✅）

> 目标：手机与平板拿到就能稳定观看，不受路由器组播屏蔽和浏览器安全策略限制。

- [x] **Tauri v2 移动端目标编译打通与权限配置**
  - `twister-core` 拆分 `server` 可选特性，移动端自动剥离服务端重依赖，已通过 **iOS ARM64 (`aarch64-apple-ios`)** 零警告交叉编译校验；
  - 预置 `Info.ios.plist`（Local Network + Bonjour `_twister._tcp` + `NSAllowsLocalNetworking`）与一键初始化脚本 `scripts/setup-mobile.sh`（自动注入 Android `CHANGE_WIFI_MULTICAST_STATE` / `usesCleartextTraffic`）；
  - 移动端播放体验优化：防息屏（WakeLock）、Wi-Fi 切换指数退避自动重连、画中画（PiP）、可折叠聊天与安全区适配。
- [x] **局域网发现双保险**
  - 增加轻量 **UDP 局域网广播发现**（`UDP:17891` + 主动探测），与 mDNS 自动融合去重；
  - 增加历史常用主机列表与置顶收藏夹（`localStorage` 持久化）。
- [x] **可选局域网自签名 HTTPS (TLS)**
  - 基于 Rust `rcgen` + `tokio-rustls` 提供可选 `--tls` / 界面开关自签名 SAN 证书模式（支持 `https://`、`wss://` 与 `/api/cert.pem` 下载），兼容对非 HTTPS 限制较严的移动端浏览器。

---

## v0.4 — 直播能力进阶、现代 UI 与品牌图标（已完成 ✅）

> 目标：从“能看”升级到“专业好用”，覆盖团队演示、教学、局域网观影/游戏等场景。

- [x] **服务端零拷贝本地录像（Pure Rust Matroska `.mkv`）**
  - 内置无外部依赖的纯 Rust 零拷贝 MKV 复用器（`recorder.rs`），直接把 H.264 + Opus RTP 包写入断电安全的 `.mkv`（已通过 `ffprobe` 双轨校验），边播边录几乎零额外 CPU 占用，支持桌面端一键启停及 CLI `--record`。
- [x] **直播中无缝热切换画面源**
  - 直播中可随时在屏幕 / 独立应用窗口 / 测试源之间热切换，所有观众 WebRTC 连接保持不断线。
- [x] **现代直播间播控与互动系统**
  - 实时修改直播间标题与置顶公告横幅；
  - 观众弹幕总开关、慢速模式（0s / 3s / 10s 冷却）、全端一键清屏、主播 `[主播]` 身份徽章发言；
  - 实时在线观众名册与移出（Kick）控制、手动强制关键帧、互动点赞粒子（❤️ 🔥 👏 🎉）与点赞计数。
- [x] **现代 Studio UI 重构 & 全五端品牌图标**
  - 全新深色玻璃拟态导播台 UI、自定义 Lucide 风格矢量图标、开关/分段控件、三标签停靠播控栏；
  - 1024×1024 矢量渲染 Twister 品牌图标，并自动生成 macOS / Windows / Linux / iOS / Android 全套图标资产。

---

## v1.0 — 高并发压测与跨平台自动发布（已完成 ✅）

> 目标：稳定可靠的正式版本，GitHub Releases 一键下载安装。

- [x] **高并发压测工具与性能达标 (`twister-bench`)**
  - 内置并发 WebRTC WHEP 压测工具 `twister-bench`；
  - Release 单文件 `twister-server` 仅 **11 MB**；实测 **50 并发 60fps 真实 WebRTC 拉流** 聚合吞吐 **263.4 Mbps**、**100% 到达率**、P99 握手 **2.1 ms**、整进程（含服务端 + 50 模拟客户端）RSS 仅 **29.3 MB**（详见 `docs/BENCHMARKS.md`）。
- [x] **Docker 容器化 & GitHub Actions 全平台自动发布流水线**
  - 新增多阶段极简 `Dockerfile` 与 `--network host` 模式 `docker-compose.yml`；
  - 新增 `.github/workflows/release.yml`，推送 `v*` Tag 自动构建 macOS (ARM64/x64)、Windows、Linux、Android APK 以及三端无头服务端二进制。
