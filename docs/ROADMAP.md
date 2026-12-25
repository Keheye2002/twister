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

## v0.3 — 全五端真机打通（Android / iOS + 弱网与浏览器兼容）

> 目标：手机与平板拿到就能稳定观看，不受路由器组播屏蔽和浏览器安全策略限制。

- [ ] **初始化并验证 Tauri v2 移动端工程**
  - 初始化 Android & iOS 原生工程模板，注入 Android `CHANGE_WIFI_MULTICAST_STATE` / `MulticastLock` 与 iOS `NSLocalNetworkUsageDescription` / `NSBonjourServices`；
  - 移动端播放体验优化：横竖屏切换、防息屏（WakeLock）、Wi-Fi 切换自动无感重连、画中画（PiP）。
- [ ] **局域网发现双保险**
  - 增加轻量 **UDP 局域网广播发现**，解决部分企业/校园 Wi-Fi 禁用 mDNS 组播的问题；
  - 增加历史常用主机列表与收藏夹。
- [ ] **可选局域网自签名 HTTPS 与播放兜底**
  - 基于 Rust `rcgen` 提供可选 `--tls` 自签名证书模式，兼容对非 HTTPS 限制较严的移动端浏览器；
  - 评估增加 WebSocket-fMP4 低延迟播放兜底模式。

---

## v0.4 — 直播能力进阶与互动增强

> 目标：从“能看”升级到“专业好用”，覆盖团队演示、教学、局域网观影/游戏等场景。

- [ ] **服务端零拷贝本地录像**
  - Rust 服务端直接将收到的 H.264 + Opus RTP 包封装为 fMP4 / MKV 落盘，边播边录几乎零额外 CPU 占用。
- [ ] **多源与画中画导播**
  - 支持直播中热切换屏幕/窗口而不中断观众连接；支持“桌面主画面 + 摄像头小窗”叠加。
- [ ] **弱网自适应与播控**
  - 基于 WebRTC RTCP 丢包统计动态触发关键帧 / 调整码率；
  - 主播端观众列表、弹幕清屏/开关、房间公告、踢人控制。

---

## v1.0 — 高并发压测与跨平台自动发布

> 目标：稳定可靠的正式版本，GitHub Releases 一键下载安装。

- [ ] **高并发与长稳压测**
  - 压测 50~200 局域网并发拉流、8 小时持续推流下的内存（目标稳态 < 50MB）、CPU 与 P99 延迟。
- [ ] **GitHub Actions 全平台自动化发布**
  - 打 Tag 自动构建并上传：macOS `.dmg`、Windows `.msi/.exe`、Linux `.AppImage/.deb`、Android `.apk`、iOS `.ipa`，以及独立无头服务端 `twister-server`（Linux x86_64 / ARM64 + Docker 镜像）。
