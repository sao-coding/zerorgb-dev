//! Optional LAN discovery: advertises `_zerorgb._tcp` while *Allow LAN access* is on, so clients
//! such as the Home Assistant integration can find this node. Failures are only logged.

use mdns_sd::{ServiceDaemon, ServiceInfo};

use crate::config::{ServerInfo, API_VERSION};

/// DNS-SD service type.
pub const SERVICE_TYPE: &str = "_zerorgb._tcp.local.";

pub(crate) struct Advertiser {
    daemon: ServiceDaemon,
    fullname: String,
}

/// TXT records: `node_id`, `api_version`, `app_version`. No secrets.
pub(crate) fn service_info(info: &ServerInfo, port: u16) -> Result<ServiceInfo, mdns_sd::Error> {
    let host = format!("{}.local.", sanitize_host(&info.hostname));
    let props = [
        ("node_id", info.node_id.as_str()),
        ("api_version", API_VERSION),
        ("app_version", info.app_version.as_str()),
    ];
    Ok(
        ServiceInfo::new(SERVICE_TYPE, &info.node_id, &host, "", port, &props[..])?
            .enable_addr_auto(),
    )
}

fn sanitize_host(h: &str) -> String {
    let s: String = h
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if s.is_empty() {
        "zerorgb".into()
    } else {
        s
    }
}

impl Advertiser {
    pub(crate) fn start(info: &ServerInfo, port: u16) -> Option<Self> {
        let result = (|| {
            let svc = service_info(info, port)?;
            let fullname = svc.get_fullname().to_owned();
            let daemon = ServiceDaemon::new()?;
            daemon.register(svc)?;
            Ok::<_, mdns_sd::Error>(Self { daemon, fullname })
        })();
        match result {
            Ok(a) => {
                tracing::info!("mDNS: advertising {SERVICE_TYPE} on port {port}");
                Some(a)
            }
            Err(e) => {
                tracing::warn!("mDNS advertisement failed: {e}");
                None
            }
        }
    }
}

impl Drop for Advertiser {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advertises_node_identity_without_secrets() {
        let info = ServerInfo {
            app_version: "1.2.3".into(),
            node_id: "my-pc".into(),
            hostname: "My PC".into(),
        };
        let svc = service_info(&info, 6743).unwrap();
        assert_eq!(svc.get_type(), SERVICE_TYPE);
        assert_eq!(svc.get_port(), 6743);
        assert_eq!(svc.get_hostname(), "My-PC.local.");
        let p = svc.get_properties();
        assert_eq!(p.get_property_val_str("node_id"), Some("my-pc"));
        assert_eq!(p.get_property_val_str("api_version"), Some("1"));
        assert!(p.get("token").is_none());
    }
}
