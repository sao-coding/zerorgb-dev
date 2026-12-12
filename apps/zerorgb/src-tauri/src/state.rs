use std::sync::Arc;
use zerorgb_api::{ApiError, ErrorCode};
use zerorgb_mqtt::MqttManagerHandle;
use zerorgb_runtime::Runtime;

use crate::profiles::store::ProfileStore;

/// Managed state: the runtime (if it started) or the startup error to show in the UI.
pub struct AppState {
    pub runtime: Option<Arc<Runtime>>,
    pub startup_error: Option<String>,
    pub profiles: ProfileStore,
    pub mqtt: Option<MqttManagerHandle>,
    pub http: Option<zerorgb_http::HttpServerHandle>,
    pub openrgb: Option<zerorgb_openrgb::OpenRgbServerHandle>,
}

impl AppState {
    pub fn runtime(&self) -> Result<&Arc<Runtime>, ApiError> {
        self.runtime.as_ref().ok_or_else(|| {
            ApiError::new(
                ErrorCode::Internal,
                self.startup_error
                    .clone()
                    .unwrap_or_else(|| "runtime not running".into()),
            )
        })
    }
}
