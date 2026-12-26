use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio::sync::{Mutex, RwLock};
use tracing::{debug, info, warn};
use twister_protocol::{IngestMode, RecordingStatus, StreamStats};
use uuid::Uuid;

use crate::recorder::MkvRecorder;
use webrtc::api::interceptor_registry::register_default_interceptors;
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_H264, MIME_TYPE_OPUS};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::{APIBuilder, API};
use webrtc::interceptor::registry::Registry;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication;
use webrtc::rtp::packet::Packet as RtpPacket;
use webrtc::rtp_transceiver::rtp_codec::{
    RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType,
};
use webrtc::rtp_transceiver::RTCPFeedback;
use webrtc::track::track_local::track_local_static_rtp::TrackLocalStaticRTP;
use webrtc::track::track_local::{TrackLocal, TrackLocalWriter};
use webrtc::util::Unmarshal;

use crate::network::is_virtual_interface;

/// Zero-transcoding WebRTC SFU supporting:
/// 1. Local loopback RTP ingest (for native FFmpeg hardware-encoded desktop capture)
/// 2. Standard WHIP ingest (for OBS Studio or browser publishers)
/// 3. Standard WHEP egress (for all viewers: Desktop, Mobile Tauri App, or Browser)
pub struct SfuEngine {
    api: Arc<API>,
    video_track: Arc<TrackLocalStaticRTP>,
    audio_track: Arc<TrackLocalStaticRTP>,
    local_rtp_video_port: u16,
    local_rtp_audio_port: u16,
    viewers: Arc<RwLock<HashMap<String, Arc<RTCPeerConnection>>>>,
    whip_publisher: Arc<Mutex<Option<WhipPublisher>>>,
    recorder: Arc<Mutex<Option<MkvRecorder>>>,
    recording_active: Arc<AtomicBool>,
    stats: Arc<SfuAtomicStats>,
    bg_tasks: Mutex<Vec<tokio::task::JoinHandle<()>>>,
}

struct WhipPublisher {
    session_id: String,
    pc: Arc<RTCPeerConnection>,
    video_ssrc: Arc<AtomicU32>,
}

struct SfuAtomicStats {
    video_packets: AtomicU64,
    video_bytes: AtomicU64,
    audio_packets: AtomicU64,
    audio_bytes: AtomicU64,
    last_video_ms: AtomicU64,
    estimated_bitrate_kbps: AtomicU32,
    whip_active: AtomicBool,
}

impl SfuAtomicStats {
    fn new() -> Self {
        Self {
            video_packets: AtomicU64::new(0),
            video_bytes: AtomicU64::new(0),
            audio_packets: AtomicU64::new(0),
            audio_bytes: AtomicU64::new(0),
            last_video_ms: AtomicU64::new(0),
            estimated_bitrate_kbps: AtomicU32::new(0),
            whip_active: AtomicBool::new(false),
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn video_rtcp_feedback() -> Vec<RTCPFeedback> {
    vec![
        RTCPFeedback {
            typ: "nack".to_owned(),
            parameter: "".to_owned(),
        },
        RTCPFeedback {
            typ: "nack".to_owned(),
            parameter: "pli".to_owned(),
        },
        RTCPFeedback {
            typ: "ccm".to_owned(),
            parameter: "fir".to_owned(),
        },
    ]
}

fn bind_loopback_udp(recv_buf_bytes: usize) -> Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))
        .context("failed to create local RTP UDP socket")?;
    let _ = sock.set_recv_buffer_size(recv_buf_bytes);
    sock.set_nonblocking(true)
        .context("failed to set local RTP UDP socket nonblocking")?;
    let addr = SocketAddr::from(([127, 0, 0, 1], 0));
    sock.bind(&addr.into())
        .context("failed to bind local RTP UDP socket")?;
    let std_udp: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_udp).context("failed to convert local RTP UDP socket to tokio")
}

