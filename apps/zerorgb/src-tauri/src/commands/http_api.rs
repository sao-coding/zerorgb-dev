use serde::Serialize;
use tauri::State;
use zerorgb_api::ApiError;
use zerorgb_http::{HttpConfig, HttpStatus};

use crate::error::invalid;
use crate::state::AppState;

#[derive(Serialize)]
pub struct HttpApiInfo {
    pub config: HttpConfig,
    pub status: HttpStatus,
    /// Present once the API has been enabled at least once.
    pub token: Option<String>,
}

fn info(state: &AppState) -> HttpApiInfo {
    HttpApiInfo {
        config: state.profiles.http_config(),
        status: state
            .http
            .as_ref()
            .map(|h| h.status())
            .unwrap_or(HttpStatus::Disabled),
        token: state.profiles.http_token(),
    }
}

#[tauri::command]
pub fn get_http_api(state: State<'_, AppState>) -> HttpApiInfo {
    info(&state)
}

/// Saves the settings; the first time the API is enabled a token is generated.
#[tauri::command]
pub fn set_http_api_config(
    state: State<'_, AppState>,
    config: HttpConfig,
) -> Result<HttpApiInfo, ApiError> {
    let config = config.normalized_and_validated().map_err(invalid)?;
    if config.enabled {
        let token = state.profiles.ensure_http_token()?;
        if let Some(h) = &state.http {
            h.set_token(token);
        }
    }
    state.profiles.set_http_config(&config)?;
    if let Some(h) = &state.http {
        h.update_config(config);
    }
    Ok(info(&state))
}

/// Replaces the token; clients using the old one are locked out immediately.
#[tauri::command]
pub fn regenerate_http_token(state: State<'_, AppState>) -> Result<String, ApiError> {
    let token = zerorgb_http::generate_token();
    state.profiles.set_http_token(&token)?;
    if let Some(h) = &state.http {
        h.set_token(token.clone());
    }
    Ok(token)
}

#[tauri::command]
pub fn get_http_api_status(state: State<'_, AppState>) -> HttpStatus {
    state
        .http
        .as_ref()
        .map(|h| h.status())
        .unwrap_or(HttpStatus::Disabled)
}
