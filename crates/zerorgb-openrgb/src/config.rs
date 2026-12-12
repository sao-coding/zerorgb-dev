//! Settings, status and client list of the OpenRGB compatible server.

use serde::{Deserialize, Serialize};
use std::sync::Arc;

pub use crate::protocol::DEFAULT_PORT;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenRgbConfig {
    pub enabled: bool,
    pub port: u16,
    /// Bind `0.0.0.0` instead of `127.0.0.1`. The protocol has no authentication.
    pub allow_lan: bool,
    /// Keep the last colors a client set after it disconnects (default: release them).
    pub keep_last_colors: bool,
}

impl Default for OpenRgbConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_PORT,
            allow_lan: false,
            keep_last_colors: false,
        }
    }
}

impl OpenRgbConfig {
    pub fn normalized_and_validated(self) -> Result<Self, String> {
        if self.port == 0 {
            return Err("port must be 1..=65535".into());
        }
        Ok(self)
    }

    pub fn bind_ip(&self) -> std::net::IpAddr {
        if self.allow_lan {
            std::net::Ipv4Addr::UNSPECIFIED.into()
        } else {
            std::net::Ipv4Addr::LOCALHOST.into()
        }
    }

    /// True when `other` needs the listener to be recreated (`keep_last_colors` applies live).
    pub fn needs_restart(&self, other: &Self) -> bool {
        (self.enabled, self.port, self.allow_lan) != (other.enabled, other.port, other.allow_lan)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum OpenRgbStatus {
    Disabled,
    Listening { addr: String },
    Error { message: String },
}

/// One connected SDK client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientInfo {
    pub id: u64,
    /// Name from `SET_CLIENT_NAME` (empty until the client sends it).
    pub name: String,
    pub addr: String,
    /// Negotiated protocol version.
    pub protocol_version: u32,
}

pub type StatusCallback = Arc<dyn Fn(OpenRgbStatus) + Send + Sync>;
pub type ClientsCallback = Arc<dyn Fn(Vec<ClientInfo>) + Send + Sync>;

/// A profile the SDK can list and load. Clients address profiles by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileEntry {
    pub id: String,
    pub name: String,
}

/// Profile access, implemented by the app (profiles live outside the control plane).
pub trait ProfileProvider: Send + Sync {
    fn list(&self) -> Vec<ProfileEntry>;
    fn apply(&self, id: &str) -> Result<(), zerorgb_api::ApiError>;
}
