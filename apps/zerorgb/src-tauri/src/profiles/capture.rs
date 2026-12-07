use zerorgb_api::{ControlPlane, Query, Response};
use zerorgb_runtime::Runtime;

use super::types::DeviceProfile;
use crate::error::{internal, Result};

/// Snapshot the current state of every device.
pub fn capture(rt: &Runtime) -> Result<Vec<DeviceProfile>> {
    let Response::Devices(devs) = rt.query(Query::Devices)? else {
        return Err(internal("unexpected response"));
    };
    Ok(devs
        .into_iter()
        .map(|d| DeviceProfile {
            device: d.info.id,
            lighting: d.lighting.into_iter().map(|(k, v)| (k, v.mode)).collect(),
            fans: d.fans.into_iter().map(|(k, v)| (k, v.policy)).collect(),
            displays: d.displays.into_iter().map(|(k, v)| (k, v.state)).collect(),
            settings: d.settings,
        })
        .collect())
}
