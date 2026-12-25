use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tracing::{debug, info, warn};
use twister_protocol::{AudioDeviceInfo, CaptureConfig, CaptureSourceInfo, CaptureSourceKind};

#[cfg(target_os = "macos")]
const MACOS_SCK_HELPER_BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/twister-sck-helper"));

#[cfg(target_os = "macos")]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SckDisplayEntry {
    index: usize,
    width: u32,
    height: u32,
    name: String,
}

#[cfg(target_os = "macos")]
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct SckListOutput {
    has_permission: bool,
    displays: Vec<SckDisplayEntry>,
}

#[cfg(target_os = "macos")]
fn ensure_sck_helper_path() -> Result<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    let path = std::env::temp_dir().join(format!(
        "twister-sck-helper-v2-{}-{}",
        env!("CARGO_PKG_VERSION"),
        MACOS_SCK_HELPER_BYTES.len()
    ));

    let needs_write = match std::fs::metadata(&path) {
        Ok(meta) => meta.len() != MACOS_SCK_HELPER_BYTES.len() as u64,
        Err(_) => true,
    };

    if needs_write {
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, MACOS_SCK_HELPER_BYTES)
            .context("failed to write macOS ScreenCaptureKit helper binary")?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
            .context("failed to chmod macOS ScreenCaptureKit helper binary")?;
        std::fs::rename(&tmp, &path)
            .context("failed to move macOS ScreenCaptureKit helper binary into place")?;
    }

    Ok(path)
}

