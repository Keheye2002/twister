use std::net::{IpAddr, Ipv4Addr};

/// Returns true if an OS network interface name looks like a virtual/VPN/container adapter
/// that should be deprioritized or excluded from LAN ICE candidates and mDNS advertisements.
pub fn is_virtual_interface(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let prefixes = [
        "lo",
        "docker",
        "veth",
        "br-",
        "virbr",
        "vmnet",
        "vboxnet",
        "utun",
        "tun",
        "tap",
        "tailscale",
        "wg",
        "zt",
        "awdl",
        "llw",
        "anpi",
        "bridge",
        "ap",
        "p2p",
        "npf_loopback",
        "wsl",
        "hyper-v",
    ];
    prefixes.iter().any(|p| lower.starts_with(p))
}

/// Rank an IPv4 address for LAN reachability (lower score = better LAN candidate).
fn lan_ip_priority(ip: Ipv4Addr) -> u8 {
    let octets = ip.octets();
    if octets[0] == 192 && octets[1] == 168 {
        0 // Most common home/office LAN
    } else if octets[0] == 10 {
        1 // Corporate/campus LAN
    } else if octets[0] == 172 && (16..=31).contains(&octets[1]) {
        2 // Private 172.16/12
    } else if !ip.is_loopback() && !ip.is_link_local() {
        3
    } else {
        4
    }
}

/// Detect real LAN IPv4 addresses on the current machine, sorted by LAN preference.
/// Falls back to `127.0.0.1` if no external LAN interface is active.
pub fn detect_lan_ips() -> Vec<Ipv4Addr> {
    let mut candidates: Vec<(u8, Ipv4Addr)> = Vec::new();

    if let Ok(ifaces) = if_addrs::get_if_addrs() {
        for iface in ifaces {
            if iface.is_loopback() || is_virtual_interface(&iface.name) {
                continue;
            }
            if let IpAddr::V4(v4) = iface.ip() {
                if v4.is_loopback() || v4.is_link_local() || v4.is_unspecified() {
                    continue;
                }
                candidates.push((lan_ip_priority(v4), v4));
            }
        }
    }

    candidates.sort_by_key(|(prio, ip)| (*prio, *ip));
    candidates.dedup_by_key(|(_, ip)| *ip);

    let ips: Vec<Ipv4Addr> = candidates.into_iter().map(|(_, ip)| ip).collect();
    if ips.is_empty() {
        vec![Ipv4Addr::LOCALHOST]
    } else {
        ips
    }
}

/// Return a sanitized hostname for display and mDNS registration.
pub fn local_hostname() -> String {
    hostname::get()
        .ok()
        .and_then(|s| s.into_string().ok())
        .map(|s| s.trim().trim_end_matches(".local").to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "twister-host".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_virtual_interfaces() {
        assert!(is_virtual_interface("docker0"));
        assert!(is_virtual_interface("utun3"));
        assert!(is_virtual_interface("tailscale0"));
        assert!(is_virtual_interface("awdl0"));
        assert!(!is_virtual_interface("en0"));
        assert!(!is_virtual_interface("eth0"));
        assert!(!is_virtual_interface("wlan0"));
    }

    #[test]
    fn detect_returns_at_least_one_ip() {
        let ips = detect_lan_ips();
        assert!(!ips.is_empty());
    }
}
