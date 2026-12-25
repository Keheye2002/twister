use anyhow::Result;
use clap::Parser;
use qrcode::render::unicode;
use qrcode::QrCode;
use tracing::info;
use twister_capture::{list_capture_sources, CapturePipeline};
use twister_core::{local_hostname, ServerConfig, TwisterServer};
use twister_protocol::{CaptureConfig, CaptureSourceKind, DEFAULT_PORT, DEFAULT_ROOM_ID};

#[derive(Debug, Parser)]
#[command(
    name = "twister-server",
    about = "Twister 轻量级高性能局域网直播服务端 (Rust WebRTC SFU + mDNS)"
)]
struct Cli {
    /// HTTP / WebSocket / WHIP / WHEP 监听端口
    #[arg(short, long, default_value_t = DEFAULT_PORT)]
    port: u16,

    /// 直播间标题
    #[arg(short, long)]
    title: Option<String>,

    /// 可选房间访问密码
    #[arg(long)]
    password: Option<String>,

    /// 禁用 mDNS 与 UDP 广播局域网自动发现
    #[arg(long, default_value_t = false)]
    no_mdns: bool,

    /// 启用局域网自签名 HTTPS (TLS)，兼容严格模式手机浏览器
    #[arg(long, default_value_t = false)]
    tls: bool,

    /// 列出本机可用的采集源后退出
    #[arg(long, default_value_t = false)]
    list_sources: bool,

    /// 启动内置测试彩条信号源推流（用于无录屏权限环境测试）
    #[arg(long, default_value_t = false)]
    capture_test: bool,

    /// 直接采集本机桌面屏幕 ID（如 macOS 上的 "0" 或 Windows 上的 "desktop"）
    #[arg(long)]
    capture_screen: Option<String>,

    /// 直接采集单个应用窗口 ID（通过 --list-sources 查看）
    #[arg(long)]
    capture_window: Option<String>,

    /// 开启原生系统声音内录（macOS ScreenCaptureKit / Linux PulseAudio）
    #[arg(long, default_value_t = true)]
    system_audio: bool,

    /// 开播时自动开启零拷贝 MKV 本地录像（保存至 ~/Movies/Twister 或 ~/Videos/Twister）
    #[arg(long, default_value_t = false)]
    record: bool,

    /// 推流宽度
    #[arg(long, default_value_t = 1920)]
    width: u32,

    /// 推流高度
    #[arg(long, default_value_t = 1080)]
    height: u32,

    /// 推流帧率
    #[arg(long, default_value_t = 60)]
    fps: u32,

    /// 推流码率 (kbps)
    #[arg(long, default_value_t = 6000)]
    bitrate: u32,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "twister_core=info,twister_capture=info,twister_server=info".into()),
        )
        .init();

    let cli = Cli::parse();

    if cli.list_sources {
        println!("可用采集源:");
        for src in list_capture_sources() {
            println!("  - [{}] {} ({})", src.id, src.name, src.detail);
        }
        return Ok(());
    }

    let room_title = cli
        .title
        .unwrap_or_else(|| format!("{} 的局域网直播", local_hostname()));

    let server = TwisterServer::start(ServerConfig {
        port: cli.port,
        room_id: DEFAULT_ROOM_ID.to_string(),
        room_title: room_title.clone(),
        password: cli.password,
        enable_mdns: !cli.no_mdns,
        enable_tls: cli.tls,
    })
    .await?;

    let mut capture_handle = None;
    if cli.capture_test || cli.capture_screen.is_some() || cli.capture_window.is_some() {
        let (source_kind, source_id) = if cli.capture_test {
            (CaptureSourceKind::TestPattern, "testsrc".to_string())
        } else if let Some(wid) = cli.capture_window.clone() {
            (CaptureSourceKind::Window, wid)
        } else {
            (
                CaptureSourceKind::Screen,
                cli.capture_screen.clone().unwrap_or_else(|| "0".into()),
            )
        };
        let cfg = CaptureConfig {
            source_id,
            source_kind,
            audio_device: None,
            capture_system_audio: cli.system_audio,
            width: cli.width,
            height: cli.height,
            fps: cli.fps,
            bitrate_kbps: cli.bitrate,
            prefer_hardware: true,
        };
        server
            .room()
            .update_stream_meta(cfg.width, cfg.height, cfg.fps, cfg.bitrate_kbps)
            .await;

        let pipeline = CapturePipeline::start(
            &cfg,
            server.local_rtp_video_port(),
            server.local_rtp_audio_port(),
        )
        .await?;
        info!(encoder = pipeline.encoder(), "本地采集推流已启动");
        capture_handle = Some(pipeline);
    }

    if cli.record {
        let rec = server.room().sfu.start_recording(None).await?;
        info!(path = ?rec.file_path, "零拷贝 MKV 本地录像已自动开启");
    }

    let status = server.status().await;
    let scheme = if cli.tls { "https" } else { "http" };
    println!("\n============================================================");
    println!("  Twister 局域网直播服务端已启动");
    println!("  房间名称 : {}", status.room.title);
    println!("  局域网观看: {}", status.primary_url);
    println!("  本机观看 : {}://127.0.0.1:{}", scheme, status.port);
    println!("  OBS WHIP : {}", status.room.whip_url);
    println!(
        "  局域网发现: {}",
        if cli.no_mdns {
            "已关闭"
        } else {
            "mDNS (_twister._tcp.local.) + UDP 广播 (17891)"
        }
    );
    if cli.tls {
        println!("  TLS 证书 : {}/api/cert.pem (自签名 HTTPS)", status.primary_url);
    }
    println!("============================================================\n");

    if let Ok(code) = QrCode::new(status.primary_url.as_bytes()) {
        let qr = code
            .render::<unicode::Dense1x2>()
            .dark_color(unicode::Dense1x2::Light)
            .light_color(unicode::Dense1x2::Dark)
            .quiet_zone(true)
            .build();
        println!("手机扫码直接观看 (无需安装 App):\n{}\n", qr);
    }

    println!("按 Ctrl+C 停止服务...");
    tokio::signal::ctrl_c().await?;

    if let Some(cap) = capture_handle {
        cap.stop().await;
    }
    server.shutdown().await;
    Ok(())
}
