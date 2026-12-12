//! OpenRGB SDK compatible server.
//!
//! A thin protocol adapter over [`zerorgb_api::ControlPlane`]: no dependency on the runtime or
//! Tauri. The host app owns settings, lifecycle and the status events. This is a compatibility
//! endpoint for lighting only; new features belong to the native API (`zerorgb-http`).
//!
//! Protocol layouts are ported from OpenRGB (GPL-2.0-or-later; this crate is AGPL-3.0-or-later).
//! Protocol versions 0..=4 are served. See `docs/openrgb.md`.

mod config;
mod manager;
mod mapping;
mod protocol;
mod server;

pub use config::{
    ClientInfo, ClientsCallback, OpenRgbConfig, OpenRgbStatus, ProfileEntry, ProfileProvider,
    StatusCallback, DEFAULT_PORT,
};
pub use manager::OpenRgbServerHandle;
pub use protocol::{
    encode_packet, id as packet_id, parse_controller, parse_header, serialize_controller,
    Controller, Header, Led, Mode, Reader, Writer, Zone, HEADER_LEN, MAX_PROTOCOL_VERSION,
};
pub use server::{serve, ServerHandle};
