//! Globaler Hotkey zum Wechsel zwischen PC und anderem Rechner.

use std::sync::atomic::{AtomicBool, Ordering};

use tauri::plugin::TauriPlugin;
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

use crate::{refresh, AppState};

#[derive(Default)]
pub struct HotkeyState {
    /// Ein Wechsel läuft noch. Weitere Tastendrücke zählen so lange nicht.
    busy: AtomicBool,
    /// In den Einstellungen wird gerade eine neue Kombination aufgenommen.
    pub capturing: AtomicBool,
}

pub enum HotkeyError {
    Invalid(String),
    InUse(String),
}

pub fn plugin() -> TauriPlugin<Wry> {
    tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, _shortcut, event| {
            if event.state() == ShortcutState::Pressed {
                pressed(app);
            }
        })
        .build()
}

fn pressed(app: &AppHandle) {
    let state = app.state::<HotkeyState>();
    if state.capturing.load(Ordering::SeqCst) || state.busy.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let core = &app.state::<AppState>().core;
        let monitor = core.settings.get().hotkey_monitor;
        if let Err(error) = core.run(|core| core.toggle_input(&monitor)) {
            eprintln!("hotkey: {error}");
        }
        app.state::<HotkeyState>()
            .busy
            .store(false, Ordering::SeqCst);
        refresh(&app);
    });
}

pub fn end_capture(app: &AppHandle) {
    app.state::<HotkeyState>()
        .capturing
        .store(false, Ordering::SeqCst);
}

fn parse(keys: &str) -> Result<Shortcut, HotkeyError> {
    keys.parse::<Shortcut>()
        .map_err(|e| HotkeyError::Invalid(e.to_string()))
}

pub fn register_saved(app: &AppHandle) {
    let Some(keys) = app.state::<AppState>().core.settings.get().hotkey else {
        return;
    };
    if let Err(HotkeyError::Invalid(error) | HotkeyError::InUse(error)) =
        change(app, None, Some(&keys))
    {
        eprintln!("hotkey: {error}");
    }
}

/// Belegt erst die neue Kombination. Ist sie vergeben, bleibt die alte aktiv.
pub fn change(app: &AppHandle, old: Option<&str>, new: Option<&str>) -> Result<(), HotkeyError> {
    let shortcuts = app.global_shortcut();
    let old = old.and_then(|keys| parse(keys).ok());
    let new = new.map(parse).transpose()?;
    if let Some(new) = new {
        if !shortcuts.is_registered(new) {
            shortcuts
                .register(new)
                .map_err(|e| HotkeyError::InUse(e.to_string()))?;
        }
    }
    if let Some(old) = old.filter(|old| Some(*old) != new) {
        let _ = shortcuts.unregister(old);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn understands_the_combinations_of_the_settings_window() {
        for keys in [
            "Ctrl+Alt+KeyM",
            "Super+Shift+Digit1",
            "F13",
            "Ctrl+ArrowUp",
            "Alt+Numpad0",
        ] {
            assert!(parse(keys).is_ok(), "{keys}");
        }
        assert!(parse("Ctrl+Nonsense").is_err());
    }
}
