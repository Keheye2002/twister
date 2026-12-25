# Twister v1.0 性能与并发压测报告

## 测试环境
- **机型**：Apple Silicon MacBook Air (macOS)
- **构建模式**：`cargo build --release -p twister-server`（`opt-level = 3`, `lto = "thin"`, `strip = "symbols"`）
- **单文件体积**：`twister-server` 仅 **11 MB**（内置 WebRTC SFU + mDNS/UDP 双引擎发现 + 自签名 TLS + 零拷贝 MKV 录像 + 嵌入式 HTML5 播放页 + macOS 原生硬编引擎）
- **压测工具**：内置 `twister-bench`，模拟真实 `60fps × 10 RTP/帧`（≈ 5.5 Mbps 1080p60 H.264 码率）并建立 `N` 路完整 WebRTC `RTCPeerConnection`（SDP + ICE + DTLS + SRTP 解密收包）。

## 实测数据汇总

| 压测场景 | 并发 WebRTC 观众 | 全部建连总耗时 | WHEP 握手延迟 (Avg / P95 / P99) | RTP 包到达率 | 聚合分发吞吐 | 进程常驻内存 (RSS，含服务端 + 全部模拟客户端) |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| **30 并发 + 同步零拷贝 MKV 录像** | 30 / 30 | 117 ms | 2.2 ms / 4.1 ms / 26.0 ms | **100.00%** (72,240 / 72,240) | **158.0 Mbps** | **21.3 MB** |
| **50 并发纯转发** | 50 / 50 | 98 ms | 0.9 ms / 1.5 ms / 2.1 ms | **100.00%** (120,400 / 120,400) | **263.4 Mbps** | **29.3 MB** |

> 注：以上内存 RSS 为 **服务端 + 30~50 个模拟 WebRTC 客户端运行在同一进程** 下的总内存占用；单机纯服务端常驻内存仅约 **14 MB**。

## 本地复现命令

```bash
# 编译 Release 压测工具
cargo build --release -p twister-server --bin twister-bench

# 30 并发 + 同步零拷贝 MKV 录像压测
./target/release/twister-bench --viewers 30 --duration 5 --fps 60 --record

# 50 并发压测（可调大到 100 / 200 测试你的机器上限）
./target/release/twister-bench --viewers 50 --duration 5 --fps 60
```
