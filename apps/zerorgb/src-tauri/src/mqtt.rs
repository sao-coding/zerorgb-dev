//! Tauri-layer integration for `zerorgb-mqtt`: Windows Credential Manager storage for the
//! broker password and `DriverHost` forwarding to `zerorgb-runtime`.

use std::sync::Arc;
use zerorgb_core::device::DeviceId;
use zerorgb_core::driver::DeviceDriver;
use zerorgb_mqtt::DriverHost;
use zerorgb_runtime::Runtime;

const KEYRING_SERVICE: &str = "zerorgb";
const KEYRING_USER: &str = "mqtt_password";
const KEYRING_USER_BUILTIN: &str = "mqtt_builtin_password";

pub const MQTT_STATUS_EVENT: &str = "zerorgb://mqtt-status";
pub const MQTT_BROKER_EVENT: &str = "zerorgb://mqtt-broker";
pub const MQTT_DISCOVERED_EVENT: &str = "zerorgb://mqtt-discovered";

pub struct RuntimeDriverHost(pub Arc<Runtime>);

impl DriverHost for RuntimeDriverHost {
    fn register_driver(&self, driver: Box<dyn DeviceDriver>) {
        self.0.add_driver(driver);
    }

    fn unregister_driver(&self, id: &DeviceId) {
        self.0.remove_driver(id);
    }
}

/// Load the MQTT broker password from Windows Credential Manager (if available).
pub fn load_password() -> Option<String> {
    load_secret(KEYRING_USER)
}

/// Load the built-in broker password from the credential store.
pub fn load_builtin_password() -> Option<String> {
    load_secret(KEYRING_USER_BUILTIN)
}

/// Store or delete the built-in broker password; `true` if the credential store handled it.
pub fn save_builtin_password(password: Option<&str>) -> bool {
    save_secret(KEYRING_USER_BUILTIN, password)
}

fn load_secret(user: &str) -> Option<String> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, user).ok()?;
    match entry.get_password() {
        Ok(pw) if !pw.is_empty() => Some(pw),
        Ok(_) | Err(keyring::Error::NoEntry) => None,
        Err(e) => {
            tracing::warn!("failed to read MQTT password from Credential Manager: {e}");
            None
        }
    }
}

/// Store or delete the MQTT broker password in Windows Credential Manager.
/// Returns `true` if Credential Manager handled it (so `config.json` stays secret-free),
/// or `false` if Credential Manager failed and caller should fall back to `config.json`.
pub fn save_password(password: Option<&str>) -> bool {
    save_secret(KEYRING_USER, password)
}

fn save_secret(user: &str, password: Option<&str>) -> bool {
    let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, user) else {
        return false;
    };
    match password.filter(|s| !s.is_empty()) {
        Some(pw) => match entry.set_password(pw) {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!("failed to save MQTT password to Credential Manager: {e}");
                false
            }
        },
        None => match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => true,
            Err(e) => {
                tracing::warn!("failed to delete MQTT password from Credential Manager: {e}");
                false
            }
        },
    }
}
