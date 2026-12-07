#![windows_subsystem = "windows"]
use std::time::{Duration, Instant};
use tauri::{tray::TrayIconBuilder, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};

fn make_window(app: &tauri::AppHandle) {
    WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("probe")
        .inner_size(1000.0, 700.0)
        .build()
        .expect("window");
}

fn main() {
    let mode = std::env::var("PROBE_MODE").unwrap_or_else(|_| "destroy".into());
    tauri::Builder::default()
        .setup(move |app| {
            let tray = TrayIconBuilder::new()
                .icon(app.default_window_icon().unwrap().clone())
                .build(app)?;
            std::mem::forget(tray);
            make_window(app.handle());
            let h = app.handle().clone();
            let mode2 = mode.clone();
            std::thread::spawn(move || {
                let t0 = Instant::now();
                let steps: [(u64, &str); 6] =
                    [(20, "off"), (45, "on"), (65, "off"), (90, "on"), (110, "off"), (140, "exit")];
                for (t, act) in steps {
                    let target = Duration::from_secs(t);
                    let el = t0.elapsed();
                    if target > el { std::thread::sleep(target - el); }
                    eprintln!("[{:>6.1}s] {}", t0.elapsed().as_secs_f32(), act);
                    let h2 = h.clone();
                    let m = mode2.clone();
                    let _ = h.run_on_main_thread(move || match act {
                        "off" => {
                            if let Some(w) = h2.get_webview_window("main") {
                                if m == "hide" { let _ = w.hide(); } else { let _ = w.destroy(); }
                            }
                        }
                        "on" => {
                            if let Some(w) = h2.get_webview_window("main") { let _ = w.show(); }
                            else { make_window(&h2); }
                        }
                        _ => h2.exit(0),
                    });
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("build")
        .run(|_app, ev| {
            if let RunEvent::ExitRequested { api, code, .. } = ev {
                if code.is_none() { api.prevent_exit(); }
            }
        });
}
