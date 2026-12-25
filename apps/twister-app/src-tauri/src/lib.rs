#[cfg(not(any(target_os = "android", target_os = "ios")))]
use std::sync::Arc;

use qrcode::render::svg;
use qrcode::QrCode;
use serde::Serialize;
use tauri::{Emitter, Manager, State};
use tokio::sync::Mutex;
use tracing::warn;
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use tracing::info;
use twister_core::{detect_lan_ips, local_hostname, LanDiscoveryScanner};
use twister_protocol::{
    AudioDeviceInfo, CaptureSourceInfo, DiscoveredHost, ServerStatus, StartHostRequest,
};

#[cfg(not(any(target_os = "android", target_os = "ios")))]
use tauri::menu::{Menu, MenuItem};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use twister_capture::{
    check_ffmpeg_available, has_native_capture_engine, list_audio_devices as capture_list_audio,
    list_capture_sources as capture_list_sources, CapturePipeline,
};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use twister_core::{ServerConfig, TwisterServer};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use twister_protocol::{CaptureSourceKind, DEFAULT_ROOM_ID};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformCapabilities {
    pub is_desktop: bool,
    pub os: String,
    pub has_ffmpeg: bool,
    pub has_native_capture: bool,
    pub hostname: String,
    pub lan_ips: Vec<String>,
}

struct AppState {
    scanner: Mutex<Option<LanDiscoveryScanner>>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    server: Mutex<Option<Arc<TwisterServer>>>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    capture: Mutex<Option<Arc<CapturePipeline>>>,
}

impl AppState {
    fn new() -> Self {
        Self {
            scanner: Mutex::new(None),
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            server: Mutex::new(None),
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            capture: Mutex::new(None),
        }
    }
}

#[tauri::command]
async fn get_platform_capabilities() -> PlatformCapabilities {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let (is_desktop, has_ffmpeg, has_native_capture) =
        (true, check_ffmpeg_available(), has_native_capture_engine());
    #[cfg(any(target_os = "android", target_os = "ios"))]
    let (is_desktop, has_ffmpeg, has_native_capture) = (false, false, false);

    PlatformCapabilities {
        is_desktop,
        os: std::env::consts::OS.to_string(),
        has_ffmpeg,
        has_native_capture,
        hostname: local_hostname(),
        lan_ips: detect_lan_ips().into_iter().map(|ip| ip.to_string()).collect(),
    }
}

#[tauri::command]
async fn get_discovered_hosts(state: State<'_, AppState>) -> Result<Vec<DiscoveredHost>, String> {
    let guard = state.scanner.lock().await;
    if let Some(scanner) = guard.as_ref() {
        Ok(scanner.list_hosts().await)
    } else {
        Ok(Vec::new())
    }
}

#[tauri::command]
async fn refresh_lan_discovery(state: State<'_, AppState>) -> Result<Vec<DiscoveredHost>, String> {
    let guard = state.scanner.lock().await;
    if let Some(scanner) = guard.as_ref() {
        scanner.trigger_probe().await;
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        Ok(scanner.list_hosts().await)
    } else {
        Ok(Vec::new())
    }
}

#[tauri::command]
async fn list_capture_sources() -> Vec<CaptureSourceInfo> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        capture_list_sources()
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        Vec::new()
    }
}

#[tauri::command]
async fn list_audio_devices() -> Vec<AudioDeviceInfo> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        capture_list_audio()
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        Vec::new()
    }
}

#[tauri::command]
async fn generate_qr_svg(content: String) -> Result<String, String> {
    let code = QrCode::new(content.as_bytes()).map_err(|e| e.to_string())?;
    let image = code
        .render::<svg::Color>()
        .min_dimensions(180, 180)
        .dark_color(svg::Color("#0f172a"))
        .light_color(svg::Color("#ffffff"))
        .quiet_zone(true)
        .build();
    Ok(image)
}

#[tauri::command]
async fn start_hosting(
    req: StartHostRequest,
    state: State<'_, AppState>,
) -> Result<ServerStatus, String> {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = (req, state);
        Err("当前版本仅支持桌面端一键开服，移动端用于局域网观看".to_string())
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        stop_hosting_internal(&state).await;

        let server = TwisterServer::start(ServerConfig {
            port: req.port,
            room_id: DEFAULT_ROOM_ID.to_string(),
            room_title: if req.room_title.trim().is_empty() {
                format!("{} 的局域网直播", local_hostname())
            } else {
                req.room_title.trim().to_string()
            },
            password: req.password,
            enable_mdns: true,
            enable_tls: req.enable_tls,
        })
        .await
        .map_err(|e| format!("启动服务端失败: {}", e))?;

        if let Some(cap_cfg) = req.capture {
            server
                .room()
                .update_stream_meta(
                    cap_cfg.width,
                    cap_cfg.height,
                    cap_cfg.fps,
                    cap_cfg.bitrate_kbps,
                )
                .await;

            if cap_cfg.source_kind != CaptureSourceKind::ObsWhip {
                match CapturePipeline::start(
                    &cap_cfg,
                    server.local_rtp_video_port(),
                    server.local_rtp_audio_port(),
                )
                .await
                {
                    Ok(pipeline) => {
                        info!(encoder = pipeline.encoder(), "desktop capture pipeline active");
                        *state.capture.lock().await = Some(pipeline);
                    }
                    Err(err) => {
                        server.shutdown().await;
                        return Err(format!("启动采集推流失败: {}", err));
                    }
                }
            }
        }

        let status = server.status_for_host().await;
        *state.server.lock().await = Some(server);
        Ok(status)
    }
}

