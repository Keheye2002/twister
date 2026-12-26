use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tracing::{debug, info, warn};
use twister_protocol::{AudioDeviceInfo, CaptureConfig, CaptureSourceInfo, CaptureSourceKind};

#[cfg(target_os = "windows")]
mod windows_audio;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(target_os = "windows")]
const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x0000_8000;

static CACHED_HW_ENCODER: OnceLock<&'static str> = OnceLock::new();

#[cfg(target_os = "windows")]
static CACHED_WINDOWS_DDAGRAB: OnceLock<bool> = OnceLock::new();

#[cfg(target_os = "windows")]
fn configure_std_command(cmd: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(target_os = "windows"))]
fn configure_std_command(_cmd: &mut std::process::Command) {}

#[cfg(target_os = "windows")]
fn configure_tokio_command(cmd: &mut Command) {
    // Boost priority slightly so fullscreen 3D games do not starve frame capture & encoding
    cmd.creation_flags(CREATE_NO_WINDOW | ABOVE_NORMAL_PRIORITY_CLASS);
}

#[cfg(not(target_os = "windows"))]
fn configure_tokio_command(_cmd: &mut Command) {}

fn ffmpeg_binary_works(bin: &Path) -> bool {
    let mut cmd = std::process::Command::new(bin);
    configure_std_command(&mut cmd);
    cmd.arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Resolve the `ffmpeg` executable path (checking PATH first, then common Windows install locations).
pub fn resolve_ffmpeg_bin() -> Option<PathBuf> {
    let default = PathBuf::from("ffmpeg");
    if ffmpeg_binary_works(&default) {
        return Some(default);
    }

    #[cfg(target_os = "windows")]
    {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            let base = PathBuf::from(local_app_data);
            candidates.push(base.join("Microsoft").join("WinGet").join("Links").join("ffmpeg.exe"));

            let pkgs_dir = base.join("Microsoft").join("WinGet").join("Packages");
            if let Ok(entries) = std::fs::read_dir(&pkgs_dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if name.contains("ffmpeg") {
                        let pkg_path = entry.path();
                        candidates.push(pkg_path.join("bin").join("ffmpeg.exe"));
                        if let Ok(subs) = std::fs::read_dir(&pkg_path) {
                            for sub in subs.flatten() {
                                if sub.path().is_dir() {
                                    candidates.push(sub.path().join("bin").join("ffmpeg.exe"));
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Ok(user_profile) = std::env::var("USERPROFILE") {
            candidates.push(PathBuf::from(user_profile).join("scoop").join("shims").join("ffmpeg.exe"));
        }
        candidates.push(PathBuf::from(r"C:\ffmpeg\bin\ffmpeg.exe"));
        candidates.push(PathBuf::from(r"C:\ProgramData\chocolatey\bin\ffmpeg.exe"));

        for path in candidates {
            if path.is_file() && ffmpeg_binary_works(&path) {
                return Some(path);
            }
        }
    }

    None
}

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
struct SckWindowEntry {
    window_id: u32,
    app_name: String,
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
    #[serde(default)]
    windows: Vec<SckWindowEntry>,
}

#[cfg(target_os = "macos")]
fn ensure_sck_helper_path() -> Result<std::path::PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    let path = std::env::temp_dir().join(format!(
        "twister-sck-helper-v3-{}-{}",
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
            .context("failed to write macOS native capture helper binary")?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
            .context("failed to chmod macOS native capture helper binary")?;
        std::fs::rename(&tmp, &path)
            .context("failed to move macOS native capture helper binary into place")?;
    }

    Ok(path)
}

/// Returns true when the current platform ships a zero-FFmpeg native screen capture & encode engine.
pub fn has_native_capture_engine() -> bool {
    cfg!(target_os = "macos")
}

/// Check whether `ffmpeg` is available on PATH (optional on macOS; used for cameras and Win/Linux).
pub fn check_ffmpeg_available() -> bool {
    resolve_ffmpeg_bin().is_some()
}

/// Enumerate available video capture sources on the current desktop OS.
pub fn list_capture_sources() -> Vec<CaptureSourceInfo> {
    let mut sources = Vec::new();

    #[cfg(target_os = "macos")]
    {
        sources.extend(list_macos_sck_sources());
        if check_ffmpeg_available() {
            sources.extend(list_macos_cameras());
        }
    }

    #[cfg(target_os = "windows")]
    {
        sources.push(CaptureSourceInfo {
            id: "desktop".to_string(),
            name: "主桌面 (Windows Desktop)".to_string(),
            kind: CaptureSourceKind::Screen,
            detail: "DXGI ddagrab 零闪烁桌面采集（自动回退 gdigrab）+ 硬编自动探测".to_string(),
        });
    }

    #[cfg(target_os = "linux")]
    {
        let display = std::env::var("DISPLAY").unwrap_or_else(|_| ":0.0".to_string());
        let session = std::env::var("XDG_SESSION_TYPE").unwrap_or_else(|_| "x11".to_string());
        sources.push(CaptureSourceInfo {
            id: display.clone(),
            name: format!("主桌面 ({})", display),
            kind: CaptureSourceKind::Screen,
            detail: format!("Linux 桌面采集 (会话: {}, 可勾选 PulseAudio/PipeWire 系统音频)", session),
        });
    }

    sources.push(CaptureSourceInfo {
        id: "testsrc".to_string(),
        name: if cfg!(target_os = "macos") {
            "内置测试信号源 (原生 VideoToolbox + AudioToolbox)".to_string()
        } else {
            "内置测试信号源 (60fps 彩条+测试音)".to_string()
        },
        kind: CaptureSourceKind::TestPattern,
        detail: "免录屏权限、零外部依赖，用于快速验证局域网延迟与音画同步".to_string(),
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
        if check_ffmpeg_available() {
            list_macos_audio_devices()
        } else {
            Vec::new()
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        Vec::new()
    }
}

#[cfg(target_os = "macos")]
fn list_macos_sck_sources() -> Vec<CaptureSourceInfo> {
    let mut result = Vec::new();
    if let Ok(helper) = ensure_sck_helper_path() {
        if let Ok(out) = std::process::Command::new(helper).arg("--list").output() {
            if let Ok(parsed) = serde_json::from_slice::<SckListOutput>(&out.stdout) {
                let perm_hint = if parsed.has_permission {
                    "原生 ScreenCaptureKit + VideoToolbox（零 FFmpeg · 支持系统内录）"
                } else {
                    "原生 ScreenCaptureKit（首次开播需在 系统设置→隐私与安全性→录屏与系统录音 授权）"
                };
                for d in parsed.displays {
                    result.push(CaptureSourceInfo {
                        id: d.index.to_string(),
                        name: d.name,
                        kind: CaptureSourceKind::Screen,
                        detail: format!("{} · {}×{}", perm_hint, d.width, d.height),
                    });
                }
                for w in parsed.windows {
                    result.push(CaptureSourceInfo {
                        id: w.window_id.to_string(),
                        name: format!("窗口: {}", w.name),
                        kind: CaptureSourceKind::Window,
                        detail: format!(
                            "独立窗口采集 ({} · {}×{}) · 支持系统声音内录",
                            w.app_name, w.width, w.height
                        ),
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
            detail: "macOS 原生 ScreenCaptureKit + VideoToolbox 零依赖采集".to_string(),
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

fn list_ffmpeg_encoders_output(ffmpeg_bin: &Path) -> String {
    let mut cmd = std::process::Command::new(ffmpeg_bin);
    configure_std_command(&mut cmd);
    cmd.args(["-hide_banner", "-encoders"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn candidate_h264_encoders(prefer_hardware: bool, encoders_out: &str) -> Vec<&'static str> {
    if !prefer_hardware {
        return vec!["libx264"];
    }

    let mut list: Vec<&'static str> = Vec::new();

    #[cfg(target_os = "macos")]
    let hw_priority: &[&'static str] = &["h264_videotoolbox"];

    #[cfg(target_os = "windows")]
    let hw_priority: &[&'static str] = &["h264_nvenc", "h264_mf", "h264_qsv", "h264_amf"];

    #[cfg(target_os = "linux")]
    let hw_priority: &[&'static str] = &["h264_nvenc", "h264_vaapi", "h264_qsv"];

    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    let hw_priority: &[&'static str] = &[];

    for &enc in hw_priority {
        if encoders_out.contains(enc) {
            list.push(enc);
        }
    }

    if !list.contains(&"libx264") {
        list.push("libx264");
    }

    list
}

fn encoder_pixel_format(encoder: &str) -> &'static str {
    match encoder {
        "h264_qsv" | "h264_amf" | "h264_mf" | "h264_vaapi" => "nv12",
        _ => "yuv420p",
    }
}

/// Probe whether a specific FFmpeg H.264 encoder can actually initialize and encode a frame
/// on the current machine (guards against drivers/hardware missing at runtime).
fn probe_h264_encoder(ffmpeg_bin: &Path, encoder: &str) -> std::result::Result<(), String> {
    let pix_fmt = encoder_pixel_format(encoder);
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-f".into(),
        "lavfi".into(),
        "-i".into(),
        "color=c=black:s=256x144:r=30:d=0.05".into(),
        "-frames:v".into(),
        "1".into(),
        "-vf".into(),
        format!("format={}", pix_fmt),
        "-c:v".into(),
        encoder.into(),
        "-b:v".into(),
        "1000k".into(),
        "-g".into(),
        "30".into(),
        "-bf".into(),
        "0".into(),
        "-pix_fmt".into(),
        pix_fmt.into(),
    ];
    append_encoder_flags(&mut args, encoder);
    args.extend(["-f".into(), "null".into(), "-".into()]);

    let mut cmd = std::process::Command::new(ffmpeg_bin);
    configure_std_command(&mut cmd);
    let output = cmd
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| e.to_string())?;

    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first_err = stderr
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("encoder probe failed")
            .trim()
            .to_string();
        Err(first_err)
    }
}

fn detect_best_h264_encoder_with_bin(
    prefer_hardware: bool,
    ffmpeg_bin: &Path,
    encoders_out: &str,
) -> &'static str {
    if !prefer_hardware {
        return "libx264";
    }

    if let Some(&cached) = CACHED_HW_ENCODER.get() {
        return cached;
    }

    for enc in candidate_h264_encoders(true, encoders_out) {
        if enc == "libx264" {
            let _ = CACHED_HW_ENCODER.set("libx264");
            return "libx264";
        }
        match probe_h264_encoder(ffmpeg_bin, enc) {
            Ok(()) => {
                info!(encoder = enc, "probed working H.264 hardware encoder");
                let _ = CACHED_HW_ENCODER.set(enc);
                return enc;
            }
            Err(reason) => {
                warn!(encoder = enc, reason = %reason, "H.264 hardware encoder unavailable, trying next");
            }
        }
    }

    let _ = CACHED_HW_ENCODER.set("libx264");
    "libx264"
}

#[cfg(target_os = "windows")]
fn supports_windows_ddagrab(ffmpeg_bin: &Path) -> bool {
    *CACHED_WINDOWS_DDAGRAB.get_or_init(|| {
        let mut cmd = std::process::Command::new(ffmpeg_bin);
        configure_std_command(&mut cmd);
        let ok = cmd
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-filter_complex",
                "ddagrab=output_idx=0:framerate=30:draw_mouse=1,hwdownload,format=bgra",
                "-frames:v",
                "1",
                "-f",
                "null",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        info!(ddagrab = ok, "probed Windows DXGI Desktop Duplication (ddagrab)");
        ok
    })
}

#[cfg(not(target_os = "windows"))]
fn supports_windows_ddagrab(_ffmpeg_bin: &Path) -> bool {
    false
}

/// Detect the best actually-working low-latency H.264 encoder for FFmpeg paths.
pub fn detect_best_h264_encoder(prefer_hardware: bool) -> &'static str {
    if !prefer_hardware {
        return "libx264";
    }

    if let Some(&cached) = CACHED_HW_ENCODER.get() {
        return cached;
    }

    let Some(ffmpeg_bin) = resolve_ffmpeg_bin() else {
        return "libx264";
    };

    let encoders_out = list_ffmpeg_encoders_output(&ffmpeg_bin);
    detect_best_h264_encoder_with_bin(true, &ffmpeg_bin, &encoders_out)
}

/// Manages an active capture + hardware-encode -> local loopback RTP pipeline.
pub struct CapturePipeline {
    primary_child: Mutex<Option<Child>>,
    #[cfg(target_os = "windows")]
    windows_audio: Mutex<Option<windows_audio::WindowsSystemAudioCapture>>,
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
                "ObsWhip mode does not launch local capture pipeline"
            ));
        }

        let recent_logs = Arc::new(Mutex::new(VecDeque::with_capacity(60)));

        // On macOS, Screen, Window, and TestPattern run 100% natively (zero FFmpeg!)
        #[cfg(target_os = "macos")]
        if matches!(
            config.source_kind,
            CaptureSourceKind::Screen | CaptureSourceKind::Window | CaptureSourceKind::TestPattern
        ) {
            return Self::start_macos_native(
                config,
                video_rtp_port,
                audio_rtp_port,
                recent_logs,
            )
            .await;
        }

        let prefer_hardware = config.prefer_hardware;
        let is_screen = config.source_kind == CaptureSourceKind::Screen;
        let (ffmpeg_bin, encoders_to_try, use_windows_ddagrab) = tokio::task::spawn_blocking(move || {
            let bin = resolve_ffmpeg_bin()?;
            let encoders_out = list_ffmpeg_encoders_output(&bin);
            let all_candidates = candidate_h264_encoders(prefer_hardware, &encoders_out);
            let best = detect_best_h264_encoder_with_bin(prefer_hardware, &bin, &encoders_out);
            let use_ddagrab = is_screen && supports_windows_ddagrab(&bin);

            let mut ordered = Vec::with_capacity(all_candidates.len());
            ordered.push(best);
            if let Some(pos) = all_candidates.iter().position(|&e| e == best) {
                for &enc in &all_candidates[pos + 1..] {
                    if !ordered.contains(&enc) {
                        ordered.push(enc);
                    }
                }
            }
            if !ordered.contains(&"libx264") {
                ordered.push("libx264");
            }
            Some((bin, ordered, use_ddagrab))
        })
        .await
        .context("failed to probe FFmpeg environment")?
        .ok_or_else(|| {
            anyhow!(
                "未检测到 ffmpeg，请先安装 ffmpeg（macOS: brew install ffmpeg / Windows: winget install Gyan.FFmpeg / Linux: apt install ffmpeg）"
            )
        })?;

        let mut last_err = String::from("FFmpeg 进程启动后立即退出");

        for encoder in encoders_to_try {
            let args = build_ffmpeg_args(
                config,
                encoder,
                video_rtp_port,
                audio_rtp_port,
                use_windows_ddagrab,
            );
            info!(
                ffmpeg = %ffmpeg_bin.display(),
                encoder,
                use_windows_ddagrab,
                ?args,
                "starting FFmpeg capture pipeline"
            );
            push_log(
                &recent_logs,
                format!("[twister] trying FFmpeg encoder: {}", encoder),
            )
            .await;

            let mut cmd = Command::new(&ffmpeg_bin);
            configure_tokio_command(&mut cmd);
            cmd.args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .kill_on_drop(true);

            let mut child = cmd
                .spawn()
                .context("failed to spawn ffmpeg capture process")?;

            let attempt_logs = Arc::new(Mutex::new(VecDeque::with_capacity(32)));
            if let Some(stderr) = child.stderr.take() {
                spawn_log_collector(
                    "ffmpeg",
                    stderr,
                    Arc::clone(&recent_logs),
                    Some(Arc::clone(&attempt_logs)),
                );
            }

            // Monitor briefly to catch immediate encoder/device initialization failures and allow fallback
            let mut failed_reason: Option<String> = None;
            let startup_deadline = tokio::time::Instant::now() + Duration::from_millis(900);
            while tokio::time::Instant::now() < startup_deadline {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        // Allow stderr collector a brief moment to drain final lines
                        tokio::time::sleep(Duration::from_millis(60)).await;
                        let logs = attempt_logs.lock().await;
                        let detail = logs
                            .iter()
                            .find(|l| {
                                let lower = l.to_ascii_lowercase();
                                lower.contains("error")
                                    || lower.contains("failed")
                                    || lower.contains("not support")
                                    || lower.contains("invalid")
                                    || lower.contains("unrecognized")
                            })
                            .or_else(|| logs.back())
                            .cloned()
                            .unwrap_or_else(|| format!("exit status {}", status));
                        warn!(
                            encoder,
                            ?status,
                            detail = %detail,
                            "FFmpeg exited during startup; trying next encoder"
                        );
                        failed_reason = Some(format!("{} 启动失败: {}", encoder, detail));
                        break;
                    }
                    Ok(None) => {
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                    Err(err) => {
                        let _ = child.kill().await;
                        failed_reason = Some(format!("{} 状态检测失败: {}", encoder, err));
                        break;
                    }
                }
            }

            if let Some(reason) = failed_reason {
                last_err = reason;
                continue;
            }

            info!(encoder, "FFmpeg capture pipeline active");
            push_log(
                &recent_logs,
                format!("[twister] active FFmpeg encoder: {}", encoder),
            )
            .await;

            #[cfg(target_os = "windows")]
            let windows_audio = {
                let want_system_audio = config.capture_system_audio
                    && matches!(
                        config.source_kind,
                        CaptureSourceKind::Screen | CaptureSourceKind::Window
                    )
                    && config
                        .audio_device
                        .as_deref()
                        .map(|a| a.is_empty())
                        .unwrap_or(true);

                if want_system_audio {
                    let bin_for_audio = ffmpeg_bin.clone();
                    match tokio::task::spawn_blocking(move || {
                        windows_audio::WindowsSystemAudioCapture::start(
                            &bin_for_audio,
                            audio_rtp_port,
                        )
                    })
                    .await
                    {
                        Ok(Ok(audio_cap)) => {
                            push_log(
                                &recent_logs,
                                format!("[twister] active audio: {}", audio_cap.summary()),
                            )
                            .await;
                            Some(audio_cap)
                        }
                        Ok(Err(err)) => {
                            warn!(error = %err, "Windows WASAPI loopback audio unavailable (continuing video-only)");
                            push_log(
                                &recent_logs,
                                format!("[twister] 系统声音内录不可用（仅视频推流）: {}", err),
                            )
                            .await;
                            None
                        }
                        Err(err) => {
                            warn!(error = %err, "Windows WASAPI audio task join error");
                            None
                        }
                    }
                } else {
                    None
                }
            };

            return Ok(Arc::new(Self {
                primary_child: Mutex::new(Some(child)),
                #[cfg(target_os = "windows")]
                windows_audio: Mutex::new(windows_audio),
                encoder: encoder.to_string(),
                recent_logs,
            }));
        }

        Err(anyhow!("所有视频编码器均启动失败（{}）", last_err))
    }

    #[cfg(target_os = "macos")]
    async fn start_macos_native(
        config: &CaptureConfig,
        video_rtp_port: u16,
        audio_rtp_port: u16,
        recent_logs: Arc<Mutex<VecDeque<String>>>,
    ) -> Result<Arc<Self>> {
        let helper_path = ensure_sck_helper_path()?;
        let fps = config.fps.clamp(15, 120);
        let width = config.width.clamp(320, 3840);
        let height = config.height.clamp(240, 2160);
        let bitrate = config.bitrate_kbps.clamp(500, 30_000);

        let mut args: Vec<String> = vec![
            "--width".into(),
            width.to_string(),
            "--height".into(),
            height.to_string(),
            "--fps".into(),
            fps.to_string(),
            "--bitrate".into(),
            bitrate.to_string(),
            "--video-port".into(),
            video_rtp_port.to_string(),
            "--audio-port".into(),
            audio_rtp_port.to_string(),
        ];

        match config.source_kind {
            CaptureSourceKind::TestPattern => {
                args.push("--test-pattern".into());
            }
            CaptureSourceKind::Window => {
                args.push("--window".into());
                args.push(config.source_id.clone());
                if config.capture_system_audio {
                    args.push("--system-audio".into());
                }
            }
            CaptureSourceKind::Screen => {
                args.push("--display".into());
                args.push(if config.source_id.is_empty() {
                    "0".into()
                } else {
                    config.source_id.clone()
                });
                if config.capture_system_audio {
                    args.push("--system-audio".into());
                }
            }
            _ => {}
        }

        info!(?args, "starting macOS zero-FFmpeg native capture engine");

        let mut cmd = Command::new(&helper_path);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .context("failed to launch macOS native capture engine")?;

        let stderr = child
            .stderr
            .take()
            .context("missing stderr from macOS native capture engine")?;
        let mut reader = BufReader::new(stderr).lines();

        // Wait up to 6s for `TWISTER_NATIVE_READY WxH` (first hardware-encoded frame) or permission error
        let mut ready_geom: Option<String> = None;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(6);
        while tokio::time::Instant::now() < deadline {
            match tokio::time::timeout(Duration::from_millis(400), reader.next_line()).await {
                Ok(Ok(Some(line))) => {
                    push_log(&recent_logs, format!("[native] {}", line)).await;
                    if let Some(geom) = line.strip_prefix("TWISTER_NATIVE_READY ") {
                        ready_geom = Some(geom.trim().to_string());
                        break;
                    }
                    if line.starts_with("ERROR:") {
                        let _ = child.kill().await;
                        return Err(anyhow!(
                            line.trim_start_matches("ERROR:").trim().to_string()
                        ));
                    }
                }
                Ok(Ok(None)) => break,
                Ok(Err(_)) => break,
                Err(_) => {
                    if let Ok(Some(_)) = child.try_wait() {
                        break;
                    }
                }
            }
        }

        if let Some(geom) = ready_geom {
            info!(
                geom = %geom,
                system_audio = config.capture_system_audio,
                "macOS native VideoToolbox + AudioToolbox RTP stream active"
            );
        } else {
            let _ = child.kill().await;
            let logs = recent_logs.lock().await;
            let detail = logs.back().cloned().unwrap_or_else(|| {
                "未能在 6 秒内收到 macOS 屏幕帧（请在 系统设置→隐私与安全性→录屏与系统录音 确认已授权）"
                    .to_string()
            });
            return Err(anyhow!(detail));
        }

        // Drain remaining diagnostics in background
        let logs_bg = Arc::clone(&recent_logs);
        tokio::spawn(async move {
            while let Ok(Some(line)) = reader.next_line().await {
                debug!(target: "native_capture", "{}", line);
                push_log(&logs_bg, format!("[native] {}", line)).await;
            }
        });

        Ok(Arc::new(Self {
            primary_child: Mutex::new(Some(child)),
            encoder: "VideoToolbox (Native Zero-FFmpeg)".to_string(),
            recent_logs,
        }))
    }

    pub fn encoder(&self) -> &str {
        &self.encoder
    }

    pub async fn is_running(&self) -> bool {
        let mut guard = self.primary_child.lock().await;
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
        #[cfg(target_os = "windows")]
        if let Some(mut audio) = self.windows_audio.lock().await.take() {
            let _ = tokio::task::spawn_blocking(move || audio.stop()).await;
        }
        if let Some(mut child) = self.primary_child.lock().await.take() {
            if let Err(err) = child.kill().await {
                warn!(error = %err, "failed to kill capture process");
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
    attempt_logs: Option<Arc<Mutex<VecDeque<String>>>>,
) {
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = reader.next_line().await {
            debug!(target: "capture", "[{}] {}", tag, line);
            let formatted = format!("[{}] {}", tag, line);
            push_log(&logs, formatted.clone()).await;
            if let Some(ref extra) = attempt_logs {
                push_log(extra, formatted).await;
            }
        }
    });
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
        "h264_qsv" => {
            args.extend([
                "-preset".into(),
                "veryfast".into(),
                "-profile:v".into(),
                "baseline".into(),
                "-low_delay_brc".into(),
                "1".into(),
                "-forced_idr".into(),
                "1".into(),
                "-async_depth".into(),
                "1".into(),
            ]);
        }
        "h264_amf" => {
            args.extend([
                "-usage".into(),
                "ultralowlatency".into(),
                "-profile:v".into(),
                "constrained_baseline".into(),
                "-quality".into(),
                "speed".into(),
                "-rc".into(),
                "cbr".into(),
            ]);
        }
        "h264_mf" => {
            args.extend([
                "-hw_encoding".into(),
                "1".into(),
                "-rate_control".into(),
                "cbr".into(),
                "-scenario".into(),
                "live_streaming".into(),
            ]);
        }
        "h264_vaapi" => {
            args.extend(["-profile:v".into(), "constrained_baseline".into()]);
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
    use_windows_ddagrab: bool,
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
    let gop_str = (effective_fps * 2).to_string();
    let clamped_bitrate = config.bitrate_kbps.clamp(500, 30_000);
    let bitrate_str = format!("{}k", clamped_bitrate);
    let bufsize_str = format!("{}k", (clamped_bitrate / 2).max(500));
    let pix_fmt = encoder_pixel_format(encoder);
    let target_w = config.width.clamp(320, 3840);
    let target_h = config.height.clamp(240, 2160);
    let scale_filter = format!(
        "scale=w={}:h={}:flags=fast_bilinear:force_original_aspect_ratio=decrease,pad=ceil(iw/2)*2:ceil(ih/2)*2,format={}",
        target_w, target_h, pix_fmt
    );

    let mut has_audio = false;
    let mut audio_input_idx = "0:a:0";
    #[allow(unused_mut)]
    let mut using_filter_complex_video = false;
    #[allow(unused_mut)]
    let mut using_direct_d3d11 = false;
    #[cfg(not(target_os = "windows"))]
    let _ = use_windows_ddagrab;

    match config.source_kind {
        CaptureSourceKind::TestPattern => {
            has_audio = true;
            audio_input_idx = "1:a:0";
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
        CaptureSourceKind::Camera | CaptureSourceKind::Screen | CaptureSourceKind::Window => {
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
                let can_ddagrab = use_windows_ddagrab
                    && config.source_kind == CaptureSourceKind::Screen
                    && (config.source_id.is_empty()
                        || config.source_id == "desktop"
                        || config.source_id.chars().all(|c| c.is_ascii_digit()));

                if can_ddagrab {
                    let output_idx = if config.source_id.chars().all(|c| c.is_ascii_digit())
                        && !config.source_id.is_empty()
                    {
                        config.source_id.as_str()
                    } else {
                        "0"
                    };
                    using_filter_complex_video = true;
                    // For 1080p+ on h264_mf, feed ddagrab D3D11 GPU surfaces straight into the
                    // MediaFoundation hardware encoder with zero CPU hwdownload/swscale (~4.5x less CPU).
                    if encoder == "h264_mf" && target_w >= 1920 && target_h >= 1080 {
                        using_direct_d3d11 = true;
                        args.extend([
                            "-filter_complex".into(),
                            format!(
                                "ddagrab=output_idx={}:framerate={}:draw_mouse=1[vout]",
                                output_idx, effective_fps
                            ),
                        ]);
                    } else {
                        args.extend([
                            "-filter_complex".into(),
                            format!(
                                "ddagrab=output_idx={}:framerate={}:draw_mouse=1,hwdownload,format=bgra,{}[vout]",
                                output_idx, effective_fps, scale_filter
                            ),
                        ]);
                    }
                } else {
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
                if let Some(audio) = config.audio_device.as_deref().filter(|a| !a.is_empty()) {
                    has_audio = true;
                    audio_input_idx = if using_filter_complex_video {
                        "0:a:0"
                    } else {
                        "1:a:0"
                    };
                    args.extend([
                        "-f".into(),
                        "dshow".into(),
                        "-i".into(),
                        format!("audio={}", audio),
                    ]);
                }
            }

            #[cfg(target_os = "linux")]
            {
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
                if config.capture_system_audio {
                    has_audio = true;
                    audio_input_idx = "1:a:0";
                    args.extend(["-f".into(), "pulse".into(), "-i".into(), "default".into()]);
                }
            }
        }
        CaptureSourceKind::ObsWhip => {}
    }

    if using_filter_complex_video {
        // Enforce constant-framerate monotonic timestamps for ddagrab so WebRTC never sees duplicate DTS
        args.extend([
            "-map".into(),
            "[vout]".into(),
            "-an".into(),
            "-fps_mode".into(),
            "cfr".into(),
            "-r".into(),
            fps_str.clone(),
        ]);
    } else {
        args.extend([
            "-map".into(),
            "0:v:0".into(),
            "-an".into(),
            "-vf".into(),
            scale_filter,
        ]);
    }

    args.extend([
        "-c:v".into(),
        encoder.into(),
        "-b:v".into(),
        bitrate_str.clone(),
        "-maxrate".into(),
        bitrate_str,
        "-bufsize".into(),
        bufsize_str,
        "-g".into(),
        gop_str.clone(),
        "-keyint_min".into(),
        gop_str,
        "-bf".into(),
        "0".into(),
    ]);

    if !using_direct_d3d11 {
        args.extend(["-pix_fmt".into(), pix_fmt.into()]);
    }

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
            audio_input_idx.into(),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_screen_config() -> CaptureConfig {
        CaptureConfig {
            source_id: "desktop".into(),
            source_kind: CaptureSourceKind::Screen,
            audio_device: None,
            capture_system_audio: false,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 8000,
            prefer_hardware: true,
        }
    }

    #[test]
    fn hardware_encoders_use_matching_pixel_format_and_no_x264_flags() {
        let cfg = sample_screen_config();
        for enc in [
            "h264_nvenc",
            "h264_qsv",
            "h264_amf",
            "h264_mf",
            "h264_vaapi",
            "h264_videotoolbox",
        ] {
            let args = build_ffmpeg_args(&cfg, enc, 50000, 50002, false);
            assert!(
                !args.iter().any(|a| a == "-x264-params"),
                "encoder {} must not receive -x264-params: {:?}",
                enc,
                args
            );
            let expected_fmt = encoder_pixel_format(enc);
            assert!(
                args.windows(2)
                    .any(|w| w[0] == "-pix_fmt" && w[1] == expected_fmt),
                "encoder {} expected -pix_fmt {}",
                enc,
                expected_fmt
            );
            assert!(
                args.iter()
                    .any(|a| a.contains(&format!("format={}", expected_fmt))),
                "encoder {} expected scale filter format={}",
                enc,
                expected_fmt
            );
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_ddagrab_uses_filter_complex_and_maps_vout() {
        let cfg = sample_screen_config();
        let args = build_ffmpeg_args(&cfg, "h264_mf", 50000, 50002, true);
        assert!(args
            .windows(2)
            .any(|w| w[0] == "-filter_complex" && w[1].contains("ddagrab=") && !w[1].contains("hwdownload")));
        assert!(args.windows(2).any(|w| w[0] == "-map" && w[1] == "[vout]"));
        assert!(args.windows(2).any(|w| w[0] == "-fps_mode" && w[1] == "cfr"));
        assert!(args.windows(2).any(|w| w[0] == "-hw_encoding" && w[1] == "1"));
        assert!(!args.iter().any(|a| a == "gdigrab"));
        assert!(!args.iter().any(|a| a == "-vf"));
    }

    #[test]
    fn libx264_uses_yuv420p_and_repeat_headers() {
        let cfg = sample_screen_config();
        let args = build_ffmpeg_args(&cfg, "libx264", 50000, 50002, false);
        assert!(args.windows(2).any(|w| w[0] == "-pix_fmt" && w[1] == "yuv420p"));
        assert!(args
            .windows(2)
            .any(|w| w[0] == "-x264-params" && w[1].contains("repeat-headers=1")));
    }

    #[test]
    fn candidate_list_respects_prefer_hardware_and_always_ends_with_libx264() {
        let fake_out = " V....D libx264\n V....D h264_nvenc\n V..... h264_qsv\n V....D h264_amf\n V....D h264_mf\n V....D h264_videotoolbox\n V....D h264_vaapi\n";
        assert_eq!(candidate_h264_encoders(false, fake_out), vec!["libx264"]);

        let hw = candidate_h264_encoders(true, fake_out);
        assert_eq!(hw.last().copied(), Some("libx264"));
        #[cfg(target_os = "windows")]
        assert_eq!(
            hw,
            vec!["h264_nvenc", "h264_mf", "h264_qsv", "h264_amf", "libx264"]
        );
    }

    #[tokio::test]
    async fn live_test_pattern_streams_rtp_packets_when_ffmpeg_available() {
        if std::env::var_os("CI").is_some()
            || (!has_native_capture_engine() && !check_ffmpeg_available())
        {
            return;
        }

        let video_udp = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind video udp");
        let audio_udp = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind audio udp");
        let video_port = video_udp.local_addr().unwrap().port();
        let audio_port = audio_udp.local_addr().unwrap().port();

        let cfg = CaptureConfig {
            source_id: "testsrc".into(),
            source_kind: CaptureSourceKind::TestPattern,
            audio_device: None,
            capture_system_audio: false,
            width: 640,
            height: 360,
            fps: 30,
            bitrate_kbps: 2000,
            prefer_hardware: true,
        };

        let pipeline = CapturePipeline::start(&cfg, video_port, audio_port)
            .await
            .expect("test pattern pipeline should start cleanly");
        assert!(pipeline.is_running().await);
        eprintln!("active test pattern encoder: {}", pipeline.encoder());

        let mut buf = vec![0u8; 65536];
        let recv_res = tokio::time::timeout(Duration::from_secs(4), video_udp.recv(&mut buf)).await;
        let n = recv_res
            .expect("timed out waiting for video RTP packet")
            .expect("udp recv failed");
        assert!(n > 12, "expected valid RTP packet (>12 bytes), got {}", n);

        pipeline.stop().await;
    }

    #[cfg(target_os = "windows")]
    #[tokio::test]
    async fn windows_desktop_capture_streams_rtp_packets_locally() {
        if std::env::var_os("CI").is_some() || !check_ffmpeg_available() {
            return;
        }

        let video_udp = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind video udp");
        let audio_udp = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind audio udp");
        let video_port = video_udp.local_addr().unwrap().port();
        let audio_port = audio_udp.local_addr().unwrap().port();

        let cfg = CaptureConfig {
            source_id: "desktop".into(),
            source_kind: CaptureSourceKind::Screen,
            audio_device: None,
            capture_system_audio: true,
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate_kbps: 8000,
            prefer_hardware: true,
        };

        let pipeline = CapturePipeline::start(&cfg, video_port, audio_port)
            .await
            .expect("Windows desktop capture pipeline should start cleanly");
        assert!(pipeline.is_running().await);
        eprintln!("active Windows desktop encoder: {}", pipeline.encoder());

        let mut buf = vec![0u8; 65536];
        let recv_res = tokio::time::timeout(Duration::from_secs(4), video_udp.recv(&mut buf)).await;
        let n = recv_res
            .expect("timed out waiting for Windows desktop RTP packet")
            .expect("udp recv failed");
        assert!(n > 12, "expected valid RTP packet (>12 bytes), got {}", n);

        let mut audio_buf = vec![0u8; 16384];
        let audio_res =
            tokio::time::timeout(Duration::from_secs(4), audio_udp.recv(&mut audio_buf)).await;
        let an = audio_res
            .expect("timed out waiting for Windows WASAPI loopback audio RTP packet")
            .expect("audio udp recv failed");
        assert!(
            an > 12,
            "expected valid audio RTP packet (>12 bytes), got {}",
            an
        );

        pipeline.stop().await;
    }
}