impl SfuEngine {
    pub async fn new() -> Result<Arc<Self>> {
        let api = Arc::new(build_webrtc_api()?);

        let video_track = Arc::new(TrackLocalStaticRTP::new(
            RTCRtpCodecCapability {
                mime_type: MIME_TYPE_H264.to_owned(),
                clock_rate: 90000,
                channels: 0,
                sdp_fmtp_line:
                    "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"
                        .to_owned(),
                rtcp_feedback: video_rtcp_feedback(),
            },
            "video".to_owned(),
            "twister-stream".to_owned(),
        ));

        let audio_track = Arc::new(TrackLocalStaticRTP::new(
            RTCRtpCodecCapability {
                mime_type: MIME_TYPE_OPUS.to_owned(),
                clock_rate: 48000,
                channels: 2,
                sdp_fmtp_line: "minptime=10;useinbandfec=1".to_owned(),
                rtcp_feedback: vec![],
            },
            "audio".to_owned(),
            "twister-stream".to_owned(),
        ));

        // Use a 4 MB receive buffer for video so 1080p60/4K IDR keyframe bursts never drop on Windows
        let video_udp = bind_loopback_udp(4 * 1024 * 1024)
            .context("failed to bind local RTP video UDP socket")?;
        let audio_udp = bind_loopback_udp(512 * 1024)
            .context("failed to bind local RTP audio UDP socket")?;

        let local_rtp_video_port = video_udp.local_addr()?.port();
        let local_rtp_audio_port = audio_udp.local_addr()?.port();

        let stats = Arc::new(SfuAtomicStats::new());
        let recorder: Arc<Mutex<Option<MkvRecorder>>> = Arc::new(Mutex::new(None));
        let recording_active = Arc::new(AtomicBool::new(false));

        let engine = Arc::new(Self {
            api,
            video_track: Arc::clone(&video_track),
            audio_track: Arc::clone(&audio_track),
            local_rtp_video_port,
            local_rtp_audio_port,
            viewers: Arc::new(RwLock::new(HashMap::new())),
            whip_publisher: Arc::new(Mutex::new(None)),
            recorder: Arc::clone(&recorder),
            recording_active: Arc::clone(&recording_active),
            stats: Arc::clone(&stats),
            bg_tasks: Mutex::new(Vec::new()),
        });

        // Spawn local UDP RTP video ingest forwarder
        let vt = Arc::clone(&video_track);
        let st_v = Arc::clone(&stats);
        let rec_v = Arc::clone(&recorder);
        let rec_v_flag = Arc::clone(&recording_active);
        let video_task = tokio::spawn(async move {
            let mut buf = vec![0u8; 65536];
            loop {
                match video_udp.recv(&mut buf).await {
                    Ok(n) if n > 0 => {
                        let mut slice = &buf[..n];
                        if let Ok(pkt) = RtpPacket::unmarshal(&mut slice) {
                            st_v.video_packets.fetch_add(1, Ordering::Relaxed);
                            st_v.video_bytes.fetch_add(n as u64, Ordering::Relaxed);
                            st_v.last_video_ms.store(now_ms(), Ordering::Relaxed);
                            if rec_v_flag.load(Ordering::Relaxed) {
                                if let Some(rec) = rec_v.lock().await.as_mut() {
                                    rec.push_video_rtp(&pkt);
                                }
                            }
                            if let Err(err) = vt.write_rtp(&pkt).await {
                                debug!(error = %err, "video track write_rtp transient error");
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        warn!(error = %err, "local RTP video recv error");
                        break;
                    }
                }
            }
        });

        // Spawn local UDP RTP audio ingest forwarder
        let at = Arc::clone(&audio_track);
        let st_a = Arc::clone(&stats);
        let rec_a = Arc::clone(&recorder);
        let rec_a_flag = Arc::clone(&recording_active);
        let audio_task = tokio::spawn(async move {
            let mut buf = vec![0u8; 16384];
            loop {
                match audio_udp.recv(&mut buf).await {
                    Ok(n) if n > 0 => {
                        let mut slice = &buf[..n];
                        if let Ok(pkt) = RtpPacket::unmarshal(&mut slice) {
                            st_a.audio_packets.fetch_add(1, Ordering::Relaxed);
                            st_a.audio_bytes.fetch_add(n as u64, Ordering::Relaxed);
                            if rec_a_flag.load(Ordering::Relaxed) {
                                if let Some(rec) = rec_a.lock().await.as_mut() {
                                    rec.push_audio_rtp(&pkt);
                                }
                            }
                            if let Err(err) = at.write_rtp(&pkt).await {
                                debug!(error = %err, "audio track write_rtp transient error");
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        warn!(error = %err, "local RTP audio recv error");
                        break;
                    }
                }
            }
        });

        // Bitrate estimator (runs every 1s)
        let st_rate = Arc::clone(&stats);
        let rate_task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            let mut prev_bytes = 0u64;
            loop {
                interval.tick().await;
                let total = st_rate.video_bytes.load(Ordering::Relaxed)
                    + st_rate.audio_bytes.load(Ordering::Relaxed);
                let delta = total.saturating_sub(prev_bytes);
                prev_bytes = total;
                let kbps = ((delta * 8) / 1000) as u32;
                st_rate
                    .estimated_bitrate_kbps
                    .store(kbps, Ordering::Relaxed);
            }
        });

        engine.bg_tasks.lock().await.extend([video_task, audio_task, rate_task]);

        info!(
            local_rtp_video_port,
            local_rtp_audio_port, "Twister WebRTC SFU initialized"
        );
        Ok(engine)
    }

    pub fn local_rtp_video_port(&self) -> u16 {
        self.local_rtp_video_port
    }

    pub fn local_rtp_audio_port(&self) -> u16 {
        self.local_rtp_audio_port
    }

    pub fn is_live(&self) -> bool {
        if self.stats.whip_active.load(Ordering::Relaxed) {
            return true;
        }
        let last = self.stats.last_video_ms.load(Ordering::Relaxed);
        last > 0 && now_ms().saturating_sub(last) < 4000
    }

    pub async fn viewer_count(&self) -> usize {
        self.viewers.read().await.len()
    }

    pub async fn snapshot_stats(&self) -> StreamStats {
        let viewer_count = self.viewers.read().await.len();
        let ingest_mode = if self.stats.whip_active.load(Ordering::Relaxed) {
            IngestMode::Whip
        } else if self.is_live() {
            IngestMode::LocalRtp
        } else {
            IngestMode::Idle
        };

        StreamStats {
            video_packets: self.stats.video_packets.load(Ordering::Relaxed),
            video_bytes: self.stats.video_bytes.load(Ordering::Relaxed),
            audio_packets: self.stats.audio_packets.load(Ordering::Relaxed),
            audio_bytes: self.stats.audio_bytes.load(Ordering::Relaxed),
            estimated_bitrate_kbps: self.stats.estimated_bitrate_kbps.load(Ordering::Relaxed),
            viewer_count,
            ingest_mode,
        }
    }

    /// Handle a standard WHIP ingest SDP offer (e.g. from OBS Studio or browser).
    /// Returns `(session_id, answer_sdp)`.
    pub async fn handle_whip_offer(
        self: &Arc<Self>,
        offer_sdp: String,
    ) -> Result<(String, String)> {
        let pc = Arc::new(
            self.api
                .new_peer_connection(RTCConfiguration {
                    ice_servers: vec![],
                    ..Default::default()
                })
                .await
                .context("failed to create WHIP peer connection")?,
        );

        let session_id = Uuid::new_v4().to_string();
        let video_ssrc = Arc::new(AtomicU32::new(0));

        // Replace any previous WHIP publisher cleanly
        {
            let mut guard = self.whip_publisher.lock().await;
            if let Some(old) = guard.take() {
                let _ = old.pc.close().await;
            }
            *guard = Some(WhipPublisher {
                session_id: session_id.clone(),
                pc: Arc::clone(&pc),
                video_ssrc: Arc::clone(&video_ssrc),
            });
        }
        self.stats.whip_active.store(true, Ordering::Relaxed);

        let video_track = Arc::clone(&self.video_track);
        let audio_track = Arc::clone(&self.audio_track);
        let stats = Arc::clone(&self.stats);
        let pc_for_pli = Arc::clone(&pc);
        let ssrc_holder = Arc::clone(&video_ssrc);
        let rec_whip = Arc::clone(&self.recorder);
        let rec_whip_flag = Arc::clone(&self.recording_active);

        pc.on_track(Box::new(move |track, _receiver, _transceiver| {
            let video_track = Arc::clone(&video_track);
            let audio_track = Arc::clone(&audio_track);
            let stats = Arc::clone(&stats);
            let pc_pli = Arc::clone(&pc_for_pli);
            let ssrc_holder = Arc::clone(&ssrc_holder);
            let rec_whip = Arc::clone(&rec_whip);
            let rec_whip_flag = Arc::clone(&rec_whip_flag);

            Box::pin(async move {
                let kind = track.kind();
                let ssrc = track.ssrc();
                info!(?kind, ssrc, codec = %track.codec().capability.mime_type, "WHIP track received");

                if kind == RTPCodecType::Video {
                    ssrc_holder.store(ssrc, Ordering::Relaxed);
                    // Request periodic keyframes every 2 seconds for instant viewer join
                    let pc_weak = Arc::downgrade(&pc_pli);
                    tokio::spawn(async move {
                        let mut interval = tokio::time::interval(Duration::from_secs(2));
                        loop {
                            interval.tick().await;
                            let Some(pc_strong) = pc_weak.upgrade() else {
                                break;
                            };
                            if pc_strong.connection_state() == RTCPeerConnectionState::Closed {
                                break;
                            }
                            let _ = pc_strong
                                .write_rtcp(&[Box::new(PictureLossIndication {
                                    sender_ssrc: 0,
                                    media_ssrc: ssrc,
                                })])
                                .await;
                        }
                    });
                }

                while let Ok((rtp, _)) = track.read_rtp().await {
                    let pkt_len = rtp.payload.len() as u64;
                    match kind {
                        RTPCodecType::Video => {
                            stats.video_packets.fetch_add(1, Ordering::Relaxed);
                            stats.video_bytes.fetch_add(pkt_len, Ordering::Relaxed);
                            stats.last_video_ms.store(now_ms(), Ordering::Relaxed);
                            if rec_whip_flag.load(Ordering::Relaxed) {
                                if let Some(rec) = rec_whip.lock().await.as_mut() {
                                    rec.push_video_rtp(&rtp);
                                }
                            }
                            if video_track.write_rtp(&rtp).await.is_err() {
                                break;
                            }
                        }
                        RTPCodecType::Audio => {
                            stats.audio_packets.fetch_add(1, Ordering::Relaxed);
                            stats.audio_bytes.fetch_add(pkt_len, Ordering::Relaxed);
                            if rec_whip_flag.load(Ordering::Relaxed) {
                                if let Some(rec) = rec_whip.lock().await.as_mut() {
                                    rec.push_audio_rtp(&rtp);
                                }
                            }
                            if audio_track.write_rtp(&rtp).await.is_err() {
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                debug!(?kind, "WHIP incoming track ended");
            })
        }));

        let publisher_slot = Arc::clone(&self.whip_publisher);
        let stats_state = Arc::clone(&self.stats);
        let sid_state = session_id.clone();
        pc.on_peer_connection_state_change(Box::new(move |state| {
            let publisher_slot = Arc::clone(&publisher_slot);
            let stats_state = Arc::clone(&stats_state);
            let sid_state = sid_state.clone();
            Box::pin(async move {
                debug!(?state, session = %sid_state, "WHIP peer state changed");
                if matches!(
                    state,
                    RTCPeerConnectionState::Failed
                        | RTCPeerConnectionState::Disconnected
                        | RTCPeerConnectionState::Closed
                ) {
                    let mut guard = publisher_slot.lock().await;
                    if guard.as_ref().map(|p| p.session_id.as_str()) == Some(&sid_state) {
                        guard.take();
                        stats_state.whip_active.store(false, Ordering::Relaxed);
                    }
                }
            })
        }));

        let offer = RTCSessionDescription::offer(offer_sdp).context("invalid WHIP SDP offer")?;
        pc.set_remote_description(offer)
            .await
            .context("failed to set WHIP remote description")?;

        let answer = pc
            .create_answer(None)
            .await
            .context("failed to create WHIP answer")?;
        let mut gather_complete = pc.gathering_complete_promise().await;
        pc.set_local_description(answer)
            .await
            .context("failed to set WHIP local description")?;

        let _ = tokio::time::timeout(Duration::from_secs(3), gather_complete.recv()).await;

        let local_desc = pc
            .local_description()
            .await
            .context("missing WHIP local description")?;

        Ok((session_id, local_desc.sdp))
    }

    pub async fn close_whip_session(&self, session_id: &str) -> bool {
        let mut guard = self.whip_publisher.lock().await;
        if guard.as_ref().map(|p| p.session_id.as_str()) == Some(session_id) {
            if let Some(pub_pc) = guard.take() {
                close_pc_bounded(pub_pc.pc);
            }
            self.stats.whip_active.store(false, Ordering::Relaxed);
            return true;
        }
        false
    }

    /// Handle a standard WHEP subscriber SDP offer from any viewer.
    /// Returns `(session_id, answer_sdp)`.
    pub async fn handle_whep_offer(
        self: &Arc<Self>,
        offer_sdp: String,
    ) -> Result<(String, String)> {
        let pc = Arc::new(
            self.api
                .new_peer_connection(RTCConfiguration {
                    ice_servers: vec![],
                    ..Default::default()
                })
                .await
                .context("failed to create WHEP peer connection")?,
        );

        let video_sender = pc
            .add_track(Arc::clone(&self.video_track) as Arc<dyn TrackLocal + Send + Sync>)
            .await
            .context("failed to attach video track to WHEP")?;

        let audio_sender = pc
            .add_track(Arc::clone(&self.audio_track) as Arc<dyn TrackLocal + Send + Sync>)
            .await
            .context("failed to attach audio track to WHEP")?;

        // Drain RTCP packets from viewer senders (required for NACK/PLI/flow control)
        tokio::spawn(async move {
            let mut rtcp_buf = vec![0u8; 1500];
            while video_sender.read(&mut rtcp_buf).await.is_ok() {}
        });
        tokio::spawn(async move {
            let mut rtcp_buf = vec![0u8; 1500];
            while audio_sender.read(&mut rtcp_buf).await.is_ok() {}
        });

        let session_id = Uuid::new_v4().to_string();
        self.viewers
            .write()
            .await
            .insert(session_id.clone(), Arc::clone(&pc));

        let viewers = Arc::clone(&self.viewers);
        let sid = session_id.clone();
        pc.on_peer_connection_state_change(Box::new(move |state| {
            let viewers = Arc::clone(&viewers);
            let sid = sid.clone();
            Box::pin(async move {
                debug!(?state, viewer = %sid, "WHEP viewer state changed");
                if matches!(
                    state,
                    RTCPeerConnectionState::Failed
                        | RTCPeerConnectionState::Disconnected
                        | RTCPeerConnectionState::Closed
                ) {
                    if let Some(removed) = viewers.write().await.remove(&sid) {
                        close_pc_bounded(removed);
                    }
                }
            })
        }));

        let offer = RTCSessionDescription::offer(offer_sdp).context("invalid WHEP SDP offer")?;
        pc.set_remote_description(offer)
            .await
            .context("failed to set WHEP remote description")?;

        let answer = pc
            .create_answer(None)
            .await
            .context("failed to create WHEP answer")?;
        let mut gather_complete = pc.gathering_complete_promise().await;
        pc.set_local_description(answer)
            .await
            .context("failed to set WHEP local description")?;

        let _ = tokio::time::timeout(Duration::from_secs(3), gather_complete.recv()).await;

        // If a WHIP publisher is connected, immediately request a keyframe for this new viewer
        self.request_keyframe().await;

        let local_desc = pc
            .local_description()
            .await
            .context("missing WHEP local description")?;

        info!(viewer = %session_id, "WHEP viewer connected");
        Ok((session_id, local_desc.sdp))
    }

    pub async fn close_whep_session(&self, session_id: &str) -> bool {
        if let Some(pc) = self.viewers.write().await.remove(session_id) {
            close_pc_bounded(pc);
            return true;
        }
        false
    }

    pub async fn request_keyframe(&self) {
        let guard = self.whip_publisher.lock().await;
        if let Some(pub_ref) = guard.as_ref() {
            let ssrc = pub_ref.video_ssrc.load(Ordering::Relaxed);
            if ssrc != 0 {
                let _ = pub_ref
                    .pc
                    .write_rtcp(&[Box::new(PictureLossIndication {
                        sender_ssrc: 0,
                        media_ssrc: ssrc,
                    })])
                    .await;
            }
        }
    }

    pub async fn start_recording(
        &self,
        path: Option<std::path::PathBuf>,
    ) -> Result<RecordingStatus> {
        let mut guard = self.recorder.lock().await;
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.status());
        }
        let target = path.unwrap_or_else(MkvRecorder::default_output_path);
        let rec = MkvRecorder::start(target)?;
        let st = rec.status();
        *guard = Some(rec);
        self.recording_active.store(true, Ordering::Relaxed);
        drop(guard);
        self.request_keyframe().await;
        Ok(st)
    }

    pub async fn stop_recording(&self) -> RecordingStatus {
        self.recording_active.store(false, Ordering::Relaxed);
        if let Some(rec) = self.recorder.lock().await.take() {
            rec.finish()
        } else {
            RecordingStatus::default()
        }
    }

    pub async fn recording_status(&self) -> RecordingStatus {
        if let Some(rec) = self.recorder.lock().await.as_ref() {
            rec.status()
        } else {
            RecordingStatus::default()
        }
    }

    pub async fn shutdown(&self) {
        let _ = self.stop_recording().await;
        for task in self.bg_tasks.lock().await.drain(..) {
            task.abort();
        }
        if let Some(pub_ref) = self.whip_publisher.lock().await.take() {
            close_pc_bounded(pub_ref.pc);
        }
        let pcs: Vec<Arc<RTCPeerConnection>> =
            self.viewers.write().await.drain().map(|(_, v)| v).collect();
        let mut handles = Vec::with_capacity(pcs.len());
        for pc in pcs {
            handles.push(tokio::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_millis(400), pc.close()).await;
            }));
        }
        let _ = tokio::time::timeout(Duration::from_millis(600), async move {
            for h in handles {
                let _ = h.await;
            }
        })
        .await;
    }
}

/// Close a WebRTC peer connection without ever blocking the caller indefinitely.
fn close_pc_bounded(pc: Arc<RTCPeerConnection>) {
    tokio::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_millis(500), pc.close()).await;
    });
}

