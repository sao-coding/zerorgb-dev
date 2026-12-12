//! Tauri-layer integration for `zerorgb-openrgb`: profile access and the events the settings
//! page listens to.

use tauri::{AppHandle, Manager};
use zerorgb_api::ApiError;
use zerorgb_openrgb::{ProfileEntry, ProfileProvider};

use crate::state::AppState;

pub const OPENRGB_STATUS_EVENT: &str = "zerorgb://openrgb-status";
pub const OPENRGB_CLIENTS_EVENT: &str = "zerorgb://openrgb-clients";

/// SDK clients load profiles by name; they live in the app's `ProfileStore`.
pub struct AppProfiles(pub AppHandle);

impl ProfileProvider for AppProfiles {
    fn list(&self) -> Vec<ProfileEntry> {
        let state = self.0.state::<AppState>();
        state
            .profiles
            .list()
            .into_iter()
            .map(|m| ProfileEntry {
                id: m.id,
                name: m.name,
            })
            .collect()
    }

    fn apply(&self, id: &str) -> Result<(), ApiError> {
        let state = self.0.state::<AppState>();
        crate::commands::profiles::apply_profile(&self.0, &state, id.to_owned())
    }
}
