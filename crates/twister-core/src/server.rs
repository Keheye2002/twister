use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto::Builder as AutoConnBuilder;
use serde::Deserialize;
use tokio::sync::{oneshot, Mutex};
use tokio_rustls::TlsAcceptor;
use tower::Service;
use tower_http::cors::CorsLayer;
use tracing::{debug, info, warn};
use twister_protocol::{
    RecordingStatus, RoomInfo, ServerStatus, UpdateRoomSettingsRequest, VerifyPasswordRequest,
    VerifyPasswordResponse, ViewerEntry, WsClientCommand, WsServerEvent, DEFAULT_PORT,
    DEFAULT_ROOM_ID,
};

use crate::discovery::UdpBeaconBroadcaster;
use crate::mdns::MdnsBroadcaster;
use crate::network::{detect_lan_ips, local_hostname};
use crate::room::RoomState;
use crate::sfu::SfuEngine;
use crate::tls::generate_lan_tls;
use crate::web_embed::EMBEDDED_PLAYER_HTML;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub port: u16,
    pub room_id: String,
    pub room_title: String,
    pub password: Option<String>,
    pub enable_mdns: bool,
    pub enable_tls: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            room_id: DEFAULT_ROOM_ID.to_string(),
            room_title: format!("{} 的局域网直播", local_hostname()),
            password: None,
            enable_mdns: true,
            enable_tls: false,
        }
    }
}

#[derive(Clone)]
struct AppState {
    room: Arc<RoomState>,
    lan_ips: Vec<String>,
    primary_url: String,
    port: u16,
    tls_enabled: bool,
    cert_pem: Option<String>,
}

