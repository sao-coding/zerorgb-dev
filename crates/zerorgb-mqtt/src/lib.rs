//! External MQTT RGB light driver and broker/mDNS discovery for zerorgb.
//!
//! `zerorgb-mqtt` depends only on `zerorgb-api` and `zerorgb-core` (no dependency on
//! `zerorgb-runtime` or `tauri`). Each configured external MQTT light is exposed as a
//! single-zone RGB `DeviceDriver` (`plugin_id = "mqtt_light"`) and registered into the runtime
//! via [`DriverHost`].

pub mod broker;
pub mod config;
pub mod discovery;
pub mod driver;
pub mod manager;
pub mod presets;
pub mod rate_limit;
pub mod readback;
mod tls;

pub use broker::{BrokerClient, BrokerStatus};
pub use config::{
    default_client_id, generate_broker_password, sanitize_id, BuiltinBrokerConfig,
    DiscoveredMqttLight, DiscoverySource, MqttConfig, MqttLightConfig, MqttLightPreset, MqttMode,
    MqttStatus, DEFAULT_BUILTIN_USERNAME, DEFAULT_DISCOVERY_PREFIX, DEFAULT_LIGHT_MAX_HZ,
    DEFAULT_PORT, DEFAULT_WLED_PREFIX, DEFAULT_ZIGBEE2MQTT_BASE,
};
pub use discovery::{
    parse_mqtt_discovery_light, parse_tasmota_discovery, parse_wled_status,
    parse_zigbee2mqtt_devices, scan_wled_mdns, try_parse_mqtt_discovery_light,
    wled_from_mdns_fields,
};
pub use driver::{DriverHost, MqttLightDriver, MQTT_LIGHT_PLUGIN_ID};
pub use manager::{test_connection, DiscoveredCallback, MqttManagerHandle, StatusCallback};
pub use presets::{
    decode_light_state, decode_light_state_for, encode_effect_command, encode_light_command,
    tasmota_prefix, OutboundMqttMessage, DEFAULT_GENERIC_TEMPLATE,
};
pub use rate_limit::{LightOutput, RateLimitedLight};
