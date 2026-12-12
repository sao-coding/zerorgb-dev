use base64::Engine as _;
use tauri::{AppHandle, State};
use zerorgb_api::{ApiError, Command, ControlPlane, ErrorCode, Origin, Query, Response};
use zerorgb_core::display::{DisplayMode, FitMode};

use crate::profiles::{affected_devices, emit_device_states};
use crate::state::AppState;

/// Longest edge of the display preview image in pixels.
const PREVIEW_EDGE: u32 = 256;
/// Longest edge of live gauge / panel previews (wide 1920x480 panels need the room).
const LIVE_PREVIEW_EDGE: u32 = 720;
/// Maximum file size allowed for client-side media preview (32 MiB).
const MAX_MEDIA_PREVIEW_BYTES: u64 = 32 * 1024 * 1024;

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
/// pipeline: rotation, fit mode and panel aspect ratio applied; first frame of a GIF). When `mode`
/// is a gauge or a panel, that mode is drawn with the current (or example) sensor readings instead.
#[tauri::command]
pub async fn display_preview(
    state: State<'_, AppState>,
    device: String,
    display: String,
    path: String,
    fit: FitMode,
    rotation: u16,
    mode: Option<DisplayMode>,
) -> Result<String, ApiError> {
    let runtime = state.runtime()?;
    let Response::Devices(devices) = runtime.query(Query::Devices)? else {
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
    let sensors = std::sync::Arc::clone(runtime.sensors());
    let jpeg = tauri::async_runtime::spawn_blocking(move || {
        if let Some(mode) = mode
            .as_ref()
            .filter(|m| matches!(m, DisplayMode::Gauge { .. } | DisplayMode::Panel { .. }))
        {
            if let Some(jpeg) = zerorgb_runtime::preview_live_jpeg(
                &sensors,
                &info,
                mode,
                rotation,
                LIVE_PREVIEW_EDGE,
            )? {
                return Ok(jpeg);
            }
        }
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
pub async fn read_media_preview(path: String) -> Result<tauri::ipc::Response, String> {
    let p = std::path::PathBuf::from(&path);
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif") {
        return Err("unsupported".to_string());
    }
    let meta = tokio::fs::metadata(&p).await.map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "missing".to_string()
        } else {
            format!("io:{e}")
        }
    })?;
    if !meta.is_file() {
        return Err("not_file".to_string());
    }
    if meta.len() > MAX_MEDIA_PREVIEW_BYTES {
        return Err("too_large".to_string());
    }
    let bytes = tauri::async_runtime::spawn_blocking(move || std::fs::read(&p))
        .await
        .map_err(|e| format!("io:{e}"))?
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                "missing".to_string()
            } else {
                format!("io:{e}")
            }
        })?;
    if bytes.len() as u64 > MAX_MEDIA_PREVIEW_BYTES {
        return Err("too_large".to_string());
    }
    Ok(tauri::ipc::Response::new(bytes))
}

#[tauri::command]
pub fn startup_error(state: State<'_, AppState>) -> Option<String> {
    state.startup_error.clone()
}
