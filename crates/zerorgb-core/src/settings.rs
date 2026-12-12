//! Per-device settings declared by drivers (plugins), e.g. "LEDs on ARGB header 1".
//!
//! Flow: the driver reports [`SettingDescriptor`]s in `DeviceInfo::settings` (they may depend on
//! what the device reported, e.g. how many headers exist). The user edits values; the runtime
//! persists them per device id and **recreates the driver** with the new values (settings may
//! change zones, LED counts, etc.). Drivers receive the values at creation time.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A setting value. Serialized untagged: `true`, `60`, `"left"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SettingValue {
    Bool(bool),
    Int(i64),
    Text(String),
}

/// User-chosen values for one device: setting key -> value. Missing keys use the default.
pub type DeviceSettings = BTreeMap<String, SettingValue>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingDescriptor {
    /// Unique within the device; `[a-z0-9_]+`.
    pub key: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub kind: SettingKind,
    pub default: SettingValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SettingKind {
    Bool,
    Int { min: i64, max: i64 },
    Choice { options: Vec<SettingOption> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingOption {
    pub value: String,
    pub name: String,
}

impl SettingDescriptor {
    /// Check that `value` fits this descriptor.
    pub fn validate(&self, value: &SettingValue) -> Result<(), String> {
        match (&self.kind, value) {
            (SettingKind::Bool, SettingValue::Bool(_)) => Ok(()),
            (SettingKind::Int { min, max }, SettingValue::Int(v)) if v >= min && v <= max => Ok(()),
            (SettingKind::Int { min, max }, SettingValue::Int(v)) => {
                Err(format!("{}: {v} is outside {min}..={max}", self.key))
            }
            (SettingKind::Choice { options }, SettingValue::Text(t))
                if options.iter().any(|o| &o.value == t) =>
            {
                Ok(())
            }
            (SettingKind::Choice { .. }, SettingValue::Text(t)) => {
                Err(format!("{}: {t:?} is not one of the options", self.key))
            }
            _ => Err(format!("{}: wrong value type", self.key)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_int_range() {
        let d = SettingDescriptor {
            key: "leds".into(),
            name: "LEDs".into(),
            description: None,
            kind: SettingKind::Int { min: 1, max: 500 },
            default: SettingValue::Int(60),
        };
        assert!(d.validate(&SettingValue::Int(60)).is_ok());
        assert!(d.validate(&SettingValue::Int(0)).is_err());
        assert!(d.validate(&SettingValue::Bool(true)).is_err());
    }
}
