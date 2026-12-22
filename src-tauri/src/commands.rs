//! Befehle der Oberfläche.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use serde::Serialize;
use tauri::{AppHandle, Manager, State};

use crate::hotkey::{self, HotkeyError, HotkeyState};
use crate::monitor::{InputOption, MonitorError, MonitorInfo};
use crate::settings::MonitorSettings;
use crate::{autostart, refresh, restart_api, window, AppCore, AppState};

#[derive(Serialize)]
pub struct CommandError {
    code: String,
    message: String,
}

impl CommandError {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }
}

impl From<MonitorError> for CommandError {
    fn from(error: MonitorError) -> Self {
        Self::new(error.code(), error.to_string())
    }
}

type Reply<T> = Result<T, CommandError>;

/// Führt etwas Langsames außerhalb der Oberfläche aus.
async fn blocking<T: Send + 'static>(
    action: impl FnOnce() -> Reply<T> + Send + 'static,
) -> Reply<T> {
    tauri::async_runtime::spawn_blocking(action)
        .await
        .map_err(|e| CommandError::new("internal", e.to_string()))?
}

async fn with_core<T: Send + 'static>(
    state: &State<'_, AppState>,
    action: impl FnOnce(&AppCore) -> Result<T, MonitorError> + Send + 'static,
) -> Reply<T> {
    let core = Arc::clone(&state.core);
    blocking(move || Ok(core.run(action)?)).await
}

#[tauri::command]
pub fn get_ui_language() -> &'static str {
    crate::language()
}

#[tauri::command]
pub async fn get_monitors(state: State<'_, AppState>) -> Reply<Vec<MonitorInfo>> {
    with_core(&state, |core| core.read_monitors()).await
}

#[tauri::command]
pub async fn set_brightness(
    state: State<'_, AppState>,
    monitor_id: String,
    value: u16,
) -> Reply<u16> {
    with_core(&state, move |core| {
        core.monitors.set_brightness(&monitor_id, value)
    })
    .await
}

#[tauri::command]
pub async fn set_contrast(
    state: State<'_, AppState>,
    monitor_id: String,
    value: u16,
) -> Reply<u16> {
    with_core(&state, move |core| {
        core.monitors.set_contrast(&monitor_id, value)
    })
    .await
}

#[tauri::command]
pub async fn set_volume(state: State<'_, AppState>, monitor_id: String, value: u16) -> Reply<u16> {
    with_core(&state, move |core| {
        core.monitors.set_volume(&monitor_id, value)
    })
    .await
}

#[tauri::command]
pub async fn set_input(
    state: State<'_, AppState>,
    monitor_id: String,
    input_code: u8,
) -> Reply<InputOption> {
    with_core(&state, move |core| core.set_input(&monitor_id, input_code)).await
}

#[tauri::command]
pub async fn set_desktop_active(
    state: State<'_, AppState>,
    monitor_id: String,
    active: bool,
) -> Reply<()> {
    with_core(&state, move |core| {
        core.set_desktop_active(&monitor_id, active)
    })
    .await
}

#[tauri::command]
pub fn get_paused(state: State<'_, AppState>) -> bool {
    state.core.automation.is_paused()
}

