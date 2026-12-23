pub mod api;
pub mod app_core;
pub mod automation;
mod autostart;
mod commands;
pub mod ddc;
pub mod desktop;
mod display_power;
pub mod edid;
mod hotkey;
pub mod monitor;
mod msi_usb;
pub mod nvapi;
pub mod profile;
pub mod settings;
mod tray;
mod update;
mod window;
pub mod windows_desktop;

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use api::{ApiServer, Changed};
use app_core::Core;
use automation::POLL_INTERVAL;
use desktop::DesktopService;
use monitor::{MonitorError, MonitorService, SystemClock};
use nvapi::NvapiAccess;
use settings::SettingsStore;
use tauri::{AppHandle, Emitter, Manager, RunEvent, WindowEvent};
use windows_desktop::WindowsDesktop;

pub type AppCore = Core<NvapiAccess, WindowsDesktop>;

#[derive(Default)]
struct ApiState {
    server: Option<ApiServer>,
    error: Option<String>,
}

struct AppState {
    core: Arc<AppCore>,
    api: Mutex<ApiState>,
}

/// `"de"` oder `"en"`, je nach Windows-Sprache.
fn language() -> &'static str {
    #[cfg(debug_assertions)]
    match std::env::var("MONITOR_SWITCH_LANG").as_deref() {
        Ok("de") => return "de",
        Ok("en") => return "en",
        _ => {}
    }
    nvapi::windows_language()
}

/// Kern mit echtem Zugriff auf Monitore und Windows-Desktop.
pub fn system_core(folder: &Path) -> AppCore {
    Core::new(
        MonitorService::new(NvapiAccess::new()),
        DesktopService::new(
            WindowsDesktop,
            Arc::new(SystemClock),
            folder.join("detached-layout.json"),
        ),
        SettingsStore::load(folder.join("settings.json")),
    )
}

/// Zeigt den neuen Stand in Fenster und Tray.
fn refresh(app: &AppHandle) {
    tray::sync(app);
    let _ = app.emit("reload", ());
}

/// Führt eine Aktion im Hintergrund aus und lädt danach die Anzeige neu.
fn in_background(
    app: &AppHandle,
    action: impl FnOnce(&AppCore) -> Result<(), MonitorError> + Send + 'static,
) {
    let app = app.clone();
    std::thread::spawn(move || {
        if let Err(error) = app.state::<AppState>().core.run(action) {
            eprintln!("{error}");
        }
        refresh(&app);
    });
}

/// Startet die API nach den Einstellungen neu. Ein belegter Port hält die App
/// nicht auf, der Fehler steht dann in den Einstellungen.
fn restart_api(app: &AppHandle) {
    let state = app.state::<AppState>();
    let mut api = state.api.lock().unwrap_or_else(|p| p.into_inner());
    *api = ApiState::default();
    let settings = state.core.settings.get().api;
    if !settings.enabled {
        return;
    }
    let handle = app.clone();
    let changed: Changed = Arc::new(move || refresh(&handle));
    match ApiServer::start(Arc::clone(&state.core), settings.port, changed) {
        Ok(server) => api.server = Some(server),
        Err(error) => {
            eprintln!("api: {error}");
            api.error = Some(error);
        }
    }
}

/// Vor dem Beenden: Automatik anhalten und abgeschaltete Monitore aktivieren.
fn release_monitors(app: &AppHandle) {
    let core = &app.state::<AppState>().core;
    core.automation.stop();
    if let Err(error) = core.run(|core| core.desktop.restore()) {
        eprintln!("{error}");
    }
}

fn resume_automation(app: &AppHandle) {
    app.state::<AppState>().core.automation.resume();
}

fn start_automation(app: AppHandle) {
    let core = Arc::clone(&app.state::<AppState>().core);
    // Ohne die Meldungen läuft die Automatik auch im Standby der Monitore weiter.
    if let Err(error) = display_power::watch(move |off| core.automation.set_displays_off(off)) {
        eprintln!("{error}");
    }
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        // Nach einem Absturz: noch abgeschaltete Monitore zurückholen.
        if let Err(error) = state.core.run(|core| core.desktop.recover()) {
            eprintln!("{error}");
        }
        loop {
            if state.core.run(|core| core.poll(SystemTime::now())) {
                refresh(&app);
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    });
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            window::show_popup(app);
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec![autostart::ARG]),
        ))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(hotkey::plugin())
        .manage(window::PopupState::default())
        .manage(hotkey::HotkeyState::default())
        .invoke_handler(tauri::generate_handler![
            commands::get_monitors,
            commands::get_ui_language,
            commands::set_brightness,
            commands::set_contrast,
            commands::set_volume,
            commands::set_input,
            commands::set_desktop_active,
            commands::get_paused,
            commands::set_paused,
            commands::get_settings,
            commands::save_monitor,
            commands::set_hotkey,
            commands::capture_hotkey,
            commands::set_autostart,
            commands::set_api,
            commands::renew_api_key,
            commands::open_settings,
            commands::fit_popup,
            commands::hide_popup,
            update::get_update,
            update::run_update
        ])
        .setup(|app| {
            // Erst hier: Eine zweite Instanz endet vorher und fasst nichts an.
            let handle = app.handle().clone();
            let folder = app.path().app_local_data_dir()?;
            app.manage(AppState {
                core: Arc::new(system_core(&folder)),
                api: Mutex::default(),
            });
            autostart::enable_on_first_start(
                &handle,
                &folder.join("autostart-set"),
                update::runs_installed(),
            );
            tray::build(&handle)?;
            window::create_popup(&handle)?;
            hotkey::register_saved(&handle);
            restart_api(&handle);
            start_automation(handle.clone());
            update::spawn(handle.clone());
            // Von Hand gestartet zeigt die App ihr Fenster.
            if !autostart::launched_by_autostart(std::env::args()) {
                window::show_popup(&handle);
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != window::POPUP {
                // Falls gerade eine Tastenkombination aufgenommen wurde.
                if let WindowEvent::Destroyed = event {
                    hotkey::end_capture(window.app_handle());
                }
                return;
            }
            match event {
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    window::hide_popup(window.app_handle());
                }
                WindowEvent::Focused(false) => window::lost_focus(window.app_handle()),
                _ => {}
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building Monitor Switch")
        .run(|app, event| match event {
            // Ohne offenes Fenster läuft die App im Tray weiter.
            RunEvent::ExitRequested {
                code: None, api, ..
            } => api.prevent_exit(),
            RunEvent::Exit => release_monitors(app),
            _ => {}
        });
}
