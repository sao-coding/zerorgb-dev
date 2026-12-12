//! zerorgb-core: the vendor-neutral contracts every other crate builds on.
//!
//! This crate contains **no IO and no vendor code**. It defines:
//! - [`color`]: color primitives
//! - [`device`]: device / capability descriptors reported by drivers (plugins)
//! - [`lighting`] / [`fan`] / [`sensor`]: user-facing state & policies
//! - [`transport`]: the HID and USB-bulk transport contracts implemented by `zerorgb-transport`
//! - [`driver`]: the driver contract implemented by `zerorgb-plugin-host`
//!
//! CONTRACT RULE: public items here are shared by parallel work streams.
//! Add new items freely; do not rename/remove existing ones without updating all users.

pub mod color;
pub mod color_correction;
pub mod device;
pub mod display;
pub mod driver;
pub mod error;
pub mod fan;
pub mod lighting;
pub mod sensor;
pub mod settings;
pub mod transport;

pub use color::Rgb;
pub use device::{DeviceId, DeviceInfo, FanChannelInfo, SensorInfo, ZoneInfo, ZoneKind};
pub use driver::{
    ClaimPlan, DeviceDriver, DriverFactory, LightingFrame, LoopAnimation, OpenedEndpoint,
    PlannedEndpoint, PRIMARY_ROLE,
};
pub use error::{Error, Result};
