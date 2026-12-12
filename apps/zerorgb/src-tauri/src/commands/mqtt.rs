use tauri::State;
use zerorgb_api::ApiError;
use zerorgb_mqtt::{BrokerStatus, DiscoveredMqttLight, MqttConfig, MqttStatus};

use crate::error::invalid;
use crate::state::AppState;

#[tauri::command]
pub fn get_mqtt_config(state: State<'_, AppState>) -> MqttConfig {
    state.profiles.mqtt_config()
}

#[tauri::command]
pub fn set_mqtt_config(
    state: State<'_, AppState>,
    config: MqttConfig,
) -> Result<MqttConfig, ApiError> {
    let normalized = config.normalized_and_validated().map_err(invalid)?;
    state.profiles.set_mqtt_config(&normalized)?;
    if let Some(mqtt) = &state.mqtt {
        mqtt.update_config(normalized.clone());
    }
    Ok(normalized)
}

#[tauri::command]
pub fn get_mqtt_status(state: State<'_, AppState>) -> MqttStatus {
    state
        .mqtt
        .as_ref()
        .map(|m| m.status())
        .unwrap_or(MqttStatus::Disconnected)
}

#[tauri::command]
pub async fn test_mqtt_connection(config: MqttConfig) -> Result<(), String> {
    zerorgb_mqtt::test_connection(config).await
}

#[tauri::command]
pub fn get_discovered_mqtt_lights(state: State<'_, AppState>) -> Vec<DiscoveredMqttLight> {
    state
        .mqtt
        .as_ref()
        .map(|m| m.discovered_lights())
        .unwrap_or_default()
}

#[tauri::command]
pub fn scan_mqtt_mdns(state: State<'_, AppState>) {
    if let Some(mqtt) = &state.mqtt {
        mqtt.scan_mdns();
    }
}

/// One-step scan: the entered settings are validated, enabled, saved and connected (if not
/// already), then retained discovery messages and mDNS are requested again.
#[tauri::command]
pub fn scan_mqtt(
    state: State<'_, AppState>,
    mut config: MqttConfig,
) -> Result<MqttConfig, ApiError> {
    config = config.migrated();
    config.enabled = true;
    if config.is_builtin() {
        config.builtin.enabled = true;
    }
    let normalized = config.normalized_and_validated().map_err(invalid)?;
    state.profiles.set_mqtt_config(&normalized)?;
    if let Some(mqtt) = &state.mqtt {
        mqtt.update_config(normalized.clone());
        mqtt.rescan();
    }
    Ok(normalized)
}

/// Topic filters the MQTT connection is subscribed to (shown as a hint when a scan finds nothing).
#[tauri::command]
pub fn get_mqtt_subscriptions(state: State<'_, AppState>) -> Vec<String> {
    state
        .mqtt
        .as_ref()
        .map(|m| m.subscribed_topics())
        .unwrap_or_default()
}

/// State of the built-in broker (listening, connected devices, bind error).
#[tauri::command]
pub fn get_mqtt_broker_status(state: State<'_, AppState>) -> BrokerStatus {
    state
        .mqtt
        .as_ref()
        .map(|m| m.broker_status())
        .unwrap_or_default()
}