#[tauri::command]
pub fn set_paused(app: AppHandle, state: State<'_, AppState>, paused: bool) {
    state.core.automation.set_paused(paused);
    refresh(&app);
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MonitorView {
    id: String,
    name: String,
    inputs: Vec<InputOption>,
    settings: MonitorSettings,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    monitors: Vec<MonitorView>,
    hotkey: Option<String>,
    hotkey_monitor: String,
    autostart: bool,
    api_enabled: bool,
    api_port: u16,
    api_key: String,
    api_error: Option<String>,
    version: String,
}

fn view(app: &AppHandle) -> SettingsView {
    let state = app.state::<AppState>();
    let settings = state.core.settings.get();
    // Ohne NVIDIA-Karte bleiben die übrigen Einstellungen erreichbar.
    let monitors = state
        .core
        .run(|core| core.monitors.describe())
        .unwrap_or_default();
    let api = state.api.lock().unwrap_or_else(|p| p.into_inner());
    SettingsView {
        monitors: monitors
            .into_iter()
            .map(|(id, name, inputs)| MonitorView {
                settings: settings.monitors.get(&id).cloned().unwrap_or_default(),
                id,
                name,
                inputs,
            })
            .collect(),
        hotkey: settings.hotkey,
        hotkey_monitor: settings.hotkey_monitor,
        autostart: autostart::is_enabled(app),
        api_enabled: settings.api.enabled,
        api_port: settings.api.port,
        api_key: settings.api.key,
        api_error: api.error.clone(),
        version: app.package_info().version.to_string(),
    }
}

/// Führt eine Änderung aus und liefert den neuen Stand der Einstellungen.
async fn change(
    app: AppHandle,
    action: impl FnOnce(&AppHandle) -> Reply<()> + Send + 'static,
) -> Reply<SettingsView> {
    blocking(move || {
        action(&app)?;
        refresh(&app);
        Ok(view(&app))
    })
    .await
}

#[tauri::command]
pub async fn get_settings(app: AppHandle) -> Reply<SettingsView> {
    blocking(move || Ok(view(&app))).await
}

#[tauri::command]
pub async fn save_monitor(
    app: AppHandle,
    monitor_id: String,
    settings: MonitorSettings,
) -> Reply<SettingsView> {
    change(app, move |app| {
        let core = &app.state::<AppState>().core;
        core.run(|core| core.update_monitor(&monitor_id, settings))?;
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn set_hotkey(
    app: AppHandle,
    keys: Option<String>,
    monitor: String,
) -> Reply<SettingsView> {
    change(app, move |app| {
        let store = &app.state::<AppState>().core.settings;
        let old = store.get().hotkey;
        hotkey::change(app, old.as_deref(), keys.as_deref()).map_err(|e| match e {
            HotkeyError::Invalid(m) => CommandError::new("hotkey_invalid", m),
            HotkeyError::InUse(m) => CommandError::new("hotkey_in_use", m),
        })?;
        let saved = store.update(|s| {
            s.hotkey.clone_from(&keys);
            s.hotkey_monitor = monitor;
        });
        if let Err(error) = saved {
            let _ = hotkey::change(app, keys.as_deref(), old.as_deref());
            return Err(error.into());
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub fn capture_hotkey(state: State<'_, HotkeyState>, active: bool) {
    state.capturing.store(active, Ordering::SeqCst);
}

#[tauri::command]
pub async fn set_autostart(app: AppHandle, enabled: bool) -> Reply<SettingsView> {
    change(app, move |app| {
        if autostart::set_enabled(app, enabled) == enabled {
            Ok(())
        } else {
            Err(CommandError::new(
                "autostart_failed",
                "Windows kept the old state",
            ))
        }
    })
    .await
}

#[tauri::command]
pub async fn set_api(app: AppHandle, enabled: bool, port: u16) -> Reply<SettingsView> {
    change(app, move |app| {
        if port < 1024 {
            return Err(CommandError::new("invalid_value", "port below 1024"));
        }
        app.state::<AppState>().core.settings.update(|s| {
            s.api.enabled = enabled;
            s.api.port = port;
        })?;
        restart_api(app);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn renew_api_key(app: AppHandle) -> Reply<SettingsView> {
    change(app, |app| {
        app.state::<AppState>().core.settings.renew_key()?;
        Ok(())
    })
    .await
}

#[tauri::command]
pub fn open_settings(app: AppHandle) {
    window::open_settings(&app);
}

#[tauri::command]
pub fn fit_popup(app: AppHandle, height: f64) {
    window::fit_popup(&app, height);
}

#[tauri::command]
pub fn hide_popup(app: AppHandle) {
    window::hide_popup(&app);
}
