pub mod discovery;
pub mod mdns;
pub mod network;

#[cfg(feature = "server")]
pub mod recorder;
#[cfg(feature = "server")]
pub mod room;
#[cfg(feature = "server")]
pub mod server;
#[cfg(feature = "server")]
pub mod sfu;
#[cfg(feature = "server")]
pub mod tls;
#[cfg(feature = "server")]
pub mod web_embed;

pub use discovery::{LanDiscoveryScanner, UdpBeaconBroadcaster};
pub use mdns::{MdnsBroadcaster, MdnsScanner};
pub use network::{detect_lan_ips, is_virtual_interface, local_hostname};

#[cfg(feature = "server")]
pub use server::{ServerConfig, TwisterServer};
#[cfg(feature = "server")]
pub use tls::{generate_lan_tls, LanTlsBundle};
