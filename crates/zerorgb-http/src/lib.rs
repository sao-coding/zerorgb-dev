//! zerorgb native HTTP + WebSocket API (v1).
//!
//! A thin protocol adapter over [`zerorgb_api::ControlPlane`]: no dependency on the runtime or
//! Tauri. The host app owns settings, token storage and profiles (via [`ProfileProvider`]).
//! See `docs/api.md`.

mod api;
mod config;
mod error;
mod manager;
mod mdns;
mod openapi;
mod validate;
mod ws;

pub use api::{build_router, MAX_BODY};
pub use config::{
    generate_token, HttpConfig, HttpStatus, ProfileMeta, ProfileProvider, ServerInfo, SharedToken,
    API_VERSION, DEFAULT_PORT,
};
pub use manager::{HttpServerHandle, StatusCallback};
pub use mdns::SERVICE_TYPE as MDNS_SERVICE_TYPE;
pub use openapi::spec as openapi_spec;