/// Running Twister server handle (can be embedded in Desktop App or run standalone).
pub struct TwisterServer {
    port: u16,
    lan_ips: Vec<String>,
    primary_url: String,
    tls_enabled: bool,
    scheme: String,
    room: Arc<RoomState>,
    shutdown_tx: Mutex<Option<oneshot::Sender<()>>>,
    mdns: Mutex<Option<MdnsBroadcaster>>,
    udp_beacon: Mutex<Option<UdpBeaconBroadcaster>>,
    bg_sync_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl TwisterServer {
    pub async fn start(config: ServerConfig) -> Result<Arc<Self>> {
        let sfu = SfuEngine::new().await?;
        let lan_ip_addrs = detect_lan_ips();
        let primary_ip: Ipv4Addr = lan_ip_addrs[0];
        let lan_ips: Vec<String> = lan_ip_addrs.iter().map(|ip| ip.to_string()).collect();

        let bind_addr = SocketAddr::from(([0, 0, 0, 0], config.port));
        let listener = tokio::net::TcpListener::bind(bind_addr)
            .await
            .with_context(|| format!("failed to bind Twister HTTP server on {}", bind_addr))?;
        let actual_port = listener.local_addr()?.port();
        let scheme = if config.enable_tls { "https" } else { "http" }.to_string();
        let primary_url = format!("{}://{}:{}", scheme, primary_ip, actual_port);
        let host_name = local_hostname();

        let tls_bundle = if config.enable_tls {
            Some(generate_lan_tls(&host_name, &lan_ip_addrs)?)
        } else {
            None
        };

        let room = RoomState::new(
            config.room_id.clone(),
            config.room_title.clone(),
            host_name.clone(),
            primary_url.clone(),
            config.password.clone(),
            sfu,
        );

        let mdns = if config.enable_mdns {
            match MdnsBroadcaster::start(
                &host_name,
                primary_ip,
                actual_port,
                &scheme,
                &config.room_id,
                &config.room_title,
                room.has_password(),
                false,
                0,
            ) {
                Ok(b) => Some(b),
                Err(err) => {
                    warn!(error = %err, "mDNS broadcast disabled (non-fatal)");
                    None
                }
            }
        } else {
            None
        };

        let udp_beacon = if config.enable_mdns {
            match UdpBeaconBroadcaster::start(
                host_name.clone(),
                primary_ip,
                actual_port,
                scheme.clone(),
                config.room_id.clone(),
                config.room_title.clone(),
                room.has_password(),
                false,
                0,
            )
            .await
            {
                Ok(b) => Some(b),
                Err(err) => {
                    warn!(error = %err, "UDP LAN beacon disabled (non-fatal)");
                    None
                }
            }
        } else {
            None
        };

        let app_state = AppState {
            room: Arc::clone(&room),
            lan_ips: lan_ips.clone(),
            primary_url: primary_url.clone(),
            port: actual_port,
            tls_enabled: config.enable_tls,
            cert_pem: tls_bundle.as_ref().map(|b| b.cert_pem.clone()),
        };

        let app = Router::new()
            .route("/", get(serve_embedded_player))
            .route("/api/health", get(api_health))
            .route("/api/info", get(api_info))
            .route("/api/cert.pem", get(api_cert_pem))
            .route("/api/rooms", get(api_rooms))
            .route("/api/rooms/{id}/verify", post(api_verify_password))
            .route("/api/rooms/{id}/settings", post(api_update_settings))
            .route("/api/rooms/{id}/clear-chat", post(api_clear_chat))
            .route("/api/rooms/{id}/viewers", get(api_list_viewers))
            .route("/api/rooms/{id}/kick/{vid}", post(api_kick_viewer))
            .route("/api/rooms/{id}/keyframe", post(api_force_keyframe))
            .route("/api/rooms/{id}/recording/start", post(api_recording_start))
            .route("/api/rooms/{id}/recording/stop", post(api_recording_stop))
            .route("/api/rooms/{id}/whip", post(api_whip_publish))
            .route("/api/rooms/{id}/whip/{sid}", delete(api_whip_delete))
            .route("/api/rooms/{id}/whep", post(api_whep_subscribe))
            .route("/api/rooms/{id}/whep/{sid}", delete(api_whep_delete))
            .route("/ws/rooms/{id}", get(ws_room_handler))
            .layer(CorsLayer::permissive())
            .with_state(app_state);

        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();

        if let Some(bundle) = tls_bundle {
            let acceptor = TlsAcceptor::from(bundle.server_config);
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        _ = &mut shutdown_rx => {
                            break;
                        }
                        accept_res = listener.accept() => {
                            let Ok((tcp_stream, _remote_addr)) = accept_res else {
                                break;
                            };
                            let acceptor = acceptor.clone();
                            let app_clone = app.clone();
                            tokio::spawn(async move {
                                match acceptor.accept(tcp_stream).await {
                                    Ok(tls_stream) => {
                                        let io = TokioIo::new(tls_stream);
                                        let svc = hyper::service::service_fn(move |req: hyper::Request<Incoming>| {
                                            let mut router = app_clone.clone();
                                            async move { router.call(req).await }
                                        });
                                        if let Err(err) = AutoConnBuilder::new(TokioExecutor::new())
                                            .serve_connection_with_upgrades(io, svc)
                                            .await
                                        {
                                            debug!(error = %err, "TLS connection closed");
                                        }
                                    }
                                    Err(err) => {
                                        debug!(error = %err, "TLS handshake failed");
                                    }
                                }
                            });
                        }
                    }
                }
            });
        } else {
            tokio::spawn(async move {
                let server = axum::serve(listener, app).with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                });
                if let Err(err) = server.await {
                    warn!(error = %err, "Twister HTTP server exited with error");
                }
            });
        }

        let server = Arc::new(Self {
            port: actual_port,
            lan_ips,
            primary_url: primary_url.clone(),
            tls_enabled: config.enable_tls,
            scheme: scheme.clone(),
            room: Arc::clone(&room),
            shutdown_tx: Mutex::new(Some(shutdown_tx)),
            mdns: Mutex::new(mdns),
            udp_beacon: Mutex::new(udp_beacon),
            bg_sync_task: Mutex::new(None),
        });

        // Periodic stats & mDNS status sync task (every 2 seconds)
        let srv_weak = Arc::downgrade(&server);
        let sync_task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(2));
            let mut last_live = false;
            let mut last_viewers = 0usize;
            loop {
                interval.tick().await;
                let Some(srv) = srv_weak.upgrade() else {
                    break;
                };
                let stats = srv.room.sfu.snapshot_stats().await;
                let is_live = srv.room.sfu.is_live();
                let _ = srv.room.events_tx.send(WsServerEvent::Stats(stats.clone()));

                if is_live != last_live || stats.viewer_count != last_viewers {
                    if is_live != last_live {
                        let _ = srv
                            .room
                            .events_tx
                            .send(WsServerEvent::StreamStatus { is_live });
                    }
                    if stats.viewer_count != last_viewers {
                        let _ = srv.room.events_tx.send(WsServerEvent::ViewerCount {
                            count: stats.viewer_count,
                        });
                    }
                    last_live = is_live;
                    last_viewers = stats.viewer_count;

                    let info = srv.room.info().await;
                    if let Some(mdns_ref) = srv.mdns.lock().await.as_ref() {
                        mdns_ref.update_metadata(
                            &info.host_name,
                            &srv.scheme,
                            &info.id,
                            &info.title,
                            info.has_password,
                            info.is_live,
                            info.viewer_count,
                        );
                    }
                    if let Some(udp_ref) = srv.udp_beacon.lock().await.as_ref() {
                        udp_ref
                            .update_metadata(
                                &info.title,
                                info.has_password,
                                info.is_live,
                                info.viewer_count,
                            )
                            .await;
                    }
                }
            }
        });
        *server.bg_sync_task.lock().await = Some(sync_task);

        info!(
            url = %primary_url,
            port = actual_port,
            rtp_video = server.local_rtp_video_port(),
            rtp_audio = server.local_rtp_audio_port(),
            "Twister server started"
        );

        Ok(server)
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn primary_url(&self) -> &str {
        &self.primary_url
    }

    pub fn lan_ips(&self) -> &[String] {
        &self.lan_ips
    }

    pub fn room(&self) -> &Arc<RoomState> {
        &self.room
    }

    pub fn local_rtp_video_port(&self) -> u16 {
        self.room.sfu.local_rtp_video_port()
    }

    pub fn local_rtp_audio_port(&self) -> u16 {
        self.room.sfu.local_rtp_audio_port()
    }

    pub async fn status(&self) -> ServerStatus {
        ServerStatus {
            running: true,
            port: self.port,
            lan_ips: self.lan_ips.clone(),
            primary_url: self.primary_url.clone(),
            room: self.room.info().await,
            local_rtp_video_port: self.local_rtp_video_port(),
            local_rtp_audio_port: self.local_rtp_audio_port(),
            stats: self.room.sfu.snapshot_stats().await,
            tls_enabled: self.tls_enabled,
            host_token: None,
        }
    }

    pub async fn status_for_host(&self) -> ServerStatus {
        let mut st = self.status().await;
        st.host_token = Some(self.room.auth_token.clone());
        st
    }

    pub async fn shutdown(&self) {
        if let Some(task) = self.bg_sync_task.lock().await.take() {
            task.abort();
        }
        if let Some(tx) = self.shutdown_tx.lock().await.take() {
            let _ = tx.send(());
        }
        if let Some(mdns) = self.mdns.lock().await.take() {
            mdns.shutdown();
        }
        if let Some(udp) = self.udp_beacon.lock().await.take() {
            udp.shutdown();
        }
        self.room.sfu.shutdown().await;
        info!("Twister server stopped cleanly");
    }
}

