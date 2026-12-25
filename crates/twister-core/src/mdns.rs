use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::Utc;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use tokio::sync::{broadcast, RwLock};
use tracing::{debug, info, warn};
use twister_protocol::{DiscoveredHost, MDNS_SERVICE_TYPE};

/// Broadcasts a running Twister server over LAN mDNS (`_twister._tcp.local.`).
pub struct MdnsBroadcaster {
    daemon: ServiceDaemon,
    instance_name: String,
    host_fqdn: String,
    lan_ip: Ipv4Addr,
    port: u16,
    fullname: String,
}

impl MdnsBroadcaster {
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        host_name: &str,
        lan_ip: Ipv4Addr,
        port: u16,
        scheme: &str,
        room_id: &str,
        room_title: &str,
        has_password: bool,
        is_live: bool,
        viewer_count: usize,
    ) -> Result<Self> {
        let daemon = ServiceDaemon::new().context("failed to start mDNS daemon")?;

        let safe_host: String = host_name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
            .collect();
        let safe_host = if safe_host.is_empty() {
            "twister".to_string()
        } else {
            safe_host
        };

        let instance_name = format!("twister-{}-{}", safe_host, port);
        let host_fqdn = format!("{}.local.", safe_host);

        let properties = build_txt_properties(
            host_name,
            scheme,
            room_id,
            room_title,
            has_password,
            is_live,
            viewer_count,
        );

        let service_info = ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            &instance_name,
            &host_fqdn,
            IpAddr::V4(lan_ip),
            port,
            properties,
        )
        .context("failed to build mDNS ServiceInfo")?;

        let fullname = service_info.get_fullname().to_string();
        daemon
            .register(service_info)
            .context("failed to register mDNS service")?;

        info!(
            fullname = %fullname,
            ip = %lan_ip,
            port,
            "mDNS LAN broadcast started"
        );

        Ok(Self {
            daemon,
            instance_name,
            host_fqdn,
            lan_ip,
            port,
            fullname,
        })
    }

    /// Re-register TXT metadata when live status, room title, or viewer count changes.
    #[allow(clippy::too_many_arguments)]
    pub fn update_metadata(
        &self,
        host_name: &str,
        scheme: &str,
        room_id: &str,
        room_title: &str,
        has_password: bool,
        is_live: bool,
        viewer_count: usize,
    ) {
        let properties = build_txt_properties(
            host_name,
            scheme,
            room_id,
            room_title,
            has_password,
            is_live,
            viewer_count,
        );
        if let Ok(info) = ServiceInfo::new(
            MDNS_SERVICE_TYPE,
            &self.instance_name,
            &self.host_fqdn,
            IpAddr::V4(self.lan_ip),
            self.port,
            properties,
        ) {
            if let Err(err) = self.daemon.register(info) {
                debug!(error = %err, "failed to refresh mDNS TXT metadata");
            }
        }
    }

    pub fn shutdown(self) {
        let daemon = self.daemon;
        let fullname = self.fullname;
        let _ = std::thread::Builder::new()
            .name("twister-mdns-stop".into())
            .spawn(move || {
                let _ = daemon.unregister(&fullname);
                let _ = daemon.shutdown();
            });
    }
}

fn build_txt_properties(
    host_name: &str,
    scheme: &str,
    room_id: &str,
    room_title: &str,
    has_password: bool,
    is_live: bool,
    viewer_count: usize,
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    map.insert("host".to_string(), host_name.to_string());
    map.insert("scheme".to_string(), scheme.to_string());
    map.insert("room_id".to_string(), room_id.to_string());
    map.insert("title".to_string(), room_title.to_string());
    map.insert(
        "pwd".to_string(),
        if has_password { "1" } else { "0" }.to_string(),
    );
    map.insert(
        "live".to_string(),
        if is_live { "1" } else { "0" }.to_string(),
    );
    map.insert("viewers".to_string(), viewer_count.to_string());
    map.insert("ver".to_string(), env!("CARGO_PKG_VERSION").to_string());
    map
}

/// Continuously discovers Twister servers on the LAN via mDNS.
pub struct MdnsScanner {
    hosts: Arc<RwLock<HashMap<String, DiscoveredHost>>>,
    tx: broadcast::Sender<Vec<DiscoveredHost>>,
    daemon: Option<ServiceDaemon>,
    task: tokio::task::JoinHandle<()>,
}

