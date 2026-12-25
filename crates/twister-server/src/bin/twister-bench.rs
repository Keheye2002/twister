use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use clap::Parser;
use tokio::net::UdpSocket;
use twister_core::{ServerConfig, TwisterServer};
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_H264, MIME_TYPE_OPUS};
use webrtc::api::setting_engine::SettingEngine;
use webrtc::api::{APIBuilder, API};
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::rtp::header::Header;
use webrtc::rtp::packet::Packet;
use webrtc::rtp_transceiver::rtp_codec::{
    RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType,
};
use webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection;
use webrtc::rtp_transceiver::RTCRtpTransceiverInit;
use webrtc::util::Marshal;

#[derive(Debug, Parser)]
#[command(
    name = "twister-bench",
    about = "Twister Rust WebRTC SFU 并发拉流压力测试工具"
)]
struct BenchCli {
    /// 并发 WebRTC WHEP 观众数
    #[arg(short, long, default_value_t = 30)]
    viewers: usize,

    /// 持续推拉流压测时长 (秒)
    #[arg(short, long, default_value_t = 5)]
    duration: u64,

    /// 模拟视频帧率 (fps)
    #[arg(long, default_value_t = 60)]
    fps: u32,

    /// 每帧模拟 RTP 分片数 (默认 10 包 × 1150B ≈ 5.5 Mbps @ 60fps)
    #[arg(long, default_value_t = 10)]
    packets_per_frame: u32,

    /// 压测期间同时开启零拷贝 MKV 本地录像
    #[arg(long, default_value_t = false)]
    record: bool,
}

