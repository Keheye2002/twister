use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tokio::sync::{broadcast, RwLock};
use tracing::{debug, info, warn};
use twister_protocol::{DiscoveredHost, UDP_DISCOVERY_PORT};

use crate::mdns::MdnsScanner;

const BEACON_MAGIC: &str = "twister-beacon-v1";
const PROBE_MAGIC: &str = "TWISTER_DISCOVER_V1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LanBeaconPacket {
    magic: String,
    instance_name: String,
    host_name: String,
    ip: String,
    port: u16,
    scheme: String,
    room_id: String,
    room_title: String,
    has_password: bool,
    is_live: bool,
    viewer_count: usize,
}

/// Broadcasts Twister presence over LAN UDP (`255.255.255.255:17891`) as a resilient fallback
/// when corporate/campus Wi-Fi routers block mDNS multicast (`224.0.0.251:5353`).
pub struct UdpBeaconBroadcaster {
    packet: Arc<RwLock<LanBeaconPacket>>,
    task: tokio::task::JoinHandle<()>,
}

impl UdpBeaconBroadcaster {
    #[allow(clippy::too_many_arguments)]
    pub async fn start(
        host_name: String,
        lan_ip: Ipv4Addr,
        port: u16,
        scheme: String,
        room_id: String,
        room_title: String,
        has_password: bool,
        is_live: bool,
        viewer_count: usize,
    ) -> Result<Self> {
        let instance_name = format!("twister-{}-{}", host_name, port);
        let initial = LanBeaconPacket {
            magic: BEACON_MAGIC.to_string(),
            instance_name,
            host_name,
            ip: lan_ip.to_string(),
            port,
            scheme,
            room_id,
            room_title,
            has_password,
            is_live,
            viewer_count,
        };

        let packet = Arc::new(RwLock::new(initial));
        let send_sock = UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0)))
            .await
            .context("failed to bind UDP beacon sender socket")?;
        send_sock.set_broadcast(true)?;

        // Optional probe responder listening on UDP_DISCOVERY_PORT with SO_REUSEADDR/SO_REUSEPORT
        let probe_sock = bind_shared_udp_listener(UDP_DISCOVERY_PORT).ok();

        let broadcast_targets = build_broadcast_targets(lan_ip, UDP_DISCOVERY_PORT);
        let pkt_bg = Arc::clone(&packet);

        let task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(2));
            let mut probe_buf = [0u8; 256];

            loop {
                tokio::select! {
                    _ = interval.tick() => {
                        let payload = {
                            let guard = pkt_bg.read().await;
                            serde_json::to_vec(&*guard).ok()
                        };
                        if let Some(bytes) = payload {
                            for target in &broadcast_targets {
                                let _ = send_sock.send_to(&bytes, target).await;
                            }
                        }
                    }
                    res = async {
                        match &probe_sock {
                            Some(s) => s.recv_from(&mut probe_buf).await,
                            None => std::future::pending().await,
                        }
                    } => {
                        if let Ok((n, from)) = res {
                            if &probe_buf[..n] == PROBE_MAGIC.as_bytes() {
                                let payload = {
                                    let guard = pkt_bg.read().await;
                                    serde_json::to_vec(&*guard).ok()
                                };
                                if let Some(bytes) = payload {
                                    let _ = send_sock.send_to(&bytes, from).await;
                                    for target in &broadcast_targets {
                                        let _ = send_sock.send_to(&bytes, target).await;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });

        info!(port = UDP_DISCOVERY_PORT, "UDP LAN broadcast beacon started");
        Ok(Self { packet, task })
    }

    pub async fn update_metadata(
        &self,
        room_title: &str,
        has_password: bool,
        is_live: bool,
        viewer_count: usize,
    ) {
        let mut guard = self.packet.write().await;
        guard.room_title = room_title.to_string();
        guard.has_password = has_password;
        guard.is_live = is_live;
        guard.viewer_count = viewer_count;
    }

    pub fn shutdown(self) {
        self.task.abort();
    }
}

/// Unified LAN discovery combining mDNS (`_twister._tcp.local.`) and UDP broadcast fallback.
/// Deduplicates hosts by `(ip, port)` and expires stale UDP-only entries automatically.
pub struct LanDiscoveryScanner {
    mdns: Option<MdnsScanner>,
    hosts: Arc<RwLock<HashMap<String, DiscoveredHost>>>,
    tx: broadcast::Sender<Vec<DiscoveredHost>>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl LanDiscoveryScanner {
    pub fn start() -> Result<Self> {
        let hosts: Arc<RwLock<HashMap<String, DiscoveredHost>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let (tx, _) = broadcast::channel(64);
        let mut tasks = Vec::new();

        // 1. Start mDNS scanner (non-fatal if OS/router blocks multicast)
        let mdns = match MdnsScanner::start() {
            Ok(scanner) => {
                let mut rx = scanner.subscribe();
                let hosts_mdns = Arc::clone(&hosts);
                let tx_mdns = tx.clone();
                tasks.push(tokio::spawn(async move {
                    while let Ok(mdns_list) = rx.recv().await {
                        let snapshot = {
                            let mut guard = hosts_mdns.write().await;
                            // Refresh mDNS-sourced entries
                            let mdns_keys: Vec<String> = mdns_list
                                .iter()
                                .map(|h| host_key(&h.ip, h.port))
                                .collect();
                            guard.retain(|k, existing| {
                                if existing.source == "mdns" {
                                    mdns_keys.contains(k)
                                } else {
                                    true
                                }
                            });
                            for mut h in mdns_list {
                                let key = host_key(&h.ip, h.port);
                                if let Some(prev) = guard.get(&key) {
                                    if prev.source.contains("udp") {
                                        h.source = "mdns+udp".to_string();
                                    }
                                }
                                guard.insert(key, h);
                            }
                            sorted_hosts(&guard)
                        };
                        let _ = tx_mdns.send(snapshot);
                    }
                }));
                Some(scanner)
            }
            Err(err) => {
                warn!(error = %err, "mDNS scanner unavailable; relying on UDP broadcast discovery");
                None
            }
        };

        // 2. Start UDP broadcast listener & active probe loop
        match bind_shared_udp_listener(UDP_DISCOVERY_PORT) {
            Ok(udp_sock) => {
                let hosts_udp = Arc::clone(&hosts);
                let tx_udp = tx.clone();
                tasks.push(tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let mut cleanup = tokio::time::interval(Duration::from_secs(5));
                    loop {
                        tokio::select! {
                            res = udp_sock.recv_from(&mut buf) => {
                                if let Ok((n, _from)) = res {
                                    if let Ok(pkt) = serde_json::from_slice::<LanBeaconPacket>(&buf[..n]) {
                                        if pkt.magic != BEACON_MAGIC {
                                            continue;
                                        }
                                        let key = host_key(&pkt.ip, pkt.port);
                                        let now = Utc::now().timestamp_millis();
                                        let snapshot = {
                                            let mut guard = hosts_udp.write().await;
                                            let source = match guard.get(&key) {
                                                Some(prev) if prev.source.contains("mdns") => "mdns+udp".to_string(),
                                                _ => "udp".to_string(),
                                            };
                                            let scheme = if pkt.scheme == "https" { "https" } else { "http" };
                                            guard.insert(
                                                key,
                                                DiscoveredHost {
                                                    instance_name: pkt.instance_name,
                                                    host_name: pkt.host_name,
                                                    ip: pkt.ip.clone(),
                                                    port: pkt.port,
                                                    scheme: scheme.to_string(),
                                                    source,
                                                    base_url: format!("{}://{}:{}", scheme, pkt.ip, pkt.port),
                                                    room_id: pkt.room_id,
                                                    room_title: pkt.room_title,
                                                    has_password: pkt.has_password,
                                                    is_live: pkt.is_live,
                                                    viewer_count: pkt.viewer_count,
                                                    last_seen_ms: now,
                                                },
                                            );
                                            sorted_hosts(&guard)
                                        };
                                        let _ = tx_udp.send(snapshot);
                                    }
                                }
                            }
                            _ = cleanup.tick() => {
                                let cutoff = Utc::now().timestamp_millis() - 12_000;
                                let snapshot = {
                                    let mut guard = hosts_udp.write().await;
                                    let before = guard.len();
                                    guard.retain(|_, h| {
                                        if h.source == "udp" {
                                            h.last_seen_ms >= cutoff
                                        } else {
                                            true
                                        }
                                    });
                                    if guard.len() != before {
                                        Some(sorted_hosts(&guard))
                                    } else {
                                        None
                                    }
                                };
                                if let Some(list) = snapshot {
                                    let _ = tx_udp.send(list);
                                }
                            }
                        }
                    }
                }));
            }
            Err(err) => {
                debug!(error = %err, "UDP discovery listener bind failed (non-fatal)");
            }
        }

        // Send initial UDP discovery probe immediately
        tokio::spawn(async {
            send_udp_probe().await;
        });

        Ok(Self {
            mdns,
            hosts,
            tx,
            tasks,
        })
    }

    pub async fn list_hosts(&self) -> Vec<DiscoveredHost> {
        let guard = self.hosts.read().await;
        sorted_hosts(&guard)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Vec<DiscoveredHost>> {
        self.tx.subscribe()
    }

    /// Actively broadcast a UDP probe packet so hosts reply within milliseconds.
    pub async fn trigger_probe(&self) {
        send_udp_probe().await;
        if let Some(mdns) = &self.mdns {
            let list = mdns.list_hosts().await;
            let mut guard = self.hosts.write().await;
            for h in list {
                let key = host_key(&h.ip, h.port);
                guard.entry(key).or_insert(h);
            }
            let _ = self.tx.send(sorted_hosts(&guard));
        }
    }
}

impl Drop for LanDiscoveryScanner {
    fn drop(&mut self) {
        for task in self.tasks.drain(..) {
            task.abort();
        }
    }
}

async fn send_udp_probe() {
    if let Ok(sock) = UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0))).await {
        if sock.set_broadcast(true).is_ok() {
            let target = SocketAddrV4::new(Ipv4Addr::BROADCAST, UDP_DISCOVERY_PORT);
            let _ = sock.send_to(PROBE_MAGIC.as_bytes(), target).await;
            for ip in crate::network::detect_lan_ips() {
                for bcast in build_broadcast_targets(ip, UDP_DISCOVERY_PORT) {
                    let _ = sock.send_to(PROBE_MAGIC.as_bytes(), bcast).await;
                }
            }
        }
    }
}

