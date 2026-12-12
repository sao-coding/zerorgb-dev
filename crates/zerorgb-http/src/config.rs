//! Settings, token handling and status of the HTTP API.

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, RwLock};
use subtle::ConstantTimeEq;

pub const DEFAULT_PORT: u16 = 6743;
/// Version of the wire API (`/v1/...`).
pub const API_VERSION: &str = "1";

/// User-facing settings. The bearer token is **not** part of it (it lives in the OS keyring).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HttpConfig {
    pub enabled: bool,
    pub port: u16,
    /// Bind `0.0.0.0` instead of `127.0.0.1`.
    pub allow_lan: bool,
    /// Browser origins that may call the API (CORS). Empty = every request carrying an
    /// `Origin` header is rejected.
    pub allowed_origins: Vec<String>,
}

impl Default for HttpConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            port: DEFAULT_PORT,
            allow_lan: false,
            allowed_origins: vec![],
        }
    }
}

impl HttpConfig {
    pub fn normalized_and_validated(mut self) -> Result<Self, String> {
        if self.port == 0 {
            return Err("port must be 1..=65535".into());
        }
        let mut out = Vec::new();
        for o in self.allowed_origins.drain(..) {
            let o = o.trim().trim_end_matches('/').to_owned();
            if o.is_empty() {
                continue;
            }
            if o != "null" && !(o.starts_with("http://") || o.starts_with("https://")) {
                return Err(format!(
                    "invalid origin {o:?} (expected e.g. https://example.org)"
                ));
            }
            if !out.contains(&o) {
                out.push(o);
            }
        }
        self.allowed_origins = out;
        Ok(self)
    }

    pub fn bind_ip(&self) -> std::net::IpAddr {
        if self.allow_lan {
            std::net::Ipv4Addr::UNSPECIFIED.into()
        } else {
            std::net::Ipv4Addr::LOCALHOST.into()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum HttpStatus {
    Disabled,
    Listening { addr: String },
    Error { message: String },
}

/// What `GET /v1/info` reports about this node.
#[derive(Debug, Clone)]
pub struct ServerInfo {
    pub app_version: String,
    /// Stable-ish identifier of this machine (used by clients for unique ids).
    pub node_id: String,
    pub hostname: String,
}

impl ServerInfo {
    pub fn detect(app_version: impl Into<String>) -> Self {
        let hostname = hostname::get()
            .ok()
            .and_then(|h| h.into_string().ok())
            .filter(|h| !h.is_empty())
            .unwrap_or_else(|| "zerorgb".into());
        Self {
            app_version: app_version.into(),
            node_id: hostname.to_lowercase(),
            hostname,
        }
    }
}

/// Shared, replaceable bearer token (regenerating takes effect immediately, no restart).
#[derive(Clone, Default)]
pub struct SharedToken(Arc<RwLock<String>>);

impl SharedToken {
    pub fn new(token: impl Into<String>) -> Self {
        Self(Arc::new(RwLock::new(token.into())))
    }
    pub fn set(&self, token: impl Into<String>) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = token.into();
    }
    pub fn get(&self) -> String {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }
    /// Constant-time comparison; an empty configured token never matches.
    pub fn verify(&self, candidate: &str) -> bool {
        let t = self.0.read().unwrap_or_else(|e| e.into_inner());
        !t.is_empty() && t.as_bytes().ct_eq(candidate.as_bytes()).into()
    }
}

/// 32 random bytes, base64url without padding (43 characters).
pub fn generate_token() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("OS random source unavailable");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// Profile access, implemented by the app (profiles live outside the control plane).
pub trait ProfileProvider: Send + Sync {
    fn list(&self) -> Vec<ProfileMeta>;
    fn active(&self) -> Option<String>;
    fn apply(&self, id: &str) -> Result<(), zerorgb_api::ApiError>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileMeta {
    pub id: String,
    pub name: String,
    pub updated_at: u64,
}