fn build_client_api() -> Result<API> {
    let mut me = MediaEngine::default();
    me.register_codec(
        RTCRtpCodecParameters {
            capability: RTCRtpCodecCapability {
                mime_type: MIME_TYPE_H264.to_owned(),
                clock_rate: 90000,
                channels: 0,
                sdp_fmtp_line:
                    "level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f"
                        .to_owned(),
                rtcp_feedback: vec![],
            },
            payload_type: 96,
            ..Default::default()
        },
        RTPCodecType::Video,
    )?;
    me.register_codec(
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

    let mut se = SettingEngine::default();
    se.set_include_loopback_candidate(true);

    Ok(APIBuilder::new()
        .with_media_engine(me)
        .with_setting_engine(se)
        .build())
}

fn current_rss_mb() -> f64 {
    let pid = std::process::id().to_string();
    std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid])
        .output()
        .ok()
        .and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<f64>().ok())
        .map(|kb| kb / 1024.0)
        .unwrap_or(0.0)
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = BenchCli::parse();
    println!("============================================================");
    println!("  Twister v1.0 SFU 并发压测");
    println!(
        "  配置: {} 并发 WebRTC 观众 | {}s | {} fps × {} RTP/帧 | 录像: {}",
        cli.viewers, cli.duration, cli.fps, cli.packets_per_frame, cli.record
    );
    println!("============================================================");

    let server = TwisterServer::start(ServerConfig {
        port: 0,
        room_id: "live".into(),
        room_title: "Bench Room".into(),
        password: None,
        enable_mdns: false,
        enable_tls: false,
    })
    .await?;

    let rec_path = if cli.record {
        let p = std::env::temp_dir().join(format!("twister-bench-{}.mkv", std::process::id()));
        server.room().sfu.start_recording(Some(p.clone())).await?;
        Some(p)
    } else {
        None
    };

    let client_api = Arc::new(build_client_api()?);
    let total_rx_packets = Arc::new(AtomicU64::new(0));
    let total_rx_bytes = Arc::new(AtomicU64::new(0));
    let connected_viewers = Arc::new(AtomicU64::new(0));

    let mut handshake_ms: Vec<f64> = Vec::with_capacity(cli.viewers);
    let mut client_pcs: Vec<Arc<RTCPeerConnection>> = Vec::with_capacity(cli.viewers);
    let mut session_ids: Vec<String> = Vec::with_capacity(cli.viewers);

    let join_start = Instant::now();
    for _ in 0..cli.viewers {
        let t0 = Instant::now();
        let pc = Arc::new(
            client_api
                .new_peer_connection(RTCConfiguration::default())
                .await?,
        );
        pc.add_transceiver_from_kind(
            RTPCodecType::Video,
            Some(RTCRtpTransceiverInit {
                direction: RTCRtpTransceiverDirection::Recvonly,
                send_encodings: vec![],
            }),
        )
        .await?;
        pc.add_transceiver_from_kind(
            RTPCodecType::Audio,
            Some(RTCRtpTransceiverInit {
                direction: RTCRtpTransceiverDirection::Recvonly,
                send_encodings: vec![],
            }),
        )
        .await?;

        let rx_pkts = Arc::clone(&total_rx_packets);
        let rx_bytes = Arc::clone(&total_rx_bytes);
        pc.on_track(Box::new(move |track, _, _| {
            let rx_pkts = Arc::clone(&rx_pkts);
            let rx_bytes = Arc::clone(&rx_bytes);
            Box::pin(async move {
                while let Ok((rtp, _)) = track.read_rtp().await {
                    rx_pkts.fetch_add(1, Ordering::Relaxed);
                    rx_bytes.fetch_add(rtp.payload.len() as u64 + 12, Ordering::Relaxed);
                }
            })
        }));

        let conn_cnt = Arc::clone(&connected_viewers);
        pc.on_peer_connection_state_change(Box::new(move |st| {
            let conn_cnt = Arc::clone(&conn_cnt);
            Box::pin(async move {
                if st == RTCPeerConnectionState::Connected {
                    conn_cnt.fetch_add(1, Ordering::Relaxed);
                }
            })
        }));

        let offer = pc.create_offer(None).await?;
        let mut gather = pc.gathering_complete_promise().await;
        pc.set_local_description(offer).await?;
        let _ = tokio::time::timeout(Duration::from_secs(2), gather.recv()).await;
        let gathered = pc.local_description().await.unwrap();

        let (sid, answer_sdp) = server.room().sfu.handle_whep_offer(gathered.sdp).await?;
        pc.set_remote_description(RTCSessionDescription::answer(answer_sdp)?)
            .await?;

        handshake_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
        client_pcs.push(pc);
        session_ids.push(sid);
    }

    // Wait briefly for DTLS + ICE to settle on all viewers
    let settle_deadline = Instant::now() + Duration::from_secs(5);
    while (connected_viewers.load(Ordering::Relaxed) as usize) < cli.viewers
        && Instant::now() < settle_deadline
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let join_total_ms = join_start.elapsed().as_secs_f64() * 1000.0;
    let established = connected_viewers.load(Ordering::Relaxed);
    println!(
        "  建立连接: {}/{} 观众进入 Connected (总耗时 {:.0} ms)",
        established, cli.viewers, join_total_ms
    );

    // Pump realistic 60fps H.264 RTP stream into local loopback ingest
    let udp = UdpSocket::bind("127.0.0.1:0").await?;
    let video_dst = format!("127.0.0.1:{}", server.local_rtp_video_port());
    let payload_body = vec![0x88u8; 1150];
    let frame_interval = Duration::from_micros(1_000_000 / cli.fps.max(1) as u64);
    let total_frames = cli.duration * cli.fps as u64;

    let mut seq: u16 = 1;
    let mut sent_packets: u64 = 0;
    let stream_start = Instant::now();
    let mut ticker = tokio::time::interval(frame_interval);

    for frame_idx in 0..total_frames {
        ticker.tick().await;
        let ts = (frame_idx as u32).wrapping_mul(90_000 / cli.fps.max(1));

        // Every 1s inject SPS + PPS before keyframe
        if frame_idx % cli.fps as u64 == 0 {
            for nal in [&[0x67u8, 0x42, 0xE0, 0x1F, 0x8D, 0x68][..], &[0x68u8, 0xCE, 0x38, 0x80][..]] {
                let pkt = Packet {
                    header: Header {
                        version: 2,
                        payload_type: 96,
                        sequence_number: seq,
                        timestamp: ts,
                        ssrc: 11111111,
                        marker: false,
                        ..Default::default()
                    },
                    payload: nal.to_vec().into(),
                };
                seq = seq.wrapping_add(1);
                if let Ok(raw) = pkt.marshal() {
                    let _ = udp.send_to(&raw, &video_dst).await;
                    sent_packets += 1;
                }
            }
        }

        for p in 0..cli.packets_per_frame {
            let mut body = payload_body.clone();
            body[0] = if frame_idx % cli.fps as u64 == 0 { 0x65 } else { 0x41 };
            let pkt = Packet {
                header: Header {
                    version: 2,
                    payload_type: 96,
                    sequence_number: seq,
                    timestamp: ts,
                    ssrc: 11111111,
                    marker: p + 1 == cli.packets_per_frame,
                    ..Default::default()
                },
                payload: body.into(),
            };
            seq = seq.wrapping_add(1);
            if let Ok(raw) = pkt.marshal() {
                let _ = udp.send_to(&raw, &video_dst).await;
                sent_packets += 1;
            }
        }
    }

    tokio::time::sleep(Duration::from_millis(250)).await;
    let elapsed_secs = stream_start.elapsed().as_secs_f64();
    let peak_rss_mb = current_rss_mb();

    let rx_pkts = total_rx_packets.load(Ordering::Relaxed);
    let rx_bytes = total_rx_bytes.load(Ordering::Relaxed);
    let expected_pkts = sent_packets * established;
    let delivery_pct = if expected_pkts > 0 {
        (rx_pkts as f64 / expected_pkts as f64) * 100.0
    } else {
        0.0
    };
    let egress_mbps = (rx_bytes as f64 * 8.0) / elapsed_secs / 1_000_000.0;

    handshake_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let avg_hs = handshake_ms.iter().sum::<f64>() / handshake_ms.len().max(1) as f64;
    let p95_hs = handshake_ms[(handshake_ms.len() * 95 / 100).min(handshake_ms.len().saturating_sub(1))];
    let p99_hs = handshake_ms[(handshake_ms.len() * 99 / 100).min(handshake_ms.len().saturating_sub(1))];

    println!("------------------------------------------------------------");
    println!("  WHEP 握手延迟 : avg {:.1} ms | P95 {:.1} ms | P99 {:.1} ms", avg_hs, p95_hs, p99_hs);
    println!("  推流入站包数  : {} RTP packets ({:.2}s)", sent_packets, elapsed_secs);
    println!("  观众总收包数  : {} / {} ({:.2}% 到达率)", rx_pkts, expected_pkts, delivery_pct);
    println!("  聚合分发吞吐  : {:.1} Mbps (单进程含服务端 + {} 模拟观众)", egress_mbps, established);
    println!("  进程常驻内存  : {:.1} MB RSS (含服务端 + {} WebRTC 客户端)", peak_rss_mb, cli.viewers);
    if cli.record {
        let rec_st = server.room().sfu.stop_recording().await;
        println!(
            "  零拷贝录像    : {} 帧, {:.1} MB",
            rec_st.video_frames,
            rec_st.bytes_written as f64 / (1024.0 * 1024.0)
        );
    }
    println!("============================================================");

    for sid in &session_ids {
        server.room().sfu.close_whep_session(sid).await;
    }
    for pc in client_pcs {
        tokio::spawn(async move {
            let _ = tokio::time::timeout(Duration::from_millis(300), pc.close()).await;
        });
    }
    server.shutdown().await;
    if let Some(p) = rec_path {
        let _ = std::fs::remove_file(p);
    }
    Ok(())
}