#[derive(Deserialize)]
struct AuthQuery {
    token: Option<String>,
}

fn extract_token(headers: &HeaderMap, query: &AuthQuery) -> Option<String> {
    if let Some(ref tok) = query.token {
        return Some(tok.clone());
    }
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .map(|s| s.to_string())
}

async fn serve_embedded_player() -> Html<&'static str> {
    Html(EMBEDDED_PLAYER_HTML)
}

async fn api_health() -> impl IntoResponse {
    Json(serde_json::json!({ "ok": true, "service": "twister" }))
}

async fn api_info(State(state): State<AppState>) -> Json<ServerStatus> {
    Json(ServerStatus {
        running: true,
        port: state.port,
        lan_ips: state.lan_ips.clone(),
        primary_url: state.primary_url.clone(),
        room: state.room.info().await,
        local_rtp_video_port: state.room.sfu.local_rtp_video_port(),
        local_rtp_audio_port: state.room.sfu.local_rtp_audio_port(),
        stats: state.room.sfu.snapshot_stats().await,
        tls_enabled: state.tls_enabled,
        host_token: None,
    })
}

async fn api_cert_pem(State(state): State<AppState>) -> Response {
    match &state.cert_pem {
        Some(pem) => (
            StatusCode::OK,
            [
                (
                    header::CONTENT_TYPE,
                    "application/x-pem-file".to_string(),
                ),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=\"twister-lan-cert.pem\"".to_string(),
                ),
            ],
            pem.clone(),
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "TLS is not enabled on this server").into_response(),
    }
}

async fn api_rooms(State(state): State<AppState>) -> Json<Vec<RoomInfo>> {
    Json(vec![state.room.info().await])
}

async fn api_verify_password(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<VerifyPasswordRequest>,
) -> Response {
    if id != state.room.id {
        return (StatusCode::NOT_FOUND, "room not found").into_response();
    }
    match state.room.verify_password(&req.password) {
        Some(token) => Json(VerifyPasswordResponse {
            valid: true,
            token: Some(token),
        })
        .into_response(),
        None => (
            StatusCode::UNAUTHORIZED,
            Json(VerifyPasswordResponse {
                valid: false,
                token: None,
            }),
        )
            .into_response(),
    }
}