impl MdnsScanner {
    pub fn start() -> Result<Self> {
        let daemon = ServiceDaemon::new().context("failed to start mDNS scanner daemon")?;
        let receiver = daemon
            .browse(MDNS_SERVICE_TYPE)
            .context("failed to browse Twister mDNS service")?;

        let hosts: Arc<RwLock<HashMap<String, DiscoveredHost>>> =
            Arc::new(RwLock::new(HashMap::new()));
        let (tx, _) = broadcast::channel(64);

        let hosts_bg = Arc::clone(&hosts);
        let tx_bg = tx.clone();

        let task = tokio::spawn(async move {
            let mut cleanup_interval = tokio::time::interval(Duration::from_secs(15));
            loop {
                tokio::select! {
                    event = receiver.recv_async() => {
                        match event {
                            Ok(ServiceEvent::ServiceResolved(info)) => {
                                if let Some(ip) = info.get_addresses_v4().into_iter().next() {
                                    let props = info.get_properties();
                                    let port = info.get_port();
                                    let fullname = info.get_fullname().to_string();
                                    let host_name = props
                                        .get_property_val_str("host")
                                        .unwrap_or_else(|| info.get_hostname().trim_end_matches(".local."))
                                        .to_string();
                                    let room_id = props
                                        .get_property_val_str("room_id")
                                        .unwrap_or("live")
                                        .to_string();
                                    let room_title = props
                                        .get_property_val_str("title")
                                        .unwrap_or("Twister 直播间")
                                        .to_string();
                                    let has_password = props
                                        .get_property_val_str("pwd")
                                        .map(|v| v == "1")
                                        .unwrap_or(false);
                                    let is_live = props
                                        .get_property_val_str("live")
                                        .map(|v| v == "1")
                                        .unwrap_or(false);
                                    let viewer_count = props
                                        .get_property_val_str("viewers")
                                        .and_then(|v| v.parse::<usize>().ok())
                                        .unwrap_or(0);

                                    let scheme = props
                                        .get_property_val_str("scheme")
                                        .filter(|s| *s == "https" || *s == "http")
                                        .unwrap_or("http")
                                        .to_string();

                                    let discovered = DiscoveredHost {
                                        instance_name: fullname.clone(),
                                        host_name,
                                        ip: ip.to_string(),
                                        port,
                                        scheme: scheme.clone(),
                                        source: "mdns".to_string(),
                                        base_url: format!("{}://{}:{}", scheme, ip, port),
                                        room_id,
                                        room_title,
                                        has_password,
                                        is_live,
                                        viewer_count,
                                        last_seen_ms: Utc::now().timestamp_millis(),
                                    };

                                    let snapshot = {
                                        let mut guard = hosts_bg.write().await;
                                        guard.insert(fullname, discovered);
                                        sorted_hosts(&guard)
                                    };
                                    let _ = tx_bg.send(snapshot);
                                }
                            }
                            Ok(ServiceEvent::ServiceRemoved(_ty, fullname)) => {
                                let snapshot = {
                                    let mut guard = hosts_bg.write().await;
                                    guard.remove(&fullname);
                                    sorted_hosts(&guard)
                                };
                                let _ = tx_bg.send(snapshot);
                            }
                            Ok(_) => {}
                            Err(err) => {
                                warn!(error = %err, "mDNS scanner channel closed");
                                break;
                            }
                        }
                    }
                    _ = cleanup_interval.tick() => {
                        let snapshot = {
                            let guard = hosts_bg.read().await;
                            sorted_hosts(&guard)
                        };
                        let _ = tx_bg.send(snapshot);
                    }
                }
            }
        });

        Ok(Self {
            hosts,
            tx,
            daemon: Some(daemon),
            task,
        })
    }

    pub async fn list_hosts(&self) -> Vec<DiscoveredHost> {
        let guard = self.hosts.read().await;
        sorted_hosts(&guard)
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Vec<DiscoveredHost>> {
        self.tx.subscribe()
    }
}

impl Drop for MdnsScanner {
    fn drop(&mut self) {
        self.task.abort();
        if let Some(daemon) = self.daemon.take() {
            let _ = std::thread::Builder::new()
                .name("twister-mdns-scan-stop".into())
                .spawn(move || {
                    let _ = daemon.shutdown();
                });
        }
    }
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
