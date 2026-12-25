use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use chrono::Utc;
use tokio::sync::{broadcast, oneshot, RwLock};
use twister_protocol::{
    ChatMessage, ReactionEvent, RoomInfo, UpdateRoomSettingsRequest, ViewerEntry, WsServerEvent,
};
use uuid::Uuid;

use crate::sfu::SfuEngine;

const MAX_CHAT_HISTORY: usize = 80;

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
    viewers: RwLock<HashMap<String, ConnectedViewer>>,
    like_count: AtomicU64,
}

struct RoomMutableMeta {
    title: String,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_kbps: u32,
    started_at: Option<i64>,
    announcement: Option<String>,
    chat_enabled: bool,
    slow_mode_secs: u32,
}

struct ConnectedViewer {
    entry: ViewerEntry,
    last_chat_ms: i64,
    kick_tx: Option<oneshot::Sender<String>>,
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
                announcement: None,
                chat_enabled: true,
                slow_mode_secs: 0,
            }),
            chat_history: RwLock::new(VecDeque::with_capacity(MAX_CHAT_HISTORY)),
            viewers: RwLock::new(HashMap::new()),
            like_count: AtomicU64::new(0),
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

    pub fn is_host_token(&self, token: Option<&str>) -> bool {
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
        drop(guard);
        self.broadcast_room_state().await;
    }

    pub async fn update_settings(&self, req: UpdateRoomSettingsRequest) -> RoomInfo {
        {
            let mut guard = self.meta.write().await;
            if let Some(title) = req.title {
                let trimmed = title.trim();
                if !trimmed.is_empty() {
                    guard.title = trimmed.chars().take(80).collect();
                }
            }
            if let Some(ann) = req.announcement {
                let trimmed = ann.trim();
                if trimmed.is_empty() {
                    guard.announcement = None;
                } else {
                    guard.announcement = Some(trimmed.chars().take(200).collect());
                }
            }
            if let Some(enabled) = req.chat_enabled {
                guard.chat_enabled = enabled;
            }
            if let Some(slow) = req.slow_mode_secs {
                guard.slow_mode_secs = slow.min(60);
            }
        }
        let info = self.info().await;
        let _ = self.events_tx.send(WsServerEvent::RoomState(info.clone()));
        info
    }

    pub async fn broadcast_room_state(&self) {
        let info = self.info().await;
        let _ = self.events_tx.send(WsServerEvent::RoomState(info));
    }

    pub async fn info(&self) -> RoomInfo {
        let meta = self.meta.read().await;
        let viewer_count = self.sfu.viewer_count().await;
        let is_live = self.sfu.is_live();
        let recording = self.sfu.recording_status().await;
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
            announcement: meta.announcement.clone(),
            chat_enabled: meta.chat_enabled,
            slow_mode_secs: meta.slow_mode_secs,
            like_count: self.like_count.load(Ordering::Relaxed),
            recording,
            whip_url: format!("{}/api/rooms/{}/whip", self.base_url, self.id),
            whep_url: format!("{}/api/rooms/{}/whep", self.base_url, self.id),
            watch_url: format!("{}/?room={}", self.base_url, self.id),
            ws_url: format!("{}/ws/rooms/{}", ws_base, self.id),
        }
    }

    pub async fn register_viewer(
        &self,
        nickname: String,
    ) -> (String, oneshot::Receiver<String>) {
        let id = Uuid::new_v4().to_string();
        let (kick_tx, kick_rx) = oneshot::channel();
        let entry = ViewerEntry {
            id: id.clone(),
            nickname: sanitize_nick(&nickname),
            joined_at_ms: Utc::now().timestamp_millis(),
        };
        {
            let mut guard = self.viewers.write().await;
            guard.insert(
                id.clone(),
                ConnectedViewer {
                    entry,
                    last_chat_ms: 0,
                    kick_tx: Some(kick_tx),
                },
            );
        }
        self.broadcast_viewer_list().await;
        (id, kick_rx)
    }

    pub async fn rename_viewer(&self, viewer_id: &str, nickname: String) {
        let mut changed = false;
        {
            let mut guard = self.viewers.write().await;
            if let Some(v) = guard.get_mut(viewer_id) {
                let next = sanitize_nick(&nickname);
                if v.entry.nickname != next {
                    v.entry.nickname = next;
                    changed = true;
                }
            }
        }
        if changed {
            self.broadcast_viewer_list().await;
        }
    }

    pub async fn unregister_viewer(&self, viewer_id: &str) {
        let removed = self.viewers.write().await.remove(viewer_id).is_some();
        if removed {
            self.broadcast_viewer_list().await;
        }
    }

    pub async fn list_viewers(&self) -> Vec<ViewerEntry> {
        let mut list: Vec<ViewerEntry> = self
            .viewers
            .read()
            .await
            .values()
            .map(|v| v.entry.clone())
            .collect();
        list.sort_by_key(|v| v.joined_at_ms);
        list
    }

    pub async fn kick_viewer(&self, viewer_id: &str, reason: String) -> bool {
        let mut guard = self.viewers.write().await;
        if let Some(mut viewer) = guard.remove(viewer_id) {
            if let Some(tx) = viewer.kick_tx.take() {
                let _ = tx.send(reason);
            }
            drop(guard);
            self.broadcast_viewer_list().await;
            return true;
        }
        false
    }

    async fn broadcast_viewer_list(&self) {
        let list = self.list_viewers().await;
        let _ = self.events_tx.send(WsServerEvent::ViewerList(list));
    }

    pub async fn push_chat_from_viewer(
        &self,
        viewer_id: &str,
        sender: String,
        content: String,
        color: Option<String>,
    ) -> Result<ChatMessage, String> {
        let (chat_enabled, slow_mode_secs) = {
            let m = self.meta.read().await;
            (m.chat_enabled, m.slow_mode_secs)
        };
        if !chat_enabled {
            return Err("主播已暂时关闭弹幕聊天".to_string());
        }

        let now = Utc::now().timestamp_millis();
        if slow_mode_secs > 0 {
            let mut guard = self.viewers.write().await;
            if let Some(v) = guard.get_mut(viewer_id) {
                let cooldown_ms = (slow_mode_secs as i64) * 1000;
                if now - v.last_chat_ms < cooldown_ms {
                    let wait = ((cooldown_ms - (now - v.last_chat_ms)) + 999) / 1000;
                    return Err(format!("慢速模式开启中，请 {} 秒后再发送", wait));
                }
                v.last_chat_ms = now;
            }
        }

        self.rename_viewer(viewer_id, sender.clone()).await;
        Ok(self.push_chat_internal(sender, content, color, false).await)
    }

    pub async fn push_host_chat(&self, content: String) -> ChatMessage {
        self.push_chat_internal(
            self.host_name.clone(),
            content,
            Some("#22d3ee".to_string()),
            true,
        )
        .await
    }

    async fn push_chat_internal(
        &self,
        sender: String,
        content: String,
        color: Option<String>,
        is_host: bool,
    ) -> ChatMessage {
        let msg = ChatMessage {
            id: Uuid::new_v4().to_string(),
            sender: sanitize_nick(&sender),
            content: content.chars().take(200).collect(),
            color: color.unwrap_or_else(|| "#FFFFFF".to_string()),
            is_host,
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

    pub async fn clear_chat(&self) {
        self.chat_history.write().await.clear();
        let _ = self.events_tx.send(WsServerEvent::ChatCleared);
    }

    pub fn push_reaction(&self, emoji: String) -> ReactionEvent {
        let clean = match emoji.as_str() {
            "❤️" | "🔥" | "👏" | "🎉" | "👍" | "✨" => emoji,
            _ => "❤️".to_string(),
        };
        let total = self.like_count.fetch_add(1, Ordering::Relaxed) + 1;
        let ev = ReactionEvent {
            emoji: clean,
            total_likes: total,
        };
        let _ = self.events_tx.send(WsServerEvent::Reaction(ev.clone()));
        ev
    }

    pub async fn chat_history(&self) -> Vec<ChatMessage> {
        self.chat_history.read().await.iter().cloned().collect()
    }
}

fn sanitize_nick(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        "局域网观众".to_string()
    } else {
        trimmed.chars().take(24).collect()
    }
}