/// Check whether `ffmpeg` is available on PATH.
pub fn check_ffmpeg_available() -> bool {
    std::process::Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Enumerate available video capture sources on the current desktop OS.
/// Screens are placed first because desktop screen broadcasting is the primary workflow.
pub fn list_capture_sources() -> Vec<CaptureSourceInfo> {
    let mut sources = Vec::new();

    #[cfg(target_os = "macos")]
    {
        sources.extend(list_macos_sck_displays());
        sources.extend(list_macos_cameras());
    }

    #[cfg(target_os = "windows")]
    {
        sources.push(CaptureSourceInfo {
            id: "desktop".to_string(),
            name: "主桌面 (Windows Desktop)".to_string(),
            kind: CaptureSourceKind::Screen,
            detail: "gdigrab 桌面采集".to_string(),
        });
    }

    #[cfg(target_os = "linux")]
    {
        let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0.0".to_string());
        sources.push(CaptureSourceInfo {
            id: display.clone(),
            name: format!("主桌面 ({})", display),
            kind: CaptureSourceKind::Screen,
            detail: "x11grab 桌面采集".to_string(),
        });
    }

    sources.push(CaptureSourceInfo {
        id: "testsrc".to_string(),
        name: "内置测试信号源 (60fps 彩条+测试音)".to_string(),
        kind: CaptureSourceKind::TestPattern,
        detail: "免录屏权限，用于快速验证局域网延迟与画质".to_string(),
    });

    sources.push(CaptureSourceInfo {
        id: "obs-whip".to_string(),
        name: "外部推流模式 (OBS / 浏览器 WHIP)".to_string(),
        kind: CaptureSourceKind::ObsWhip,
        detail: "仅启动局域网服务端，由 OBS Studio 或浏览器通过 WHIP 推流".to_string(),
    });

    sources
}

/// Enumerate available audio input devices on the current desktop OS.
pub fn list_audio_devices() -> Vec<AudioDeviceInfo> {
    #[cfg(target_os = "macos")]
    {
        list_macos_audio_devices()
    }

    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

#[cfg(target_os = "macos")]
fn list_macos_sck_displays() -> Vec<CaptureSourceInfo> {
    let mut result = Vec::new();
    if let Ok(helper) = ensure_sck_helper_path() {
        if let Ok(out) = std::process::Command::new(helper).arg("--list").output() {
            if let Ok(parsed) = serde_json::from_slice::<SckListOutput>(&out.stdout) {
                let perm_hint = if parsed.has_permission {
                    "macOS 原生 ScreenCaptureKit 屏幕采集（已授权）"
                } else {
                    "macOS 原生 ScreenCaptureKit 屏幕采集（开播前请在 系统设置→隐私与安全性→录屏与系统录音 中授权）"
                };
                for d in parsed.displays {
                    result.push(CaptureSourceInfo {
                        id: d.index.to_string(),
                        name: d.name,
                        kind: CaptureSourceKind::Screen,
                        detail: format!("{} · {}×{}", perm_hint, d.width, d.height),
                    });
                }
            }
        }
    }

    if result.is_empty() {
        result.push(CaptureSourceInfo {
            id: "0".to_string(),
            name: "主屏幕 (ScreenCaptureKit)".to_string(),
            kind: CaptureSourceKind::Screen,
            detail: "macOS 原生 ScreenCaptureKit 屏幕采集".to_string(),
        });
    }

    result
}

#[cfg(target_os = "macos")]
fn list_macos_cameras() -> Vec<CaptureSourceInfo> {
    let mut cams = Vec::new();
    let output = std::process::Command::new("ffmpeg")
        .args(["-f", "avfoundation", "-list_devices", "true", "-i", ""])
        .output();

    if let Ok(out) = output {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let mut in_video = false;
        for line in stderr.lines() {
            if line.contains("AVFoundation video devices:") {
                in_video = true;
                continue;
            }
            if line.contains("AVFoundation audio devices:") {
                in_video = false;
                continue;
            }
            if in_video {
                if let Some((idx, name)) = parse_avfoundation_device_line(line) {
                    if !name.to_ascii_lowercase().contains("capture screen") {
                        cams.push(CaptureSourceInfo {
                            id: idx.clone(),
                            name: format!("摄像头 {} ({})", idx, name),
                            kind: CaptureSourceKind::Camera,
                            detail: "macOS AVFoundation 摄像头采集 (30fps)".to_string(),
                        });
                    }
                }
            }
        }
    }
    cams
}

#[cfg(target_os = "macos")]
fn list_macos_audio_devices() -> Vec<AudioDeviceInfo> {
    let mut devices = Vec::new();
    let output = std::process::Command::new("ffmpeg")
        .args(["-f", "avfoundation", "-list_devices", "true", "-i", ""])
        .output();

    if let Ok(out) = output {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let mut in_audio = false;
        for line in stderr.lines() {
            if line.contains("AVFoundation audio devices:") {
                in_audio = true;
                continue;
            }
            if in_audio {
                if let Some((idx, name)) = parse_avfoundation_device_line(line) {
                    devices.push(AudioDeviceInfo { id: idx, name });
                }
            }
        }
    }
    devices
}

#[cfg(target_os = "macos")]
fn parse_avfoundation_device_line(line: &str) -> Option<(String, String)> {
    let after_indev = line.split("] ").skip(1).collect::<Vec<_>>().join("] ");
    let trimmed = after_indev.trim();
    if !trimmed.starts_with('[') {
        return None;
    }
    let end = trimmed.find(']')?;
    let idx = trimmed[1..end].trim().to_string();
    let name = trimmed[end + 1..].trim().to_string();
    if idx.chars().all(|c| c.is_ascii_digit()) && !name.is_empty() {
        Some((idx, name))
    } else {
        None
    }
}

/// Detect the best available low-latency H.264 encoder for the current platform.
pub fn detect_best_h264_encoder(prefer_hardware: bool) -> &'static str {
    if !prefer_hardware {
        return "libx264";
    }

    let encoders_out = std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();

    #[cfg(target_os = "macos")]
    {
        if encoders_out.contains("h264_videotoolbox") {
            return "h264_videotoolbox";
        }
    }

    #[cfg(target_os = "windows")]
    {
        for enc in ["h264_nvenc", "h264_qsv", "h264_mf"] {
            if encoders_out.contains(enc) {
                return enc;
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        for enc in ["h264_nvenc", "h264_vaapi"] {
            if encoders_out.contains(enc) {
                return enc;
            }
        }
    }

    "libx264"
}

/// Manages an active capture + hardware-encode -> local loopback RTP pipeline.
pub struct CapturePipeline {
    ffmpeg_child: Mutex<Option<Child>>,
    helper_child: Mutex<Option<Child>>,
    encoder: String,
    recent_logs: Arc<Mutex<VecDeque<String>>>,
}

impl CapturePipeline {
    pub async fn start(
        config: &CaptureConfig,
        video_rtp_port: u16,
        audio_rtp_port: u16,
    ) -> Result<Arc<Self>> {
        if config.source_kind == CaptureSourceKind::ObsWhip {
            return Err(anyhow!(
                "ObsWhip mode does not launch local FFmpeg capture"
            ));
        }

        if !check_ffmpeg_available() {
            return Err(anyhow!(
                "未检测到 ffmpeg，请先安装 ffmpeg（macOS: brew install ffmpeg / Windows: winget install Gyan.FFmpeg / Linux: apt install ffmpeg）"
            ));
        }

        let encoder = detect_best_h264_encoder(config.prefer_hardware);
        let recent_logs = Arc::new(Mutex::new(VecDeque::with_capacity(60)));

        #[cfg(target_os = "macos")]
        if config.source_kind == CaptureSourceKind::Screen {
            return Self::start_macos_sck(
                config,
                encoder,
                video_rtp_port,
                audio_rtp_port,
                recent_logs,
            )
            .await;
        }

        let args = build_ffmpeg_args(config, encoder, video_rtp_port, audio_rtp_port);
        info!(encoder, ?args, "starting Twister capture pipeline");

        let mut cmd = Command::new("ffmpeg");
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .context("failed to spawn ffmpeg capture process")?;

        if let Some(stderr) = child.stderr.take() {
            spawn_log_collector("ffmpeg", stderr, Arc::clone(&recent_logs));
        }

        Ok(Arc::new(Self {
            ffmpeg_child: Mutex::new(Some(child)),
            helper_child: Mutex::new(None),
            encoder: encoder.to_string(),
            recent_logs,
        }))
    }

    #[cfg(target_os = "macos")]
    async fn start_macos_sck(
        config: &CaptureConfig,
        encoder: &str,
        video_rtp_port: u16,
        audio_rtp_port: u16,
        recent_logs: Arc<Mutex<VecDeque<String>>>,
    ) -> Result<Arc<Self>> {
        let helper_path = ensure_sck_helper_path()?;
        let fps = config.fps.clamp(15, 120);
        let width = config.width.clamp(320, 3840);
        let height = config.height.clamp(240, 2160);

        let mut sck_cmd = Command::new(&helper_path);
        sck_cmd
            .args([
                "--display",
                if config.source_id.is_empty() {
                    "0"
                } else {
                    &config.source_id
                },
                "--width",
                &width.to_string(),
                "--height",
                &height.to_string(),
                "--fps",
                &fps.to_string(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut sck_child = sck_cmd
            .spawn()
            .context("failed to launch macOS ScreenCaptureKit helper")?;

        let sck_stderr = sck_child
            .stderr
            .take()
            .context("missing stderr from ScreenCaptureKit helper")?;
        let mut reader = BufReader::new(sck_stderr).lines();

        // Wait up to 6s for first real frame `TWISTER_SCK_GEOMETRY <pixfmt> <WxH>` or permission error
        let mut resolved_format: Option<(String, String)> = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(500), reader.next_line()).await {
                Ok(Ok(Some(line))) => {
                    if let Some(rest) = line.strip_prefix("TWISTER_SCK_GEOMETRY ") {
                        let mut parts = rest.trim().split_whitespace();
                        if let (Some(pixfmt), Some(geom)) = (parts.next(), parts.next()) {
                            resolved_format = Some((pixfmt.to_string(), geom.to_string()));
                            break;
                        }
                    }
                    push_log(&recent_logs, format!("[sck] {}", line)).await;
                    if line.starts_with("ERROR:") {
                        let _ = sck_child.kill().await;
                        return Err(anyhow!(line.trim_start_matches("ERROR:").trim().to_string()));
                    }
                }
                Ok(Ok(None)) => break,
                Ok(Err(_)) => break,
                Err(_) => {
                    if let Ok(Some(_)) = sck_child.try_wait() {
                        break;
                    }
                }
            }
        }

        let (pix_fmt, geom) = match resolved_format {
            Some(pair) => pair,
            None => {
                let _ = sck_child.kill().await;
                let logs = recent_logs.lock().await;
                let detail = logs
                    .back()
                    .cloned()
                    .unwrap_or_else(|| "未能在 6 秒内收到 macOS 屏幕画面（请在 系统设置→隐私与安全性→录屏与系统录音 确认已勾选终端与 Twister）".to_string());
                return Err(anyhow!(detail));
            }
        };

        // Keep draining remaining sck stderr in background
        let logs_sck = Arc::clone(&recent_logs);
        tokio::spawn(async move {
            while let Ok(Some(line)) = reader.next_line().await {
                debug!(target: "sck", "{}", line);
                push_log(&logs_sck, format!("[sck] {}", line)).await;
            }
        });

        let sck_stdout = sck_child
            .stdout
            .take()
            .context("missing stdout from ScreenCaptureKit helper")?;
        let std_stdout: std::process::Stdio = sck_stdout
            .into_owned_fd()
            .map(std::process::Stdio::from)
            .context("failed to convert ScreenCaptureKit stdout pipe")?;

        let args = build_raw_pipe_ffmpeg_args(
            &pix_fmt,
            &geom,
            fps,
            config.bitrate_kbps,
            config.audio_device.as_deref(),
            encoder,
            video_rtp_port,
            audio_rtp_port,
        );
        info!(encoder, pix_fmt = %pix_fmt, geom = %geom, ?args, "starting macOS ScreenCaptureKit -> FFmpeg RTP pipeline");

        let mut ff_cmd = Command::new("ffmpeg");
        ff_cmd
            .args(&args)
            .stdin(std_stdout)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut ff_child = ff_cmd
            .spawn()
            .context("failed to spawn ffmpeg encoder for ScreenCaptureKit")?;

        if let Some(stderr) = ff_child.stderr.take() {
            spawn_log_collector("ffmpeg", stderr, Arc::clone(&recent_logs));
        }

        Ok(Arc::new(Self {
            ffmpeg_child: Mutex::new(Some(ff_child)),
            helper_child: Mutex::new(Some(sck_child)),
            encoder: encoder.to_string(),
            recent_logs,
        }))
    }

    pub fn encoder(&self) -> &str {
        &self.encoder
    }

    pub async fn is_running(&self) -> bool {
        let mut guard = self.ffmpeg_child.lock().await;
        if let Some(child) = guard.as_mut() {
            matches!(child.try_wait(), Ok(None))
        } else {
            false
        }
    }

    pub async fn recent_logs(&self) -> Vec<String> {
        self.recent_logs.lock().await.iter().cloned().collect()
    }

    pub async fn stop(&self) {
        if let Some(mut helper) = self.helper_child.lock().await.take() {
            let _ = helper.kill().await;
            let _ = tokio::time::timeout(Duration::from_millis(600), helper.wait()).await;
        }
        if let Some(mut child) = self.ffmpeg_child.lock().await.take() {
            if let Err(err) = child.kill().await {
                warn!(error = %err, "failed to kill ffmpeg process");
            }
            let _ = tokio::time::timeout(Duration::from_millis(800), child.wait()).await;
            info!("Twister capture pipeline stopped");
        }
    }
}

async fn push_log(logs: &Arc<Mutex<VecDeque<String>>>, line: String) {
    let mut guard = logs.lock().await;
    if guard.len() >= 60 {
        guard.pop_front();
    }
    guard.push_back(line);
}

fn spawn_log_collector(
    tag: &'static str,
    stderr: tokio::process::ChildStderr,
    logs: Arc<Mutex<VecDeque<String>>>,
) {
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            debug!(target: "capture", "[{}] {}", tag, line);
            push_log(&logs, format!("[{}] {}", tag, line)).await;
        }
    });
}

#[cfg(target_os = "macos")]
fn build_raw_pipe_ffmpeg_args(
    in_pix_fmt: &str,
    geom: &str,
    fps: u32,
    bitrate_kbps: u32,
    audio_device: Option<&str>,
    encoder: &str,
    video_rtp_port: u16,
    audio_rtp_port: u16,
) -> Vec<String> {
    let fps_str = fps.to_string();
    let bitrate_str = format!("{}k", bitrate_kbps.clamp(500, 30_000));
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "warning".into(),
        "-fflags".into(),
        "nobuffer".into(),
        "-flags".into(),
        "low_delay".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pixel_format".into(),
        in_pix_fmt.into(),
        "-video_size".into(),
        geom.into(),
        "-framerate".into(),
        fps_str.clone(),
        "-i".into(),
        "pipe:0".into(),
    ];

    let has_audio = audio_device.map(|a| !a.is_empty()).unwrap_or(false);
    if let Some(audio_id) = audio_device.filter(|a| !a.is_empty()) {
        args.extend([
            "-f".into(),
            "avfoundation".into(),
            "-i".into(),
            format!(":{}", audio_id),
        ]);
    }

    args.extend([
        "-map".into(),
        "0:v:0".into(),
        "-an".into(),
        "-c:v".into(),
        encoder.into(),
        "-b:v".into(),
        bitrate_str.clone(),
        "-maxrate".into(),
        bitrate_str.clone(),
        "-bufsize".into(),
        bitrate_str,
        "-g".into(),
        fps_str.clone(),
        "-keyint_min".into(),
        fps_str,
        "-bf".into(),
        "0".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
    ]);

    append_encoder_flags(&mut args, encoder);

    args.extend([
        "-payload_type".into(),
        "96".into(),
        "-ssrc".into(),
        "11111111".into(),
        "-f".into(),
        "rtp".into(),
        format!("rtp://127.0.0.1:{}?pkt_size=1200", video_rtp_port),
    ]);

    if has_audio {
        args.extend([
            "-map".into(),
            "1:a:0".into(),
            "-vn".into(),
            "-c:a".into(),
            "libopus".into(),
            "-b:a".into(),
            "128k".into(),
            "-ar".into(),
            "48000".into(),
            "-ac".into(),
            "2".into(),
            "-application".into(),
            "lowdelay".into(),
            "-payload_type".into(),
            "111".into(),
            "-ssrc".into(),
            "22222222".into(),
            "-f".into(),
            "rtp".into(),
            format!("rtp://127.0.0.1:{}", audio_rtp_port),
        ]);
    }

    args
}

