mod commands;
mod error;
mod i18n;
mod profiles;
mod state;
mod system;

use std::sync::Arc;
use tauri::{Emitter, Manager, RunEvent};
use zerorgb_api::ControlPlane;
use zerorgb_runtime::{Runtime, RuntimeConfig};

use crate::state::AppState;

/// Name of the Tauri event the frontend listens to.
pub const EVENT_NAME: &str = "zerorgb://event";

pub fn run() {
    let _log_guard = system::init_logging();
    tracing::info!("zerorgb {} starting", env!("CARGO_PKG_VERSION"));
    let minimized = std::env::args().any(|a| a == "--minimized");

    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            system::open_window(app)
        }))
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            commands::runtime::query,
            commands::runtime::execute,
            commands::runtime::startup_error,
            commands::runtime::display_preview,
            commands::runtime::read_media_preview,
            commands::profiles::profile_list,
            commands::profiles::profile_active,
            commands::profiles::profile_save,
            commands::profiles::profile_apply,
            commands::profiles::profile_rename,
            commands::profiles::profile_delete,
            commands::profiles::profile_import,
            commands::profiles::profile_export,
            commands::profiles::config_import,
            commands::profiles::config_export,
            commands::i18n::i18n_catalog,
            commands::i18n::i18n_get_locale,
            commands::i18n::i18n_set_locale,
            commands::i18n::i18n_apply_tray,
        ])
        .setup(move |app| {
            let (runtime, startup_error) = match Runtime::start(RuntimeConfig::from_env()) {
                Ok(rt) => (Some(rt), None),
                Err(e) => {
                    tracing::error!("runtime failed to start: {e:#}");
                    (None, Some(format!("{e:#}")))
                }
            };

            if let Some(rt) = &runtime {
                system::power::spawn_power_listener(rt.clone());

                let cp: Arc<dyn ControlPlane> = rt.clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = zerorgb_pipe::serve(cp, zerorgb_api::wire::PIPE_NAME).await {
                        tracing::error!("pipe server stopped: {e}");
                    }
                });

                // Forward runtime events to the frontend (emit is a no-op without listeners).
                let mut rx = rt.subscribe();
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    use tokio::sync::broadcast::error::RecvError;
                    loop {
                        match rx.recv().await {
                            Ok(ev) => {
                                let _ = handle.emit(EVENT_NAME, ev);
                            }
                            Err(RecvError::Lagged(_)) => continue,
                            Err(RecvError::Closed) => break,
                        }
                    }
                });
            }
            let profiles = profiles::store::ProfileStore::load(
                system::config_dir().map(|d| d.join("config.json")),
            );
            let locale = profiles.locale();
            app.manage(AppState {
                runtime,
                startup_error,
                profiles,
            });

            system::build_tray(app, locale.as_deref())?;
            if !minimized {
                system::open_window(app.handle());
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build tauri app")
        .run(|app, ev| match ev {
            // Keep running in the tray when the last window is destroyed.
            RunEvent::ExitRequested { api, code, .. } if code.is_none() => {
                api.prevent_exit();
            }
            RunEvent::Exit => {
                if let Some(state) = app.try_state::<AppState>() {
                    if let Some(rt) = &state.runtime {
                        rt.shutdown();
                    }
                }
            }
            _ => {}
        });
}
