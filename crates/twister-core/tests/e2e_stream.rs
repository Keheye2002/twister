use std::time::Duration;

use tokio::net::UdpSocket;
use twister_core::{ServerConfig, TwisterServer};
use webrtc::api::media_engine::{MediaEngine, MIME_TYPE_H264, MIME_TYPE_OPUS};
use webrtc::api::APIBuilder;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::rtp::header::Header;
use webrtc::rtp::packet::Packet;
use webrtc::rtp_transceiver::rtp_codec::{
    RTCRtpCodecCapability, RTCRtpCodecParameters, RTPCodecType,
};
use webrtc::rtp_transceiver::rtp_transceiver_direction::RTCRtpTransceiverDirection;
use webrtc::rtp_transceiver::RTCRtpTransceiverInit;
use webrtc::util::Marshal;

#[tokio::test]
async fn server_starts_accepts_rtp_and_negotiates_whep() {
    let server = TwisterServer::start(ServerConfig {
        port: 0,
        room_id: "live".to_string(),
        room_title: "测试直播间".to_string(),
        password: Some("1234".to_string()),
        enable_mdns: false,
        enable_tls: false,
    })
    .await
    .expect("server start");

    let status = server.status().await;
    assert!(status.running);
    assert!(status.room.has_password);
    assert_eq!(status.room.title, "测试直播间");

    // Verify password gating
    assert!(server.room().verify_password("wrong").is_none());
    let token = server
        .room()
        .verify_password("1234")
        .expect("correct password returns token");
    assert!(server.room().check_token(Some(&token)));
    assert!(!server.room().check_token(None));

    // Send synthetic H.264 RTP packets into local loopback ingest port
    let sender = UdpSocket::bind("127.0.0.1:0").await.expect("bind udp");
    let target = format!("127.0.0.1:{}", server.local_rtp_video_port());
    for seq in 0u16..5 {
        let pkt = Packet {
            header: Header {
                version: 2,
                payload_type: 96,
                sequence_number: seq,
                timestamp: (seq as u32) * 3000,
                ssrc: 11111111,
                ..Default::default()
            },
            payload: vec![0x65, 0x88, 0x84, 0x21].into(),
        };
        let raw = pkt.marshal().expect("marshal rtp");
        sender.send_to(&raw, &target).await.expect("send rtp");
    }

    tokio::time::sleep(Duration::from_millis(80)).await;
    let stats = server.room().sfu.snapshot_stats().await;
    assert_eq!(stats.video_packets, 5);
    assert!(server.room().sfu.is_live());

    // Negotiate a real WebRTC WHEP offer/answer handshake with the SFU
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
    )
    .unwrap();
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
    )
    .unwrap();

    let api = APIBuilder::new().with_media_engine(me).build();
    let client_pc = api
        .new_peer_connection(RTCConfiguration::default())
        .await
        .expect("client pc");
    client_pc
        .add_transceiver_from_kind(
            RTPCodecType::Video,
            Some(RTCRtpTransceiverInit {
                direction: RTCRtpTransceiverDirection::Recvonly,
                send_encodings: vec![],
            }),
        )
        .await
        .unwrap();
    client_pc
        .add_transceiver_from_kind(
            RTPCodecType::Audio,
            Some(RTCRtpTransceiverInit {
                direction: RTCRtpTransceiverDirection::Recvonly,
                send_encodings: vec![],
            }),
        )
        .await
        .unwrap();

    let offer = client_pc.create_offer(None).await.expect("create offer");
    let mut client_gather = client_pc.gathering_complete_promise().await;
    client_pc.set_local_description(offer).await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(2), client_gather.recv()).await;
    let gathered_offer = client_pc.local_description().await.unwrap();

    let (sid, answer_sdp) = server
        .room()
        .sfu
        .handle_whep_offer(gathered_offer.sdp)
        .await
        .expect("whep answer");
    assert!(answer_sdp.contains("v=0"));
    assert!(answer_sdp.contains("a=candidate:"));

    client_pc
        .set_remote_description(RTCSessionDescription::answer(answer_sdp).unwrap())
        .await
        .expect("set remote answer");

    assert_eq!(server.room().sfu.viewer_count().await, 1);
    assert!(server.room().sfu.close_whep_session(&sid).await);
    assert_eq!(server.room().sfu.viewer_count().await, 0);

    let _ = client_pc.close().await;
    server.shutdown().await;
}

#[tokio::test]
async fn server_supports_self_signed_tls_and_udp_beacon_discovery() {
    use twister_core::LanDiscoveryScanner;

    let scanner = LanDiscoveryScanner::start().expect("start unified scanner");
    let server = TwisterServer::start(ServerConfig {
        port: 0,
        room_id: "live".to_string(),
        room_title: "TLS 局域网测试".to_string(),
        password: None,
        enable_mdns: true,
        enable_tls: true,
    })
    .await
    .expect("start tls server");

    let status = server.status().await;
    assert!(status.tls_enabled);
    assert!(status.primary_url.starts_with("https://"));
    assert!(status.room.ws_url.starts_with("wss://"));

    scanner.trigger_probe().await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let discovered = scanner.list_hosts().await;
    assert!(
        discovered.iter().any(|h| h.port == status.port),
        "expected scanner to discover server on port {}, got {:?}",
        status.port,
        discovered
    );

    server.shutdown().await;
}
