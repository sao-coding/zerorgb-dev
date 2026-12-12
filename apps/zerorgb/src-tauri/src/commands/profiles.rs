use std::path::PathBuf;
use tauri::{AppHandle, Emitter, State};
use zerorgb_api::ApiError;

use crate::profiles::{self, apply, capture, ProfileMeta};
use crate::state::AppState;

const PROFILES_EVENT: &str = "zerorgb://profiles";

fn notify(app: &AppHandle, state: &AppState) {
    let _ = app.emit(PROFILES_EVENT, state.profiles.changed_payload());
}

#[tauri::command]
pub fn profile_list(state: State<'_, AppState>) -> Vec<ProfileMeta> {
    state.profiles.list()
}

#[tauri::command]
pub fn profile_active(state: State<'_, AppState>) -> Option<String> {
    state.profiles.active()
}

#[tauri::command]
pub fn profile_save(
    app: AppHandle,
    state: State<'_, AppState>,
    name: String,
    id: Option<String>,
) -> Result<ProfileMeta, ApiError> {
    let devices = capture::capture(state.runtime()?)?;
    let meta = state.profiles.save(name, id, devices)?;
    notify(&app, &state);
    Ok(meta)
}

#[tauri::command]
pub fn profile_apply(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), ApiError> {
    apply_profile(&app, &state, id)
}

/// Shared by the UI command and the HTTP API.
pub fn apply_profile(app: &AppHandle, state: &AppState, id: String) -> Result<(), ApiError> {
    let profile = state.profiles.get(&id)?;
    let rt = state.runtime()?;
    let touched = apply::apply(rt, &profile);
    profiles::emit_device_states(app, rt, &touched);
    state.profiles.set_active(Some(id))?;
    notify(app, state);
    Ok(())
}

#[tauri::command]
pub fn profile_rename(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    name: String,
) -> Result<ProfileMeta, ApiError> {
    let meta = state.profiles.rename(&id, name)?;
    notify(&app, &state);
    Ok(meta)
}

#[tauri::command]
pub fn profile_delete(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> Result<(), ApiError> {
    state.profiles.delete(&id)?;
    notify(&app, &state);
    Ok(())
}

#[tauri::command]
pub fn profile_import(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> Result<ProfileMeta, ApiError> {
    let meta = state.profiles.import_profile(&PathBuf::from(path))?;
    notify(&app, &state);
    Ok(meta)
}

#[tauri::command]
pub fn profile_export(
    state: State<'_, AppState>,
    id: String,
    path: String,
) -> Result<(), ApiError> {
    state.profiles.export_profile(&id, &PathBuf::from(path))
}

#[tauri::command]
pub fn config_import(
    app: AppHandle,
    state: State<'_, AppState>,
    path: String,
) -> Result<(), ApiError> {
    state.profiles.import_config(&PathBuf::from(path))?;
    notify(&app, &state);
    Ok(())
}

#[tauri::command]
pub fn config_export(state: State<'_, AppState>, path: String) -> Result<(), ApiError> {
    state.profiles.export_config(&PathBuf::from(path))
}
