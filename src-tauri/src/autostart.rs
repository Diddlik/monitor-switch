//! Start mit Windows. Der Eintrag startet die App nur im Tray.

use std::path::Path;

use tauri::AppHandle;
use tauri_plugin_autostart::ManagerExt;

/// Argument des Autostart-Eintrags, damit kein Fenster aufgeht.
pub const ARG: &str = "--autostart";

pub fn launched_by_autostart(args: impl IntoIterator<Item = String>) -> bool {
    args.into_iter().any(|arg| arg == ARG)
}

pub fn is_enabled(app: &AppHandle) -> bool {
    app.autolaunch().is_enabled().unwrap_or(false)
}

/// Schaltet den Autostart und liefert den tatsächlichen Zustand danach.
pub fn set_enabled(app: &AppHandle, enabled: bool) -> bool {
    let launcher = app.autolaunch();
    let result = if enabled {
        launcher.enable()
    } else {
        launcher.disable()
    };
    if let Err(error) = result {
        eprintln!("autostart: {error}");
    }
    is_enabled(app)
}

/// Schaltet den Autostart beim ersten Start der installierten App ein. Danach
/// zählt nur noch die Wahl des Nutzers. Die einzelne exe bleibt außen vor.
pub fn enable_on_first_start(app: &AppHandle, marker: &Path, installed: bool) {
    if first_start(marker, installed) {
        set_enabled(app, true);
    }
}

fn first_start(marker: &Path, installed: bool) -> bool {
    if !installed || marker.exists() {
        return false;
    }
    if let Some(folder) = marker.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    // Ohne Merker würde jeder Start die Wahl des Nutzers überschreiben.
    std::fs::write(marker, b"").is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::tests::TempFile;

    #[test]
    fn only_the_autostart_entry_passes_the_argument() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(launched_by_autostart(args(&["app.exe", "--autostart"])));
        assert!(!launched_by_autostart(args(&["app.exe"])));
    }

    #[test]
    fn autostart_is_switched_on_only_once_and_only_when_installed() {
        let file = TempFile::new();
        assert!(!first_start(&file.0, false));
        assert!(first_start(&file.0, true));
        assert!(!first_start(&file.0, true));
    }
}
