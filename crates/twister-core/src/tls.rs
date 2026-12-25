use std::net::Ipv4Addr;
use std::sync::Arc;

use anyhow::{Context, Result};
use rcgen::{CertificateParams, DnType, KeyPair, SanType};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::ServerConfig as RustlsServerConfig;

/// Generated self-signed TLS bundle for LAN HTTPS (`https://<LAN_IP>:<PORT>`).
pub struct LanTlsBundle {
    pub server_config: Arc<RustlsServerConfig>,
    pub cert_pem: String,
}

/// Generate an ephemeral self-signed X.509 certificate covering all detected LAN IPv4 addresses,
/// `127.0.0.1`, `localhost`, and `<host_name>.local`.
pub fn generate_lan_tls(host_name: &str, lan_ips: &[Ipv4Addr]) -> Result<LanTlsBundle> {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());

    let mut params = CertificateParams::default();
    params
        .distinguished_name
        .push(DnType::CommonName, format!("Twister LAN ({})", host_name));
    params
        .distinguished_name
        .push(DnType::OrganizationName, "Twister LAN Live");

    params.subject_alt_names.push(SanType::DnsName(
        "localhost".try_into().context("invalid localhost SAN")?,
    ));
    params
        .subject_alt_names
        .push(SanType::IpAddress(std::net::IpAddr::V4(Ipv4Addr::LOCALHOST)));

    let clean_host: String = host_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
        .collect();
    if !clean_host.is_empty() {
        let local_dns = format!("{}.local", clean_host);
        if let Ok(name) = local_dns.try_into() {
            params.subject_alt_names.push(SanType::DnsName(name));
        }
    }

    for &ip in lan_ips {
        if !ip.is_loopback() {
            params
                .subject_alt_names
                .push(SanType::IpAddress(std::net::IpAddr::V4(ip)));
        }
    }

    let key_pair = KeyPair::generate().context("failed to generate TLS key pair")?;
    let cert = params
        .self_signed(&key_pair)
        .context("failed to self-sign LAN TLS certificate")?;

    let cert_der = CertificateDer::from(cert.der().to_vec());
    let key_der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pair.serialize_der()));
    let cert_pem = cert.pem();

    let mut server_config = RustlsServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .context("failed to configure TLS protocol versions")?
        .with_no_client_auth()
        .with_single_cert(vec![cert_der], key_der)
        .context("failed to build rustls ServerConfig")?;

    // Prefer HTTP/1.1 over TLS so RFC 6455 WebSocket upgrades (`wss://`) work universally.
    server_config.alpn_protocols = vec![b"http/1.1".to_vec()];

    Ok(LanTlsBundle {
        server_config: Arc::new(server_config),
        cert_pem,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_lan_self_signed_cert() {
        let bundle = generate_lan_tls("test-mac", &[Ipv4Addr::new(192, 168, 1, 50)])
            .expect("generate tls");
        assert!(bundle.cert_pem.contains("BEGIN CERTIFICATE"));
    }
}