fn build_broadcast_targets(lan_ip: Ipv4Addr, port: u16) -> Vec<SocketAddr> {
    let mut targets = vec![SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, port))];
    if !lan_ip.is_loopback() {
        let oct = lan_ip.octets();
        let subnet_bcast = Ipv4Addr::new(oct[0], oct[1], oct[2], 255);
        targets.push(SocketAddr::V4(SocketAddrV4::new(subnet_bcast, port)));
    }
    targets
}

fn bind_shared_udp_listener(port: u16) -> Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))
        .context("failed to create UDP socket")?;
    sock.set_reuse_address(true)?;
    #[cfg(unix)]
    let _ = sock.set_reuse_port(true);
    sock.set_nonblocking(true)?;
    let addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port);
    sock.bind(&addr.into())
        .with_context(|| format!("failed to bind shared UDP listener on {}", addr))?;
    let std_sock: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_sock).context("failed to convert UDP socket to tokio")
}

fn host_key(ip: &str, port: u16) -> String {
    format!("{}:{}", ip, port)
}

fn sorted_hosts(map: &HashMap<String, DiscoveredHost>) -> Vec<DiscoveredHost> {
    let mut list: Vec<DiscoveredHost> = map.values().cloned().collect();
    list.sort_by(|a, b| {
        b.is_live
            .cmp(&a.is_live)
            .then_with(|| a.room_title.cmp(&b.room_title))
    });
    list
}
