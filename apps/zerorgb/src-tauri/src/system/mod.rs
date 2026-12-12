//! Window, tray, quit and logging helpers.
pub mod power;
pub mod tray_i18n;

use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder, Wry};

use crate::state::AppState;

const MAIN_WINDOW: &str = "main";

/// Show the window if it exists, otherwise create it. The window is destroyed on close so the
/// WebView2 processes (~230 MB) are released while the app idles in the tray.
pub fn open_window(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(MAIN_WINDOW) {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, MAIN_WINDOW, WebviewUrl::App("index.html".into()))
        .title("zerorgb")
        .inner_size(1000.0, 720.0)
        .min_inner_size(640.0, 480.0)
        .build();
    if let Err(e) = built {
        tracing::error!("failed to create window: {e}");
    }
}

pub fn quit(app: &AppHandle) {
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
    app.exit(0);
}

/// Tray menu items, kept so their labels can follow the UI language.
pub struct TrayMenu {
    open: MenuItem<Wry>,
    quit: MenuItem<Wry>,
}

/// Relabel the tray menu for `tag` (None = English).
pub fn set_tray_language(app: &AppHandle, tag: Option<&str>) {
    let Some(menu) = app.try_state::<TrayMenu>() else {
        return;
    };
    let l = tray_i18n::labels(tag);
    let _ = menu.open.set_text(l.open);
    let _ = menu.quit.set_text(l.quit);
}

pub fn build_tray(app: &tauri::App, locale: Option<&str>) -> tauri::Result<()> {
    let l = tray_i18n::labels(locale);
    let open = MenuItem::with_id(app, "open", l.open, true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", l.quit, true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit_item])?;
    app.manage(TrayMenu {
        open: open.clone(),
        quit: quit_item.clone(),
    });
    let mut tray = TrayIconBuilder::new()
        .tooltip("zerorgb")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, ev| match ev.id().as_ref() {
            "open" => open_window(app),
            "quit" => quit(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, ev| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = ev
            {
                open_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    let tray = tray.build(app)?;
    // The tray lives for the whole process; dropping it would remove the icon.
    std::mem::forget(tray);
    Ok(())
}

/// App config dir: `%APPDATA%\zerorgb`.
pub fn config_dir() -> Option<std::path::PathBuf> {
    Some(directories::BaseDirs::new()?.config_dir().join("zerorgb"))
}

/// Default log filter: info for every zerorgb crate (EnvFilter targets are module-path prefixes,
/// so there is no wildcard; keep this list in step with the workspace crates), warn otherwise.
const DEFAULT_LOG_FILTER: &str = "warn,zerorgb=info,zerorgb_api=info,zerorgb_core=info,\
zerorgb_display=info,zerorgb_engine=info,zerorgb_http=info,zerorgb_mqtt=info,\
zerorgb_nvapi_i2c=info,zerorgb_openrgb=info,zerorgb_pipe=info,zerorgb_plugin=info,\
zerorgb_plugin_host=info,zerorgb_ram=info,zerorgb_runtime=info,zerorgb_transport=info,\
zerorgb_app=info,zerorgb_lib=info";

/// Log to `%APPDATA%\zerorgb\logs\zerorgb.log.<date>` (daily rotation, 7 files kept).
/// Filter with `RUST_LOG`; default is info for zerorgb crates and plugins, warn otherwise.
pub fn init_logging() -> Option<tracing_appender::non_blocking::WorkerGuard> {
    use tracing_subscriber::{fmt, prelude::*, EnvFilter};
    let dir = config_dir()?.join("logs");
    let appender = tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("zerorgb.log")
        .max_log_files(7)
        .build(&dir)
        .ok()?;
    let (writer, guard) = tracing_appender::non_blocking(appender);
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(DEFAULT_LOG_FILTER));
    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer().with_writer(writer).with_ansi(false))
        .init();
    Some(guard)
}
