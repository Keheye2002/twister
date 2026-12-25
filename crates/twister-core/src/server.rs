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
use serde::Deserialize;
use tokio::sync::{oneshot, Mutex};
use tower_http::cors::CorsLayer;
use tracing::{info, warn};
use twister_protocol::{
    RoomInfo, ServerStatus, VerifyPasswordRequest, VerifyPasswordResponse, WsClientCommand,
    WsServerEvent, DEFAULT_PORT, DEFAULT_ROOM_ID,
};

use crate::mdns::MdnsBroadcaster;
use crate::network::{detect_lan_ips, local_hostname};
use crate::room::RoomState;
use crate::sfu::SfuEngine;
use crate::web_embed::EMBEDDED_PLAYER_HTML;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub port: u16,
    pub room_id: String,
    pub room_title: String,
    pub password: Option<String>,
    pub enable_mdns: bool,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            port: DEFAULT_PORT,
            room_id: DEFAULT_ROOM_ID.to_string(),
            room_title: format!("{} 的局域网直播", local_hostname()),
            password: None,
            enable_mdns: true,
        }
    }
}

#[derive(Clone)]
struct AppState {
    room: Arc<RoomState>,
    lan_ips: Vec<String>,
    primary_url: String,
    port: u16,
}

/// Running Twister server handle (can be embedded in Desktop App or run standalone).
pub struct TwisterServer {
    port: u16,
    lan_ips: Vec<String>,
    primary_url: String,
    room: Arc<RoomState>,
    shutdown_tx: Mutex<Option<oneshot::Sender<()>>>,
    mdns: Mutex<Option<MdnsBroadcaster>>,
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
        let primary_url = format!("http://{}:{}", primary_ip, actual_port);
        let host_name = local_hostname();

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

        let app_state = AppState {
            room: Arc::clone(&room),
            lan_ips: lan_ips.clone(),
            primary_url: primary_url.clone(),
            port: actual_port,
        };

        let app = Router::new()
            .route("/", get(serve_embedded_player))
            .route("/api/health", get(api_health))
            .route("/api/info", get(api_info))
            .route("/api/rooms", get(api_rooms))
            .route("/api/rooms/{id}/verify", post(api_verify_password))
            .route("/api/rooms/{id}/whip", post(api_whip_publish))
            .route("/api/rooms/{id}/whip/{sid}", delete(api_whip_delete))
            .route("/api/rooms/{id}/whep", post(api_whep_subscribe))
            .route("/api/rooms/{id}/whep/{sid}", delete(api_whep_delete))
            .route("/ws/rooms/{id}", get(ws_room_handler))
            .layer(CorsLayer::permissive())
            .with_state(app_state);

        let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();

        tokio::spawn(async move {
            let server = axum::serve(listener, app).with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            });
            if let Err(err) = server.await {
                warn!(error = %err, "Twister HTTP server exited with error");
            }
        });

        let server = Arc::new(Self {
            port: actual_port,
            lan_ips,
            primary_url: primary_url.clone(),
            room: Arc::clone(&room),
            shutdown_tx: Mutex::new(Some(shutdown_tx)),
            mdns: Mutex::new(mdns),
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

                    if let Some(mdns_ref) = srv.mdns.lock().await.as_ref() {
                        let info = srv.room.info().await;
                        mdns_ref.update_metadata(
                            &info.host_name,
                            &info.id,
                            &info.title,
                            info.has_password,
                            info.is_live,
                            info.viewer_count,
                        );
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
        host_token: None,
    })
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

    // Send initial room state and chat history
    let initial_info = room.info().await;
    if let Ok(json) = serde_json::to_string(&WsServerEvent::RoomState(initial_info)) {
        let _ = ws_tx.send(Message::Text(json.into())).await;
    }
    let history = room.chat_history().await;
    if let Ok(json) = serde_json::to_string(&WsServerEvent::ChatHistory(history)) {
        let _ = ws_tx.send(Message::Text(json.into())).await;
    }

    let send_task = tokio::spawn(async move {
        while let Ok(event) = rx.recv().await {
            if let Ok(json) = serde_json::to_string(&event) {
                if ws_tx.send(Message::Text(json.into())).await.is_err() {
                    break;
                }
            }
        }
    });

    while let Some(Ok(msg)) = ws_rx.next().await {
        if let Message::Text(text) = msg {
            if let Ok(cmd) = serde_json::from_str::<WsClientCommand>(&text) {
                match cmd {
                    WsClientCommand::Chat {
                        sender,
                        content,
                        color,
                    } => {
                        if !content.trim().is_empty() {
                            room.push_chat(sender, content, color).await;
                        }
                    }
                    WsClientCommand::Ping => {}
                }
            }
        }
    }

    send_task.abort();
}
