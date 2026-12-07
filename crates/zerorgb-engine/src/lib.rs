//! zerorgb-engine: pure computation, no IO, no threads.
//! - [`effects`]: turns a `LightingMode` + time into per-LED colors.
//! - [`fan`]: turns a `FanPolicy` + sensors into a safe duty percent.

pub mod effects;
pub mod fan;