fn append_encoder_flags(args: &mut Vec<String>, encoder: &str) {
    match encoder {
        "h264_videotoolbox" => {
            args.extend([
                "-profile:v".into(),
                "baseline".into(),
                "-realtime".into(),
                "1".into(),
                "-allow_sw".into(),
                "1".into(),
                "-prio_speed".into(),
                "1".into(),
            ]);
        }
        "h264_nvenc" => {
            args.extend([
                "-preset".into(),
                "p1".into(),
                "-tune".into(),
                "ull".into(),
                "-profile:v".into(),
                "baseline".into(),
                "-zerolatency".into(),
                "1".into(),
            ]);
        }
        _ => {
            args.extend([
                "-preset".into(),
                "ultrafast".into(),
                "-tune".into(),
                "zerolatency".into(),
                "-profile:v".into(),
                "baseline".into(),
                "-x264-params".into(),
                "repeat-headers=1:scenecut=0".into(),
            ]);
        }
    }
}

fn build_ffmpeg_args(
    config: &CaptureConfig,
    encoder: &str,
    video_rtp_port: u16,
    audio_rtp_port: u16,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "warning".into(),
    ];

    let effective_fps = if config.source_kind == CaptureSourceKind::Camera {
        config.fps.clamp(15, 30)
    } else {
        config.fps.clamp(15, 120)
    };
    let fps_str = effective_fps.to_string();
    let bitrate_str = format!("{}k", config.bitrate_kbps.clamp(500, 30_000));
    let bufsize_str = format!("{}k", config.bitrate_kbps.clamp(500, 30_000));
    let scale_filter = format!(
        "scale=w={}:h={}:force_original_aspect_ratio=decrease,pad=ceil(iw/2)*2:ceil(ih/2)*2,format=yuv420p",
        config.width.clamp(320, 3840),
        config.height.clamp(240, 2160)
    );

    let has_audio: bool;

    match config.source_kind {
        CaptureSourceKind::TestPattern => {
            has_audio = true;
            args.extend([
                "-re".into(),
                "-f".into(),
                "lavfi".into(),
                "-i".into(),
                format!(
                    "testsrc2=size={}x{}:rate={}",
                    config.width.clamp(320, 3840),
                    config.height.clamp(240, 2160),
                    effective_fps
                ),
                "-re".into(),
                "-f".into(),
                "lavfi".into(),
                "-i".into(),
                "sine=frequency=440:sample_rate=48000".into(),
            ]);
        }
        CaptureSourceKind::Camera | CaptureSourceKind::Screen => {
            #[cfg(target_os = "macos")]
            {
                let input_spec = match &config.audio_device {
                    Some(audio) if !audio.is_empty() => format!("{}:{}", config.source_id, audio),
                    _ => format!("{}:none", config.source_id),
                };
                has_audio = config
                    .audio_device
                    .as_ref()
                    .map(|a| !a.is_empty())
                    .unwrap_or(false);
                args.extend([
                    "-f".into(),
                    "avfoundation".into(),
                    "-pixel_format".into(),
                    "nv12".into(),
                    "-framerate".into(),
                    fps_str.clone(),
                    "-i".into(),
                    input_spec,
                ]);
            }

            #[cfg(target_os = "windows")]
            {
                has_audio = false;
                args.extend([
                    "-f".into(),
                    "gdigrab".into(),
                    "-framerate".into(),
                    fps_str.clone(),
                    "-draw_mouse".into(),
                    "1".into(),
                    "-i".into(),
                    if config.source_id.is_empty() {
                        "desktop".into()
                    } else {
                        config.source_id.clone()
                    },
                ]);
            }

            #[cfg(target_os = "linux")]
            {
                has_audio = false;
                args.extend([
                    "-f".into(),
                    "x11grab".into(),
                    "-framerate".into(),
                    fps_str.clone(),
                    "-i".into(),
                    if config.source_id.is_empty() {
                        ":0.0".into()
                    } else {
                        config.source_id.clone()
                    },
                ]);
            }
        }
        CaptureSourceKind::ObsWhip => {
            has_audio = false;
        }
    }

    args.extend([
        "-map".into(),
        "0:v:0".into(),
        "-an".into(),
        "-vf".into(),
        scale_filter,
        "-c:v".into(),
        encoder.into(),
        "-b:v".into(),
        bitrate_str.clone(),
        "-maxrate".into(),
        bitrate_str,
        "-bufsize".into(),
        bufsize_str,
        "-g".into(),
        fps_str.clone(),
        "-keyint_min".into(),
        fps_str,
        "-bf".into(),
        "0".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
    ]);

    append_encoder_flags(&mut args, encoder);

    args.extend([
        "-payload_type".into(),
        "96".into(),
        "-ssrc".into(),
        "11111111".into(),
        "-f".into(),
        "rtp".into(),
        format!("rtp://127.0.0.1:{}?pkt_size=1200", video_rtp_port),
    ]);

    if has_audio {
        let audio_map = match config.source_kind {
            CaptureSourceKind::TestPattern => "1:a:0",
            _ => "0:a:0",
        };
        args.extend([
            "-map".into(),
            audio_map.into(),
            "-vn".into(),
            "-c:a".into(),
            "libopus".into(),
            "-b:a".into(),
            "128k".into(),
            "-ar".into(),
            "48000".into(),
            "-ac".into(),
            "2".into(),
            "-application".into(),
            "lowdelay".into(),
            "-payload_type".into(),
            "111".into(),
            "-ssrc".into(),
            "22222222".into(),
            "-f".into(),
            "rtp".into(),
            format!("rtp://127.0.0.1:{}", audio_rtp_port),
        ]);
    }

    args
}
