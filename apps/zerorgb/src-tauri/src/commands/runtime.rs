use base64::Engine as _;
use tauri::{AppHandle, State};
use zerorgb_api::{ApiError, Command, ControlPlane, ErrorCode, Origin, Query, Response};
use zerorgb_core::display::FitMode;

use crate::profiles::{affected_devices, emit_device_states};
use crate::state::AppState;

/// Longest edge of the display preview image in pixels.
const PREVIEW_EDGE: u32 = 256;

#[tauri::command]
pub fn query(state: State<'_, AppState>, q: Query) -> Result<Response, ApiError> {
    state.runtime()?.query(q)
}

#[tauri::command]
pub fn execute(app: AppHandle, state: State<'_, AppState>, cmd: Command) -> Result<(), ApiError> {
    let rt = state.runtime()?;
    let devices = affected_devices(&cmd);
    let res = rt.execute(cmd, Origin::Ui);
    // The runtime emits `state_changed` on most successes, but not for no-op settings changes
    // and nothing on failure; re-emit the real snapshot so the UI never keeps a stale view.
    emit_device_states(&app, rt, &devices);
    res
}

/// Small data-URL preview of what a screen will show for the media file `path` (the runtime's own
/// pipeline: rotation, fit mode and panel aspect ratio applied; first frame of a GIF).
#[tauri::command]
pub async fn display_preview(
    state: State<'_, AppState>,
    device: String,
    display: String,
    path: String,
    fit: FitMode,
    rotation: u16,
) -> Result<String, ApiError> {
    let Response::Devices(devices) = state.runtime()?.query(Query::Devices)? else {
        return Err(ApiError::new(ErrorCode::Internal, "unexpected response"));
    };
    let info = devices
        .iter()
        .find(|d| d.info.id.as_str() == device)
        .and_then(|d| d.info.displays.iter().find(|x| x.id == display))
        .cloned()
        .ok_or_else(|| {
            ApiError::new(
                ErrorCode::NotFound,
                format!("no such display: {device}#{display}"),
            )
        })?;
    let jpeg = tauri::async_runtime::spawn_blocking(move || {
        zerorgb_display::render_preview_jpeg(
            &info,
            std::path::Path::new(&path),
            fit,
            rotation,
            PREVIEW_EDGE,
        )
    })
    .await
    .map_err(|e| ApiError::new(ErrorCode::Internal, e.to_string()))?
    .map_err(|e| ApiError::from(zerorgb_core::Error::from(e)))?;
    Ok(format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(jpeg)
    ))
}

#[tauri::command]
pub fn startup_error(state: State<'_, AppState>) -> Option<String> {
    state.startup_error.clone()
}
