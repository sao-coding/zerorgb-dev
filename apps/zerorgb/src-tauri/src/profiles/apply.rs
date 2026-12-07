use zerorgb_api::{Command, ControlPlane, Origin, Query, Response, Target};
use zerorgb_core::device::DeviceId;
use zerorgb_runtime::Runtime;

use super::types::Profile;

/// Apply a profile via commands (user layer, no TTL). Absent devices are skipped; individual
/// failures are logged and do not abort the rest. Returns the devices that were touched.
pub fn apply(rt: &Runtime, profile: &Profile) -> Vec<DeviceId> {
    let present: Vec<DeviceId> = match rt.query(Query::Devices) {
        Ok(Response::Devices(d)) => d.into_iter().map(|s| s.info.id).collect(),
        _ => vec![],
    };
    let mut touched = Vec::new();
    let run = |cmd: Command| {
        if let Err(e) = rt.execute(cmd, Origin::Ui) {
            tracing::warn!("profile {:?}: command failed: {e}", profile.name);
        }
    };
    for dp in &profile.devices {
        if !present.contains(&dp.device) {
            tracing::warn!(
                "profile {:?}: device {} not present, skipped",
                profile.name,
                dp.device
            );
            continue;
        }
        let device = dp.device.clone();
        // Settings first: a change recreates the driver, the runtime keeps the other state.
        if !dp.settings.is_empty() {
            run(Command::SetDeviceSettings {
                device: device.clone(),
                values: dp.settings.clone(),
                reset: vec![],
            });
        }
        for (zone, mode) in &dp.lighting {
            run(Command::SetLighting {
                target: Target::Zone {
                    device: device.clone(),
                    zone: zone.clone(),
                },
                mode: mode.clone(),
                ttl_secs: None,
            });
        }
        for (channel, policy) in &dp.fans {
            run(Command::SetFanPolicy {
                device: device.clone(),
                channel: channel.clone(),
                policy: policy.clone(),
                ttl_secs: None,
            });
        }
        for (display, state) in &dp.displays {
            run(Command::SetDisplay {
                device: device.clone(),
                display: display.clone(),
                state: state.clone(),
                ttl_secs: None,
            });
        }
        touched.push(device);
    }
    touched
}
