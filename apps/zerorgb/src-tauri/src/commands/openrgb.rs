use serde::Serialize;
use tauri::State;
use zerorgb_api::ApiError;
use zerorgb_openrgb::{ClientInfo, OpenRgbConfig, OpenRgbStatus};

use crate::error::invalid;
use crate::state::AppState;

#[derive(Serialize)]
pub struct OpenRgbInfo {
    pub config: OpenRgbConfig,
    pub status: OpenRgbStatus,
    pub clients: Vec<ClientInfo>,
}

fn info(state: &AppState) -> OpenRgbInfo {
    OpenRgbInfo {
        config: state.profiles.openrgb_config(),
        status: state
            .openrgb
            .as_ref()
            .map(|h| h.status())
            .unwrap_or(OpenRgbStatus::Disabled),
        clients: state
            .openrgb
            .as_ref()
            .map(|h| h.clients())
            .unwrap_or_default(),
    }
}

#[tauri::command]
pub fn get_openrgb_server(state: State<'_, AppState>) -> OpenRgbInfo {
    info(&state)
}

#[tauri::command]
pub fn set_openrgb_server_config(
    state: State<'_, AppState>,
    config: OpenRgbConfig,
) -> Result<OpenRgbInfo, ApiError> {
    let config = config.normalized_and_validated().map_err(invalid)?;
    state.profiles.set_openrgb_config(&config)?;
    if let Some(h) = &state.openrgb {
        h.update_config(config);
    }
    Ok(info(&state))
}
