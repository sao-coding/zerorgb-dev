mod commands;
mod error;
mod http_api;
mod i18n;
mod mqtt;
mod openrgb;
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
    // The built-in MQTT broker runs as a hidden child process of this same executable. Handle it
    // before anything else (no window, no logging, no single-instance handshake).
    if std::env::args().any(|a| a == zerorgb_mqtt::broker::CHILD_ARG) {
        std::process::exit(zerorgb_mqtt::broker::run_child());
    }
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
            commands::mqtt::get_mqtt_config,
            commands::mqtt::set_mqtt_config,
            commands::mqtt::get_mqtt_status,
            commands::mqtt::get_mqtt_broker_status,
            commands::mqtt::test_mqtt_connection,
            commands::mqtt::get_discovered_mqtt_lights,
            commands::mqtt::scan_mqtt_mdns,
            commands::mqtt::scan_mqtt,
            commands::mqtt::get_mqtt_subscriptions,
            commands::http_api::get_http_api,
            commands::http_api::set_http_api_config,
            commands::http_api::regenerate_http_token,
            commands::http_api::get_http_api_status,
            commands::openrgb::get_openrgb_server,
            commands::openrgb::set_openrgb_server_config,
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
            let mqtt_cfg = profiles.mqtt_config();
            let mqtt = runtime.as_ref().map(|rt| {
                let handle = app.handle().clone();
                let handle_disc = app.handle().clone();
                let on_status: zerorgb_mqtt::StatusCallback = Arc::new(move |st| {
                    let _ = handle.emit(mqtt::MQTT_STATUS_EVENT, st);
                });
                let on_disc: zerorgb_mqtt::DiscoveredCallback = Arc::new(move |list| {
                    let _ = handle_disc.emit(mqtt::MQTT_DISCOVERED_EVENT, list);
                });
                let cp: Arc<dyn ControlPlane> = rt.clone();
                let host: Arc<dyn zerorgb_mqtt::DriverHost> =
                    Arc::new(mqtt::RuntimeDriverHost(rt.clone()));
                let mgr = tauri::async_runtime::block_on(async move {
                    zerorgb_mqtt::MqttManagerHandle::start(
                        mqtt_cfg,
                        cp,
                        host,
                        Some(on_status),
                        Some(on_disc),
                    )
                });
                let handle_broker = app.handle().clone();
                mgr.on_broker_change(Arc::new(move |st| {
                    let _ = handle_broker.emit(mqtt::MQTT_BROKER_EVENT, st);
                }));
                mgr
            });
            let http_cfg = profiles.http_config();
            let http = runtime.as_ref().map(|rt| {
                let token = if http_cfg.enabled {
                    profiles.ensure_http_token().unwrap_or_else(|e| {
                        tracing::warn!("cannot persist API token: {e:?}");
                        zerorgb_http::generate_token()
                    })
                } else {
                    profiles.http_token().unwrap_or_default()
                };
                let handle = app.handle().clone();
                let on_status: zerorgb_http::StatusCallback = Arc::new(move |st| {
                    let _ = handle.emit(http_api::HTTP_STATUS_EVENT, st);
                });
                let cp: Arc<dyn ControlPlane> = rt.clone();
                let provider: Arc<dyn zerorgb_http::ProfileProvider> =
                    Arc::new(http_api::AppProfiles(app.handle().clone()));
                let info = zerorgb_http::ServerInfo::detect(env!("CARGO_PKG_VERSION"));
                tauri::async_runtime::block_on(async move {
                    zerorgb_http::HttpServerHandle::start(
                        http_cfg,
                        token,
                        cp,
                        Some(provider),
                        info,
                        Some(on_status),
                    )
                })
            });
            let openrgb_cfg = profiles.openrgb_config();
            let openrgb = runtime.as_ref().map(|rt| {
                let h_status = app.handle().clone();
                let h_clients = app.handle().clone();
                let on_status: zerorgb_openrgb::StatusCallback = Arc::new(move |st| {
                    let _ = h_status.emit(openrgb::OPENRGB_STATUS_EVENT, st);
                });
                let on_clients: zerorgb_openrgb::ClientsCallback = Arc::new(move |list| {
                    let _ = h_clients.emit(openrgb::OPENRGB_CLIENTS_EVENT, list);
                });
                let cp: Arc<dyn ControlPlane> = rt.clone();
                let provider: Arc<dyn zerorgb_openrgb::ProfileProvider> =
                    Arc::new(openrgb::AppProfiles(app.handle().clone()));
                tauri::async_runtime::block_on(async move {
                    zerorgb_openrgb::OpenRgbServerHandle::start(
                        openrgb_cfg,
                        cp,
                        Some(provider),
                        Some(on_status),
                        Some(on_clients),
                    )
                })
            });
            app.manage(AppState {
                runtime,
                startup_error,
                profiles,
                mqtt,
                http,
                openrgb,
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
                    if let Some(mqtt) = &state.mqtt {
                        mqtt.shutdown();
                    }
                    if let Some(http) = &state.http {
                        http.shutdown();
                    }
                    if let Some(o) = &state.openrgb {
                        o.shutdown();
                    }
                    if let Some(rt) = &state.runtime {
                        rt.shutdown();
                    }
                }
            }
            _ => {}
        });
}