async fn api_update_settings(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<AuthQuery>,
    headers: HeaderMap,
    Json(req): Json<UpdateRoomSettingsRequest>,
) -> Response {
    if id != state.room.id {
        return (StatusCode::NOT_FOUND, "room not found").into_response();
    }
    let token = extract_token(&headers, &query);
    if !state.room.is_host_token(token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "host token required").into_response();
    }
    let updated = state.room.update_settings(req).await;
    Json(updated).into_response()
}

async fn api_clear_chat(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<AuthQuery>,
    headers: HeaderMap,
) -> Response {
    if id != state.room.id {
        return (StatusCode::NOT_FOUND, "room not found").into_response();
    }
    let token = extract_token(&headers, &query);
    if !state.room.is_host_token(token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "host token required").into_response();
    }
    state.room.clear_chat().await;
    StatusCode::OK.into_response()
}

async fn api_list_viewers(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<ViewerEntry>>, StatusCode> {
    if id != state.room.id {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(Json(state.room.list_viewers().await))
}

async fn api_kick_viewer(
    State(state): State<AppState>,
    Path((id, vid)): Path<(String, String)>,
    Query(query): Query<AuthQuery>,
    headers: HeaderMap,
) -> StatusCode {
    if id != state.room.id {
        return StatusCode::NOT_FOUND;
    }
    let token = extract_token(&headers, &query);
    if !state.room.is_host_token(token.as_deref()) {
        return StatusCode::UNAUTHORIZED;
    }
    if state
        .room
        .kick_viewer(&vid, "你已被主播移出直播间".to_string())
        .await
    {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    }
}

async fn api_force_keyframe(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<AuthQuery>,
    headers: HeaderMap,
) -> StatusCode {
    if id != state.room.id {
        return StatusCode::NOT_FOUND;
    }
    let token = extract_token(&headers, &query);
    if !state.room.is_host_token(token.as_deref()) {
        return StatusCode::UNAUTHORIZED;
    }
    state.room.sfu.request_keyframe().await;
    StatusCode::OK
}

async fn api_recording_start(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<AuthQuery>,
    headers: HeaderMap,
) -> Response {
    if id != state.room.id {
        return (StatusCode::NOT_FOUND, "room not found").into_response();
    }
    let token = extract_token(&headers, &query);
    if !state.room.is_host_token(token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "host token required").into_response();
    }
    match state.room.sfu.start_recording(None).await {
        Ok(st) => {
            state.room.broadcast_room_state().await;
            Json::<RecordingStatus>(st).into_response()
        }
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("recording failed: {}", err),
        )
            .into_response(),
    }
}

async fn api_recording_stop(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<AuthQuery>,
    headers: HeaderMap,
) -> Response {
    if id != state.room.id {
        return (StatusCode::NOT_FOUND, "room not found").into_response();
    }
    let token = extract_token(&headers, &query);
    if !state.room.is_host_token(token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "host token required").into_response();
    }
    let st = state.room.sfu.stop_recording().await;
    state.room.broadcast_room_state().await;
    Json::<RecordingStatus>(st).into_response()
}

async fn api_whip_publish(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: String,
) -> Response {
    if id != state.room.id {
        return (StatusCode::NOT_FOUND, "room not found").into_response();
    }
    match state.room.sfu.handle_whip_offer(body).await {
        Ok((sid, answer_sdp)) => {
            let _ = state
                .room
                .events_tx
                .send(WsServerEvent::StreamStatus { is_live: true });
            (
                StatusCode::CREATED,
                [
                    (header::CONTENT_TYPE, "application/sdp".to_string()),
                    (
                        header::LOCATION,
                        format!("/api/rooms/{}/whip/{}", id, sid),
                    ),
                ],
                answer_sdp,
            )
                .into_response()
        }
        Err(err) => (StatusCode::BAD_REQUEST, format!("WHIP error: {}", err)).into_response(),
    }
}

async fn api_whip_delete(
    State(state): State<AppState>,
    Path((id, sid)): Path<(String, String)>,
) -> StatusCode {
    if id != state.room.id {
        return StatusCode::NOT_FOUND;
    }
    if state.room.sfu.close_whip_session(&sid).await {
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    }
}

