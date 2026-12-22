//! Auto-Update über GitHub Releases. Installiert aktualisiert sich die App
//! selbst, die einzelne exe verweist nur auf das Release.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use semver::Version;
use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::{AppHandle, Emitter, Manager, Wry};
use tauri_plugin_updater::{Update, UpdaterExt};

const RELEASES: &str = "https://github.com/Diddlik/monitor-switch/releases";
/// Abstand der Prüfungen nach der ersten beim Start.
const CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

pub struct UpdateState {
    found: Mutex<Option<Update>>,
    menu_item: Mutex<Option<MenuItem<Wry>>>,
    tray_menu: Menu<Wry>,
    german: bool,
}

impl UpdateState {
    pub fn new(tray_menu: Menu<Wry>, german: bool) -> Self {
        Self {
            found: Mutex::new(None),
            menu_item: Mutex::new(None),
            tray_menu,
            german,
        }
    }
}

#[derive(Clone, Serialize)]
pub struct Available {
    version: String,
    installable: bool,
}

fn found(app: &AppHandle) -> Option<Update> {
    let state = app.state::<UpdateState>();
    let found = state.found.lock().unwrap_or_else(|p| p.into_inner());
    found.clone()
}

fn available(app: &AppHandle) -> Option<Available> {
    found(app).map(|update| Available {
        version: update.version.clone(),
        installable: runs_installed(),
    })
}

/// Prüft beim Start und danach alle paar Stunden.
pub fn spawn(app: AppHandle) {
    std::thread::spawn(move || loop {
        if let Err(error) = tauri::async_runtime::block_on(check(&app)) {
            eprintln!("update check failed: {error}");
        }
        std::thread::sleep(CHECK_INTERVAL);
    });
}

async fn check(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let exiting = app.clone();
    let update = app
        .updater_builder()
        .version_comparator(|current, remote| is_newer(&current, &remote.version))
        // Der Updater beendet die App ohne `RunEvent::Exit`. Abgeschaltete
        // Monitore müssen deshalb hier zurückkommen.
        .on_before_exit(move || {
            crate::release_monitors(&exiting);
            exiting.cleanup_before_exit();
        })
        .build()?
        .check()
        .await?;
    let Some(update) = update else {
        return Ok(());
    };
    let version = update.version.clone();
    let state = app.state::<UpdateState>();
    *state.found.lock().unwrap_or_else(|p| p.into_inner()) = Some(update);
    let text = if state.german {
        format!("Update auf {version}")
    } else {
        format!("Update to {version}")
    };
    let known = state
        .menu_item
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .clone();
    match known {
        Some(item) => item.set_text(text)?,
        None => {
            let item = MenuItem::with_id(app, "update", text, true, None::<&str>)?;
            state.tray_menu.insert(&item, 0)?;
            *state.menu_item.lock().unwrap_or_else(|p| p.into_inner()) = Some(item);
        }
    }
    app.emit("update-available", available(app))?;
    Ok(())
}

/// Installiert: laden, Signatur prüfen, installieren, neu starten.
/// Einzelne exe: Seite des Releases öffnen.
pub fn run(app: &AppHandle) {
    let (Some(update), Some(info)) = (found(app), available(app)) else {
        return;
    };
    if !info.installable {
        if let Err(error) = tauri_plugin_opener::open_url(release_url(&info.version), None::<&str>)
        {
            let _ = app.emit("update-error", error.to_string());
        }
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        match update.download_and_install(|_, _| {}, || {}).await {
            Ok(()) => app.restart(),
            Err(error) => {
                crate::resume_automation(&app);
                crate::window::show_popup(&app);
                let _ = app.emit("update-error", error.to_string());
            }
        }
    });
}

#[tauri::command]
pub fn get_update(app: AppHandle) -> Option<Available> {
    available(&app)
}

#[tauri::command]
pub fn run_update(app: AppHandle) {
    run(&app);
}

fn is_newer(current: &Version, latest: &Version) -> bool {
    latest > current
}

pub fn runs_installed() -> bool {
    std::env::current_exe().is_ok_and(|exe| is_installed(&exe))
}

/// Der Installer legt `uninstall.exe` neben das Programm, die einzelne exe hat keine.
fn is_installed(exe: &Path) -> bool {
    exe.with_file_name("uninstall.exe").is_file()
}

fn release_url(version: &str) -> String {
    format!("{RELEASES}/tag/v{version}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::tests::TempFile;

    #[test]
    fn only_higher_versions_are_newer() {
        let newer =
            |a: &str, b: &str| is_newer(&Version::parse(a).unwrap(), &Version::parse(b).unwrap());
        assert!(newer("0.9.0", "0.10.0"));
        assert!(newer("0.2.0-beta.1", "0.2.0"));
        assert!(!newer("0.2.0", "0.2.0"));
        assert!(!newer("0.2.0", "0.1.5"));
    }

    #[test]
    fn uninstaller_beside_the_exe_means_installed() {
        let file = TempFile::new();
        let folder = file.0.parent().unwrap();
        std::fs::create_dir_all(folder).unwrap();
        let exe = folder.join("monitor-switch.exe");
        assert!(!is_installed(&exe));
        std::fs::write(folder.join("uninstall.exe"), b"").unwrap();
        assert!(is_installed(&exe));
    }

    #[test]
    fn release_url_points_to_the_version_tag() {
        assert_eq!(
            release_url("0.2.0"),
            "https://github.com/Diddlik/monitor-switch/releases/tag/v0.2.0"
        );
    }
}
