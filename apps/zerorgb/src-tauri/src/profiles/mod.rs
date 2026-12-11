//! Scene profiles: snapshots of the user-layer state of all devices.
pub mod apply;
pub mod capture;
pub mod store;
pub mod types;

pub use types::ProfileMeta;

use tauri::{AppHandle, Emitter};
use zerorgb_api::{Command, ControlPlane, Event, Query, Response, Target};
use zerorgb_core::device::DeviceId;
use zerorgb_runtime::Runtime;

/// Devices a command touches; empty means "all devices".
pub fn affected_devices(cmd: &Command) -> Vec<DeviceId> {
    match cmd {
        Command::SetLighting { target, .. } | Command::ClearOverrides { target } => match target {
            Target::All => vec![],
            Target::Device { device } | Target::Zone { device, .. } => vec![device.clone()],
        },
        Command::SetFanPolicy { device, .. }
        | Command::SetDisplay { device, .. }
        | Command::SetDeviceSettings { device, .. }
        | Command::SetColorCorrection { device, .. } => vec![device.clone()],
        Command::Rescan | Command::ReloadPlugins => vec![],
    }
}

/// Re-query device snapshots and emit `state_changed` for them (all devices if `ids` is empty).
pub fn emit_device_states(app: &AppHandle, rt: &Runtime, ids: &[DeviceId]) {
    let Ok(Response::Devices(devs)) = rt.query(Query::Devices) else {
        return;
    };
    for snap in devs {
        if ids.is_empty() || ids.contains(&snap.info.id) {
            let _ = app.emit(crate::EVENT_NAME, Event::StateChanged(snap));
        }
    }
}