async fn api_whep_subscribe(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<AuthQuery>,
    headers: HeaderMap,
    body: String,
) -> Response {
    if id != state.room.id {
        return (StatusCode::NOT_FOUND, "room not found").into_response();
    }
    let token = extract_token(&headers, &query);
    if !state.room.check_token(token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "password required").into_response();
    }
    match state.room.sfu.handle_whep_offer(body).await {
        Ok((sid, answer_sdp)) => {
            let count = state.room.sfu.viewer_count().await;
            let _ = state
                .room
                .events_tx
                .send(WsServerEvent::ViewerCount { count });
            (
                StatusCode::CREATED,
                [
                    (header::CONTENT_TYPE, "application/sdp".to_string()),
                    (
                        header::LOCATION,
                        format!("/api/rooms/{}/whep/{}", id, sid),
                    ),
                ],
                answer_sdp,
            )
                .into_response()
        }
        Err(err) => (StatusCode::BAD_REQUEST, format!("WHEP error: {}", err)).into_response(),
    }
}

async fn api_whep_delete(
    State(state): State<AppState>,
    Path((id, sid)): Path<(String, String)>,
) -> StatusCode {
    if id != state.room.id {
        return StatusCode::NOT_FOUND;
    }
    if state.room.sfu.close_whep_session(&sid).await {
        let count = state.room.sfu.viewer_count().await;
        let _ = state
            .room
            .events_tx
            .send(WsServerEvent::ViewerCount { count });
        StatusCode::OK
    } else {
        StatusCode::NOT_FOUND
    }
}

async fn ws_room_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<AuthQuery>,
    headers: HeaderMap,
) -> Response {
    if id != state.room.id {
        return (StatusCode::NOT_FOUND, "room not found").into_response();
    }
    let token = extract_token(&headers, &query);
    if !state.room.check_token(token.as_deref()) {
        return (StatusCode::UNAUTHORIZED, "password required").into_response();
    }
    ws.on_upgrade(move |socket| handle_ws_connection(socket, state.room))
}

async fn handle_ws_connection(socket: WebSocket, room: Arc<RoomState>) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let mut rx = room.events_tx.subscribe();
    let (viewer_id, mut kick_rx) = room.register_viewer("局域网观众".to_string()).await;
    let (direct_tx, mut direct_rx) = tokio::sync::mpsc::channel::<WsServerEvent>(16);

    // Send initial room state, viewer list, and chat history
    let initial_info = room.info().await;
    if let Ok(json) = serde_json::to_string(&WsServerEvent::RoomState(initial_info)) {
        let _ = ws_tx.send(Message::Text(json.into())).await;
    }
    let history = room.chat_history().await;
    if let Ok(json) = serde_json::to_string(&WsServerEvent::ChatHistory(history)) {
        let _ = ws_tx.send(Message::Text(json.into())).await;
    }
    let roster = room.list_viewers().await;
    if let Ok(json) = serde_json::to_string(&WsServerEvent::ViewerList(roster)) {
        let _ = ws_tx.send(Message::Text(json.into())).await;
    }

    let send_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                Ok(event) = rx.recv() => {
                    if let Ok(json) = serde_json::to_string(&event) {
                        if ws_tx.send(Message::Text(json.into())).await.is_err() {
                            break;
                        }
                    }
                }
                Some(direct_ev) = direct_rx.recv() => {
                    let is_kick = matches!(direct_ev, WsServerEvent::Kicked { .. });
                    if let Ok(json) = serde_json::to_string(&direct_ev) {
                        let _ = ws_tx.send(Message::Text(json.into())).await;
                    }
                    if is_kick {
                        let _ = ws_tx.close().await;
                        break;
                    }
                }
                Ok(reason) = &mut kick_rx => {
                    if let Ok(json) = serde_json::to_string(&WsServerEvent::Kicked { reason }) {
                        let _ = ws_tx.send(Message::Text(json.into())).await;
                    }
                    let _ = ws_tx.close().await;
                    break;
                }
                else => break,
            }
        }
    });

    while let Some(Ok(msg)) = ws_rx.next().await {
        if let Message::Text(text) = msg {
            if let Ok(cmd) = serde_json::from_str::<WsClientCommand>(&text) {
                match cmd {
                    WsClientCommand::Join { nickname } => {
                        room.rename_viewer(&viewer_id, nickname).await;
                    }
                    WsClientCommand::Chat {
                        sender,
                        content,
                        color,
                    } => {
                        if !content.trim().is_empty() {
                            if let Err(err_msg) = room
                                .push_chat_from_viewer(&viewer_id, sender, content, color)
                                .await
                            {
                                let _ = direct_tx
                                    .send(WsServerEvent::Error { message: err_msg })
                                    .await;
                            }
                        }
                    }
                    WsClientCommand::Reaction { emoji } => {
                        room.push_reaction(emoji);
                    }
                    WsClientCommand::Ping => {}
                }
            }
        }
    }

    send_task.abort();
    room.unregister_viewer(&viewer_id).await;
}