fn build_webrtc_api() -> Result<API> {
    let mut media_engine = MediaEngine::default();

    // Register H.264 (Baseline/Constrained Baseline) for universal hardware decode on all 5 platforms
    media_engine.register_codec(
        RTCRtpCodecParameters {
            capability: RTCRtpCodecCapability {
                mime_type: MIME_TYPE_H264.to_owned(),
                clock_rate: 90000,
                channels: 0,
                sdp_fmtp_line:
                    "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"
                        .to_owned(),
                rtcp_feedback: video_rtcp_feedback(),
            },
            payload_type: 96,
            ..Default::default()
        },
        RTPCodecType::Video,
    )?;

    // Register Opus stereo 48kHz
    media_engine.register_codec(
        RTCRtpCodecParameters {
            capability: RTCRtpCodecCapability {
                mime_type: MIME_TYPE_OPUS.to_owned(),
                clock_rate: 48000,
                channels: 2,
                sdp_fmtp_line: "minptime=10;useinbandfec=1".to_owned(),
                rtcp_feedback: vec![],
            },
            payload_type: 111,
            ..Default::default()
        },
        RTPCodecType::Audio,
    )?;

    let mut registry = Registry::new();
    registry = register_default_interceptors(registry, &mut media_engine)?;

    let mut setting_engine = SettingEngine::default();
    setting_engine.set_include_loopback_candidate(true);
    setting_engine.set_interface_filter(Box::new(|name: &str| !is_virtual_interface(name)));
    setting_engine.set_ice_timeouts(
        Some(Duration::from_secs(5)),
        Some(Duration::from_secs(12)),
        Some(Duration::from_secs(2)),
    );

    Ok(APIBuilder::new()
        .with_media_engine(media_engine)
        .with_interceptor_registry(registry)
        .with_setting_engine(setting_engine)
        .build())
}