#[tauri::command]
async fn stop_hosting(state: State<'_, AppState>) -> Result<(), String> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        stop_hosting_internal(&state).await;
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = state;
    }
    Ok(())
}

#[tauri::command]
async fn get_host_status(state: State<'_, AppState>) -> Result<Option<ServerStatus>, String> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let guard = state.server.lock().await;
        if let Some(server) = guard.as_ref() {
            Ok(Some(server.status_for_host().await))
        } else {
            Ok(None)
        }
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = state;
        Ok(None)
    }
}

#[tauri::command]
async fn get_capture_logs(state: State<'_, AppState>) -> Result<Vec<String>, String> {
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let guard = state.capture.lock().await;
        if let Some(cap) = guard.as_ref() {
            Ok(cap.recent_logs().await)
        } else {
            Ok(Vec::new())
        }
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = state;
        Ok(Vec::new())
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
async fn stop_hosting_internal(state: &AppState) {
    if let Some(cap) = state.capture.lock().await.take() {
        cap.stop().await;
    }
    if let Some(srv) = state.server.lock().await.take() {
        srv.shutdown().await;
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn setup_desktop_tray(app: &tauri::App) -> tauri::Result<()> {
    let show_item = MenuItem::with_id(app, "show", "显示 Twister 主窗口", true, None::<&str>)?;
    let stop_item = MenuItem::with_id(app, "stop", "停止当前直播", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "退出 Twister", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show_item, &stop_item, &quit_item])?;

    let mut builder = TrayIconBuilder::with_id("twister-tray")
        .tooltip("Twister 局域网直播")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app_handle, event| match event.id().as_ref() {
            "show" => {
                if let Some(win) = app_handle.get_webview_window("main") {
                    let _ = win.show();
                    let _ = win.unminimize();
                    let _ = win.set_focus();
                }
            }
            "stop" => {
                let handle = app_handle.clone();
                tauri::async_runtime::spawn(async move {
                    let state = handle.state::<AppState>();
                    stop_hosting_internal(&state).await;
                    let _ = handle.emit("host-stopped", ());
                });
            }
            "quit" => {
                let handle = app_handle.clone();
                tauri::async_runtime::spawn(async move {
                    let state = handle.state::<AppState>();
                    stop_hosting_internal(&state).await;
                    handle.exit(0);
                });
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                if let Some(win) = tray.app_handle().get_webview_window("main") {
                    let _ = win.show();
                    let _ = win.unminimize();
                    let _ = win.set_focus();
                }
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }

    builder.build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "twister_core=info,twister_capture=info,twister_app_lib=info".into()),
        )
        .try_init();

    tauri::Builder::default()
        .manage(AppState::new())
        .setup(|app| {
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if let Err(err) = setup_desktop_tray(app) {
                warn!(error = %err, "failed to initialize desktop system tray");
            }

            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                match LanDiscoveryScanner::start() {
                    Ok(scanner) => {
                        let mut rx = scanner.subscribe();
                        {
                            let state = handle.state::<AppState>();
                            *state.scanner.lock().await = Some(scanner);
                        }
                        while let Ok(hosts) = rx.recv().await {
                            let _ = handle.emit("lan-hosts-updated", &hosts);
                        }
                    }
                    Err(err) => {
                        warn!(error = %err, "failed to start unified LAN discovery scanner");
                    }
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let state = window.state::<AppState>();
                let is_hosting = state
                    .server
                    .try_lock()
                    .map(|g| g.is_some())
                    .unwrap_or(false);
                if is_hosting {
                    api.prevent_close();
                    let _ = window.hide();
                    info!("main window hidden to system tray while broadcasting");
                }
            }
            #[cfg(any(target_os = "android", target_os = "ios"))]
            let _ = (window, event);
        })
        .invoke_handler(tauri::generate_handler![
            get_platform_capabilities,
            get_discovered_hosts,
            refresh_lan_discovery,
            list_capture_sources,
            list_audio_devices,
            generate_qr_svg,
            start_hosting,
            stop_hosting,
            get_host_status,
            get_capture_logs,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Twister Tauri application");
}
