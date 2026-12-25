use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::Arc;

use anyhow::{anyhow, Context, Result};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tracing::{debug, info, warn};
use twister_protocol::{AudioDeviceInfo, CaptureConfig, CaptureSourceInfo, CaptureSourceKind};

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
pub fn list_capture_sources() -> Vec<CaptureSourceInfo> {
    let mut sources = Vec::new();

    #[cfg(target_os = "macos")]
    {
        sources.extend(list_macos_screens());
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
fn list_macos_screens() -> Vec<CaptureSourceInfo> {
    let mut screens = Vec::new();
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
                    let is_screen = name.to_ascii_lowercase().contains("capture screen");
                    screens.push(CaptureSourceInfo {
                        id: idx.clone(),
                        name: if is_screen {
                            format!("屏幕 {} ({})", idx, name)
                        } else {
                            format!("摄像头 {} ({})", idx, name)
                        },
                        kind: CaptureSourceKind::Screen,
                        detail: if is_screen {
                            "macOS AVFoundation 屏幕采集".to_string()
                        } else {
                            "macOS AVFoundation 摄像头采集".to_string()
                        },
                    });
                }
            }
        }
    }

    if screens.is_empty() {
        screens.push(CaptureSourceInfo {
            id: "1".to_string(),
            name: "主屏幕 (Capture screen 0)".to_string(),
            kind: CaptureSourceKind::Screen,
            detail: "macOS AVFoundation 屏幕采集（需授予屏幕录制权限）".to_string(),
        });
    }

    screens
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
    // Format: [AVFoundation indev @ 0x...] [2] Capture screen 0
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

/// Manages an active FFmpeg capture + hardware-encode -> local loopback RTP pipeline.
pub struct CapturePipeline {
    child: Mutex<Option<Child>>,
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

        let recent_logs = Arc::new(Mutex::new(VecDeque::with_capacity(40)));
        if let Some(stderr) = child.stderr.take() {
            let logs_bg = Arc::clone(&recent_logs);
            tokio::spawn(async move {
                let mut reader = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    debug!(target: "ffmpeg", "{}", line);
                    let mut guard = logs_bg.lock().await;
                    if guard.len() >= 40 {
                        guard.pop_front();
                    }
                    guard.push_back(line);
                }
            });
        }

        Ok(Arc::new(Self {
            child: Mutex::new(Some(child)),
            encoder: encoder.to_string(),
            recent_logs,
        }))
    }

    pub fn encoder(&self) -> &str {
        &self.encoder
    }

    pub async fn is_running(&self) -> bool {
        let mut guard = self.child.lock().await;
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
        if let Some(mut child) = self.child.lock().await.take() {
            if let Err(err) = child.kill().await {
                warn!(error = %err, "failed to kill ffmpeg process");
            }
            let _ = child.wait().await;
            info!("Twister capture pipeline stopped");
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

    let fps_str = config.fps.clamp(15, 120).to_string();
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
                    config.fps.clamp(15, 120)
                ),
                "-re".into(),
                "-f".into(),
                "lavfi".into(),
                "-i".into(),
                "sine=frequency=440:sample_rate=48000".into(),
            ]);
        }
        CaptureSourceKind::Screen => {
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
                    "-capture_cursor".into(),
                    "1".into(),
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

    // Video output stream -> RTP over loopback UDP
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

    args.extend([
        "-payload_type".into(),
        "96".into(),
        "-ssrc".into(),
        "11111111".into(),
        "-f".into(),
        "rtp".into(),
        format!("rtp://127.0.0.1:{}?pkt_size=1200", video_rtp_port),
    ]);

    // Optional Audio output stream -> Opus RTP over loopback UDP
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
