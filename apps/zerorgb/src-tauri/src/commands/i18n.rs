use tauri::{AppHandle, State};
use zerorgb_api::{ApiError, ControlPlane, Query, Response};

use crate::error::invalid;
use crate::i18n::{self, Catalog, PluginDir};
use crate::state::AppState;
use crate::system;

/// Scan user and plugin locale files now (no caching, so edits show up after a reload).
#[tauri::command]
pub fn i18n_catalog(state: State<'_, AppState>) -> Catalog {
    let plugins: Vec<PluginDir> = match state.runtime().and_then(|rt| rt.query(Query::Plugins)) {
        Ok(Response::Plugins(list)) => list
            .into_iter()
            .map(|p| PluginDir {
                id: p.id,
                dir: p.path.into(),
            })
            .collect(),
        _ => vec![],
    };
    let user = system::config_dir().map(|d| d.join("locales"));
    i18n::scan_catalog(user.as_deref(), &plugins)
}

#[tauri::command]
pub fn i18n_get_locale(state: State<'_, AppState>) -> Option<String> {
    state.profiles.locale()
}

#[tauri::command]
pub fn i18n_set_locale(
    app: AppHandle,
    state: State<'_, AppState>,
    tag: String,
) -> Result<(), ApiError> {
    if !i18n::valid_tag(&tag) {
        return Err(invalid(format!("invalid language tag: {tag:?}")));
    }
    system::set_tray_language(&app, Some(&tag));
    state.profiles.set_locale(Some(tag))
}

/// Relabel the tray for the language the UI resolved (e.g. from the OS) without persisting it.
#[tauri::command]
pub fn i18n_apply_tray(app: AppHandle, tag: String) -> Result<(), ApiError> {
    if !i18n::valid_tag(&tag) {
        return Err(invalid(format!("invalid language tag: {tag:?}")));
    }
    system::set_tray_language(&app, Some(&tag));
    Ok(())
}
