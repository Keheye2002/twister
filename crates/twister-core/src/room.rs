use std::collections::VecDeque;
use std::sync::Arc;

use chrono::Utc;
use tokio::sync::{broadcast, RwLock};
use twister_protocol::{ChatMessage, RoomInfo, WsServerEvent};
use uuid::Uuid;

use crate::sfu::SfuEngine;

const MAX_CHAT_HISTORY: usize = 50;

pub struct RoomState {
    pub id: String,
    pub host_name: String,
    pub base_url: String,
    pub password: Option<String>,
    pub auth_token: String,
    pub sfu: Arc<SfuEngine>,
    pub events_tx: broadcast::Sender<WsServerEvent>,
    meta: RwLock<RoomMutableMeta>,
    chat_history: RwLock<VecDeque<ChatMessage>>,
}

struct RoomMutableMeta {
    title: String,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_kbps: u32,
    started_at: Option<i64>,
}

impl RoomState {
    pub fn new(
        id: String,
        title: String,
        host_name: String,
        base_url: String,
        password: Option<String>,
        sfu: Arc<SfuEngine>,
    ) -> Arc<Self> {
        let (events_tx, _) = broadcast::channel(256);
        let clean_pwd = password.filter(|p| !p.trim().is_empty());
        Arc::new(Self {
            id,
            host_name,
            base_url,
            password: clean_pwd,
            auth_token: Uuid::new_v4().to_string(),
            sfu,
            events_tx,
            meta: RwLock::new(RoomMutableMeta {
                title,
                width: 1920,
                height: 1080,
                fps: 60,
                bitrate_kbps: 6000,
                started_at: None,
            }),
            chat_history: RwLock::new(VecDeque::with_capacity(MAX_CHAT_HISTORY)),
        })
    }

    pub fn has_password(&self) -> bool {
        self.password.is_some()
    }

    pub fn verify_password(&self, candidate: &str) -> Option<String> {
        match &self.password {
            None => Some(self.auth_token.clone()),
            Some(expected) if expected == candidate => Some(self.auth_token.clone()),
            _ => None,
        }
    }

    pub fn check_token(&self, token: Option<&str>) -> bool {
        if self.password.is_none() {
            return true;
        }
        matches!(token, Some(t) if t == self.auth_token)
    }

    pub async fn update_stream_meta(&self, width: u32, height: u32, fps: u32, bitrate_kbps: u32) {
        let mut guard = self.meta.write().await;
        guard.width = width;
        guard.height = height;
        guard.fps = fps;
        guard.bitrate_kbps = bitrate_kbps;
        if guard.started_at.is_none() {
            guard.started_at = Some(Utc::now().timestamp_millis());
        }
    }

    pub async fn update_title(&self, title: String) {
        self.meta.write().await.title = title;
        let info = self.info().await;
        let _ = self.events_tx.send(WsServerEvent::RoomState(info));
    }

    pub async fn info(&self) -> RoomInfo {
        let meta = self.meta.read().await;
        let viewer_count = self.sfu.viewer_count().await;
        let is_live = self.sfu.is_live();
        let ws_base = if self.base_url.starts_with("https://") {
            self.base_url.replacen("https://", "wss://", 1)
        } else {
            self.base_url.replacen("http://", "ws://", 1)
        };

        RoomInfo {
            id: self.id.clone(),
            title: meta.title.clone(),
            host_name: self.host_name.clone(),
            has_password: self.has_password(),
            is_live,
            width: meta.width,
            height: meta.height,
            fps: meta.fps,
            bitrate_kbps: meta.bitrate_kbps,
            viewer_count,
            started_at: meta.started_at,
            whip_url: format!("{}/api/rooms/{}/whip", self.base_url, self.id),
            whep_url: format!("{}/api/rooms/{}/whep", self.base_url, self.id),
            watch_url: format!("{}/?room={}", self.base_url, self.id),
            ws_url: format!("{}/ws/rooms/{}", ws_base, self.id),
        }
    }

    pub async fn push_chat(&self, sender: String, content: String, color: Option<String>) -> ChatMessage {
        let msg = ChatMessage {
            id: Uuid::new_v4().to_string(),
            sender: if sender.trim().is_empty() {
                "观众".to_string()
            } else {
                sender.chars().take(24).collect()
            },
            content: content.chars().take(200).collect(),
            color: color.unwrap_or_else(|| "#FFFFFF".to_string()),
            timestamp_ms: Utc::now().timestamp_millis(),
        };

        {
            let mut history = self.chat_history.write().await;
            if history.len() >= MAX_CHAT_HISTORY {
                history.pop_front();
            }
            history.push_back(msg.clone());
        }

        let _ = self.events_tx.send(WsServerEvent::Chat(msg.clone()));
        msg
    }

    pub async fn chat_history(&self) -> Vec<ChatMessage> {
        self.chat_history.read().await.iter().cloned().collect()
    }
}
