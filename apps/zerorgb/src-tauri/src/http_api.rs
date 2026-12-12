//! Tauri-layer integration for `zerorgb-http`: bearer token in Windows Credential Manager and
//! the profile access the HTTP crate asks the host for.

use tauri::{AppHandle, Manager};
use zerorgb_api::ApiError;
use zerorgb_http::{ProfileMeta, ProfileProvider};

use crate::state::AppState;

const KEYRING_SERVICE: &str = "zerorgb";
const KEYRING_USER: &str = "http_api_token";

pub const HTTP_STATUS_EVENT: &str = "zerorgb://http-status";

pub fn load_token() -> Option<String> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).ok()?;
    match entry.get_password() {
        Ok(t) if !t.is_empty() => Some(t),
        Ok(_) | Err(keyring::Error::NoEntry) => None,
        Err(e) => {
            tracing::warn!("failed to read API token from Credential Manager: {e}");
            None
        }
    }
}

/// Returns `true` when Credential Manager handled it.
pub fn save_token(token: Option<&str>) -> bool {
    let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER) else {
        return false;
    };
    match token.filter(|s| !s.is_empty()) {
        Some(t) => entry
            .set_password(t)
            .map_err(|e| tracing::warn!("failed to save API token: {e}"))
            .is_ok(),
        None => matches!(
            entry.delete_credential(),
            Ok(()) | Err(keyring::Error::NoEntry)
        ),
    }
}

/// Profiles live in the app's `ProfileStore`; the HTTP crate reaches them through this.
pub struct AppProfiles(pub AppHandle);

impl ProfileProvider for AppProfiles {
    fn list(&self) -> Vec<ProfileMeta> {
        let state = self.0.state::<AppState>();
        state
            .profiles
            .list()
            .into_iter()
            .map(|m| ProfileMeta {
                id: m.id,
                name: m.name,
                updated_at: m.updated_at,
            })
            .collect()
    }

    fn active(&self) -> Option<String> {
        self.0.state::<AppState>().profiles.active()
    }

    fn apply(&self, id: &str) -> Result<(), ApiError> {
        let state = self.0.state::<AppState>();
        crate::commands::profiles::apply_profile(&self.0, &state, id.to_owned())
    }
}
